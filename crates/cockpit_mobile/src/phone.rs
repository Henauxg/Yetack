//! What the screens hold: the state, and the task that keeps the servers' connections.

use std::collections::BTreeMap;
use std::time::{Duration, Instant, SystemTime};

use cockpit_app::machine::MachineId;
use cockpit_app::state::machine_load::LoadView;
use cockpit_app::state::{self, AppState, ConnectionState, Drafts, MachineState};
use cockpit_client::ssh_key::{HashAlg, PublicKey};
use cockpit_client::{Backoff, RequestError, SessionUpdate, Transport};
use cockpit_protocol::{ResponseBody, Timestamp};
use dioxus::prelude::*;
use tokio::sync::mpsc;

use crate::key::PhoneKey;
use crate::needs_user::NeedsUser;
use crate::phone_state::{KeyState, PhoneState, Screen};
use crate::platform::Platform;
use crate::server::{ConfirmedKey, Server};
use crate::server_feed;
use crate::server_link::{Command, Listener, ServerLink};
use crate::startup::{Run, Startup};
use crate::storage::Storage;

/// What the screens ask of the connections' task.
enum ToLink {
    /// Connects to a server just added.
    Connect(MachineId),
    Server(MachineId, Command),
    /// Empties the known hosts file, from the screen of this server's stop.
    ForgetAllHostKeys(MachineId),
    /// The app came back in front.
    InFront,
}

/// What the components hold to read and change the state, and to reach the servers.
#[derive(Clone, Copy)]
pub struct Phone {
    pub state: Signal<AppState>,
    pub phone: Signal<PhoneState>,
    /// `None` while nothing may be saved.
    storage: CopyValue<Option<Storage>>,
    link: Coroutine<ToLink>,
}

impl Phone {
    pub fn change(&self, change: impl FnOnce(&mut AppState, &mut PhoneState)) {
        let (mut state, mut phone) = (self.state, self.phone);
        change(&mut state.write(), &mut phone.write());
    }

    /// Changes the phone's own state alone: the views that read the shared one do not render.
    pub fn change_phone(&self, change: impl FnOnce(&mut PhoneState)) {
        let mut phone = self.phone;
        change(&mut phone.write());
    }

    pub fn open(&self, screen: Screen) {
        self.change_phone(|phone| phone.open(screen));
    }

    pub fn back(&self) {
        self.change_phone(PhoneState::back);
    }

    /// Adds the server the form names, and connects to it.
    pub fn add_server(&self) {
        let storage = self.storage.read();
        let mut added = None;
        self.change(|state, phone| {
            added = phone.add_server(state, |servers| save(storage.as_ref(), servers));
        });
        if let Some(machine) = added {
            self.link.send(ToLink::Connect(machine));
        }
    }

    /// Tries a server again now.
    pub fn retry(&self, machine: MachineId) {
        self.link.send(ToLink::Server(machine, Command::Retry));
    }

    /// The user confirmed `key`, which `machine`'s host presented.
    pub fn confirm(&self, machine: MachineId, key: PublicKey) {
        self.change_phone(|phone| {
            phone.confirming = Some(machine);
            phone.confirm_error = None;
        });
        self.link
            .send(ToLink::Server(machine, Command::Confirm(key)));
    }

    /// The user forgets every host key, from the screen of `machine`'s stop: the servers that
    /// waited for it then ask about their keys again.
    pub fn forget_all_host_keys(&self, machine: MachineId) {
        self.change_phone(|phone| {
            phone.confirming = Some(machine);
            phone.confirm_error = None;
        });
        self.link.send(ToLink::ForgetAllHostKeys(machine));
    }

    pub fn in_front(&self) {
        self.link.send(ToLink::InFront);
    }
}

fn save(storage: Option<&Storage>, servers: Vec<Server>) -> Result<(), String> {
    let Some(storage) = storage else {
        return Err("The app cannot save it.".to_owned());
    };
    storage
        .save_servers(servers)
        .map_err(|error| state::error_chain(&error))
}

/// Starts the connections, and provides the `Phone` to every component.
pub fn use_phone(startup: Startup) -> Phone {
    let Startup {
        platform,
        state: initial,
        phone: initial_phone,
        run,
    } = startup;
    let storage = match run {
        Run::Live(storage) => Some(storage),
        Run::Still => None,
    };
    let state = use_signal(move || initial);
    let phone = use_signal(move || initial_phone);
    let stored = storage.clone();
    let stored = use_hook(move || CopyValue::new(stored));
    use_context_provider(|| platform.clone());
    let link = use_coroutine(move |requests: UnboundedReceiver<ToLink>| {
        let storage = storage.clone();
        let platform = platform.clone();
        async move {
            if let Some(storage) = storage {
                let links = Links::new(state, phone, storage, platform);
                links.run(requests).await;
            }
        }
    });
    use_context_provider(|| Phone {
        state,
        phone,
        storage: stored,
        link,
    })
}

