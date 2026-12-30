//! What the screens hold: the state, and the task that keeps the servers' connections.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use cockpit_app::machine::MachineId;
use cockpit_app::prefs::Prefs;
use cockpit_app::sample::terminals::{Answered, SampleTerminals};
use cockpit_app::sample::{self, SampleAgent, agent_changes};
use cockpit_app::state::machine_load::LoadView;
use cockpit_app::state::product::Product;
use cockpit_app::state::terminals::{self, DockedTerminal};
use cockpit_app::state::{
    self, AppState, ConnectionState, Drafts, MachineState, Outgoing, Purpose, disconnect, machines,
    move_progress,
};
use cockpit_app::terminal_page::OutputPart;
use cockpit_client::ssh_key::{HashAlg, PublicKey};
use cockpit_client::{Backoff, Transport};
use cockpit_link::{Link, Router};
use cockpit_protocol::{AgentId, Image, Request, TerminalChange, TerminalUpdate, Timestamp};
use dioxus::prelude::*;
use tokio::sync::mpsc;

use crate::app_lock::{AppLock, LockSettings};
use crate::dictation::{Dictation, DictationSettings, Phase};
use crate::key::PhoneKey;
use crate::needs_user::NeedsUser;
use crate::new_agent::FormScreen;
use crate::phone_state::{KeyState, MAX_SCREENS, PhoneState, Screen};
use crate::platform::Platform;
use crate::saved_agent::SavedAgent;
use crate::server::{ConfirmedKey, Server};
use crate::server_link::{Command, Listener, ServerLink};
use crate::server_shell::ServerShell;
use crate::startup::{Run, Startup};
use crate::storage::{SavedUnsent, Storage};
use crate::terminal_feed::{Output, TerminalFeed};
use crate::{demo, demo_close, demo_move, demo_new_agent, demo_profiles, saved_form, unsent};

/// What the reason of a sign-in that cannot come back calls the device the app runs on.
const THIS_DEVICE: &str = "this phone";

/// What the screens ask of the connections' task.
enum ToLinks {
    /// Connects to a server just added, or that the user connects again.
    Connect(MachineId),
    /// Ends the connection to a server the user disconnected.
    Disconnect(MachineId),
    Server(MachineId, Command),
    /// Empties the known hosts file, from the screen of this server's stop.
    ForgetAllHostKeys(MachineId),
    /// A request that follows a change of the state, for its server.
    Send(Box<Outgoing>),
    /// The app came back in front.
    InFront,
}

/// What the components hold to read and change the state, and to reach the servers.
#[derive(Clone, Copy)]
pub struct Phone {
    pub state: Signal<AppState>,
    pub phone: Signal<PhoneState>,
    /// A signal of its own: typing changes it alone, so the chat does not draw again.
    pub drafts: Signal<Drafts>,
    /// The terminals' output, which goes to the page apart from the state.
    pub feed: CopyValue<TerminalFeed>,
    /// Saves the field being typed in.
    typed_field: CopyValue<Option<Box<dyn Fn()>>>,
    /// `None` while nothing may be saved.
    storage: CopyValue<Option<Storage>>,
    /// The messages not sent yet, as the file has them.
    kept_unsent: CopyValue<SavedUnsent>,
    /// The preferences, as the file has them, or as the app started without one.
    kept_prefs: CopyValue<Prefs>,
    link: Coroutine<ToLinks>,
    /// A signal of its own: each word heard changes it alone.
    pub dictation: Signal<Dictation>,
    /// The page's script that reaches the speech recognizer, once it runs.
    pub speech: CopyValue<Option<document::Eval>>,
    /// Whether the app is in front of the others.
    pub is_in_front: Signal<bool>,
    pub lock: Signal<AppLock>,
    /// The page's script that reaches Android's side of the lock, once it runs.
    pub lock_script: Signal<Option<document::Eval>>,
}

impl Phone {
    /// The program `agent` runs in, without following the state: an agent keeps its program.
    pub fn product(&self, agent: AgentId) -> Product {
        Product::of_agent(&self.state.peek(), agent)
    }

    /// Changes the state, then sends the requests the change returns and the ones the open views
    /// now need.
    pub fn change(&self, change: impl FnOnce(&mut AppState, &mut PhoneState) -> Vec<Outgoing>) {
        let mut phone = self.phone;
        let changed = |state: &mut AppState| {
            let mut phone = phone.write();
            let before = phone.loads_shown();
            let requests = change(state, &mut phone);
            phone.forget_old_loads(before);
            requests
        };
        cockpit_link::change(self.state, changed, |outgoing| {
            self.link.send(ToLinks::Send(Box::new(outgoing)));
        });
    }

    /// Changes the state and the drafts, then sends requests as `change` does.
    pub fn change_with_drafts(
        &self,
        change: impl FnOnce(&mut AppState, &mut Drafts) -> Vec<Outgoing>,
    ) {
        let mut drafts = self.drafts;
        let changed = |state: &mut AppState| change(state, &mut drafts.write());
        cockpit_link::change(self.state, changed, |outgoing| {
            self.link.send(ToLinks::Send(Box::new(outgoing)));
        });
    }

    /// Sends a terminal's keys or size, or the end of its screen, without a change of the state,
    /// which would draw the app again for each key.
    pub fn send_terminal_keys(&self, outgoing: Outgoing) {
        debug_assert!(matches!(outgoing.purpose, Purpose::TerminalKeys));
        self.link.send(ToLinks::Send(Box::new(outgoing)));
    }

    /// Changes the state as `change` does, for a change that asks for nothing itself.
    pub fn update(&self, update: impl FnOnce(&mut AppState, &mut PhoneState)) {
        self.change(|state, phone| {
            update(state, phone);
            Vec::new()
        });
    }

    /// Changes a form, which is in the state and in the drafts.
    pub fn update_form(&self, update: impl FnOnce(&mut PhoneState, &mut AppState, &mut Drafts)) {
        let mut drafts = self.drafts;
        self.update(|state, phone| update(phone, state, &mut drafts.write()));
    }

    /// Changes the phone's own state alone: the views that read the shared one do not render.
    pub fn change_phone(&self, change: impl FnOnce(&mut PhoneState)) {
        let mut phone = self.phone;
        let mut phone = phone.write();
        let before = phone.loads_shown();
        change(&mut phone);
        phone.forget_old_loads(before);
    }

    pub fn open(&self, screen: Screen) {
        self.change_phone(|phone| phone.open(screen));
    }

    /// Shows `image` over the whole screen.
    pub fn view_image(&self, image: Arc<Image>) {
        self.change_phone(|phone| phone.viewed_image = Some(image));
    }

