//! The Stop of a machine whose source has a stop command, from its row in the Machines dialog.
//!
//! - The stop command ends the machine's agents, so the app asks first while one of them is busy,
//!   as before a daemon's update (`update_offer::busy_agents`), and while it cannot see them.
//! - "Stop when idle" waits as "Update when idle" does: the command runs once none of the agents
//!   runs something, which the app sees only while it is connected.
//! - The command runs on this computer, as a start command does, and the app then lists the
//!   source again.

use cockpit_protocol::AgentId;

use super::app_state::{AppState, MachineState};
use super::daemon_update::DaemonUpdate;
use super::machine_sources::{self, ListedState, MachineStop, SourceMachine};
use super::ui_state::{Dialog, MachinesView, StopQuestion};
use super::update_offer;
use crate::machine::MachineId;

/// A stop command to run for one machine, and the source to list again once it ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StopRun {
    pub command: String,
    pub source: String,
}

/// "Stop" on a running machine's row. Returns the command to run at once, or `None` when the app
/// asks first: an agent of the machine is busy, the app is not connected to see them, or a stop
/// waits already. The question takes the Machines dialog's place, and gives it back once answered.
pub fn stop(state: &mut AppState, machine: MachineId) -> Option<StopRun> {
    let known = state.machines.get(machine)?;
    let from = known.source.as_ref()?;
    if !from.offers_stop() {
        return None;
    }
    let ask = from.stop == Some(MachineStop::Waiting)
        || !sees_agents(known)
        || !update_offer::busy_agents(state, machine).is_empty();
    if !ask {
        return begin(state, machine);
    }
    let back = match state.ui.dialog.take() {
        Some(Dialog::Machines(view)) => view,
        Some(_) | None => MachinesView::default(),
    };
    state.ui.popover = None;
    state.ui.dialog = Some(Dialog::ConfirmStop(Box::new(StopQuestion {
        machine,
        back,
    })));
    None
}

/// "Stop when idle", on the question. Returns the command to run when no agent of the machine runs
/// something any more.
pub fn stop_when_idle(state: &mut AppState, machine: MachineId) -> Option<StopRun> {
    answered(state, machine);
    let from = source_mut(state, machine)?;
    if !from.offers_stop() {
        return None;
    }
    from.stop = Some(MachineStop::Waiting);
    stop_if_idle(state, machine)
}

/// "Stop now", on the question: the command ends the busy agents' turns.
pub fn stop_now(state: &mut AppState, machine: MachineId) -> Option<StopRun> {
    answered(state, machine);
    begin(state, machine)
}

/// "Keep it running", on the question of a stop that waits: nothing stops.
pub fn cancel_wait(state: &mut AppState, machine: MachineId) {
    answered(state, machine);
    if let Some(from) = source_mut(state, machine) {
        from.stop.take_if(|stop| *stop == MachineStop::Waiting);
    }
}

/// Starts a stop that waits, once none of the machine's agents runs something. An agent that may
/// hold a scheduled job does not hold the wait, as for an update: its job may never end.
/// An update under way holds it too: the stop would cut it short.
pub fn stop_if_idle(state: &mut AppState, machine: MachineId) -> Option<StopRun> {
    let known = state.machines.get(machine)?;
    let waits = known
        .source
        .as_ref()
        .is_some_and(|from| from.stop == Some(MachineStop::Waiting));
    if !waits || !sees_agents(known) || !update_offer::running_agents(state, machine).is_empty() {
        return None;
    }
    if matches!(
        known.update,
        Some(DaemonUpdate::Running(_) | DaemonUpdate::Reconnecting(_))
    ) {
        return None;
    }
    begin(state, machine)
}

/// The stop command ended. A failure shows what it printed. After a stop that worked, the machine
/// shows as stopping until its source's next list says more.
pub fn stop_ended(state: &mut AppState, machine: MachineId, result: Result<(), String>) {
    if let Some(from) = source_mut(state, machine) {
        from.stop.take_if(|stop| *stop == MachineStop::Running);
        if result.is_ok() && from.running() {
            from.state = Some(ListedState::Stopping.to_string());
        }
    }
    if let Err(error) = result {
        state.ui.report(error);
    }
}

/// The stop command of `machine`, which now runs. A machine that no longer offers its Stop, as
/// after an edit of its source, drops a stop that waits.
fn begin(state: &mut AppState, machine: MachineId) -> Option<StopRun> {
    let config = machine_sources::source_of(state, machine).map(|source| source.config.clone());
    let from = source_mut(state, machine)?;
    let command = config
        .as_ref()
        .filter(|_| from.offers_stop())
        .and_then(|config| machine_sources::stop_command(config, &from.listed));
    let (Some(command), Some(config)) = (command, config) else {
        from.stop.take_if(|stop| *stop == MachineStop::Waiting);
        return None;
    };
    from.stop = Some(MachineStop::Running);
    Some(StopRun {
        command,
        source: config.name,
    })
}