/// The connections, one task per server.
struct Links {
    state: Signal<AppState>,
    phone: Signal<PhoneState>,
    drafts: CopyValue<Drafts>,
    storage: Storage,
    platform: Platform,
    /// `None` until the key opens.
    key: Option<PhoneKey>,
    servers: BTreeMap<MachineId, mpsc::UnboundedSender<Command>>,
}

impl Links {
    fn new(
        state: Signal<AppState>,
        phone: Signal<PhoneState>,
        storage: Storage,
        platform: Platform,
    ) -> Self {
        Self {
            state,
            phone,
            drafts: CopyValue::new(Drafts::default()),
            storage,
            platform,
            key: None,
            servers: BTreeMap::new(),
        }
    }

    async fn run(mut self, mut requests: UnboundedReceiver<ToLink>) {
        use futures_util::StreamExt;

        self.open_key().await;
        while let Some(request) = requests.next().await {
            match request {
                ToLink::Connect(machine) => match self.key.clone() {
                    // A server added while the key opened is connected already.
                    Some(_) if self.servers.contains_key(&machine) => {}
                    Some(key) => self.connect(machine, &key),
                    None => self.stop_without_key(),
                },
                ToLink::ForgetAllHostKeys(machine) => self.forget_all_host_keys(machine).await,
                ToLink::Server(_, _) if self.key.is_none() => self.open_key().await,
                ToLink::Server(machine, command) => self.send(machine, command),
                ToLink::InFront => self.retry_lost(),
            }
        }
    }

    /// Opens the phone's key, then connects to every server with it.
    async fn open_key(&mut self) {
        use crate::key::KeyStore;

        self.phone.write().key = KeyState::Opening;
        let store = self.platform.key_store(self.storage.folder());
        let opening = tokio::task::spawn_blocking(move || store.open());
        let opened = match opening.await {
            Ok(Ok(key)) => Ok(key),
            Ok(Err(error)) => Err(state::error_chain(&error)),
            Err(error) => Err(error.to_string()),
        };
        match opened {
            Ok(key) => {
                self.phone.write().key = KeyState::Ready(key.clone());
                self.key = Some(key.clone());
                let machines: Vec<MachineId> = self.phone.peek().servers.keys().copied().collect();
                for machine in machines {
                    self.phone.write().resumed(machine);
                    self.connect(machine, &key);
                }
            }
            Err(error) => {
                tracing::error!("cannot open the key: {error}");
                self.phone.write().key = KeyState::Failed(error);
                self.stop_without_key();
            }
        }
    }

    /// Every server waits for the key.
    fn stop_without_key(&mut self) {
        let KeyState::Failed(error) = self.phone.peek().key.clone() else {
            return;
        };
        let machines: Vec<MachineId> = self.phone.peek().servers.keys().copied().collect();
        for machine in machines {
            if let Some(known) = self.state.write().machines.get_mut(machine) {
                known.connection = ConnectionState::Disconnected {
                    error: error.clone(),
                    retry_at: Some(Instant::now()),
                };
            }
            self.phone
                .write()
                .stopped(machine, NeedsUser::NoKey(error.clone()));
        }
    }

    fn connect(&mut self, machine: MachineId, key: &PhoneKey) {
        let known_hosts = self.storage.known_hosts();
        let Some(target) = self
            .phone
            .peek()
            .servers
            .get(&machine)
            .map(|server| server.target(&known_hosts, key.client_key().clone()))
        else {
            return;
        };
        let link = ServerLink {
            transport: Transport::InProcessSsh(target),
            known_hosts,
            backoff: Backoff::default(),
        };
        let (commands, received) = mpsc::unbounded_channel();
        self.servers.insert(machine, commands);
        let listener = ServerListener {
            machine,
            state: self.state,
            phone: self.phone,
            drafts: self.drafts,
            storage: self.storage.clone(),
        };
        spawn(link.run(received, listener));
    }

    fn send(&self, machine: MachineId, command: Command) {
        if let Some(commands) = self.servers.get(&machine) {
            // The task ends with the app.
            let _ = commands.send(command);
        }
    }

