//! The connection to one server, for as long as the app has it: a session, which reconnects by
//! itself, until an error needs the user. The server then waits for them.

use std::path::PathBuf;
use std::time::Instant;

use cockpit_app::state;
use cockpit_app::state::machine_load::LOAD_POLL;
use cockpit_client::ssh_key::PublicKey;
use cockpit_client::{
    Backoff, HostKey, InProcessSshError, RequestError, Session, SessionUpdate, Transport,
};
use cockpit_protocol::{Request, ResponseBody};
use tokio::sync::mpsc;

use crate::needs_user::{self, NeedsUser, Stop};

/// What the user asks of a server's connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Tries now, when the server does not answer.
    Retry,
    /// Records this key of the host, which the user saw, then tries again. After a changed key,
    /// it takes the place of the old one.
    Confirm(PublicKey),
}

/// Who hears of the connection.
pub trait Listener {
    fn update(&self, update: SessionUpdate);
    /// The connection stopped until the user acts.
    fn stopped(&self, needs: NeedsUser);
    /// The connection tries again, after a stop.
    fn resumed(&self);
    /// The key the user confirmed is recorded.
    fn confirmed(&self, key: &PublicKey);
    fn not_confirmed(&self, error: String);
    /// Whether someone looks at the server's load.
    fn wants_load(&self) -> bool;
    fn load(&self, load: Result<ResponseBody, RequestError>);
    /// When `finish` is due next.
    fn next_finish(&self) -> Option<Instant>;
    fn finish(&self);
}

/// Where a server is.
pub struct ServerLink {
    pub transport: Transport,
    /// The file that keeps the confirmed host keys.
    pub known_hosts: PathBuf,
    pub backoff: Backoff,
}

/// Why a session ended.
enum Ended {
    Stopped(Stop),
    /// The app no longer has the server.
    Closed,
}

impl ServerLink {
    /// Stays connected until `commands` ends.
    pub async fn run(
        self,
        mut commands: mpsc::UnboundedReceiver<Command>,
        listener: impl Listener,
    ) {
        loop {
            let stop = match self.serve(&mut commands, &listener).await {
                Ended::Stopped(stop) => stop,
                Ended::Closed => return,
            };
            listener.stopped(stop.needs.clone());
            if self
                .wait_for_user(stop, &mut commands, &listener)
                .await
                .is_none()
            {
                return;
            }
            listener.resumed();
        }
    }

    /// Runs sessions until an error needs the user.
    async fn serve(
        &self,
        commands: &mut mpsc::UnboundedReceiver<Command>,
        listener: &impl Listener,
    ) -> Ended {
        let mut session = Session::start(self.transport.clone(), self.backoff);
        let mut connected = false;
        let mut load_ticks = tokio::time::interval(LOAD_POLL);
        let (loads, mut load_answers) = mpsc::unbounded_channel();
        // One question at a time: a slow daemon does not pile them up.
        let mut load_asked = false;
        loop {
            tokio::select! {
                update = session.next_update() => {
                    let Some(update) = update else {
                        return Ended::Closed;
                    };
                    let stop = match &update {
                        SessionUpdate::Connected(_) => {
                            connected = true;
                            // The load does not wait for the next tick.
                            load_ticks.reset_immediately();
                            None
                        }
                        SessionUpdate::Disconnected { error, .. } => {
                            connected = false;
                            needs_user::needs_user(error)
                        }
                        SessionUpdate::Connecting { .. }
                        | SessionUpdate::Event(_)
                        | SessionUpdate::Terminal(_)
                        | SessionUpdate::MoveProgress(_)
                        | SessionUpdate::TasksChanged(_)
                        | SessionUpdate::SessionSearch(_) => None,
                    };
                    listener.update(update);
                    if let Some(stop) = stop {
                        // Dropping the session ends its retries.
                        return Ended::Stopped(stop);
                    }
                }
                _ = load_ticks.tick() => {
                    if connected && !load_asked && listener.wants_load() {
                        load_asked = true;
                        let requester = session.requester().clone();
                        let loads = loads.clone();
                        tokio::spawn(async move {
                            let answer = requester.request(Request::MachineLoad).await;
                            // The connection's end drops the receiver.
                            let _ = loads.send(answer);
                        });
                    }
                }
                Some(answer) = load_answers.recv() => {
                    load_asked = false;
                    listener.load(answer);
                }
                () = sleep_until(listener.next_finish()) => listener.finish(),
                command = commands.recv() => match command {
                    // The session waits between its own attempts.
                    Some(Command::Retry) if !connected => {
                        session = Session::start(self.transport.clone(), self.backoff);
                    }
                    Some(Command::Retry | Command::Confirm(_)) => {}
                    None => return Ended::Closed,
                },
            }
        }
    }

