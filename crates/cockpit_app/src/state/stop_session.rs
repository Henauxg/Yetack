//! Stops an agent's session: its `claude` ends, with the commands it started, and the agent stays
//! in the sidebar, exited, for Resume to bring back. The sidebar row's menu and the load card stop
//! one agent; the card's "Stop the idle sessions" stops many at once.

use std::collections::BTreeSet;
use std::time::{Duration, SystemTime};

use cockpit_protocol::{
    AgentId, AgentLoad, AgentParams, AgentStatus, AgentSummary, Cores, MachineLoad, Request,
};

use super::app_state::AppState;
use super::machine_load::IDLE_CORES;
use super::product::Product;
use super::requests::Outgoing;
use super::ui_state::Dialog;
use super::{actions, model_servers, profiles};
use crate::format;
use crate::machine::MachineId;

/// The "Stop the idle sessions" dialog ticks the sessions idle this long when it opens. A shorter
/// wait is likely an agent waiting for your reply.
pub const LONG_IDLE: Duration = Duration::from_secs(60 * 60);
/// An agent idle for `LONG_IDLE` whose `claude` uses this much CPU or more is busy while idle: it
/// shows in amber.
pub const BUSY_IDLE_CORES: f64 = 0.5;

/// Whether an idle agent is busy: idle for `LONG_IDLE` or more, its `claude` alone still uses CPU.
/// A server it left running does not count. An older daemon does not tell `claude` apart: then the
/// agent's whole CPU counts. An agent that went idle a moment ago is not busy yet: one that works
/// in bursts would show in amber between them.
pub(crate) fn busy_while_idle(measured: &AgentLoad, idle_for: Option<Duration>) -> bool {
    let cpu = measured.harness.map_or(measured.cpu, |claude| claude.cpu);
    idle_for.is_some_and(|idle| idle >= LONG_IDLE) && cpu.get() >= BUSY_IDLE_CORES
}

/// The menu row that stops a session, and the question it may ask first.
pub const STOP: &str = "Stop the session";

/// Whether the agent has a `claude` to stop.
pub fn can_stop(summary: &AgentSummary) -> bool {
    summary.status != AgentStatus::Exited
}

/// Why the session cannot stop: it ended.
pub fn blocked(summary: &AgentSummary) -> Option<&'static str> {
    (!can_stop(summary)).then_some("Its session has ended: Resume starts it again")
}

/// What the stop of the agent's session ends, as the question before it says it. The turn may end
/// while the question is open.
pub fn question(state: &AppState, agent: AgentId) -> Option<String> {
    let summary = &state.agents.get(&agent)?.summary;
    let doing = match profiles::turn_status(summary) {
        AgentStatus::Working => "is working. The stop ends its turn,",
        AgentStatus::NeedsYou => "waits for you. The stop ends its turn,",
        AgentStatus::Idle if model_servers::waits(summary) => {
            "has a message that waits for its model. The stop drops it, and ends"
        }
        AgentStatus::Idle | AgentStatus::Exited => "finished its turn. The stop ends",
    };
    let process = Product::of_summary(state, summary).process();
    Some(format!(
        "\u{201c}{}\u{201d} {doing} its {process} and its commands.",
        summary.title
    ))
}

/// Stops the session at once when the agent has no turn. A working agent, or one waiting for you,
/// gets a dialog first: the stop ends its turn too. So does one whose message waits for its model.
pub fn request_stop(state: &mut AppState, agent: AgentId) -> Vec<Outgoing> {
    let Some(summary) = state.agents.get(&agent).map(|entry| &entry.summary) else {
        return Vec::new();
    };
    if !can_stop(summary) {
        return Vec::new();
    }
    if actions::has_turn(state, agent) || model_servers::waits(summary) {
        state.ui.popover = None;
        state.ui.dialog = Some(Dialog::StopSession(agent));
        return Vec::new();
    }
    stop(state, agent)
}

/// The Stop of the dialog, or of an agent with no turn.
pub fn stop(state: &mut AppState, agent: AgentId) -> Vec<Outgoing> {
    if matches!(state.ui.dialog, Some(Dialog::StopSession(asked)) if asked == agent) {
        state.ui.close_dialog();
    }
    vec![stop_request(agent)]
}

fn stop_request(agent: AgentId) -> Outgoing {
    Outgoing::action(agent, Request::AgentStop(AgentParams { agent }))
}

