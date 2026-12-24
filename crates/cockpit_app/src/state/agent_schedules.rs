//! What an agent's header says of its schedules: a chip with the tasks of its machine that send
//! their prompt to it and its messages to send later, whose popover lists them, and the chip of an
//! agent a task's run started, which names that task.

use std::time::SystemTime;

use cockpit_protocol::{AgentId, RunsIn, ScheduledPromptId, SendTrigger, Timestamp};

use super::app_state::AppState;
use super::drafts::Drafts;
use super::message_origin;
use super::tasks::{self, TaskKey};
use super::ui_state::Popover;
use crate::format;
use crate::machine::MachineId;

/// The header's chip of an agent's schedules, in its three widths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleChip {
    pub count: usize,
    /// When the next one goes, `None` when none waits for a time: only failed messages remain.
    pub next: Option<String>,
}

impl ScheduleChip {
    /// "2 scheduled · next 12:20".
    pub fn full(&self) -> String {
        match &self.next {
            Some(next) => format!("{} scheduled \u{b7} next {next}", self.count),
            None => format!("{} scheduled", self.count),
        }
    }

    /// "next 12:20", for a narrower header.
    pub fn medium(&self) -> String {
        match &self.next {
            Some(next) => format!("next {next}"),
            None => self.full(),
        }
    }

    /// "2", beside the icon, for the narrowest header.
    pub fn narrow(&self) -> String {
        self.count.to_string()
    }

    /// The tooltip, which gives the whole text at any width.
    pub fn title(&self) -> String {
        let what = format::count(self.count, "schedule", "schedules");
        match &self.next {
            Some(next) => format!("{what} for this agent, the next at {next}"),
            None => format!("{what} for this agent"),
        }
    }
}

/// The popover of an agent's schedules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchedulesView {
    pub chip: ScheduleChip,
    pub tasks: Vec<ScheduledTask>,
    pub messages: Vec<ScheduledMessage>,
}

/// A task of the agent's machine that sends its prompt to the agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledTask {
    pub key: TaskKey,
    pub name: String,
    /// "Every hour · sends its prompt to this agent".
    pub how: String,
    pub next: Option<String>,
}

/// A message the agent's daemon sends later.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledMessage {
    pub id: ScheduledPromptId,
    pub text: String,
    pub at: String,
    /// "Sent later", "When the limit resets", "From Deps update" for a task's, or why it was not
    /// sent.
    pub why: String,
    pub failed: bool,
}

/// The schedules of `agent`, `None` when it has none: no active task of its machine with a run left
/// sends to it, and it holds no message to send later.
pub fn schedules(state: &AppState, agent: AgentId, now: SystemTime) -> Option<SchedulesView> {
    let entry = state.agents.get(&agent)?;
    let machine = MachineId::of(agent);
    let mut soonest: Vec<Timestamp> = Vec::new();
    let machine_tasks = state
        .machines
        .get(machine)
        .map(|known| known.tasks.tasks())
        .unwrap_or_default();
    let sending_tasks = machine_tasks.iter().filter(|task| {
        !task.paused && matches!(task.spec.runs_in, RunsIn::Agent { agent: to, .. } if to == agent)
    });
    let mut tasks: Vec<ScheduledTask> = Vec::new();
    for task in sending_tasks {
        let Some(next_run) = task.next_run else {
            continue;
        };
        soonest.push(next_run);
        tasks.push(ScheduledTask {
            key: TaskKey {
                machine,
                task: task.id,
            },
            name: task.spec.name.clone(),
            how: format!(
                "{} \u{b7} sends its prompt to this agent",
                tasks::describe_when(&task.spec.when)
            ),
            next: format::scheduled_time(next_run, now),
        });
    }
    let prompts = entry.scheduled_prompts();
    let mut messages: Vec<ScheduledMessage> = Vec::with_capacity(prompts.len());
    for prompt in prompts {
        if prompt.failed.is_none() {
            soonest.push(prompt.at);
        }
        let why = match (&prompt.failed, &prompt.task, prompt.trigger) {
            (Some(reason), _, _) => format!("Not sent: {reason}"),
            (None, Some(run), _) => format!("From {}", run.name),
            (None, None, SendTrigger::LimitReset) => "When the limit resets".to_owned(),
            (None, None, SendTrigger::Time) => "Sent later".to_owned(),
        };
        messages.push(ScheduledMessage {
            id: prompt.id,
            text: prompt.text.clone(),
            at: format::scheduled_time(prompt.at, now).unwrap_or_default(),
            why,
            failed: prompt.failed.is_some(),
        });
    }
    // The details hold the messages once they load: until then the summary says one waits.
    let unloaded =
        usize::from(entry.details.loaded().is_none() && entry.summary.next_scheduled_at.is_some());
    soonest.extend(entry.summary.next_scheduled_at);
    let count = tasks.len() + messages.len() + unloaded;
    if count == 0 {
        return None;
    }
    let next = soonest
        .into_iter()
        .min()
        .and_then(|at| format::scheduled_time(at, now));
    Some(SchedulesView {
        chip: ScheduleChip { count, next },
        tasks,
        messages,
    })
}

