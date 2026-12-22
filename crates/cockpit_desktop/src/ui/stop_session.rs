//! The dialogs that stop sessions: one asks before the stop of a busy agent's session, the other
//! picks the idle sessions to stop together, from the load card.

use std::time::SystemTime;

use cockpit_app::format;
use cockpit_app::machine::MachineId;
use cockpit_app::state::machine_load::{LoadView, TurnPill};
use cockpit_app::state::stop_session::{self, IdleSession, StopIdleView};
use cockpit_app::state::{harnesses, profiles};
use cockpit_protocol::{AgentId, AgentStatus, Cores};
use dioxus::prelude::*;

use crate::connection::Cockpit;
use crate::ui::icons::{Icon, IconKind};
use crate::ui::presence::use_presence;

/// Asks before the stop of the session of an agent that works or waits for you.
#[component]
pub fn StopSessionDialog(agent: AgentId) -> Element {
    let cockpit: Cockpit = use_context();
    let (title, doing) = {
        let state = cockpit.state.read();
        let Some(entry) = state.agents.get(&agent) else {
            return rsx! {};
        };
        // The turn may end while the dialog is open.
        let doing = match profiles::turn_status(&entry.summary) {
            AgentStatus::Working => "is working. The stop ends its turn,",
            AgentStatus::NeedsYou => "waits for you. The stop ends its turn,",
            AgentStatus::Idle | AgentStatus::Exited => "finished its turn. The stop ends",
        };
        (entry.summary.title.clone(), doing)
    };
    let process = harnesses::process(cockpit.harness(agent));
    rsx! {
        div {
            class: "dialog stop-session",
            role: "alertdialog",
            aria_label: "Stop the session",
            onclick: move |event| event.stop_propagation(),
            div { class: "dialog-head",
                h2 { "Stop the session" }
                span { class: "key-hint", "Enter" }
            }
            p { class: "dialog-text",
                "\u{201c}{title}\u{201d} {doing} its {process} and its commands."
            }
            div { class: "dialog-actions",
                button {
                    class: "button",
                    onclick: move |_| cockpit.update(|state| state.ui.dialog = None),
                    "Cancel"
                }
                button {
                    class: "button warning-outline",
                    title: "The agent stays in the sidebar. Resume brings it back.",
                    onmounted: move |event| async move {
                        // The dialog may have closed already: nothing to focus then.
                        let _ = event.data().set_focus(true).await;
                    },
                    onclick: move |_| cockpit.change(|state| stop_session::stop(state, agent)),
                    "Stop the session"
                }
            }
        }
    }
}