/// How long the agent has waited since its turn ended. `None` for an agent with a turn, or when
/// the daemon does not say.
pub fn idle_for(summary: &AgentSummary, now: SystemTime) -> Option<Duration> {
    if profiles::turn_status(summary) != AgentStatus::Idle {
        return None;
    }
    summary
        .last_activity_at
        .map(|moment| format::since(moment, now))
}

/// An agent whose turn ended while its `claude` still runs.
#[derive(Debug, Clone, PartialEq)]
pub struct IdleSession {
    pub agent: AgentId,
    pub title: String,
    /// `None` when the daemon does not say since when.
    pub idle_for: Option<Duration>,
    pub cpu: Cores,
    pub memory_bytes: u64,
    busy: bool,
}

impl IdleSession {
    /// It uses no CPU: the dialog lists it in the quiet group.
    pub fn quiet(&self) -> bool {
        self.cpu.get() < IDLE_CORES
    }

    /// Idle for `LONG_IDLE` or more, its `claude` keeps using CPU.
    pub fn busy(&self) -> bool {
        self.busy
    }

    fn long_idle(&self) -> bool {
        self.idle_for.is_some_and(|idle| idle >= LONG_IDLE)
    }
}

/// The idle sessions the load measured, the heaviest in CPU first, then in memory.
pub fn idle_sessions(load: &MachineLoad, state: &AppState, now: SystemTime) -> Vec<IdleSession> {
    let mut sessions: Vec<IdleSession> = load
        .agents
        .iter()
        .filter_map(|measured| {
            let summary = &state.agents.get(&measured.agent)?.summary;
            if profiles::turn_status(summary) != AgentStatus::Idle || model_servers::waits(summary)
            {
                return None;
            }
            let idle_for = idle_for(summary, now);
            Some(IdleSession {
                agent: measured.agent,
                title: summary.title.clone(),
                idle_for,
                cpu: measured.cpu,
                memory_bytes: measured.memory_bytes,
                busy: busy_while_idle(measured, idle_for),
            })
        })
        .collect();
    sessions.sort_by(|left, right| {
        right
            .cpu
            .get()
            .total_cmp(&left.cpu.get())
            .then(right.memory_bytes.cmp(&left.memory_bytes))
            .then(left.agent.cmp(&right.agent))
    });
    sessions
}

/// The "Stop the idle sessions" dialog: the sessions it stops, and whether its quiet group is
/// open. The list itself follows the load, which changes under the dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StopIdleView {
    /// The machine whose load the dialog lists.
    pub machine: MachineId,
    pub ticked: BTreeSet<AgentId>,
    pub quiet_unfolded: bool,
}

/// Opens the dialog with the sessions idle for an hour or more ticked.
pub fn open_stop_idle(
    state: &mut AppState,
    machine: MachineId,
    load: &MachineLoad,
    now: SystemTime,
) {
    let ticked: BTreeSet<AgentId> = idle_sessions(load, state, now)
        .iter()
        .filter(|session| session.long_idle())
        .map(|session| session.agent)
        .collect();
    state.ui.popover = None;
    state.ui.dialog = Some(Dialog::StopIdle(StopIdleView {
        machine,
        ticked,
        quiet_unfolded: false,
    }));
}

fn view(state: &mut AppState) -> Option<&mut StopIdleView> {
    match &mut state.ui.dialog {
        Some(Dialog::StopIdle(view)) => Some(view),
        _ => None,
    }
}

pub fn toggle(state: &mut AppState, agent: AgentId) {
    if let Some(view) = view(state)
        && !view.ticked.remove(&agent)
    {
        view.ticked.insert(agent);
    }
}

/// The quiet group's box: ticks every quiet session, or unticks them all once all are ticked.
pub fn toggle_quiet(state: &mut AppState, quiet: &[AgentId]) {
    let Some(view) = view(state) else {
        return;
    };
    if quiet.iter().all(|agent| view.ticked.contains(agent)) {
        for agent in quiet {
            view.ticked.remove(agent);
        }
    } else {
        view.ticked.extend(quiet.iter().copied());
    }
}

pub fn toggle_quiet_unfolded(state: &mut AppState) {
    if let Some(view) = view(state) {
        view.quiet_unfolded = !view.quiet_unfolded;
    }
}

/// The ticked sessions that are still idle: one that started a turn meanwhile keeps running.
pub fn ticked_sessions<'a>(
    view: &StopIdleView,
    sessions: &'a [IdleSession],
) -> Vec<&'a IdleSession> {
    sessions
        .iter()
        .filter(|session| view.ticked.contains(&session.agent))
        .collect()
}