/// Opens or closes the popover of the selected agent's schedules.
pub fn toggle(state: &mut AppState) {
    state.ui.toggle_popover(Popover::AgentSchedules);
}

/// The chip of an agent that a task's run started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunChip {
    pub key: TaskKey,
    /// The task's name, `None` when its machine does not list it: deleted, or not loaded yet.
    pub name: Option<String>,
}

impl RunChip {
    /// "Run of Deps update".
    pub fn full(&self) -> String {
        match &self.name {
            Some(name) => format!("Run of {name}"),
            None => "Run of a task".to_owned(),
        }
    }

    /// "Deps update", for a narrower header. The narrowest shows the icon alone.
    pub fn medium(&self) -> String {
        self.name.clone().unwrap_or_else(|| self.full())
    }

    pub fn title(&self) -> String {
        match &self.name {
            Some(name) => format!("A run of the task {name} started this agent: click to open it"),
            None => "A run of a scheduled task started this agent".to_owned(),
        }
    }
}

/// The chip of `agent` when a task's run started it.
pub fn run_chip(state: &AppState, agent: AgentId) -> Option<RunChip> {
    let entry = state.agents.get(&agent)?;
    let key = TaskKey {
        machine: MachineId::of(agent),
        task: entry.summary.task?,
    };
    Some(RunChip {
        key,
        name: tasks::task(state, key).map(|task| task.spec.name.clone()),
    })
}