/// The idle sessions of the card's machine, the ones that use CPU each on its line, the quiet ones
/// in a group that unfolds. The list follows the load as it changes.
#[component]
pub fn StopIdleDialog(view: StopIdleView) -> Element {
    let cockpit: Cockpit = use_context();
    let now = SystemTime::now();
    let sessions = {
        let shown = cockpit.load.read();
        match shown.of(view.machine) {
            LoadView::Known(load) => stop_session::idle_sessions(load, &cockpit.state.read(), now),
            LoadView::Waiting | LoadView::Unknown(_) => Vec::new(),
        }
    };
    let ticked = stop_session::ticked_sessions(&view, &sessions);
    let count = ticked.len();
    let cpu = Cores::new(ticked.iter().map(|session| session.cpu.get()).sum());
    let memory: u64 = ticked.iter().map(|session| session.memory_bytes).sum();
    let (quiet, using): (Vec<IdleSession>, Vec<IdleSession>) =
        sessions.into_iter().partition(IdleSession::quiet);
    let quiet_ids: Vec<AgentId> = quiet.iter().map(|session| session.agent).collect();
    let quiet_ticked = quiet_ids
        .iter()
        .filter(|agent| view.ticked.contains(agent))
        .count();
    let quiet_memory: u64 = quiet.iter().map(|session| session.memory_bytes).sum();
    let quiet_count = quiet.len();
    let unfolded = view.quiet_unfolded;
    let machine = view.machine;
    rsx! {
        div {
            class: "dialog stop-idle",
            role: "alertdialog",
            aria_label: "Stop the idle sessions",
            // A click on a box takes the focus from Stop, and a disabled Stop never has it: Enter
            // on the dialog or a box stops too.
            tabindex: "-1",
            onkeydown: move |event| {
                if event.key() == Key::Enter && event.modifiers().is_empty() && !event.is_auto_repeating() && count > 0 {
                    stop_ticked(cockpit, machine);
                }
            },
            onclick: move |event| event.stop_propagation(),
            div { class: "dialog-head",
                h2 { "Stop the idle sessions" }
                span { class: "key-hint", "Enter" }
            }
            p { class: "dialog-text",
                "The sessions and their commands end. Resume brings a session back."
            }
            div { class: "stop-idle-list scroll",
                if using.is_empty() && quiet.is_empty() {
                    span { class: "muted small stop-idle-empty", "No idle session is left." }
                }
                for session in using {
                    SessionRow { key: "{session.agent.get()}", ticked: view.ticked.contains(&session.agent), session }
                }
                if !quiet.is_empty() {
                    div { class: "stop-idle-row stop-idle-group",
                        input {
                            r#type: "checkbox",
                            aria_label: "Stop the quiet idle sessions",
                            checked: quiet_ticked == quiet_count,
                            onchange: {
                                let quiet_ids = quiet_ids.clone();
                                move |_| cockpit.update(|state| stop_session::toggle_quiet(state, &quiet_ids))
                            },
                        }
                        button {
                            class: if unfolded { "stop-idle-unfold open" } else { "stop-idle-unfold" },
                            aria_expanded: unfolded,
                            title: if unfolded { "Fold the quiet sessions" } else { "List the quiet sessions" },
                            onkeydown: keep_own_key,
                            onclick: move |_| cockpit.update(stop_session::toggle_quiet_unfolded),
                            span { class: "load-chevron", Icon { kind: IconKind::ChevronRight, size: 12 } }
                            span { class: "stop-idle-title",
                                {format::count(quiet_count, "quiet idle agent", "quiet idle agents")}
                            }
                        }
                        span {}
                        span { class: "load-figure", "0.0 cores" }
                        span { class: "load-figure", "{format::memory(quiet_memory)}" }
                    }
                    QuietSessions {
                        sessions: unfolded.then(|| {
                            quiet
                                .into_iter()
                                .map(|session| {
                                    let ticked = view.ticked.contains(&session.agent);
                                    (session, ticked)
                                })
                                .collect()
                        }),
                    }
                }
            }
            div { class: "stop-idle-sum",
                span { {format::count(count, "session", "sessions")} }
                span {
                    "Frees "
                    b { "{format::cores(cpu)} cores" }
                    " and "
                    b { "{format::memory(memory)}" }
                }
            }
            div { class: "dialog-actions stop-idle-actions",
                onkeydown: keep_own_key,
                button {
                    class: "button",
                    onclick: move |_| cockpit.update(|state| state.ui.dialog = None),
                    "Cancel"
                }
                button {
                    class: "button warning-outline",
                    disabled: count == 0,
                    title: "The agents stay in the sidebar. Resume brings any of them back where it was.",
                    onmounted: move |event| async move {
                        // The dialog may have closed already: nothing to focus then.
                        let _ = event.data().set_focus(true).await;
                    },
                    onclick: move |_| stop_ticked(cockpit, machine),
                    {format!("Stop {}", format::count(count, "session", "sessions"))}
                }
            }
        }
    }
}

/// A button keeps its own Enter: Enter on Cancel cancels.
fn keep_own_key(event: KeyboardEvent) {
    if event.key() == Key::Enter {
        event.stop_propagation();
    }
}

fn stop_ticked(cockpit: Cockpit, machine: MachineId) {
    let shown = cockpit.load.read();
    let LoadView::Known(load) = shown.of(machine) else {
        return;
    };
    cockpit.change(|state| stop_session::stop_ticked(state, load, SystemTime::now()));
}

/// A session's line: its box, its name, how long it has been idle, and what it uses.
#[component]
fn SessionRow(session: IdleSession, ticked: bool) -> Element {
    let cockpit: Cockpit = use_context();
    let agent = session.agent;
    let pill = TurnPill::Idle {
        idle_for: session.idle_for,
        busy: session.busy(),
    };
    let row_class = if ticked {
        "stop-idle-row"
    } else {
        "stop-idle-row unticked"
    };
    let cores_class = if session.busy() && ticked {
        "load-figure busy-idle"
    } else {
        "load-figure"
    };
    rsx! {
        label { class: row_class,
            input {
                r#type: "checkbox",
                checked: ticked,
                onchange: move |_| cockpit.update(|state| stop_session::toggle(state, agent)),
            }
            span { class: "stop-idle-title", title: "{session.title}", "{session.title}" }
            span { class: pill.class(), {pill.text()} }
            span { class: cores_class, "{format::cores(session.cpu)} cores" }
            span { class: "load-figure", "{format::memory(session.memory_bytes)}" }
        }
    }
}

/// The quiet sessions under their group's line, which fold open and shut.
#[component]
fn QuietSessions(sessions: Option<Vec<(IdleSession, bool)>>) -> Element {
    let Some(shown) = use_presence(sessions) else {
        return rsx! {};
    };
    rsx! {
        div {
            class: if shown.leaving { "load-idle-fold leaving" } else { "load-idle-fold" },
            inert: shown.leaving.then_some(true),
            div { class: "load-idle-clip",
                div { class: "stop-idle-quiet",
                    for (session, ticked) in shown.value {
                        SessionRow { key: "{session.agent.get()}", ticked, session }
                    }
                }
            }
        }
    }
}