    /// Closes the image or the menu, else the top screen. Leaving an agent's page selects no agent.
    pub fn back(&self) {
        self.save_field();
        // A form closes when it holds nothing: the words count.
        self.keep_dictation();
        if self.phone.peek().leaves_profiles() {
            self.update(|state, phone| phone.leave_profiles(state));
            return;
        }
        let (leaves, form) = {
            let phone = self.phone.peek();
            (phone.leaves_agent(), phone.leaves_form())
        };
        match (leaves, form) {
            (Some(agent), _) => self.update(|state, phone| phone.leave(state, agent)),
            (None, Some(FormScreen::Form)) => {
                self.update_form(|phone, state, drafts| phone.leave_new_agent(state, drafts));
            }
            (None, Some(FormScreen::Folder)) => {
                self.update_form(PhoneState::leave_new_agent_folder);
            }
            (None, Some(FormScreen::Relocate(agent))) => {
                self.update(|state, phone| phone.leave_relocate(state, agent));
            }
            (None, Some(FormScreen::RelocateFolder(agent))) => {
                self.update_form(|phone, state, drafts| {
                    phone.leave_relocate_folder(state, drafts, agent);
                });
            }
            (None, None) => self.change_phone(PhoneState::back),
        }
    }

    /// Keeps what saves the field being typed in, for a page that is left with the field open.
    pub fn hold_field(&self, save: Box<dyn Fn()>) {
        let mut field = self.typed_field;
        field.set(Some(save));
    }

    /// Saves the field being typed in, if any.
    pub fn save_field(&self) {
        let mut field = self.typed_field;
        let save = field.write().take();
        if let Some(save) = save {
            save();
        }
    }

    /// The field being typed in goes away with its page, unsaved.
    pub fn forget_field(&self) {
        let mut field = self.typed_field;
        field.set(None);
    }

    /// Opens the chat of the agent a banner names, once every screen is left as back leaves it: a
    /// form keeps its message.
    pub fn open_from_banner(&self, agent: AgentId) {
        // A menu and an image each take one more.
        for _ in 0..MAX_SCREENS + 2 {
            let is_home = {
                let phone = self.phone.peek();
                phone.screens.is_empty() && !phone.is_covered()
            };
            if is_home {
                break;
            }
            self.back();
        }
        self.update(|state, phone| phone.open_agent(state, agent));
    }

    /// Adds the server the form names, and connects to it.
    pub fn add_server(&self) {
        let storage = self.storage.read();
        let mut added = None;
        self.update(|state, phone| {
            added = phone.add_server(state, |servers| save(storage.as_ref(), servers));
        });
        if let Some(machine) = added {
            self.link.send(ToLinks::Connect(machine));
        }
    }

    /// Tries a server again now.
    pub fn retry(&self, machine: MachineId) {
        self.update(|state, _| machines::ask_attempt(state, machine));
        self.link.send(ToLinks::Server(machine, Command::Retry));
    }

    /// Stops trying `machine` until the user connects it again, even after a restart of the app.
    pub fn disconnect(&self, machine: MachineId) {
        let mut ends = false;
        self.update(|state, phone| {
            let known = state.machines.get(machine);
            let was_connected = known.is_some_and(MachineState::is_connected);
            ends = disconnect::disconnect(state, machine);
            if ends {
                phone.disconnected(machine, was_connected);
            }
        });
        if ends {
            self.link.send(ToLinks::Disconnect(machine));
        }
    }

    /// Reaches a server the user disconnected.
    pub fn connect(&self, machine: MachineId) {
        let mut starts = false;
        self.update(|state, _| starts = disconnect::connect(state, machine));
        if starts {
            self.link.send(ToLinks::Connect(machine));
        }
    }

    /// The user confirmed `key`, which `machine`'s host presented.
    pub fn confirm(&self, machine: MachineId, key: PublicKey) {
        self.change_phone(|phone| {
            phone.confirming = Some(machine);
            phone.confirm_error = None;
        });
        self.link
            .send(ToLinks::Server(machine, Command::Confirm(key)));
    }

    /// The user forgets every host key, from the screen of `machine`'s stop: the servers that
    /// waited for it then ask about their keys again.
    pub fn forget_all_host_keys(&self, machine: MachineId) {
        self.change_phone(|phone| {
            phone.confirming = Some(machine);
            phone.confirm_error = None;
        });
        self.link.send(ToLinks::ForgetAllHostKeys(machine));
    }

    /// Moves the MCP sign-ins on until none runs. `open_url` opens a sign-in page in the browser.
    pub fn drive_sign_ins(&self, open_url: impl Fn(String) + 'static) {
        let link = self.link;
        let send = move |outgoing| link.send(ToLinks::Send(Box::new(outgoing)));
        cockpit_link::drive_sign_ins(self.state, send, THIS_DEVICE, open_url);
    }

    pub fn in_front(&self) {
        let mut is_in_front = self.is_in_front;
        is_in_front.set(true);
        self.link.send(ToLinks::InFront);
    }

    /// The app went behind, where Android may end it at any time.
    pub fn behind(&self) {
        let mut is_in_front = self.is_in_front;
        is_in_front.set(false);
        self.save_field();
        // Android's question about the microphone may hide the page before anything is heard.
        let listens = {
            let dictation = self.dictation.peek();
            let session = dictation.session.as_ref();
            session.is_some_and(|session| session.phase != Phase::Starting)
        };
        if listens {
            self.keep_dictation();
        }
        self.keep_unsent();
        self.keep_prefs();
    }

    /// Whether the user sees the app's pages: it is in front, and not locked.
    pub fn is_seen(&self) -> bool {
        (self.is_in_front)() && !self.lock.read().is_locked()
    }

    pub fn save_lock(&self, settings: LockSettings) {
        if let Some(storage) = self.storage.peek().as_ref()
            && let Err(error) = storage.save_lock(settings)
        {
            let error = state::error_chain(&error);
            self.update(|state, _| {
                state
                    .ui
                    .report(format!("The app lock's settings were not saved: {error}"));
            });
        }
    }

    pub fn save_dictation(&self, settings: &DictationSettings) {
        if let Some(storage) = self.storage.peek().as_ref()
            && let Err(error) = storage.save_dictation(settings)
        {
            tracing::warn!("{}", state::error_chain(&error));
        }
    }

    fn keep_open_page(&self, agent: Option<AgentId>) {
        let storage = self.storage.peek();
        let Some(storage) = storage.as_ref() else {
            return;
        };
        let agent = agent.and_then(|agent| SavedAgent::of(agent, &self.phone.peek().servers));
        if let Err(error) = storage.save_open_page(agent) {
            tracing::warn!("{}", state::error_chain(&error));
        }
    }

