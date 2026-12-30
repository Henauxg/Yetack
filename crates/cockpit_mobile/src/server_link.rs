//! The connection to one server, for as long as the app has it: a session, which reconnects by
//! itself, until an error needs the user. The server then waits for them.

use std::path::PathBuf;

use cockpit_app::state::{self, Outgoing};
use cockpit_client::ssh_key::PublicKey;
use cockpit_client::{Backoff, HostKey, InProcessSshError, Transport};
use cockpit_link::{Ended, Link, LinkMessage, Shell, ToLink};
use tokio::sync::mpsc;

use crate::needs_user::{NeedsUser, Stop};

/// What the app asks of a server's connection.
#[derive(Debug)]
pub enum Command {
    /// A request for the server's daemon.
    Send(Box<Outgoing>),
    /// Tries now, when the server does not answer.
    Retry,
    /// Records this key of the host, which the user saw, then tries again. After a changed key,
    /// it takes the place of the old one.
    Confirm(PublicKey),
}

impl LinkMessage for Command {
    fn into_link(self) -> Option<ToLink> {
        match self {
            Self::Send(outgoing) => Some(ToLink::Send(outgoing)),
            Self::Retry => Some(ToLink::Retry),
            // A key waits for a stop, which ends the session.
            Self::Confirm(_) => None,
        }
    }
}

/// Who hears of the stops.
pub trait Listener {
    /// The connection stopped until the user acts.
    fn stopped(&self, needs: NeedsUser);
    /// The connection tries again, after a stop.
    fn resumed(&self);
    /// The key the user confirmed is recorded.
    fn confirmed(&self, key: &PublicKey);
    fn not_confirmed(&self, error: String);
}

/// Where a server is.
pub struct ServerLink {
    pub transport: Transport,
    /// The file that keeps the confirmed host keys.
    pub known_hosts: PathBuf,
    pub backoff: Backoff,
}

impl ServerLink {
    /// Stays connected through `link` until `commands` ends.
    pub async fn run(
        self,
        link: Link,
        mut commands: mpsc::UnboundedReceiver<Command>,
        listener: impl Listener,
        mut shell: impl Shell<End = Stop>,
    ) {
        loop {
            let transport = self.transport.clone();
            let served =
                cockpit_link::serve(&link, transport, self.backoff, &mut commands, &mut shell);
            let stop = match served.await {
                Ended::Stopped(stop) => stop,
                Ended::Closed => return,
            };
            listener.stopped(stop.needs.clone());
            if self
                .wait_for_user(&link, stop, &mut commands, &listener)
                .await
                .is_none()
            {
                return;
            }
            listener.resumed();
        }
    }