/// Opens the page of the task whose run started `agent`, or says it is gone.
pub fn open_run_task(state: &mut AppState, drafts: &mut Drafts, agent: AgentId, now: SystemTime) {
    let Some(chip) = run_chip(state, agent) else {
        return;
    };
    let name = chip.name.as_deref();
    message_origin::open_task(state, drafts, agent, chip.key.task, name, now);
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use cockpit_protocol::{
        AgentDetails, AgentStatus, AgentWorks, KeepRuns, LastRunWorks, MissedRun, ProfileId, RunOf,
        Schedule, ScheduledPrompt, Task, TaskId, TaskSpec, TaskTime, TaskZone,
    };

    use super::*;
    use crate::state::Loadable;
    use crate::state::fixtures::{MACHINE, state_with, summary};

    /// Monday 14 December 2026, 09:00 UTC.
    const MONDAY: u64 = 1_797_238_800_000;
    const HOUR: u64 = 3_600_000;

    fn now() -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_millis(MONDAY)
    }

    fn at(millis: u64) -> Timestamp {
        Timestamp::from_unix_millis(millis)
    }

    fn task(id: u32, runs_in: RunsIn, next: u64) -> Task {
        Task {
            id: TaskId::new(id),
            spec: TaskSpec {
                name: format!("Task {id}"),
                prompt: "Check the CI.".to_owned(),
                model: None,
                effort: None,
                mode: None,
                runs_in,
                when: Schedule::Hourly {
                    every: 1,
                    from: TaskTime::new(0, 0),
                },
                zone: TaskZone {
                    name: Some("UTC".to_owned()),
                    offset_seconds: 0,
                },
                if_missed: MissedRun::RunOnce,
            },
            paused: false,
            paused_because: None,
            next_run: Some(at(next)),
            last_run: None,
            runs: Vec::new(),
            image_count: 0,
        }
    }

    fn to_agent(agent: u32) -> RunsIn {
        RunsIn::Agent {
            agent: AgentId::new(agent),
            if_agent_works: AgentWorks::SendAfterTurn,
        }
    }

    fn scheduled(id: u32, at_millis: u64, failed: Option<&str>) -> ScheduledPrompt {
        ScheduledPrompt {
            id: ScheduledPromptId::new(id),
            text: format!("Message {id}"),
            image_count: 0,
            at: at(at_millis),
            trigger: SendTrigger::Time,
            created_at: at(MONDAY),
            failed: failed.map(str::to_owned),
            task: None,
        }
    }

    #[test]
    fn the_chip_shortens_in_steps_and_its_tooltip_says_it_all() {
        let chip = ScheduleChip {
            count: 2,
            next: Some("12:20".to_owned()),
        };
        let failed_only = ScheduleChip {
            count: 1,
            next: None,
        };
        let run = RunChip {
            key: TaskKey {
                machine: MACHINE,
                task: TaskId::new(1),
            },
            name: Some("Deps update".to_owned()),
        };

        assert_eq!(
            [chip.full(), chip.medium(), chip.narrow()],
            ["2 scheduled \u{b7} next 12:20", "next 12:20", "2"]
        );
        assert_eq!(
            chip.title(),
            "2 schedules for this agent, the next at 12:20"
        );
        assert_eq!(failed_only.medium(), "1 scheduled");
        assert_eq!(
            [run.full(), run.medium()],
            ["Run of Deps update", "Deps update"]
        );
        assert_eq!(RunChip { name: None, ..run }.full(), "Run of a task");
    }

    #[test]
    fn an_agent_lists_the_active_tasks_that_send_to_it_and_its_messages() {
        let mut state = state_with(vec![
            summary(1, AgentStatus::Idle),
            summary(2, AgentStatus::Idle),
        ]);
        let mut paused = task(3, to_agent(1), MONDAY + HOUR);
        paused.paused = true;
        let new_agent = task(
            4,
            RunsIn::NewAgent {
                profile: ProfileId::DEFAULT,
                folder: PathBuf::from("/work/shop"),
                if_last_run_works: LastRunWorks::Skip,
                keep: KeepRuns::All,
            },
            MONDAY + HOUR,
        );
        tasks::changed(
            &mut state,
            MACHINE,
            vec![
                task(1, to_agent(1), MONDAY + 3 * HOUR),
                task(2, to_agent(2), MONDAY + HOUR),
                paused,
                new_agent,
            ],
        );
        if let Some(entry) = state.agents.get_mut(&AgentId::new(1)) {
            entry.details = Loadable::Loaded(AgentDetails {
                scheduled_prompts: vec![
                    scheduled(1, MONDAY + 2 * HOUR, None),
                    scheduled(2, MONDAY + HOUR, Some("claude did not start")),
                ],
                ..AgentDetails::default()
            });
        }

        let view = schedules(&state, AgentId::new(1), now()).unwrap();

        let names: Vec<&str> = view.tasks.iter().map(|task| task.name.as_str()).collect();
        assert_eq!(names, ["Task 1"]);
        assert_eq!(
            view.tasks[0].how,
            "Every hour \u{b7} sends its prompt to this agent"
        );
        let why: Vec<&str> = view
            .messages
            .iter()
            .map(|message| message.why.as_str())
            .collect();
        assert_eq!(why, ["Sent later", "Not sent: claude did not start"]);
        assert_eq!(view.chip.count, 3);
        assert_eq!(
            view.chip.next,
            format::scheduled_time(at(MONDAY + 2 * HOUR), now()),
            "a failed message has no next time"
        );
        assert_eq!(schedules(&state, AgentId::new(9), now()), None);
        assert_eq!(
            schedules(&state, AgentId::new(2), now()).map(|view| view.chip.count),
            Some(1)
        );
    }

    /// A task with no run left schedules nothing, and a task's waiting prompt names the task.
    #[test]
    fn a_task_without_a_next_run_counts_none_and_a_tasks_prompt_names_it() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        let mut done = task(1, to_agent(1), MONDAY);
        done.next_run = None;
        tasks::changed(&mut state, MACHINE, vec![done]);
        let none_left = schedules(&state, AgentId::new(1), now());
        if let Some(entry) = state.agents.get_mut(&AgentId::new(1)) {
            entry.details = Loadable::Loaded(AgentDetails {
                scheduled_prompts: vec![ScheduledPrompt {
                    task: Some(RunOf {
                        task: TaskId::new(1),
                        name: "Deps update".to_owned(),
                    }),
                    ..scheduled(1, MONDAY + HOUR, None)
                }],
                ..AgentDetails::default()
            });
        }

        let view = schedules(&state, AgentId::new(1), now()).unwrap();

        assert_eq!(none_left, None, "a task with no run left");
        assert!(view.tasks.is_empty());
        let why: Vec<&str> = view
            .messages
            .iter()
            .map(|message| message.why.as_str())
            .collect();
        assert_eq!(why, ["From Deps update"]);
    }

    #[test]
    fn an_agent_without_schedules_shows_no_chip_and_a_run_names_its_task() {
        let mut run = summary(2, AgentStatus::Idle);
        run.task = Some(TaskId::new(7));
        let mut state = state_with(vec![summary(1, AgentStatus::Idle), run]);
        tasks::changed(&mut state, MACHINE, vec![task(7, to_agent(9), MONDAY)]);

        assert_eq!(schedules(&state, AgentId::new(1), now()), None);
        assert_eq!(run_chip(&state, AgentId::new(1)), None);
        assert_eq!(
            run_chip(&state, AgentId::new(2)).and_then(|chip| chip.name),
            Some("Task 7".to_owned())
        );
        tasks::changed(&mut state, MACHINE, Vec::new());
        assert_eq!(
            run_chip(&state, AgentId::new(2)).map(|chip| chip.full()),
            Some("Run of a task".to_owned()),
            "a deleted task leaves the chip without its name"
        );
    }

    /// The chip of a run whose task the app does not know says why it opens nothing.
    #[test]
    fn a_run_of_an_unknown_task_says_why_it_does_not_open() {
        let mut run = summary(2, AgentStatus::Idle);
        run.task = Some(TaskId::new(7));
        let mut state = state_with(vec![run]);
        let mut drafts = Drafts::default();
        let reported = |state: &AppState| state.ui.errors.last().map(|note| note.text.clone());

        open_run_task(&mut state, &mut drafts, AgentId::new(2), now());
        let unlisted = reported(&state);
        tasks::changed(&mut state, MACHINE, Vec::new());
        open_run_task(&mut state, &mut drafts, AgentId::new(2), now());
        let deleted = reported(&state);

        assert_eq!(
            unlisted.as_deref(),
            Some("The tasks of this machine are not loaded yet: try again.")
        );
        assert_eq!(
            deleted.as_deref(),
            Some("The task of this run no longer exists.")
        );
    }
}