    /// Saves the messages not sent yet, when they changed since the last time.
    fn keep_unsent(&self) {
        let storage = self.storage.peek();
        let Some(storage) = storage.as_ref() else {
            return;
        };
        let unsent = {
            let (drafts, phone) = (self.drafts.peek(), self.phone.peek());
            SavedUnsent {
                messages: unsent::collect(&drafts, &phone.servers),
                new_agent: saved_form::collect(&self.state.peek(), &drafts, &phone.servers),
            }
        };
        let mut kept = self.kept_unsent;
        if *kept.peek() == unsent {
            return;
        }
        match storage.save_unsent(&unsent) {
            Ok(()) => kept.set(unsent),
            Err(error) => tracing::warn!("{}", state::error_chain(&error)),
        }
    }

    /// Saves the preferences, when they changed since the last time.
    fn keep_prefs(&self) {
        let storage = self.storage.peek();
        let Some(storage) = storage.as_ref() else {
            return;
        };
        let prefs = self.state.peek().prefs.clone();
        let mut kept = self.kept_prefs;
        if *kept.peek() == prefs {
            return;
        }
        match storage.save_prefs(&prefs) {
            Ok(()) => kept.set(prefs),
            Err(error) => tracing::warn!("{}", state::error_chain(&error)),
        }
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
        dictation,
        lock,
        run,
        images,
    } = startup;
    let stored = match &run {
        Run::Live(storage) => Some(storage.clone()),
        Run::Demo(_) | Run::Still => None,
    };
    let kept = use_hook(|| {
        let kept = stored.as_ref().map(Storage::unsent).transpose();
        let kept = kept.unwrap_or_else(|error| {
            tracing::warn!("{}", state::error_chain(&error));
            None
        });
        kept.unwrap_or_default()
    });
    let kept_unsent = use_hook(|| CopyValue::new(kept.clone()));
    let kept_prefs = use_hook(|| CopyValue::new(initial.prefs.clone()));
    let (state, drafts) = use_hook(|| {
        let mut state = initial;
        let mut drafts = unsent::restore(kept.messages, &initial_phone.servers);
        if let Some(form) = kept.new_agent {
            saved_form::restore(form, &mut state, &mut drafts, &initial_phone.servers);
        }
        (Signal::new(state), Signal::new(drafts))
    });
    let phone = use_signal(move || initial_phone);
    let stored = use_hook(move || CopyValue::new(stored));
    use_context_provider(|| platform.clone());
    use_context_provider(|| images);
    let feed = use_hook(TerminalFeed::default);
    let provided_feed = use_hook(|| CopyValue::new(feed.clone()));
    let typed_field = use_hook(|| CopyValue::new(None));
    let link = use_coroutine(move |requests: UnboundedReceiver<ToLinks>| {
        let run = run.clone();
        let platform = platform.clone();
        let feed = feed.clone();
        async move {
            match run {
                Run::Live(storage) => {
                    let links = Links::new(state, phone, drafts, feed, storage, platform);
                    links.run(requests).await;
                }
                Run::Demo(samples) => {
                    let demo = Demo::new(samples, feed);
                    let answering = answer_still(state, phone, drafts, Some(demo), requests);
                    tokio::join!(answering, measure_still(phone));
                }
                Run::Still => answer_still(state, phone, drafts, None, requests).await,
            }
        }
    });
    let dictation = use_signal(move || dictation);
    let speech = use_hook(|| CopyValue::new(None));
    let is_in_front = use_signal(|| true);
    let lock = use_signal(move || lock);
    let lock_script = use_signal(|| None);
    let provided = use_context_provider(|| Phone {
        state,
        phone,
        drafts,
        feed: provided_feed,
        typed_field,
        storage: stored,
        kept_unsent,
        kept_prefs,
        link,
        dictation,
        speech,
        is_in_front,
        lock,
        lock_script,
    });
    use_unsent_kept(provided);
    use_prefs_kept(provided);
    use_page_kept(provided);
    use_started_shown(provided);
    use_moved_shown(provided);
    use_profiles_shown(provided);
    use_git_shown(provided);
    // The state the app starts with may already need requests, such as an agent the demo opens.
    use_hook(|| provided.update(|_, _| {}));
    provided
}

/// Saves whose page is open, for an app that starts again because its web view ended, and opens that
/// page again in one that did.
fn use_page_kept(phone: Phone) {
    let open = use_memo(move || phone.phone.read().open_page());
    use_effect(move || phone.keep_open_page(open()));
    let can_reopen = use_memo(move || phone.phone.read().can_reopen(&phone.state.read()));
    use_effect(move || {
        if can_reopen() {
            phone.update(|state, phone| phone.reopen(state));
        }
    });
}

/// Opens the page of the agent that the new agent form started.
fn use_started_shown(phone: Phone) {
    let started = use_memo(move || phone.phone.read().has_started(&phone.state.read()));
    use_effect(move || {
        if started() {
            phone.update(|state, phone| phone.follow_started(state));
        }
    });
}

/// Shows where a conversation is once its fork or its move ended.
fn use_moved_shown(phone: Phone) {
    let moved = use_memo(move || phone.phone.read().has_moved(&phone.state.read()));
    use_effect(move || {
        if moved() {
            phone.update(|state, phone| phone.follow_moved(state));
        }
    });
}

/// Shows the page of the profiles that the shared state holds, as once a daemon added one.
fn use_profiles_shown(phone: Phone) {
    let moved = use_memo(move || phone.phone.read().profiles_moved(&phone.state.read()));
    use_effect(move || {
        if moved() {
            phone.update(|state, phone| phone.follow_profiles(state));
        }
    });
}

/// Has the daemons asked about git only while something shows it.
fn use_git_shown(phone: Phone) {
    let shown = use_memo(move || phone.phone.read().shown_git());
    use_effect(move || {
        let shown = shown();
        if phone.state.peek().ui.shown.git != shown {
            phone.update(|state, _| state.ui.shown.git = shown);
        }
    });
}

/// How long the typing, or the changes of the preferences, pause before the app saves.
const KEPT_AFTER: Duration = Duration::from_secs(1);

/// Keeps the messages not sent yet, for an app that ends without a word.
fn use_unsent_kept(phone: Phone) {
    let form = use_memo(move || saved_form::choices(&phone.state.read()));
    use_kept(
        move || {
            phone.drafts.read();
            form.read();
        },
        move || phone.keep_unsent(),
    );
}

/// Keeps the preferences, for an app that ends without a word.
fn use_prefs_kept(phone: Phone) {
    let prefs = use_memo(move || phone.state.read().prefs.clone());
    use_kept(
        move || {
            prefs.read();
        },
        move || phone.keep_prefs(),
    );
}

/// Runs `keep` once what `follow` reads stays the same for `KEPT_AFTER`.
fn use_kept(follow: impl Fn() + 'static, keep: impl Fn() + Copy + 'static) {
    let mut change = use_hook(|| CopyValue::new(0_u32));
    use_effect(move || {
        follow();
        let this = change.peek().wrapping_add(1);
        change.set(this);
        spawn(async move {
            tokio::time::sleep(KEPT_AFTER).await;
            if *change.peek() == this {
                keep();
            }
        });
    });
}