/// Whether the app sees what the agents of `known` do now: it is connected, and a replay after a
/// reconnection is over. Until then the agents show as the app last saw them.
fn sees_agents(known: &MachineState) -> bool {
    known.is_connected() && known.caught_up
}

fn source_mut(state: &mut AppState, machine: MachineId) -> Option<&mut SourceMachine> {
    state.machines.get_mut(machine)?.source.as_mut()
}

/// The question about `machine` closes, and the Machines dialog comes back.
fn answered(state: &mut AppState, machine: MachineId) {
    if matches!(&state.ui.dialog, Some(Dialog::ConfirmStop(question)) if question.machine == machine)
    {
        state.ui.close_dialog();
    }
}

/// What the question before a stop says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StopConfirmation {
    pub title: String,
    pub text: String,
    /// The line above the list, when the list shows the agents as the app last saw them.
    pub list_note: Option<&'static str>,
    /// The agents it lists, in the sidebar's order.
    pub agents: Vec<AgentId>,
    /// A stop waits already: the question offers "Stop now" and "Keep it running".
    pub waiting: bool,
    /// It offers "Stop when idle".
    pub offers_wait: bool,
}

/// The app cannot see which idle agent of a server holds a scheduled job.
const IDLE_JOBS: &str = "It also ends the scheduled jobs of its idle agents.";