    /// Returns `None` when the app no longer has the server.
    async fn wait_for_user(
        &self,
        mut stop: Stop,
        commands: &mut mpsc::UnboundedReceiver<Command>,
        listener: &impl Listener,
    ) -> Option<()> {
        loop {
            match commands.recv().await? {
                Command::Retry => return Some(()),
                Command::Confirm(seen) => {
                    // A key other than the one the user saw is not confirmed.
                    let Some(host_key) = stop.host_key.take_if(|key| *key.key() == seen) else {
                        continue;
                    };
                    let replacing = matches!(stop.needs, NeedsUser::HostKeyChanged(_));
                    match self.record(host_key.clone(), replacing).await {
                        Ok(()) => {
                            listener.confirmed(&seen);
                            return Some(());
                        }
                        Err(error) => {
                            stop.host_key = Some(host_key);
                            listener.not_confirmed(error);
                        }
                    }
                }
            }
        }
    }

    /// Records the key, in place of the host's old one when `replacing`.
    async fn record(&self, host_key: Box<HostKey>, replacing: bool) -> Result<(), String> {
        let known_hosts = self.known_hosts.clone();
        let recording = tokio::task::spawn_blocking(move || {
            if replacing {
                host_key.replace(&known_hosts)
            } else {
                host_key.record(&known_hosts)
            }
        });
        match recording.await {
            Ok(recorded) => recorded.map_err(|error: InProcessSshError| state::error_chain(&error)),
            Err(error) => Err(error.to_string()),
        }
    }
}