/// What the demo's daemons hold.
struct Demo {
    samples: BTreeMap<AgentId, SampleAgent>,
    terminals: SampleTerminals,
    feed: TerminalFeed,
}

impl Demo {
    fn new(samples: BTreeMap<AgentId, SampleAgent>, feed: TerminalFeed) -> Self {
        Self {
            samples,
            terminals: SampleTerminals::of(demo::first_agent()),
            feed,
        }
    }

    /// What `request` gets, and what the daemon says to every client after it.
    fn answer(
        &mut self,
        state: &mut AppState,
        machine: MachineId,
        request: &Request,
    ) -> Option<Answered> {
        self.terminals.answer(request).or_else(|| {
            let answer = sample::answer(&self.samples, request)
                .or_else(|| demo_close::answer(&mut self.samples, state, machine, request))
                .or_else(|| demo_new_agent::answer(&mut self.samples, state, machine, request))
                .or_else(|| demo_move::answer(&mut self.samples, state, machine, request))
                .or_else(|| demo_profiles::answer(state, machine, request))
                .or_else(|| {
                    let answer = sample::model_servers::answer(state, machine, request)?;
                    sample::model_servers::apply(state, machine, request);
                    Some(answer)
                })
                .or_else(|| agent_changes::act(state, request))?;
            Some(Answered {
                answer,
                updates: Vec::new(),
            })
        })
    }

    /// Takes the terminals' updates to the page or to the state, as a server's connection does.
    fn say(&self, state: &mut AppState, updates: Vec<TerminalUpdate>) {
        for update in updates {
            match (update.agent, update.change) {
                (Some(agent), TerminalChange::Output { offset, data }) => {
                    let terminal = update.terminal;
                    let part = OutputPart::Data(data);
                    let output = Output { offset, part };
                    self.feed.send(DockedTerminal { agent, terminal }, output);
                }
                (Some(agent), TerminalChange::Resized { offset, size }) => {
                    let terminal = update.terminal;
                    let part = OutputPart::Size(size);
                    let output = Output { offset, part };
                    self.feed.send(DockedTerminal { agent, terminal }, output);
                }
                (agent, change) => terminals::apply_update(
                    state,
                    TerminalUpdate {
                        agent,
                        change,
                        ..update
                    },
                ),
            }
        }
    }
}

/// Answers the requests of an app that reaches no server: from `demo` where it holds an answer,
/// else with a failure. The requests that follow an answer are answered the same way. Those that
/// follow a failure are not sent: the state would ask again at once.
async fn answer_still(
    mut state: Signal<AppState>,
    phone: Signal<PhoneState>,
    mut drafts: Signal<Drafts>,
    mut demo: Option<Demo>,
    mut requests: UnboundedReceiver<ToLinks>,
) {
    use futures_util::StreamExt;

    while let Some(request) = requests.next().await {
        let outgoing = match request {
            ToLinks::Send(outgoing) => outgoing,
            ToLinks::Connect(machine) | ToLinks::Server(machine, Command::Retry)
                if demo.is_some() =>
            {
                spawn(demo::play_attempt(state, phone, machine));
                continue;
            }
            ToLinks::Connect(_)
            | ToLinks::Disconnect(_)
            | ToLinks::Server(_, _)
            | ToLinks::ForgetAllHostKeys(_)
            | ToLinks::InFront => continue,
        };
        let mut queue = VecDeque::from([*outgoing]);
        while let Some(mut outgoing) = queue.pop_front() {
            let machine = outgoing.machine();
            if demo.is_some() {
                let time = match outgoing.request {
                    Request::AgentMcpReconnect(_) => agent_changes::RECONNECT_TIME,
                    _ => demo_move::answer_time(&outgoing.request).unwrap_or_else(|| {
                        let profiles = demo_profiles::answer_time(&outgoing.request);
                        profiles.max(demo_new_agent::answer_time(&outgoing.request))
                    }),
                };
                tokio::time::sleep(time).await;
                let reports = demo_move::reports(&state.peek(), &outgoing.request);
                for report in reports {
                    move_progress::arrived(&mut state.write(), report.progress);
                    tokio::time::sleep(report.lasts).await;
                }
            }
            let answered = demo
                .as_mut()
                .and_then(|demo| demo.answer(&mut state.write(), machine, &outgoing.request));
            let Some(Answered { answer, updates }) = answered else {
                cockpit_link::refuse(state, drafts, machine, outgoing);
                continue;
            };
            let mut state = state.write();
            if let Some(demo) = &demo {
                demo.say(&mut state, updates);
            }
            let method = outgoing.request.method();
            state::apply_response(
                &mut state,
                &mut drafts.write(),
                method,
                outgoing.purpose,
                answer,
                machine,
            );
            queue.extend(state::follow_up(&mut state, Vec::new()));
        }
    }
}

/// Gives the loads the screens show of the demo's machines, which nobody measures.
async fn measure_still(mut phone: Signal<PhoneState>) {
    let samples = phone.peek().loads.clone();
    let mut ticks = tokio::time::interval(Duration::from_millis(500));
    loop {
        ticks.tick().await;
        let missing: Vec<(MachineId, LoadView)> = {
            let phone = phone.peek();
            let shown = phone.loads_shown();
            let missing = samples.iter().filter(|(machine, _)| {
                shown.includes(**machine) && !phone.loads.contains_key(machine)
            });
            missing
                .map(|(machine, load)| (*machine, load.clone()))
                .collect()
        };
        if !missing.is_empty() {
            phone.write().loads.extend(missing);
        }
    }
}