    /// Returns `None` when the app no longer has the server.
    async fn wait_for_user(
        &self,
        link: &Link,
        mut stop: Stop,
        commands: &mut mpsc::UnboundedReceiver<Command>,
        listener: &impl Listener,
    ) -> Option<()> {
        loop {
            match commands.recv().await? {
                Command::Retry => return Some(()),
                Command::Send(outgoing) => link.refuse(*outgoing),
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

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;
    use std::time::Duration;

    use cockpit_app::daemon_label::DaemonLabel;
    use cockpit_app::machine::MachineId;
    use cockpit_app::state::machine_load::{LOAD_POLL, LoadView};
    use cockpit_app::state::{AppState, ConnectionState, Drafts, MachineState};
    use cockpit_client::{InAppLink, LiveOutput, SessionError};
    use cockpit_protocol::{
        Catchup, ClientMessage, DaemonId, ErrorBody, ErrorCode, Frame, FrameReader,
        PROTOCOL_VERSION, PlanUsage, ReleaseVersion, Request, RequestId, ResponseResult, Seq,
        ServerMessage, Settings, Snapshot,
    };
    use dioxus::dioxus_core::NoOpMutations;
    use dioxus::prelude::*;
    use tokio::io::{BufReader, DuplexStream, ReadHalf, WriteHalf};
    use tokio::sync::mpsc::UnboundedReceiver;
    use tokio::sync::oneshot;

    use super::*;
    use crate::phone_state::PhoneState;
    use crate::server_shell::ServerShell;
    use crate::terminal_feed::TerminalFeed;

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
    }

    impl Recorder {
        pub(super) fn new() -> (Self, UnboundedReceiver<Heard>) {
            let (heard, received) = mpsc::unbounded_channel();
            let recorder = Self {
                heard,
                wants_load: Rc::default(),
            };
            (recorder, received)
        }

        fn note(&self, heard: Heard) {
            let _ = self.heard.send(heard);
        }
    }

    impl Listener for Recorder {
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
    }

    /// The machine of the tests.
    const MACHINE: MachineId = MachineId::new(1);

    /// The phone's shell, which also notes each change of the machine's connection and each load
    /// shown, in the order of the stops the recorder notes.
    struct Recording {
        shell: ServerShell,
        recorder: Recorder,
        last: Option<ConnectionState>,
    }

    impl Shell for Recording {
        type End = Stop;

        fn live_output(&self) -> LiveOutput {
            self.shell.live_output()
        }

        /// A stop leaves the state without an update: the next session's first attempt is
        /// noted afresh.
        fn ends(&mut self, error: &SessionError, connected_before: bool) -> Option<Stop> {
            let stop = self.shell.ends(error, connected_before);
            if stop.is_some() {
                self.last = None;
            }
            stop
        }

        fn disconnected(&mut self, error: &SessionError) {
            self.shell.disconnected(error);
        }

        fn applying(&mut self, state: &AppState) {
            self.shell.applying(state);
        }

        fn applied(&mut self, state: &mut AppState, new_connection: bool) {
            self.shell.applied(state, new_connection);
            let Some(known) = state.machines.get(MACHINE) else {
                return;
            };
            if self.last.as_ref() == Some(&known.connection) {
                return;
            }
            self.last = Some(known.connection.clone());
            self.recorder.note(match known.connection {
                ConnectionState::Connecting { attempt } => Heard::Connecting(attempt),
                ConnectionState::Connected => Heard::Connected,
                ConnectionState::Disconnected { .. } | ConnectionState::Off => Heard::Disconnected,
            });
        }

        fn wants_load(&self, _state: &AppState) -> bool {
            self.recorder.wants_load.get()
        }

        fn show_load(&mut self, view: LoadView) {
            if view != LoadView::Waiting {
                self.recorder.note(Heard::Load);
            }
            self.shell.show_load(view);
        }
    }

    /// A runtime that owns the state of one machine, lark, the link to it and the phone's state.
    struct Runtime {
        dom: VirtualDom,
        link: Link,
        phone: Signal<PhoneState>,
    }

    fn runtime() -> Runtime {
        fn root() -> Element {
            rsx! {}
        }
        let mut dom = VirtualDom::new(root);
        dom.rebuild_in_place();
        let (router, _routed) = mpsc::unbounded_channel();
        let (link, phone) = dom.in_scope(ScopeId::ROOT, || {
            let mut state = AppState::new();
            let known = MachineState::new(DaemonLabel::ssh("lark".to_owned()));
            state.machines.insert(MACHINE, known);
            let link = Link {
                machine: MACHINE,
                state: Signal::new_in_scope(state, ScopeId::ROOT),
                drafts: Signal::new_in_scope(Drafts::default(), ScopeId::ROOT),
                router,
            };
            (
                link,
                Signal::new_in_scope(PhoneState::default(), ScopeId::ROOT),
            )
        });
        Runtime { dom, link, phone }
    }

    /// Whether a test lets the link end before it does.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum LinkEnd {
        /// The link ending first fails the test.
        Fails,
        /// The link may end first, which `run_until` then says with `None`.
        Allowed,
    }

    /// Runs the link in a runtime until `ended` resolves, with its output, or until the link
    /// ends first, which `end` says what to do with.
    async fn run_until<F: Future>(
        server: ServerLink,
        commands: UnboundedReceiver<Command>,
        recorder: Recorder,
        ended: F,
        end: LinkEnd,
    ) -> Option<F::Output> {
        let Runtime {
            mut dom,
            link,
            phone,
        } = runtime();
        let (link_ended, mut over) = oneshot::channel();
        dom.in_scope(ScopeId::ROOT, || {
            let shell = Recording {
                shell: ServerShell::new(MACHINE, link.state, phone, TerminalFeed::default()),
                recorder: recorder.clone(),
                last: None,
            };
            spawn(async move {
                server.run(link, commands, recorder, shell).await;
                let _ = link_ended.send(());
            });
        });
        tokio::pin!(ended);
        loop {
            tokio::select! {
                output = &mut ended => return Some(output),
                _ = &mut over => {
                    assert_eq!(end, LinkEnd::Allowed, "the link ended");
                    return None;
                }
                () = dom.wait_for_work() => dom.render_immediate(&mut NoOpMutations),
            }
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
            let Some(ClientMessage::Hello {
                last_seq,
                attached_output_only,
                ..
            }) = hello
            else {
                panic!("expected a hello");
            };
            assert!(attached_output_only, "each connection says so again");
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
                    profiles: Vec::new(),
                    other_plan_usage: Vec::new(),
                }),
                replayed_through: None,
                agent_tools: false,
                agent_session: None,
                claude_command: None,
                home: None,
                daemon_id: DaemonId::new("a-daemon".to_owned()),
                harnesses: Vec::new(),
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
        run_until(link, commands, recorder, test, LinkEnd::Fails)
            .await
            .expect("the test ends first")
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
            // Other requests may come before the load's.
            let load = loop {
                let (id, request) = peer.request().await;
                if request == Request::MachineLoad {
                    break id;
                }
            };
            let refused = ErrorBody {
                code: ErrorCode::Unsupported,
                message: "no /proc".to_owned(),
            };
            peer.send(&ServerMessage::Response {
                id: load,
                result: ResponseResult::Error(refused),
            })
            .await;

            let mut notes = Vec::new();
            while !notes.contains(&Heard::Load) {
                notes.push(in_time(heard.recv()).await.unwrap());
            }
            drop(peer);
            wants_load.set(false);
            let (mut peer, _) = Peer::accept(&mut streams).await;
            peer.welcome().await;
            tokio::time::sleep(LOAD_POLL * 3).await;
            let mut asked = Vec::new();
            while let Ok(Ok(Some(ClientMessage::Request { request, .. }))) =
                tokio::time::timeout(Duration::ZERO, peer.reader.next_message::<ClientMessage>())
                    .await
            {
                asked.push(*request);
            }
            assert!(
                !asked.contains(&Request::MachineLoad),
                "nobody looks: {asked:?}"
            );
        })
        .await;
    }

    /// A detach that came after the attach of the terminal's next screen would stop its output.
    #[tokio::test(start_paused = true)]
    async fn the_attaches_and_detaches_of_a_terminal_reach_the_daemon_in_order() {
        use cockpit_app::state::terminals;
        use cockpit_protocol::{AgentId, TerminalId, TerminalParams};

        const TURNS: usize = 20;
        let (link, mut streams) = in_app();
        let (commands, received) = mpsc::unbounded_channel();
        let (recorder, _heard) = Recorder::new();
        let shown = TerminalParams {
            agent: Some(AgentId::new(3)),
            terminal: TerminalId::new(2),
        };
        let agent = MACHINE.app_agent(AgentId::new(3));
        let terminal = MACHINE.app_terminal(TerminalId::new(2));

        beside(link, received, recorder, async {
            let (mut peer, _) = Peer::accept(&mut streams).await;
            peer.welcome().await;
            // The session takes requests once the state took the welcome.
            tokio::time::sleep(Duration::from_secs(1)).await;
            for _ in 0..TURNS {
                for request in [
                    terminals::detach(agent, terminal),
                    terminals::attach(agent, terminal),
                ] {
                    commands.send(Command::Send(Box::new(request))).unwrap();
                }
            }

            let mut came = Vec::new();
            while came.len() < 2 * TURNS {
                let (_, request) = peer.request().await;
                if matches!(
                    request,
                    Request::TerminalAttach(_) | Request::TerminalDetach(_)
                ) {
                    came.push(request);
                }
            }
            let sent = [
                Request::TerminalDetach(shown),
                Request::TerminalAttach(shown),
            ];
            for turn in came.chunks(2) {
                assert_eq!(turn, sent);
            }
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
            // The link ends before this does.
            std::future::pending::<()>().await;
            peer
        };
        let ended = in_time(run_until(
            link,
            received,
            recorder,
            stopped,
            LinkEnd::Allowed,
        ))
        .await;
        assert!(ended.is_none(), "the link ends with its commands");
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
        let Runtime {
            dom: _dom,
            link: shared,
            ..
        } = runtime();
        let (link, stop) = stopped_at(known_hosts.clone(), needs, &seen);
        let (commands, mut received) = mpsc::unbounded_channel();
        let (recorder, mut heard) = Recorder::new();
        commands.send(Command::Confirm(other)).unwrap();
        commands.send(Command::Confirm(seen.clone())).unwrap();

        let waited = in_time(link.wait_for_user(&shared, stop, &mut received, &recorder)).await;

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
        let Runtime {
            dom: _dom,
            link: shared,
            ..
        } = runtime();
        let (link, stop) = stopped_at(known_hosts.clone(), needs, &new);
        let (commands, mut received) = mpsc::unbounded_channel();
        let (recorder, mut heard) = Recorder::new();
        commands.send(Command::Confirm(old.clone())).unwrap();
        commands.send(Command::Confirm(new.clone())).unwrap();

        let waited = in_time(link.wait_for_user(&shared, stop, &mut received, &recorder)).await;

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
        let Runtime {
            dom: _dom,
            link: shared,
            ..
        } = runtime();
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
        let waiting = link.wait_for_user(&shared, stop, &mut received, &recorder);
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