/// Waits until `due`, or forever without one.
async fn sleep_until(due: Option<Instant>) {
    match due {
        Some(due) => tokio::time::sleep_until(due.into()).await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use std::time::Duration;

    use cockpit_client::InAppLink;
    use cockpit_protocol::{
        Catchup, ClientMessage, DaemonId, Frame, FrameReader, PROTOCOL_VERSION, PlanUsage,
        ReleaseVersion, RequestId, Seq, ServerMessage, Settings, Snapshot,
    };
    use tokio::io::{BufReader, DuplexStream, ReadHalf, WriteHalf};
    use tokio::sync::mpsc::UnboundedReceiver;

    use super::*;

    const FAST: Backoff = Backoff {
        initial: Duration::from_millis(10),
        max: Duration::from_millis(25),
    };

    /// What a listener heard.
    #[derive(Debug, PartialEq)]
    pub(super) enum Heard {
        Connecting(u32),
        Connected,
        Disconnected,
        Stopped(NeedsUser),
        Resumed,
        /// The key the listener was given.
        Confirmed(PublicKey),
        NotConfirmed(String),
        Load,
    }

    #[derive(Clone)]
    pub(super) struct Recorder {
        heard: mpsc::UnboundedSender<Heard>,
        wants_load: Rc<Cell<bool>>,
        finishes: Rc<RefCell<Vec<Instant>>>,
        next_finish: Rc<Cell<Option<Instant>>>,
    }

    impl Recorder {
        pub(super) fn new() -> (Self, UnboundedReceiver<Heard>) {
            let (heard, received) = mpsc::unbounded_channel();
            let recorder = Self {
                heard,
                wants_load: Rc::default(),
                finishes: Rc::default(),
                next_finish: Rc::default(),
            };
            (recorder, received)
        }

        fn note(&self, heard: Heard) {
            let _ = self.heard.send(heard);
        }
    }

    impl Listener for Recorder {
        fn update(&self, update: SessionUpdate) {
            match update {
                SessionUpdate::Connecting { attempt } => self.note(Heard::Connecting(attempt)),
                SessionUpdate::Connected(_) => self.note(Heard::Connected),
                SessionUpdate::Disconnected { .. } => self.note(Heard::Disconnected),
                _ => {}
            }
        }

        fn stopped(&self, needs: NeedsUser) {
            self.note(Heard::Stopped(needs));
        }

        fn resumed(&self) {
            self.note(Heard::Resumed);
        }

        fn confirmed(&self, key: &PublicKey) {
            self.note(Heard::Confirmed(key.clone()));
        }

        fn not_confirmed(&self, error: String) {
            self.note(Heard::NotConfirmed(error));
        }

        fn wants_load(&self) -> bool {
            self.wants_load.get()
        }

        fn load(&self, _load: Result<ResponseBody, RequestError>) {
            self.note(Heard::Load);
        }

        fn next_finish(&self) -> Option<Instant> {
            self.next_finish.get()
        }

        fn finish(&self) {
            self.next_finish.set(None);
            let now = tokio::time::Instant::now().into_std();
            self.finishes.borrow_mut().push(now);
        }
    }

    pub(super) async fn in_time<F: Future>(future: F) -> F::Output {
        tokio::time::timeout(Duration::from_secs(5), future)
            .await
            .expect("done within 5 seconds")
    }

    /// The daemon's end of a connection.
    struct Peer {
        reader: FrameReader<BufReader<ReadHalf<DuplexStream>>>,
        writer: WriteHalf<DuplexStream>,
    }

    impl Peer {
        async fn accept(streams: &mut UnboundedReceiver<DuplexStream>) -> (Self, Option<Seq>) {
            let (read, write) = tokio::io::split(in_time(streams.recv()).await.unwrap());
            let mut peer = Self {
                reader: FrameReader::new(BufReader::new(read)),
                writer: write,
            };
            let hello = in_time(peer.reader.next_message()).await.unwrap();
            let Some(ClientMessage::Hello { last_seq, .. }) = hello else {
                panic!("expected a hello");
            };
            (peer, last_seq)
        }

        async fn welcome(&mut self) {
            self.send(&ServerMessage::Welcome {
                protocol_version: PROTOCOL_VERSION,
                daemon_version: ReleaseVersion::new("0.5.0".to_owned()),
                daemon_commit: None,
                catchup: Catchup::Snapshot(Snapshot {
                    agents: Vec::new(),
                    plan_usage: PlanUsage::default(),
                    settings: Settings::default(),
                    last_seq: Some(Seq::new(7)),
                    accounts: Vec::new(),
                    other_plan_usage: Vec::new(),
                }),
                replayed_through: None,
                agent_tools: false,
                agent_session: None,
                claude_command: None,
                daemon_id: DaemonId::new("a-daemon".to_owned()),
            })
            .await;
        }

        async fn send(&mut self, message: &ServerMessage) {
            use tokio::io::AsyncWriteExt;

            let frame = Frame::encode(message).unwrap();
            self.writer.write_all(frame.as_bytes()).await.unwrap();
        }

        async fn request(&mut self) -> (RequestId, Request) {
            match in_time(self.reader.next_message()).await.unwrap() {
                Some(ClientMessage::Request { id, request }) => (id, *request),
                other => panic!("expected a request, got {other:?}"),
            }
        }
    }

    fn in_app() -> (ServerLink, UnboundedReceiver<DuplexStream>) {
        let (link, streams) = InAppLink::new();
        let link = ServerLink {
            transport: Transport::InApp(link),
            known_hosts: PathBuf::from("/nowhere/known_hosts"),
            backoff: FAST,
        };
        (link, streams)
    }

    /// Runs `test` beside `link`.
    pub(super) async fn beside<F: Future>(
        link: ServerLink,
        commands: UnboundedReceiver<Command>,
        recorder: Recorder,
        test: F,
    ) -> F::Output {
        tokio::select! {
            () = link.run(commands, recorder) => panic!("the link ended"),
            output = test => output,
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_lost_link_comes_back_and_catches_up() {
        let (link, mut streams) = in_app();
        let (_commands, received) = mpsc::unbounded_channel();
        let (recorder, mut heard) = Recorder::new();

        beside(link, received, recorder, async {
            let (mut peer, last_seq) = Peer::accept(&mut streams).await;
            assert_eq!(last_seq, None);
            peer.welcome().await;
            assert_eq!(in_time(heard.recv()).await, Some(Heard::Connecting(1)));
            assert_eq!(in_time(heard.recv()).await, Some(Heard::Connected));

            drop(peer);
            assert_eq!(in_time(heard.recv()).await, Some(Heard::Disconnected));

            let (mut peer, last_seq) = Peer::accept(&mut streams).await;
            assert_eq!(last_seq, Some(Seq::new(7)));
            peer.welcome().await;
            assert_eq!(in_time(heard.recv()).await, Some(Heard::Connecting(1)));
            assert_eq!(in_time(heard.recv()).await, Some(Heard::Connected));
        })
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn an_error_that_needs_no_user_keeps_the_retries() {
        let (link, mut streams) = in_app();
        let (_commands, received) = mpsc::unbounded_channel();
        let (recorder, mut heard) = Recorder::new();

        beside(link, received, recorder, async {
            for attempt in 1..=3 {
                let (peer, _) = Peer::accept(&mut streams).await;
                drop(peer);
                assert_eq!(
                    in_time(heard.recv()).await,
                    Some(Heard::Connecting(attempt))
                );
                assert_eq!(in_time(heard.recv()).await, Some(Heard::Disconnected));
            }
        })
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn retry_tries_now_and_leaves_a_connection_alone() {
        let (mut link, mut streams) = in_app();
        link.backoff = Backoff {
            initial: Duration::from_secs(3600),
            max: Duration::from_secs(3600),
        };
        let (commands, received) = mpsc::unbounded_channel();
        let (recorder, mut heard) = Recorder::new();

        beside(link, received, recorder, async {
            let (peer, _) = Peer::accept(&mut streams).await;
            drop(peer);
            assert_eq!(in_time(heard.recv()).await, Some(Heard::Connecting(1)));
            assert_eq!(in_time(heard.recv()).await, Some(Heard::Disconnected));

            commands.send(Command::Retry).unwrap();
            let (mut peer, _) = Peer::accept(&mut streams).await;
            peer.welcome().await;
            assert_eq!(in_time(heard.recv()).await, Some(Heard::Connecting(1)));
            assert_eq!(in_time(heard.recv()).await, Some(Heard::Connected));

            commands.send(Command::Retry).unwrap();
            // The paused clock runs on only once every task waits.
            tokio::time::sleep(Duration::from_secs(7200)).await;
            assert!(streams.try_recv().is_err(), "the connection stays");
        })
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn the_load_is_asked_only_while_someone_looks() {
        let (link, mut streams) = in_app();
        let (_commands, received) = mpsc::unbounded_channel();
        let (recorder, mut heard) = Recorder::new();
        let wants_load = Rc::clone(&recorder.wants_load);
        wants_load.set(true);

        beside(link, received, recorder, async {
            let (mut peer, _) = Peer::accept(&mut streams).await;
            peer.welcome().await;
            let (_, request) = peer.request().await;
            assert_eq!(request, Request::MachineLoad);
            drop(peer);

            let mut notes = Vec::new();
            while !notes.contains(&Heard::Load) {
                notes.push(in_time(heard.recv()).await.unwrap());
            }
            wants_load.set(false);
            let (mut peer, _) = Peer::accept(&mut streams).await;
            peer.welcome().await;
            tokio::time::sleep(LOAD_POLL * 3).await;
            let asked =
                tokio::time::timeout(Duration::ZERO, peer.reader.next_message::<ClientMessage>())
                    .await;
            assert!(asked.is_err(), "nobody looks");
        })
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_held_finish_is_released_when_due() {
        let (link, mut streams) = in_app();
        let (_commands, received) = mpsc::unbounded_channel();
        let (recorder, _heard) = Recorder::new();
        let due = tokio::time::Instant::now().into_std() + Duration::from_millis(30);
        recorder.next_finish.set(Some(due));
        let finishes = Rc::clone(&recorder.finishes);

        beside(link, received, recorder, async {
            let (mut peer, _) = Peer::accept(&mut streams).await;
            peer.welcome().await;
            in_time(async {
                while finishes.borrow().is_empty() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await;
            assert!(finishes.borrow().iter().all(|finish| *finish >= due));
        })
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn the_link_ends_with_its_commands() {
        let (link, mut streams) = in_app();
        let (commands, received) = mpsc::unbounded_channel();
        let (recorder, _heard) = Recorder::new();

        let stopped = async {
            let (mut peer, _) = Peer::accept(&mut streams).await;
            peer.welcome().await;
            drop(commands);
            peer
        };
        let (_peer, ()) =
            in_time(async { tokio::join!(stopped, link.run(received, recorder)) }).await;
    }

    /// A key no one has the private half of.
    fn made_up_key(number: u8) -> PublicKey {
        use cockpit_client::ssh_key::public::{Ed25519PublicKey, KeyData};

        PublicKey::from(KeyData::Ed25519(Ed25519PublicKey([number; 32])))
    }

    /// The known hosts file's text once it holds lark's `key` alone.
    fn holding(key: &PublicKey) -> String {
        format!("[lark]:22 {}\n", key.to_openssh().unwrap())
    }

    /// A link that keeps its host keys in `known_hosts`, and its stop at `needs`, after lark
    /// presented `presented`.
    fn stopped_at(
        known_hosts: PathBuf,
        needs: NeedsUser,
        presented: &PublicKey,
    ) -> (ServerLink, Stop) {
        let (mut link, _streams) = in_app();
        link.known_hosts = known_hosts;
        let host_key = HostKey::presented("lark", 22, presented.clone());
        let stop = Stop {
            needs,
            host_key: Some(Box::new(host_key)),
        };
        (link, stop)
    }

    #[tokio::test]
    async fn only_the_key_the_user_saw_is_recorded() {
        let temp = tempfile::tempdir().unwrap();
        let known_hosts = temp.path().join("known_hosts");
        let (seen, other) = (made_up_key(1), made_up_key(2));
        let needs = NeedsUser::UnknownHostKey(seen.clone());
        let (link, stop) = stopped_at(known_hosts.clone(), needs, &seen);
        let (commands, mut received) = mpsc::unbounded_channel();
        let (recorder, mut heard) = Recorder::new();
        commands.send(Command::Confirm(other)).unwrap();
        commands.send(Command::Confirm(seen.clone())).unwrap();

        let waited = in_time(link.wait_for_user(stop, &mut received, &recorder)).await;

        assert_eq!(waited, Some(()));
        assert_eq!(heard.try_recv().unwrap(), Heard::Confirmed(seen.clone()));
        assert!(heard.try_recv().is_err(), "the other key confirms nothing");
        assert_eq!(
            std::fs::read_to_string(&known_hosts).unwrap(),
            holding(&seen)
        );
    }

    #[tokio::test]
    async fn a_changed_key_takes_the_old_ones_place_once_confirmed() {
        let temp = tempfile::tempdir().unwrap();
        let known_hosts = temp.path().join("known_hosts");
        let (old, new) = (made_up_key(1), made_up_key(2));
        std::fs::write(&known_hosts, holding(&old)).unwrap();
        let needs = NeedsUser::HostKeyChanged(new.clone());
        let (link, stop) = stopped_at(known_hosts.clone(), needs, &new);
        let (commands, mut received) = mpsc::unbounded_channel();
        let (recorder, mut heard) = Recorder::new();
        commands.send(Command::Confirm(old.clone())).unwrap();
        commands.send(Command::Confirm(new.clone())).unwrap();

        let waited = in_time(link.wait_for_user(stop, &mut received, &recorder)).await;

        assert_eq!(waited, Some(()));
        assert_eq!(heard.try_recv().unwrap(), Heard::Confirmed(new.clone()));
        assert!(heard.try_recv().is_err(), "the old key confirms nothing");
        assert_eq!(
            std::fs::read_to_string(&known_hosts).unwrap(),
            holding(&new)
        );
    }

    #[tokio::test]
    async fn a_key_that_is_not_recorded_can_be_confirmed_again() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("missing");
        let known_hosts = folder.join("known_hosts");
        let seen = made_up_key(1);
        let needs = NeedsUser::UnknownHostKey(seen.clone());
        let (link, stop) = stopped_at(known_hosts.clone(), needs, &seen);
        let (commands, mut received) = mpsc::unbounded_channel();
        let (recorder, mut heard) = Recorder::new();

        let user = async {
            commands.send(Command::Confirm(seen.clone())).unwrap();
            let refused = in_time(heard.recv()).await;
            assert!(
                matches!(refused, Some(Heard::NotConfirmed(_))),
                "{refused:?}"
            );
            std::fs::create_dir(&folder).unwrap();
            commands.send(Command::Confirm(seen.clone())).unwrap();
            assert_eq!(
                in_time(heard.recv()).await,
                Some(Heard::Confirmed(seen.clone()))
            );
        };
        let waiting = link.wait_for_user(stop, &mut received, &recorder);
        let ((), waited) = in_time(async { tokio::join!(user, waiting) }).await;

        assert_eq!(waited, Some(()));
        assert_eq!(
            std::fs::read_to_string(&known_hosts).unwrap(),
            holding(&seen)
        );
    }
}

#[cfg(test)]
#[cfg(unix)]
mod sshd_tests;