/// The dialog's Stop: ends every ticked session that is still idle, and closes the dialog.
pub fn stop_ticked(state: &mut AppState, load: &MachineLoad, now: SystemTime) -> Vec<Outgoing> {
    let Some(Dialog::StopIdle(view)) = &state.ui.dialog else {
        return Vec::new();
    };
    let sessions = idle_sessions(load, state, now);
    let requests: Vec<Outgoing> = ticked_sessions(view, &sessions)
        .into_iter()
        .map(|session| stop_request(session.agent))
        .collect();
    state.ui.close_dialog();
    requests
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::{AgentLoad, HarnessLoad, ModelWait, Timestamp};

    use super::*;
    use crate::state::fixtures::MACHINE;
    use crate::state::machine_load::tests::{load, measured};
    use crate::state::{state_with, summary};

    const NOW_SECONDS: u64 = 1_800_000_000;

    fn now() -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(NOW_SECONDS)
    }

    /// An idle agent whose turn ended `minutes` ago.
    fn idle_since(id: u32, minutes: u64) -> AgentSummary {
        let mut summary = summary(id, AgentStatus::Idle);
        summary.last_activity_at = Some(Timestamp::from_unix_millis(
            (NOW_SECONDS - minutes * 60) * 1000,
        ));
        summary
    }

    #[test]
    fn an_idle_agent_stops_at_once_and_a_working_one_asks_first() {
        let mut state = state_with(vec![
            idle_since(1, 5),
            summary(2, AgentStatus::Working),
            summary(3, AgentStatus::Exited),
        ]);

        let idle = request_stop(&mut state, AgentId::new(1));
        let dialog_after_idle = state.ui.dialog.clone();
        let working = request_stop(&mut state, AgentId::new(2));
        let dialog_after_working = state.ui.dialog.clone();
        let confirmed = stop(&mut state, AgentId::new(2));
        state.ui.dialog = None;
        let exited = request_stop(&mut state, AgentId::new(3));

        assert_eq!(idle, [stop_request(AgentId::new(1))]);
        assert_eq!(dialog_after_idle, None);
        assert!(working.is_empty());
        assert_eq!(
            dialog_after_working,
            Some(Dialog::StopSession(AgentId::new(2)))
        );
        assert_eq!(confirmed, [stop_request(AgentId::new(2))]);
        assert_eq!(state.ui.dialog, None, "the Stop closes the dialog");
        assert!(exited.is_empty(), "an exited agent has nothing to stop");
    }

    /// A stop drops the messages that wait in the daemon.
    #[test]
    fn a_message_that_waits_for_the_model_is_asked_about() {
        let mut waiting = idle_since(1, 90);
        let since = Timestamp::from_unix_millis(1_000);
        waiting.model_wait = Some(ModelWait::Starting { since });
        let mut state = state_with(vec![waiting]);
        let agent = AgentId::new(1);

        let sent = request_stop(&mut state, agent);
        let asked = question(&state, agent).unwrap();
        let idle = idle_sessions(&load(vec![measured(1, 0.0, 1)]), &state, now());

        assert!(sent.is_empty());
        assert_eq!(state.ui.dialog, Some(Dialog::StopSession(agent)));
        assert!(asked.contains("waits for its model"), "{asked}");
        assert_eq!(idle, [], "the dialog of the idle sessions leaves it out");
    }

    #[test]
    fn the_question_follows_the_turn() {
        let mut state = state_with(vec![summary(1, AgentStatus::Working)]);
        let agent = AgentId::new(1);
        state.agents.get_mut(&agent).unwrap().summary.title = "Fix the offset".to_owned();

        let working = question(&state, agent);
        state.agents.get_mut(&agent).unwrap().summary.status = AgentStatus::Idle;
        let ended = question(&state, agent);

        assert_eq!(
            working.as_deref(),
            Some(
                "\u{201c}Fix the offset\u{201d} is working. The stop ends its turn, its claude \
                 and its commands."
            )
        );
        assert_eq!(
            ended.as_deref(),
            Some(
                "\u{201c}Fix the offset\u{201d} finished its turn. The stop ends its claude and \
                 its commands."
            )
        );
        assert_eq!(question(&state, AgentId::new(9)), None);
    }

    #[test]
    fn the_dialog_ticks_the_sessions_idle_for_an_hour_or_more() {
        let mut state = state_with(vec![
            idle_since(1, 3 * 60),
            idle_since(2, 59),
            idle_since(3, 60),
            summary(4, AgentStatus::Working),
            summary(5, AgentStatus::Idle),
        ]);
        let measured = load(vec![
            measured(1, 4.5, 14),
            measured(2, 4.7, 12),
            measured(3, 0.0, 1),
            measured(4, 3.9, 15),
            measured(5, 0.0, 1),
        ]);

        open_stop_idle(&mut state, MACHINE, &measured, now());

        let sessions: Vec<u32> = idle_sessions(&measured, &state, now())
            .iter()
            .map(|session| session.agent.get())
            .collect();
        assert_eq!(sessions, [2, 1, 3, 5], "the working agent is left out");
        let Some(Dialog::StopIdle(view)) = &state.ui.dialog else {
            panic!("expected the dialog");
        };
        // Agent 5's daemon does not say since when it waits.
        assert_eq!(
            view.ticked,
            BTreeSet::from([AgentId::new(1), AgentId::new(3)])
        );
    }

    #[test]
    fn the_stop_skips_a_ticked_session_that_started_a_turn_since() {
        let mut state = state_with(vec![idle_since(1, 90), idle_since(2, 90)]);
        let measured = load(vec![measured(1, 4.5, 14), measured(2, 0.0, 1)]);
        open_stop_idle(&mut state, MACHINE, &measured, now());
        if let Some(entry) = state.agents.get_mut(&AgentId::new(2)) {
            entry.summary.status = AgentStatus::Working;
        }

        let requests = stop_ticked(&mut state, &measured, now());

        assert_eq!(requests, [stop_request(AgentId::new(1))]);
        assert_eq!(state.ui.dialog, None);
    }

    #[test]
    fn a_session_is_busy_by_its_claude_alone_as_in_the_card() {
        let state = state_with(vec![idle_since(1, 90), idle_since(2, 90)]);
        let with_claude = |id: u32, claude_cpu: f64| AgentLoad {
            harness: Some(HarnessLoad {
                cpu: Cores::new(claude_cpu),
                memory_bytes: 1,
                running_seconds: 3600,
                cpu_seconds: 60,
            }),
            ..measured(id, 3.0, 2)
        };
        // Agent 2's dev server uses the CPU, not its `claude`.
        let measured = load(vec![with_claude(1, 2.9), with_claude(2, 0.1)]);

        let busy: Vec<(u32, bool)> = idle_sessions(&measured, &state, now())
            .iter()
            .map(|session| (session.agent.get(), session.busy()))
            .collect();

        assert_eq!(busy, [(1, true), (2, false)]);
    }

    #[test]
    fn a_busy_claude_turns_a_session_amber_from_an_hour_of_idle() {
        let state = state_with(vec![
            idle_since(1, 60),
            idle_since(2, 59),
            // Its daemon does not say since when it waits.
            summary(3, AgentStatus::Idle),
        ]);
        let busy_claude = |id: u32| AgentLoad {
            harness: Some(HarnessLoad {
                cpu: Cores::new(2.0),
                memory_bytes: 1,
                running_seconds: 7200,
                cpu_seconds: 60,
            }),
            ..measured(id, 2.0, 2)
        };
        let measured = load(vec![busy_claude(1), busy_claude(2), busy_claude(3)]);

        let busy: Vec<(u32, bool)> = idle_sessions(&measured, &state, now())
            .iter()
            .map(|session| (session.agent.get(), session.busy()))
            .collect();

        assert_eq!(busy, [(1, true), (2, false), (3, false)]);
    }

    #[test]
    fn the_quiet_box_ticks_every_quiet_session_then_none() {
        let mut state = state_with(vec![idle_since(1, 90), idle_since(2, 5)]);
        let quiet = [AgentId::new(1), AgentId::new(2)];
        state.ui.dialog = Some(Dialog::StopIdle(StopIdleView {
            machine: MACHINE,
            ticked: BTreeSet::from([AgentId::new(1)]),
            quiet_unfolded: false,
        }));

        toggle_quiet(&mut state, &quiet);
        let all = state.ui.dialog.clone();
        toggle_quiet(&mut state, &quiet);

        let ticked = |dialog: Option<Dialog>| match dialog {
            Some(Dialog::StopIdle(view)) => view.ticked.len(),
            _ => usize::MAX,
        };
        assert_eq!(ticked(all), 2);
        assert_eq!(ticked(state.ui.dialog.clone()), 0);
    }
}
