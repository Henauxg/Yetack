//! A machine's session: what the daemon sends goes into the state, and the requests the app asks
//! for go to the daemon.

use std::time::Instant;

use cockpit_app::perf;
use cockpit_app::state::machine_load::{LOAD_POLL, LoadView};
use cockpit_app::state::{self, MachineState, actions};
use cockpit_client::{Backoff, Session, SessionUpdate, Transport};
use cockpit_protocol::{AgentId, Catchup, Request, TerminalChange, TerminalUpdate};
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
    let mut session = Session::start(transport.clone(), backoff);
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
                if let SessionUpdate::Terminal(TerminalUpdate {
                    agent,
                    terminal,
                    change: TerminalChange::Output { offset, data },
                }) = update
                {
                    let output = TerminalOutput { agent, terminal, offset, data };
                    shell.terminal_output(&state.peek(), output);
                    continue;
                }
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
                    (alerts, state::needed_requests(&mut state))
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
                        session = Session::start(transport.clone(), backoff);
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
                    state::needed_requests(&mut state)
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