/// The connections, one task per server.
struct Links {
    state: Signal<AppState>,
    phone: Signal<PhoneState>,
    drafts: Signal<Drafts>,
    feed: TerminalFeed,
    /// Takes the requests a server's task finds for another server.
    router: Router,
    routed: mpsc::UnboundedReceiver<Outgoing>,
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
        drafts: Signal<Drafts>,
        feed: TerminalFeed,
        storage: Storage,
        platform: Platform,
    ) -> Self {
        let (router, routed) = mpsc::unbounded_channel();
        Self {
            state,
            phone,
            drafts,
            feed,
            router,
            routed,
            storage,
            platform,
            key: None,
            servers: BTreeMap::new(),
        }
    }

    async fn run(mut self, mut requests: UnboundedReceiver<ToLinks>) {
        use futures_util::StreamExt;

        self.open_key().await;
        loop {
            let request = tokio::select! {
                request = requests.next() => match request {
                    Some(request) => request,
                    None => return,
                },
                Some(outgoing) = self.routed.recv() => {
                    self.route(outgoing);
                    continue;
                }
            };
            match request {
                ToLinks::Connect(machine) => match self.key.clone() {
                    // A server added while the key opened is connected already.
                    Some(_) if self.servers.contains_key(&machine) => {}
                    Some(key) => self.connect(machine, &key),
                    None => self.stop_without_key(),
                },
                ToLinks::Disconnect(machine) => self.disconnect(machine),
                ToLinks::ForgetAllHostKeys(machine) => self.forget_all_host_keys(machine).await,
                ToLinks::Server(_, _) if self.key.is_none() => self.open_key().await,
                ToLinks::Server(machine, command) => self.send(machine, command),
                ToLinks::InFront => self.retry_lost(),
                ToLinks::Send(outgoing) => self.route(*outgoing),
            }
        }
    }

    /// The servers the user did not disconnect.
    fn wanted(&self) -> Vec<MachineId> {
        let state = self.state.peek();
        let phone = self.phone.peek();
        let servers = phone.servers.keys().copied();
        servers.filter(|&machine| !state.is_off(machine)).collect()
    }

    fn connect_wanted(&mut self, key: &PhoneKey) {
        for machine in self.wanted() {
            self.phone.write().resumed(machine);
            self.connect(machine, key);
        }
    }

    /// The server's task ends with its commands.
    fn disconnect(&mut self, machine: MachineId) {
        self.servers.remove(&machine);
    }

    /// Opens the phone's key, then connects to every wanted server with it.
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
                self.connect_wanted(&key);
            }
            Err(error) => {
                tracing::error!("cannot open the key: {error}");
                self.phone.write().key = KeyState::Failed(error);
                self.stop_without_key();
            }
        }
    }

    /// Every wanted server waits for the key.
    fn stop_without_key(&mut self) {
        let KeyState::Failed(error) = self.phone.peek().key.clone() else {
            return;
        };
        for machine in self.wanted() {
            if let Some(known) = self.state.write().machines.get_mut(machine) {
                known.lost(error.clone(), Some(Instant::now()));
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
            storage: self.storage.clone(),
        };
        let shared = Link {
            machine,
            state: self.state,
            drafts: self.drafts,
            router: self.router.clone(),
        };
        let shell = ServerShell::new(machine, self.state, self.phone, self.feed.clone());
        spawn(link.run(shared, received, listener, shell));
    }

    /// Sends a request a task found for another server to that server's task, or answers it with a
    /// failure when the phone has no task for it.
    fn route(&self, mut outgoing: Outgoing) {
        let machine = outgoing.machine();
        match self.servers.get(&machine) {
            // The task ends with the app.
            Some(commands) => drop(commands.send(Command::Send(Box::new(outgoing)))),
            None => cockpit_link::refuse(self.state, self.drafts, machine, outgoing),
        }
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
    storage: Storage,
}

impl Listener for ServerListener {
    fn stopped(&self, needs: NeedsUser) {
        // The user disconnected the server while its last attempt ended.
        if self.state.peek().is_off(self.machine) {
            return;
        }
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

/// Runs a component of the app without a page to draw it on.
#[cfg(test)]
pub mod testing {
    use dioxus::dioxus_core::NoOpMutations;

    use super::*;
    use crate::page_images::PageImages;

    #[derive(Clone)]
    struct Page(fn() -> Element);

    #[expect(non_snake_case, reason = "a component")]
    fn Root(startup: Startup) -> Element {
        use_phone(startup);
        use_clock();
        let Page(Drawn) = use_context();
        rsx! {
            Drawn {}
        }
    }

    /// An app on `state` and `phone` that shows `page` alone, and whose requests all fail.
    pub fn dom(state: AppState, phone: PhoneState, page: fn() -> Element) -> VirtualDom {
        let startup = Startup {
            platform: Platform::new().unwrap(),
            state,
            phone,
            run: Run::Still,
            dictation: Dictation::default(),
            lock: AppLock::made_up(/* is_locked */ false),
            images: PageImages::default(),
        };
        VirtualDom::new_with_props(Root, startup).with_root_context(Page(page))
    }

    pub fn phone(dom: &VirtualDom) -> Phone {
        dom.in_scope(ScopeId::APP, consume_context::<Phone>)
    }

    pub async fn run_until(dom: &mut VirtualDom, done: impl Fn() -> bool) {
        let running = async {
            while !done() {
                run_for(dom, Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(10), running)
            .await
            .expect("done within 10 seconds");
    }

    /// Runs the app's tasks and renders for `time`.
    pub async fn run_for(dom: &mut VirtualDom, time: Duration) {
        let running = async {
            loop {
                dom.wait_for_work().await;
                dom.render_immediate(&mut NoOpMutations);
            }
        };
        // It only ends at the time given.
        let _: Result<(), _> = tokio::time::timeout(time, running).await;
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use cockpit_app::state::{Loadable, actions};
    use cockpit_protocol::{AgentDetails, PermissionMode, TranscriptItem};
    use dioxus::dioxus_core::NoOpMutations;
    use tokio::io::AsyncReadExt;
    use tokio::net::TcpListener;

    use super::*;
    use crate::app_lock::LockAfter;
    use crate::key::KeyStore;
    use crate::page_images::PageImages;

    #[expect(non_snake_case, reason = "a component")]
    fn Root(startup: Startup) -> Element {
        let phone = use_phone(startup);
        // `wait_for_work` returns only for a render: the root reads the state to get one.
        let _ = phone.state.read();
        rsx! {}
    }

    /// Opens an agent of the demo on a phone that runs as `run` says. Returns the details the
    /// opening asked for, and the state once they no longer load.
    async fn open_an_agent(
        run: impl FnOnce(&AppState) -> Run,
    ) -> (AgentId, Loadable<AgentDetails>, AppState) {
        let (state, phone) = crate::demo::agents();
        let agent = *state.agents.keys().next().unwrap();
        let startup = Startup {
            platform: Platform::new().unwrap(),
            run: run(&state),
            state,
            phone,
            dictation: Dictation::default(),
            lock: AppLock::made_up(/* is_locked */ false),
            images: PageImages::default(),
        };
        let mut dom = VirtualDom::new_with_props(Root, startup);
        dom.rebuild_in_place();
        let phone = dom.in_scope(ScopeId::APP, consume_context::<Phone>);

        dom.in_scope(ScopeId::APP, || {
            phone.update(|state, own| own.open_agent(state, agent));
        });
        let details = || phone.state.peek().agents[&agent].details.clone();
        let asked = details();
        let answered = async {
            while details() == Loadable::Loading {
                dom.wait_for_work().await;
                dom.render_immediate(&mut NoOpMutations);
            }
        };
        tokio::time::timeout(Duration::from_secs(5), answered)
            .await
            .expect("answered within 5 seconds");
        let state = phone.state.peek().clone();
        (agent, asked, state)
    }

    /// An app on the files of `folder`, whose one server refuses every connection.
    fn live(folder: &std::path::Path) -> (VirtualDom, Phone) {
        live_on_port(folder, 1)
    }

    /// The app with one server, at `port` of this computer.
    fn live_on_port(folder: &std::path::Path, port: u16) -> (VirtualDom, Phone) {
        let storage = Storage::open(folder.to_owned()).unwrap();
        let mut state = AppState::new();
        let refusing = Server {
            name: "atlas".to_owned(),
            host: "127.0.0.1".to_owned(),
            port,
            user: "ops".to_owned(),
            remote_command: "/opt/yetack/bin/yetack".to_owned(),
            confirmed: None,
        };
        let phone = PhoneState::with_servers(&mut state, vec![refusing]);
        let startup = Startup {
            platform: Platform::new().unwrap(),
            state,
            phone,
            run: Run::Live(storage),
            dictation: Dictation::default(),
            lock: AppLock::made_up(/* is_locked */ false),
            images: PageImages::default(),
        };
        let mut dom = VirtualDom::new_with_props(Root, startup);
        dom.rebuild_in_place();
        let phone = dom.in_scope(ScopeId::APP, consume_context::<Phone>);
        (dom, phone)
    }

    #[tokio::test]
    async fn a_choice_for_the_lock_that_is_not_saved_shows_an_error() {
        let temp = tempfile::tempdir().unwrap();
        let (dom, phone) = live(temp.path());
        let errors = || phone.state.peek().ui.errors.len();
        let choose = |after| {
            dom.in_scope(ScopeId::APP, || {
                phone.step_lock(|lock| lock.lock_after(after));
            });
        };

        choose(LockAfter::Hour);
        let saved = errors();
        std::fs::remove_file(temp.path().join("lock.json")).unwrap();
        std::fs::create_dir(temp.path().join("lock.json")).unwrap();
        choose(LockAfter::Leaving);

        assert_eq!((saved, errors()), (0, 1));
    }

    #[tokio::test]
    async fn a_message_not_sent_is_there_when_the_app_starts_again() {
        let temp = tempfile::tempdir().unwrap();
        let agent = MachineId::new(1).app_agent(AgentId::new(7));
        let text = |phone: &Phone| {
            let drafts = phone.drafts.peek();
            drafts.draft(agent).map(|draft| draft.text.clone())
        };
        let type_text = |dom: &VirtualDom, phone: Phone, text: &str| {
            dom.in_scope(ScopeId::APP, || {
                let mut drafts = phone.drafts;
                drafts.write().draft_mut(agent).text = text.to_owned();
            });
        };
        let file = temp.path().join("unsent.json");
        let holds = |text: &str| {
            let kept = std::fs::read_to_string(&file).unwrap_or_default();
            kept.contains(text)
        };

        let (mut dom, phone) = live(temp.path());
        assert_eq!(text(&phone), None);
        type_text(&dom, phone, "Fix the tide offset.");
        run_until(&mut dom, || holds("Fix the tide offset.")).await;
        type_text(&dom, phone, "Fix the tide offset for Brest.");
        dom.in_scope(ScopeId::APP, || phone.behind());
        assert!(holds("for Brest"), "saved at once as the app goes behind");
        drop(dom);

        let (dom, phone) = live(temp.path());
        assert_eq!(
            text(&phone).as_deref(),
            Some("Fix the tide offset for Brest.")
        );
        type_text(&dom, phone, "");
        dom.in_scope(ScopeId::APP, || phone.behind());
        assert!(!holds("tide"), "a message sent or emptied is not kept");
    }

    #[tokio::test]
    async fn a_new_agents_message_is_there_when_the_app_starts_again_until_it_is_cancelled() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("unsent.json");
        let holds = |text: &str| {
            let kept = std::fs::read_to_string(&file).unwrap_or_default();
            kept.contains(text)
        };
        let open = |dom: &VirtualDom, phone: Phone| {
            dom.in_scope(ScopeId::APP, || {
                phone.update_form(|own, state, drafts| own.open_new_agent(state, drafts));
            });
        };

        let (mut dom, phone) = live(temp.path());
        open(&dom, phone);
        dom.in_scope(ScopeId::APP, || {
            let mut drafts = phone.drafts;
            drafts.write().new_agent.prompt.text = "Fix the tides".to_owned();
        });
        run_until(&mut dom, || holds("Fix the tides")).await;
        dom.in_scope(ScopeId::APP, || {
            phone.update(|state, _| {
                actions::with_new_agent_form(state, |form| form.mode = Some(PermissionMode::Plan));
            });
        });
        run_until(&mut dom, || holds("plan")).await;
        drop(dom);

        let (mut dom, phone) = live(temp.path());
        open(&dom, phone);
        let message = phone.drafts.peek().new_agent.prompt.text.clone();
        let mode = phone.state.peek().ui.pages.new_agent().unwrap().mode;
        assert_eq!(message, "Fix the tides");
        assert_eq!(mode, Some(PermissionMode::Plan));

        dom.in_scope(ScopeId::APP, || {
            phone.update(|state, own| own.cancel_new_agent(state));
        });
        run_until(&mut dom, || !holds("tides")).await;
    }

    #[tokio::test]
    async fn a_change_of_the_preferences_is_saved_soon_and_as_the_app_goes_behind() {
        let temp = tempfile::tempdir().unwrap();
        let saved = || {
            let storage = Storage::open(temp.path().to_owned()).unwrap();
            storage.prefs().unwrap().map(|prefs| prefs.file_view.wrap)
        };
        let (mut dom, phone) = live(temp.path());
        let toggle = |dom: &VirtualDom| {
            dom.in_scope(ScopeId::APP, || {
                phone.update(|state, _| actions::toggle_wrap(state));
            });
        };

        toggle(&dom);
        run_until(&mut dom, || saved() == Some(false)).await;
        toggle(&dom);
        dom.in_scope(ScopeId::APP, || phone.behind());

        assert_eq!(saved(), Some(true), "saved at once as the app goes behind");
    }

    /// The server says nothing, so an attempt lasts until the app gives it up: `SETUP_TIMEOUT` of
    /// `cockpit_client` is longer than this test waits.
    #[tokio::test]
    async fn disconnect_ends_the_attempt_under_way_and_connect_starts_another() {
        let temp = tempfile::tempdir().unwrap();
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = server.local_addr().unwrap().port();
        let (started, ended) = (Cell::new(0_u32), Cell::new(0_u32));
        let accepting = async {
            loop {
                let (mut attempt, _) = server.accept().await.unwrap();
                started.set(started.get() + 1);
                // The app may close the connection with a reset, which is an error here.
                let _ = attempt.read_to_end(&mut Vec::new()).await;
                ended.set(ended.get() + 1);
            }
        };
        let atlas = MachineId::new(1);
        let (mut dom, phone) = live_on_port(temp.path(), port);

        let test = async {
            testing::run_until(&mut dom, || started.get() == 1).await;
            assert_eq!(ended.get(), 0);

            dom.in_scope(ScopeId::APP, || phone.disconnect(atlas));
            testing::run_until(&mut dom, || ended.get() == 1).await;
            assert_eq!(started.get(), 1);

            dom.in_scope(ScopeId::APP, || phone.connect(atlas));
            testing::run_until(&mut dom, || started.get() == 2).await;
        };
        tokio::select! {
            () = test => {}
            () = accepting => {}
        }
    }

    #[test]
    fn a_disconnected_server_has_no_connection_until_the_user_connects_it() {
        let temp = tempfile::tempdir().unwrap();
        let (dom, phone) = live(temp.path());
        let atlas = MachineId::new(1);
        let storage = Storage::open(temp.path().to_owned()).unwrap();
        let platform = Platform::new().unwrap();
        let key = platform.key_store(storage.folder()).open().unwrap();
        let mut state = phone.state;

        let connected = dom.in_scope(ScopeId::APP, || {
            let feed = TerminalFeed::default();
            let mut links = Links::new(state, phone.phone, phone.drafts, feed, storage, platform);
            let mut after = Vec::new();
            links.connect_wanted(&key);
            after.push(links.servers.contains_key(&atlas));
            assert!(disconnect::disconnect(&mut state.write(), atlas));
            links.disconnect(atlas);
            after.push(links.servers.contains_key(&atlas));
            // As the app starts again.
            links.connect_wanted(&key);
            after.push(links.servers.contains_key(&atlas));
            assert!(disconnect::connect(&mut state.write(), atlas));
            links.connect_wanted(&key);
            after.push(links.servers.contains_key(&atlas));
            after
        });

        assert_eq!(connected, [true, false, false, true]);
    }

    #[tokio::test]
    async fn the_open_page_is_kept_for_the_next_start() {
        let temp = tempfile::tempdir().unwrap();
        let agent = MachineId::new(1).app_agent(AgentId::new(7));
        let file = temp.path().join("open_page.json");
        let holds = |text: &str| {
            let kept = std::fs::read_to_string(&file).unwrap_or_default();
            kept.contains(text)
        };
        let (mut dom, phone) = live(temp.path());

        dom.in_scope(ScopeId::APP, || {
            phone.update(|state, phone| phone.open_agent(state, agent));
        });
        run_until(&mut dom, || holds("\"agent\": 7")).await;

        dom.in_scope(ScopeId::APP, || phone.back());
        run_until(&mut dom, || holds("\"agent\": null")).await;
    }

    #[tokio::test]
    async fn the_page_to_open_again_opens_once_its_agent_is_listed() {
        let (listed, mut phone) = crate::demo::agents();
        let agent = *listed.agents.keys().next().unwrap();
        phone.reopening = Some(agent);
        let mut state = listed.clone();
        state.agents.clear();
        let startup = Startup {
            platform: Platform::new().unwrap(),
            run: Run::Still,
            state,
            phone,
            dictation: Dictation::default(),
            lock: AppLock::made_up(/* is_locked */ false),
            images: PageImages::default(),
        };
        let mut dom = VirtualDom::new_with_props(Root, startup);
        dom.rebuild_in_place();
        let phone = dom.in_scope(ScopeId::APP, consume_context::<Phone>);
        assert!(phone.phone.peek().screens.is_empty(), "the list shows");

        dom.in_scope(ScopeId::APP, || {
            phone.update(|state, _| state.agents = listed.agents.clone());
        });
        run_until(&mut dom, || !phone.phone.peek().screens.is_empty()).await;

        assert_eq!(phone.phone.peek().screens, [Screen::Agent(agent)]);
        assert_eq!(phone.state.peek().ui.selected, Some(agent));
    }

    #[tokio::test]
    async fn a_phone_that_reaches_nothing_refuses_what_a_change_asks() {
        let (agent, asked, state) = open_an_agent(|_| Run::Still).await;

        assert_eq!(
            asked,
            Loadable::Loading,
            "opening the agent asks for its details"
        );
        assert_eq!(
            state.agents[&agent].details,
            Loadable::NotRequested,
            "nothing waits for an answer"
        );
    }

    #[tokio::test]
    async fn the_demo_answers_an_opened_agents_history_and_details_from_its_sample() {
        let mut samples = BTreeMap::new();
        let (agent, _, state) = open_an_agent(|state| {
            samples = crate::demo::samples(state);
            Run::Demo(samples.clone())
        })
        .await;

        let entry = &state.agents[&agent];
        let sample = &samples[&agent];
        assert_eq!(entry.details, Loadable::Loaded(sample.details.clone()));
        let shown: Vec<&TranscriptItem> = entry.transcript.items().collect();
        let sampled: Vec<&TranscriptItem> = sample.items.iter().collect();
        assert!(!shown.is_empty());
        assert_eq!(shown, sampled);
    }

    /// Runs the app's tasks until `done` holds, within 5 seconds.
    async fn run_until(dom: &mut VirtualDom, done: impl Fn() -> bool) {
        let ran = async {
            while !done() {
                dom.wait_for_work().await;
                dom.render_immediate(&mut NoOpMutations);
            }
        };
        tokio::time::timeout(Duration::from_secs(5), ran)
            .await
            .expect("done within 5 seconds");
    }

    #[tokio::test]
    async fn an_agent_open_as_the_app_starts_loads_its_history() {
        use cockpit_app::state::HistoryState;

        let (state, phone) = crate::demo::scene(crate::demo::Scene::Agent);
        let agent = state.ui.selected.unwrap();
        let startup = Startup {
            platform: Platform::new().unwrap(),
            run: Run::Demo(crate::demo::samples(&state)),
            state,
            phone,
            dictation: Dictation::default(),
            lock: AppLock::made_up(/* is_locked */ false),
            images: PageImages::default(),
        };
        let mut dom = VirtualDom::new_with_props(Root, startup);
        dom.rebuild_in_place();
        let phone = dom.in_scope(ScopeId::APP, consume_context::<Phone>);

        let history = || {
            phone.state.peek().agents[&agent]
                .transcript
                .history()
                .clone()
        };
        run_until(&mut dom, || {
            matches!(history(), HistoryState::Loaded { .. })
        })
        .await;

        assert!(
            phone.state.peek().agents[&agent]
                .transcript
                .items()
                .next()
                .is_some()
        );
    }

    #[tokio::test]
    async fn a_change_sends_the_requests_it_returns() {
        use cockpit_app::machine::MachineId;
        use cockpit_app::state::Purpose;
        use cockpit_protocol::{AgentParams, Request};

        let (state, phone) = crate::demo::agents();
        let agent = *state.agents.keys().next().unwrap();
        let startup = Startup {
            platform: Platform::new().unwrap(),
            run: Run::Still,
            state,
            phone,
            dictation: Dictation::default(),
            lock: AppLock::made_up(/* is_locked */ false),
            images: PageImages::default(),
        };
        let mut dom = VirtualDom::new_with_props(Root, startup);
        dom.rebuild_in_place();
        let phone = dom.in_scope(ScopeId::APP, consume_context::<Phone>);

        dom.in_scope(ScopeId::APP, || {
            phone.change(|state, _| {
                if let Some(entry) = state.agents.get_mut(&agent) {
                    entry.details = Loadable::Loading;
                }
                vec![Outgoing {
                    request: Request::AgentDetails(AgentParams { agent }),
                    purpose: Purpose::Details { agent },
                    to: MachineId::of(agent),
                }]
            });
        });

        let details = || phone.state.peek().agents[&agent].details.clone();
        run_until(&mut dom, || details() != Loadable::Loading).await;
        assert_eq!(details(), Loadable::NotRequested, "the refusal came back");
    }

    #[tokio::test]
    async fn a_message_the_server_refuses_comes_back_with_a_note() {
        use cockpit_app::state::actions;
        use cockpit_protocol::PromptDelivery;

        let (state, phone) = crate::demo::agents();
        let agent = *state.agents.keys().next().unwrap();
        let startup = Startup {
            platform: Platform::new().unwrap(),
            run: Run::Still,
            state,
            phone,
            dictation: Dictation::default(),
            lock: AppLock::made_up(/* is_locked */ false),
            images: PageImages::default(),
        };
        let mut dom = VirtualDom::new_with_props(Root, startup);
        dom.rebuild_in_place();
        let phone = dom.in_scope(ScopeId::APP, consume_context::<Phone>);
        let mut drafts = phone.drafts;
        drafts.write().draft_mut(agent).text = "Also the March night.".to_owned();

        dom.in_scope(ScopeId::APP, || {
            phone.change_with_drafts(|state, drafts| {
                actions::send_prompt(state, drafts, agent, None, PromptDelivery::Steer)
            });
        });
        let sent_empty = phone
            .drafts
            .peek()
            .draft(agent)
            .is_none_or(|draft| draft.text.is_empty());
        run_until(&mut dom, || !phone.state.peek().ui.errors.is_empty()).await;

        assert!(sent_empty, "the send takes the text");
        let note = phone.state.peek().ui.errors[0].text.clone();
        assert!(note.starts_with("The message was not sent"), "{note}");
        let back = phone
            .drafts
            .peek()
            .draft(agent)
            .map(|draft| draft.text.clone());
        assert_eq!(back.as_deref(), Some("Also the March night."));
    }

    #[tokio::test]
    async fn an_agent_started_from_the_form_opens_with_its_message() {
        use cockpit_app::state::actions;

        let (state, phone) = crate::demo::agents();
        let known: Vec<AgentId> = state.agents.keys().copied().collect();
        let startup = Startup {
            platform: Platform::new().unwrap(),
            run: Run::Demo(crate::demo::samples(&state)),
            state,
            phone,
            dictation: Dictation::default(),
            lock: AppLock::made_up(/* is_locked */ false),
            images: PageImages::default(),
        };
        let mut dom = VirtualDom::new_with_props(Root, startup);
        dom.rebuild_in_place();
        let phone = dom.in_scope(ScopeId::APP, consume_context::<Phone>);

        dom.in_scope(ScopeId::APP, || {
            phone.update_form(|own, state, drafts| {
                own.open_new_agent(state, drafts);
                drafts.new_agent.prompt.text = "Sort the tide table.".to_owned();
            });
            phone.change_with_drafts(|state, drafts| actions::start_agent(state, drafts));
        });
        let opened = || phone.phone.peek().open_page();
        run_until(&mut dom, || opened().is_some()).await;
        let agent = opened().unwrap();
        let first = || {
            let state = phone.state.peek();
            let first = state.agents[&agent].transcript.items().next().cloned();
            first.map(|item| item.body)
        };
        run_until(&mut dom, || first().is_some()).await;

        assert!(!known.contains(&agent), "a new agent");
        assert_eq!(phone.phone.peek().screens, [Screen::Agent(agent)]);
        assert_eq!(first(), Some(sample::user("Sort the tide table.")));
    }

    #[tokio::test]
    async fn the_slash_menu_loads_the_agents_commands() {
        let (state, phone) = crate::demo::agents();
        let agent = *state.agents.keys().next().unwrap();
        let startup = Startup {
            platform: Platform::new().unwrap(),
            run: Run::Demo(crate::demo::samples(&state)),
            state,
            phone,
            dictation: Dictation::default(),
            lock: AppLock::made_up(/* is_locked */ false),
            images: PageImages::default(),
        };
        let mut dom = VirtualDom::new_with_props(Root, startup);
        dom.rebuild_in_place();
        let phone = dom.in_scope(ScopeId::APP, consume_context::<Phone>);

        dom.in_scope(ScopeId::APP, || {
            phone.change_with_drafts(|state, drafts| actions::start_menu(state, drafts, agent));
        });
        let asked = phone.state.peek().agents[&agent].commands_loading();
        run_until(&mut dom, || {
            !phone.state.peek().agents[&agent].commands.is_empty()
        })
        .await;

        assert!(asked, "the menu asks for the commands");
        assert_eq!(
            phone.state.peek().agents[&agent].commands,
            sample::commands()
        );
    }

    #[tokio::test]
    async fn a_resume_the_server_does_not_get_offers_resume_again() {
        use cockpit_app::state::resume::{self, Resume};
        use cockpit_protocol::AgentStatus;

        let (state, phone) = crate::demo::agents();
        let agent = state
            .agents
            .values()
            .find(|entry| entry.summary.status == AgentStatus::Exited)
            .map(|entry| entry.id())
            .unwrap();
        let startup = Startup {
            platform: Platform::new().unwrap(),
            run: Run::Still,
            state,
            phone,
            dictation: Dictation::default(),
            lock: AppLock::made_up(/* is_locked */ false),
            images: PageImages::default(),
        };
        let mut dom = VirtualDom::new_with_props(Root, startup);
        dom.rebuild_in_place();
        let phone = dom.in_scope(ScopeId::APP, consume_context::<Phone>);

        dom.in_scope(ScopeId::APP, || {
            phone.change(|state, _| resume::send(state, agent));
        });
        let sent = phone.state.peek().agents[&agent].resume.clone();
        run_until(&mut dom, || {
            phone.state.peek().agents[&agent].resume != Resume::Sending
        })
        .await;

        assert_eq!(sent, Resume::Sending);
        assert_eq!(
            phone.state.peek().agents[&agent].resume,
            Resume::NotAsked,
            "the bar offers Resume again"
        );
        let note = phone.state.peek().ui.errors[0].text.clone();
        assert!(note.contains("failed"), "{note}");
    }
}