    async fn forget_all_host_keys(&mut self, machine: MachineId) {
        let known_hosts = self.storage.known_hosts();
        let forgetting =
            tokio::task::spawn_blocking(move || cockpit_client::forget_all_hosts(&known_hosts));
        let forgotten = match forgetting.await {
            Ok(forgotten) => forgotten.map_err(|error| state::error_chain(&error)),
            Err(error) => Err(error.to_string()),
        };
        if let Err(error) = forgotten {
            self.phone.write().not_confirmed(machine, error);
            return;
        }
        let waiting: Vec<MachineId> = self
            .phone
            .peek()
            .host_keys_damaged()
            .map(|(machine, _)| machine)
            .collect();
        for machine in waiting {
            self.send(machine, Command::Retry);
        }
    }

    /// Tries the servers that are away now: Android stops the app's clock while it is behind. A
    /// server that waits for the user keeps waiting.
    fn retry_lost(&self) {
        let lost: Vec<MachineId> = {
            let (state, phone) = (self.state.peek(), self.phone.peek());
            let machines = state.machines.all();
            machines
                .filter(|(machine, known)| {
                    matches!(known.connection, ConnectionState::Disconnected { .. })
                        && !phone.stops.contains_key(machine)
                })
                .map(|(machine, _)| machine)
                .collect()
        };
        for machine in lost {
            self.send(machine, Command::Retry);
        }
    }
}

/// Puts what a server's connection says in the state.
struct ServerListener {
    machine: MachineId,
    state: Signal<AppState>,
    phone: Signal<PhoneState>,
    drafts: CopyValue<Drafts>,
    storage: Storage,
}

impl Listener for ServerListener {
    fn update(&self, update: SessionUpdate) {
        let (mut state, mut phone, mut drafts) = (self.state, self.phone, self.drafts);
        match &update {
            SessionUpdate::Connected(_) => phone.write().connected(self.machine),
            SessionUpdate::Disconnected { .. } => {
                let was_connected = state
                    .peek()
                    .machines
                    .get(self.machine)
                    .is_some_and(MachineState::is_connected);
                if was_connected {
                    phone
                        .write()
                        .last_seen
                        .insert(self.machine, SystemTime::now());
                }
            }
            SessionUpdate::Connecting { .. }
            | SessionUpdate::Event(_)
            | SessionUpdate::Terminal(_)
            | SessionUpdate::MoveProgress(_)
            | SessionUpdate::TasksChanged(_)
            | SessionUpdate::SessionSearch(_) => {}
        }
        server_feed::apply(
            &mut state.write(),
            &mut drafts.write(),
            update,
            Instant::now(),
            self.machine,
        );
    }

    fn stopped(&self, needs: NeedsUser) {
        let mut phone = self.phone;
        phone.write().stopped(self.machine, needs);
    }

    fn resumed(&self) {
        let mut phone = self.phone;
        phone.write().resumed(self.machine);
    }

    fn confirmed(&self, key: &PublicKey) {
        let Some(at) = Timestamp::from_system_time(SystemTime::now()) else {
            return;
        };
        let confirmed = ConfirmedKey {
            fingerprint: key.fingerprint(HashAlg::Sha256).to_string(),
            at,
        };
        let mut phone = self.phone;
        phone.write().confirmed(self.machine, confirmed);
        let servers: Vec<Server> = phone.peek().servers.values().cloned().collect();
        // The known hosts file holds the key: only the date on a later stop's screen is lost.
        if let Err(error) = self.storage.save_servers(servers) {
            tracing::warn!("cannot save the confirmed key's date: {error}");
        }
    }

    fn not_confirmed(&self, error: String) {
        let mut phone = self.phone;
        phone.write().not_confirmed(self.machine, error);
    }

    fn wants_load(&self) -> bool {
        self.phone.peek().screens.last() == Some(&Screen::Machines)
    }

    fn load(&self, load: Result<ResponseBody, RequestError>) {
        let mut phone = self.phone;
        let view = LoadView::from_result(load);
        phone.write().loads.insert(self.machine, view);
    }

    fn next_finish(&self) -> Option<Instant> {
        state::next_finish_due(&self.state.peek(), self.machine)
    }

    fn finish(&self) {
        let mut state = self.state;
        server_feed::release_finishes(&mut state.write(), self.machine, Instant::now());
    }
}

/// The current time, which ticks every second for the times on screen.
#[derive(Clone, Copy)]
pub struct Clock(pub Signal<SystemTime>);

pub fn use_clock() -> Clock {
    const TICK: Duration = Duration::from_secs(1);

    let mut now = use_signal(SystemTime::now);
    use_future(move || async move {
        loop {
            tokio::time::sleep(TICK).await;
            now.set(SystemTime::now());
        }
    });
    use_context_provider(|| Clock(now))
}