/// The question before `machine`'s stop, for the machine the dialog calls `name`.
pub fn confirmation(state: &AppState, machine: MachineId, name: &str) -> Option<StopConfirmation> {
    let known = state.machines.get(machine)?;
    let from = known.source.as_ref()?;
    let running = update_offer::running_agents(state, machine);
    if from.stop == Some(MachineStop::Waiting) {
        return Some(StopConfirmation {
            title: format!("{name} stops once its agents are idle"),
            text: format!(
                "The stop command runs by itself once none of these agents works, waits for an answer or runs background tasks. {IDLE_JOBS}"
            ),
            list_note: None,
            agents: running,
            waiting: true,
            offers_wait: false,
        });
    }
    let agents = update_offer::busy_agents(state, machine);
    let unseen = !sees_agents(known);
    let effect = if unseen {
        format!(
            "The app cannot list {name}'s agents while it is not connected to it. The stop interrupts any agent that works, and loses every scheduled job."
        )
    } else {
        match (running.is_empty(), agents.len() > running.len()) {
            (false, true) => "It interrupts the busy agents, and loses the scheduled jobs the idle ones may hold.".to_owned(),
            (true, true) => "These agents may hold scheduled jobs, which it loses.".to_owned(),
            (_, false) => format!("It interrupts these agents. {IDLE_JOBS}"),
        }
    };
    Some(StopConfirmation {
        title: format!("Stop {name}?"),
        text: format!("The source's stop command stops {name}. {effect}"),
        list_note: (unseen && !agents.is_empty())
            .then_some("These agents were busy when the app last saw them:"),
        agents,
        waiting: false,
        // The wait ends once no agent runs something: a scheduled job may never end.
        offers_wait: !unseen && !running.is_empty(),
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use cockpit_protocol::AgentStatus;

    use super::*;
    use crate::config::{InstallChoice, MachineSourceConfig, UpdateChoice};
    use crate::daemon_label::DaemonLabel;
    use crate::state::app_state::{AgentEntry, ConnectionState, MachineState};
    use crate::state::fixtures::{state_with, summary};
    use crate::state::machine_sources::SourceState;
    use crate::state::{machine_status, machines};

    const CLOUD: MachineId = MachineId::new(1);

    fn source(stop: Option<&str>) -> MachineSourceConfig {
        MachineSourceConfig {
            name: "Cloud".to_owned(),
            list: "cloud ls".to_owned(),
            host: None,
            start: Some("cloud start {name}".to_owned()),
            stop: stop.map(str::to_owned),
            remote_command: None,
            install: InstallChoice::Ask,
            update: UpdateChoice::Ask,
            claude_command: None,
            default_folder: None,
            ssh_environment: BTreeMap::new(),
        }
    }

    /// The machine a1 of the source Cloud, connected, with agents of `statuses`, and the Machines
    /// dialog open.
    fn with_cloud_machine(stop: Option<&str>, statuses: &[AgentStatus]) -> AppState {
        let mut state = state_with(Vec::new());
        let config = source(stop);
        let mut known = MachineState::new(DaemonLabel::ssh("a1".to_owned()));
        known.connection = ConnectionState::Connected;
        known.caught_up = true;
        known.source = Some(SourceMachine {
            source: config.name.clone(),
            listed: "a1".to_owned(),
            state: Some(ListedState::Running.to_string()),
            startable: true,
            stoppable: config.stop.is_some(),
            stop: None,
            setup: None,
        });
        state.machines.insert(CLOUD, known);
        state.machines.sources = vec![SourceState::new(config)];
        for (id, status) in (1..).zip(statuses) {
            let mut agent = summary(id, *status);
            agent.id = CLOUD.app_agent(agent.id);
            state.agents.insert(agent.id, AgentEntry::new(agent));
        }
        machines::open_machines(&mut state);
        state
    }

    fn stop_state(state: &AppState) -> Option<MachineStop> {
        state.machines.get(CLOUD)?.source.as_ref()?.stop
    }

    fn set_status(state: &mut AppState, id: u32, status: AgentStatus) {
        let agent = CLOUD.app_agent(AgentId::new(id));
        if let Some(entry) = state.agents.get_mut(&agent) {
            entry.summary.status = status;
        }
    }

    /// The name goes in quoted for this computer's shell: sh's quotes, or cmd's on Windows.
    fn cloud_stop() -> Option<StopRun> {
        #[cfg(not(windows))]
        let command = "cloud stop 'a1'";
        #[cfg(windows)]
        let command = r#"cloud stop "a1""#;
        Some(StopRun {
            command: command.to_owned(),
            source: "Cloud".to_owned(),
        })
    }

    #[test]
    fn stop_with_idle_agents_runs_the_command_at_once() {
        let mut state = with_cloud_machine(
            Some("cloud stop {name}"),
            &[AgentStatus::Idle, AgentStatus::Exited],
        );

        let run = stop(&mut state, CLOUD);

        assert_eq!(run, cloud_stop());
        assert_eq!(stop_state(&state), Some(MachineStop::Running));
        assert!(matches!(state.ui.dialog, Some(Dialog::Machines(_))));
        let shown = machine_status::status(state.machines.get(CLOUD).unwrap());
        assert_eq!(
            (shown.chip, shown.line.map(|line| line.text)),
            ("Stopping", Some("Stopping…"))
        );
        let again = stop(&mut state, CLOUD);
        assert_eq!(
            again, None,
            "a second Stop while the command runs does nothing"
        );
    }

    #[test]
    fn stop_with_busy_agents_asks_then_waits_for_them_and_runs_once_they_are_idle() {
        let mut state = with_cloud_machine(
            Some("cloud stop {name}"),
            &[AgentStatus::Working, AgentStatus::Idle],
        );

        let asked = stop(&mut state, CLOUD);
        let question = confirmation(&state, CLOUD, "a1");
        let dialog = state.ui.dialog.clone();
        let waited = stop_when_idle(&mut state, CLOUD);
        let waiting = stop_state(&state);
        let while_busy = stop_if_idle(&mut state, CLOUD);
        set_status(&mut state, 1, AgentStatus::Idle);
        let once_idle = stop_if_idle(&mut state, CLOUD);

        assert_eq!(asked, None);
        assert!(matches!(dialog, Some(Dialog::ConfirmStop(question)) if question.machine == CLOUD));
        let question = question.unwrap();
        assert_eq!(question.agents, [CLOUD.app_agent(AgentId::new(1))]);
        assert!(question.offers_wait);
        assert_eq!((waited, waiting), (None, Some(MachineStop::Waiting)));
        assert!(
            matches!(state.ui.dialog, Some(Dialog::Machines(_))),
            "the answer gives the Machines dialog back"
        );
        assert_eq!(while_busy, None);
        assert_eq!(once_idle, cloud_stop());
        assert_eq!(stop_state(&state), Some(MachineStop::Running));
    }

    #[test]
    fn stop_now_runs_beside_the_busy_agents_and_keep_it_running_ends_the_wait() {
        let mut state = with_cloud_machine(Some("cloud stop {name}"), &[AgentStatus::Working]);
        stop(&mut state, CLOUD);
        stop_when_idle(&mut state, CLOUD);

        stop(&mut state, CLOUD);
        let question = confirmation(&state, CLOUD, "a1").map(|question| question.waiting);
        cancel_wait(&mut state, CLOUD);
        let cancelled = stop_state(&state);
        stop(&mut state, CLOUD);
        let now = stop_now(&mut state, CLOUD);

        assert_eq!(
            question,
            Some(true),
            "Stop on a waiting machine shows the wait"
        );
        assert_eq!(cancelled, None);
        assert_eq!(now, cloud_stop());
    }

    #[test]
    fn a_machine_the_app_is_not_connected_to_asks_without_a_wait() {
        let mut state = with_cloud_machine(Some("cloud stop {name}"), &[]);
        if let Some(known) = state.machines.get_mut(CLOUD) {
            known.connection = ConnectionState::Connecting { attempt: 1 };
        }

        let asked = stop(&mut state, CLOUD);
        let question = confirmation(&state, CLOUD, "a1").unwrap();

        assert_eq!(asked, None);
        assert!(!question.offers_wait);
        assert!(
            question.text.contains("cannot list a1's agents"),
            "{}",
            question.text
        );
    }

    #[test]
    fn a_failed_stop_shows_its_output_and_one_that_worked_shows_the_machine_stopping() {
        let mut state = with_cloud_machine(Some("cloud stop {name}"), &[]);
        stop(&mut state, CLOUD);

        stop_ended(
            &mut state,
            CLOUD,
            Err("The stop command failed with exit code 1.\nnot logged in".to_owned()),
        );
        let failed = (
            stop_state(&state),
            state.ui.errors.last().map(|note| note.text.clone()),
        );
        stop(&mut state, CLOUD);
        stop_ended(&mut state, CLOUD, Ok(()));
        let listed = state
            .machines
            .get(CLOUD)
            .and_then(|known| known.source.as_ref())
            .and_then(|from| from.state.clone());

        assert_eq!(
            failed,
            (
                None,
                Some("The stop command failed with exit code 1.\nnot logged in".to_owned())
            )
        );
        assert_eq!(listed.as_deref(), Some("stopping"));
    }

    #[test]
    fn a_source_without_a_stop_command_offers_no_stop() {
        let mut state = with_cloud_machine(None, &[]);

        let run = stop(&mut state, CLOUD);
        let offered = state
            .machines
            .get(CLOUD)
            .and_then(|known| known.source.as_ref())
            .is_some_and(SourceMachine::offers_stop);

        assert_eq!(run, None);
        assert!(!offered);
        let rows = machines::rows(&state);
        assert!(rows.iter().all(|row| !row.offers_stop));
        assert!(matches!(state.ui.dialog, Some(Dialog::Machines(_))));
    }

    #[test]
    fn a_wait_ends_when_the_machine_stops_otherwise_or_its_source_loses_the_stop_command() {
        let mut state = with_cloud_machine(Some("cloud stop {name}"), &[AgentStatus::Working]);
        let waiting = |state: &mut AppState| {
            stop(state, CLOUD);
            stop_when_idle(state, CLOUD);
        };
        waiting(&mut state);

        let from = source_mut(&mut state, CLOUD).unwrap();
        from.listed_as(Some(ListedState::Stopped.to_string()));
        let stopped = from.stop;
        from.listed_as(Some(ListedState::Running.to_string()));
        waiting(&mut state);
        let from = source_mut(&mut state, CLOUD).unwrap();
        from.follow_config(&source(None));
        let edited = from.stop;

        assert_eq!((stopped, edited), (None, None));
    }

    /// The connection drops and comes back with a replay: until its last event, the agents show
    /// as the app last saw them, and one that started a turn meanwhile still looks idle.
    #[test]
    fn a_wait_holds_until_the_replay_after_a_reconnection_ends() {
        let mut state = with_cloud_machine(Some("cloud stop {name}"), &[AgentStatus::Working]);
        stop(&mut state, CLOUD);
        stop_when_idle(&mut state, CLOUD);
        set_status(&mut state, 1, AgentStatus::Idle);
        set_caught_up(&mut state, false);

        let replaying = stop_if_idle(&mut state, CLOUD);
        cancel_wait(&mut state, CLOUD);
        let clicked = stop(&mut state, CLOUD);
        set_caught_up(&mut state, true);
        let caught_up = stop_when_idle(&mut state, CLOUD);

        assert_eq!(replaying, None);
        assert_eq!(clicked, None, "Stop asks while the replay runs");
        assert_eq!(caught_up, cloud_stop());
    }

    fn set_caught_up(state: &mut AppState, caught_up: bool) {
        if let Some(known) = state.machines.get_mut(CLOUD) {
            known.caught_up = caught_up;
        }
    }

    /// The app does not know which idle agent of a server holds a scheduled job: the question
    /// says the stop ends them all.
    #[test]
    fn the_question_says_the_stop_ends_the_scheduled_jobs_of_idle_agents() {
        let jobs = "It also ends the scheduled jobs of its idle agents.";
        let mut state = with_cloud_machine(
            Some("cloud stop {name}"),
            &[AgentStatus::Working, AgentStatus::Idle],
        );

        stop(&mut state, CLOUD);
        let asked = confirmation(&state, CLOUD, "a1").unwrap();
        stop_when_idle(&mut state, CLOUD);
        stop(&mut state, CLOUD);
        let waiting = confirmation(&state, CLOUD, "a1").unwrap();

        assert!(asked.text.ends_with(jobs), "{}", asked.text);
        assert!(waiting.text.ends_with(jobs), "{}", waiting.text);
    }
}
