//! A machine's session: what the daemon sends goes into the state, and the requests the app asks
//! for go to the daemon.

use std::time::Instant;

use cockpit_app::perf;
use cockpit_app::state::machine_load::{LOAD_POLL, LoadView};
use cockpit_app::state::{self, MachineState, actions};
use cockpit_client::{Backoff, Session, SessionUpdate, Transport};
use cockpit_protocol::{AgentId, Catchup, Request};
use dioxus::prelude::*;
use tokio::sync::mpsc;

use crate::link::Link;
use crate::message::{LinkMessage, ToLink};
use crate::shell::{Shell, TerminalOutput};

/// How a session ended.
#[derive(Debug)]
pub enum Ended<E> {
    /// The app no longer has the machine, or is gone.
    Closed,
    /// The shell ended it.
    Stopped(E),
}

/// Runs the machine's session over `transport` until the shell ends it or the requests end. The
/// session tries again by itself, `backoff` apart, while the shell lets it.
pub async fn serve<S: Shell, M: LinkMessage>(
    link: &Link,
    transport: Transport,
    backoff: Backoff,
    requests: &mut mpsc::UnboundedReceiver<M>,
    shell: &mut S,
) -> Ended<S::End> {
    let machine = link.machine;
    let (mut state, mut drafts) = (link.state, link.drafts);
    let start =
        |shell: &S| Session::start_with_output(transport.clone(), backoff, shell.live_output());
    let mut session = start(shell);
    let mut requester = session.requester().clone();
    let mut opened = shell.take_opened();
    let mut load_ticks = tokio::time::interval(LOAD_POLL);
    let (load_sender, mut load_answers) = mpsc::unbounded_channel();
    // One question at a time: a slow daemon does not pile them up.
    let mut load_asked = false;
    let mut connected_once = false;
    loop {
        let finish_due = state::next_finish_due(&state.peek(), machine);
        tokio::select! {
            () = sleep_until(finish_due) => {
                let alerts = state::release_finishes(&mut state.write(), machine, Instant::now());
                shell.notify(alerts, &state.peek());
            }
            _ = load_ticks.tick() => {
                let (shown, answers) = {
                    let state = state.peek();
                    let answers = state.machines.get(machine).is_some_and(MachineState::is_connected);
                    (shell.wants_load(&state), answers)
                };
                if !shown {
                } else if !answers {
                    shell.show_load(LoadView::Waiting);
                } else if !load_asked {
                    load_asked = true;
                    let requester = requester.clone();
                    let answers = load_sender.clone();
                    spawn(async move {
                        let answer = requester.request(Request::MachineLoad).await;
                        // The session ended: nobody shows the load any more.
                        let _ = answers.send(answer);
                    });
                }
            }
            Some(answer) = load_answers.recv() => {
                load_asked = false;
                let answer = answer.map(|mut body| {
                    machine.answer_to_app(&mut body);
                    body
                });
                if shell.wants_load(&state.peek()) {
                    shell.show_load(LoadView::from_result(answer));
                }
            }
            update = session.next_update() => {
                let Some(mut update) = update else {
                    return Ended::Closed;
                };
                machine.update_to_app(&mut update);
                let update = match update {
                    SessionUpdate::Terminal(update) => match TerminalOutput::try_from(update) {
                        Ok(output) => {
                            shell.terminal_output(&state.peek(), output);
                            continue;
                        }
                        Err(update) => SessionUpdate::Terminal(update),
                    },
                    update => update,
                };
                match &update {
                    SessionUpdate::Connected(welcome) => {
                        connected_once = true;
                        perf::connection(match welcome.catchup {
                            Catchup::Snapshot(_) => "connected: snapshot, every transcript reloads",
                            Catchup::Replay => "connected: replay, transcripts kept",
                        });
                    }
                    SessionUpdate::Disconnected { error, .. } => {
                        perf::connection(format_args!("disconnected: {error}"));
                        shell.disconnected(error);
                        if let Some(end) = shell.ends(error, connected_once) {
                            return Ended::Stopped(end);
                        }
                    }
                    SessionUpdate::Connecting { .. }
                    | SessionUpdate::Event(_)
                    | SessionUpdate::Terminal(_)
                    | SessionUpdate::MoveProgress(_)
                    | SessionUpdate::TasksChanged(_)
                    | SessionUpdate::ModelServersChanged(_)
                    | SessionUpdate::HarnessesChanged(_)
                    | SessionUpdate::SessionSearch(_) => {}
                }
                let applying = Instant::now();
                let (alerts, follow_up) = {
                    let mut state = state.write();
                    let mut drafts = drafts.write();
                    let connected = matches!(update, SessionUpdate::Connected(_));
                    shell.applying(&state);
                    let alerts =
                        state::apply_update(&mut state, &mut drafts, update, Instant::now(), machine);
                    shell.applied(&mut state, connected);
                    (alerts, state::follow_up(&mut state, Vec::new()))
                };
                perf::event(applying.elapsed());
                link.send_all(&requester, follow_up);
                shell.notify(alerts, &state.peek());
            }
            message = requests.recv() => match message.map(LinkMessage::into_link) {
                Some(Some(ToLink::Send(outgoing))) => link.send(requester.clone(), *outgoing),
                // The session waits between its own attempts: "Retry now" starts a new one.
                Some(Some(ToLink::Retry)) => {
                    let answers = state
                        .peek()
                        .machines
                        .get(machine)
                        .is_some_and(MachineState::is_connected);
                    if !answers {
                        session = start(shell);
                        requester = session.requester().clone();
                    }
                }
                Some(Some(ToLink::Notifications)) => shell.notify(Vec::new(), &state.peek()),
                Some(None) => {}
                None => return Ended::Closed,
            },
            Some(agent) = recv_opened(&mut opened) => {
                shell.bring_to_front();
                let follow_up = {
                    let mut state = state.write();
                    actions::select_agent(&mut state, agent);
                    state::follow_up(&mut state, Vec::new())
                };
                link.send_all(&requester, follow_up);
            }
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

/// The next agent whose notification the user opened, or never without them.
async fn recv_opened(opened: &mut Option<mpsc::UnboundedReceiver<AgentId>>) -> Option<AgentId> {
    match opened {
        Some(opened) => opened.recv().await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use cockpit_app::daemon_label::DaemonLabel;
    use cockpit_app::machine::MachineId;
    use cockpit_app::state::{AppState, ConnectionState, Drafts};
    use cockpit_app::terminal_page::OutputPart;
    use cockpit_client::{InAppLink, SessionError};
    use cockpit_protocol::{
        ClientMessage, DaemonId, Frame, FrameReader, PROTOCOL_VERSION, PlanUsage, ReleaseVersion,
        ServerMessage, Settings, Snapshot, TerminalChange, TerminalId, TerminalSize,
        TerminalUpdate,
    };
    use dioxus::dioxus_core::NoOpMutations;
    use tokio::io::{AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf};
    use tokio::sync::oneshot;

    use super::*;

    const MACHINE: MachineId = MachineId::new(1);

    /// A shell that ends the session at its first failed connection, and shows no load.
    struct FirstFailure {
        outputs: mpsc::UnboundedSender<TerminalOutput>,
    }

    impl Shell for FirstFailure {
        type End = String;

        fn ends(&mut self, error: &SessionError, connected_before: bool) -> Option<String> {
            (!connected_before).then(|| error.to_string())
        }

        fn wants_load(&self, _state: &AppState) -> bool {
            false
        }

        fn show_load(&mut self, _view: LoadView) {}

        fn terminal_output(&mut self, _state: &AppState, output: TerminalOutput) {
            let _ = self.outputs.send(output);
        }
    }

    /// The app's messages in the tests: the link's alone.
    struct Message(ToLink);

    impl LinkMessage for Message {
        fn into_link(self) -> Option<ToLink> {
            Some(self.0)
        }
    }

    /// The app's end: a runtime that owns the state of one machine, which the link reaches in
    /// memory, and the session's end once it ends.
    struct App {
        dom: VirtualDom,
        link: Link,
        streams: mpsc::UnboundedReceiver<DuplexStream>,
        ended: oneshot::Receiver<Ended<String>>,
        /// What the shell got of the terminals.
        outputs: mpsc::UnboundedReceiver<TerminalOutput>,
        /// Keeps the session's requests open.
        _requests: mpsc::UnboundedSender<Message>,
    }

    impl App {
        fn start() -> Self {
            fn root() -> Element {
                rsx! {}
            }
            let mut dom = VirtualDom::new(root);
            dom.rebuild_in_place();
            let (router, _routed) = mpsc::unbounded_channel();
            let (in_app, streams) = InAppLink::new();
            let (requests, mut received) = mpsc::unbounded_channel();
            let (end, ended) = oneshot::channel();
            let (shell_outputs, outputs) = mpsc::unbounded_channel();
            let link = dom.in_scope(ScopeId::ROOT, || {
                let mut state = AppState::new();
                let known = MachineState::new(DaemonLabel::ssh("lark".to_owned()));
                state.machines.insert(MACHINE, known);
                let link = Link {
                    machine: MACHINE,
                    state: Signal::new_in_scope(state, ScopeId::ROOT),
                    drafts: Signal::new_in_scope(Drafts::default(), ScopeId::ROOT),
                    router,
                };
                let running = link.clone();
                spawn(async move {
                    let transport = Transport::InApp(in_app);
                    let mut shell = FirstFailure {
                        outputs: shell_outputs,
                    };
                    let backoff = Backoff::default();
                    let served = serve(&running, transport, backoff, &mut received, &mut shell);
                    let _ = end.send(served.await);
                });
                link
            });
            Self {
                dom,
                link,
                streams,
                ended,
                outputs,
                _requests: requests,
            }
        }

        /// Runs the app's tasks until `test` ends.
        async fn beside<F: Future>(&mut self, test: F) -> F::Output {
            tokio::pin!(test);
            loop {
                tokio::select! {
                    output = &mut test => return output,
                    () = self.dom.wait_for_work() => self.dom.render_immediate(&mut NoOpMutations),
                }
            }
        }
    }

    async fn in_time<F: Future>(future: F) -> F::Output {
        tokio::time::timeout(Duration::from_secs(5), future)
            .await
            .expect("done within 5 seconds")
    }

    /// The daemon's end of a connection.
    struct Peer {
        /// Kept open: dropping it ends the connection.
        _reader: FrameReader<BufReader<ReadHalf<DuplexStream>>>,
        writer: WriteHalf<DuplexStream>,
    }

    impl Peer {
        /// Accepts the app's next connection and reads its hello.
        async fn accept(streams: &mut mpsc::UnboundedReceiver<DuplexStream>) -> Self {
            let (read, writer) = tokio::io::split(in_time(streams.recv()).await.unwrap());
            let mut reader = FrameReader::new(BufReader::new(read));
            let hello = in_time(reader.next_message::<ClientMessage>())
                .await
                .unwrap();
            let Some(ClientMessage::Hello {
                attached_output_only,
                ..
            }) = hello
            else {
                panic!("expected a hello, got {hello:?}");
            };
            assert!(
                !attached_output_only,
                "a shell that does not say gets every terminal's output"
            );
            Self {
                _reader: reader,
                writer,
            }
        }

        async fn welcome(&mut self) {
            let welcome = ServerMessage::Welcome {
                protocol_version: PROTOCOL_VERSION,
                daemon_version: ReleaseVersion::new("0.5.0".to_owned()),
                daemon_commit: None,
                catchup: Catchup::Snapshot(Snapshot {
                    agents: Vec::new(),
                    plan_usage: PlanUsage::default(),
                    settings: Settings::default(),
                    last_seq: None,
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
            };
            self.send(&welcome).await;
        }

        async fn send(&mut self, message: &ServerMessage) {
            let frame = Frame::encode(message).unwrap();
            self.writer.write_all(frame.as_bytes()).await.unwrap();
        }
    }

    fn connected(link: &Link) -> bool {
        let state = link.state.peek();
        state
            .machines
            .get(MACHINE)
            .is_some_and(MachineState::is_connected)
    }

    #[tokio::test(start_paused = true)]
    async fn the_state_takes_the_welcome_and_a_lost_connection_retries_by_itself() {
        let mut app = App::start();
        let link = app.link.clone();
        let mut streams = std::mem::replace(&mut app.streams, mpsc::unbounded_channel().1);

        app.beside(async {
            let mut peer = Peer::accept(&mut streams).await;
            peer.welcome().await;
            in_time(async {
                while !connected(&link) {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await;

            drop(peer);
            in_time(async {
                while connected(&link) {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await;
            let mut again = Peer::accept(&mut streams).await;
            again.welcome().await;
            in_time(async {
                while !connected(&link) {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await;
        })
        .await;
        assert!(app.ended.try_recv().is_err(), "the session goes on");
    }

    /// The size must reach the page after the output the shell wrote before it.
    #[tokio::test(start_paused = true)]
    async fn the_shell_gets_a_terminals_sizes_in_order_with_its_output() {
        let mut app = App::start();
        let mut streams = std::mem::replace(&mut app.streams, mpsc::unbounded_channel().1);
        let mut outputs = std::mem::replace(&mut app.outputs, mpsc::unbounded_channel().1);
        let size = TerminalSize { cols: 50, rows: 30 };
        let output = |offset| TerminalChange::Output {
            offset,
            data: "bHM=".to_owned(),
        };

        let got = app
            .beside(async {
                let mut peer = Peer::accept(&mut streams).await;
                peer.welcome().await;
                for change in [
                    output(0),
                    TerminalChange::Resized { offset: 2, size },
                    output(2),
                ] {
                    let update = TerminalUpdate {
                        agent: None,
                        terminal: TerminalId::new(2),
                        change,
                    };
                    peer.send(&ServerMessage::Terminal(update)).await;
                }
                let mut got = Vec::new();
                while got.len() < 3 {
                    got.push(in_time(outputs.recv()).await.unwrap());
                }
                got
            })
            .await;

        let taken = |offset, part| TerminalOutput {
            agent: None,
            terminal: MACHINE.app_terminal(TerminalId::new(2)),
            offset,
            part,
        };
        let written = || OutputPart::Data("bHM=".to_owned());
        assert_eq!(
            got,
            [
                taken(0, written()),
                taken(2, OutputPart::Size(size)),
                taken(2, written()),
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_shell_ends_the_session_at_a_first_failure_before_the_state_takes_it() {
        let mut app = App::start();
        let link = app.link.clone();
        let mut streams = std::mem::replace(&mut app.streams, mpsc::unbounded_channel().1);
        let mut ended = std::mem::replace(&mut app.ended, oneshot::channel().1);

        let end = app
            .beside(async {
                drop(Peer::accept(&mut streams).await);
                in_time(&mut ended).await.unwrap()
            })
            .await;

        assert!(matches!(end, Ended::Stopped(_)), "{end:?}");
        let state = link.state.peek();
        let machine = state.machines.get(MACHINE).unwrap();
        assert!(
            !matches!(machine.connection, ConnectionState::Disconnected { .. }),
            "the state never took the failure"
        );
    }
}
