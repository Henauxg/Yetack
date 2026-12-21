//! The task page's head, with the task's state, and its Runs tab, with the task's last runs.

use cockpit_protocol::{AgentId, ItemBody, MessageOrigin, RunOutcome, RunsIn, Task, TaskRun};

use std::time::SystemTime;

use super::app_state::AppState;
use super::drafts::Drafts;
use super::requests::Outgoing;
use super::send_later::Pending;
use super::tasks::{self, AfterSave, TaskForm, TaskKey, TaskTab};
use super::ui_state::{Dialog, RevealPlace};
use super::{actions, chat_reveal};
use crate::format;

/// The page's head: the task's name and state, and whether its buttons take a click.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskHead {
    pub name: String,
    /// `None` for a new task, which has no state yet, and for a task its machine does not list.
    pub status: Option<HeadStatus>,
    /// A request about the task is on its way: Run now and Pause wait.
    pub busy: bool,
    /// How many runs the task keeps, for the Runs tab.
    pub runs: usize,
}

/// A saved task's state, under its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeadStatus {
    /// Its next run, `None` when no run is left, as after a single run.
    Active {
        next: Option<String>,
    },
    Paused {
        because: Option<String>,
    },
}

impl HeadStatus {
    /// "Active · next run Wed 16 Dec 14:00", "Paused: its agent was closed".
    pub fn text(&self) -> String {
        match self {
            Self::Active { next: Some(next) } => format!("Active \u{b7} next run {next}"),
            Self::Active { next: None } => "Active \u{b7} no run left".to_owned(),
            Self::Paused {
                because: Some(because),
            } => format!("Paused: {because}"),
            Self::Paused { because: None } => "Paused".to_owned(),
        }
    }

    pub fn is_paused(&self) -> bool {
        matches!(self, Self::Paused { .. })
    }
}

/// The head of the page that shows `form`.
pub fn head(state: &AppState, form: &TaskForm) -> TaskHead {
    let key = form.task.map(|task| TaskKey {
        machine: form.machine,
        task,
    });
    let task = key.and_then(|key| tasks::task(state, key));
    let Some((key, task)) = key.zip(task) else {
        let name = if form.task.is_some() {
            "Scheduled task"
        } else {
            "New task"
        };
        return TaskHead {
            name: name.to_owned(),
            status: None,
            busy: false,
            runs: 0,
        };
    };
    let status = if task.paused {
        HeadStatus::Paused {
            because: task.paused_because.clone(),
        }
    } else {
        HeadStatus::Active {
            next: task.next_run.and_then(format::day_and_time),
        }
    };
    TaskHead {
        name: task.spec.name.clone(),
        status: Some(status),
        busy: state.ui.pending.contains(&Pending::Task(key)),
        runs: runs(task).len(),
    }
}

/// The task's runs, newest first. A daemon that predates them gives the last run alone.
fn runs(task: &Task) -> &[TaskRun] {
    if task.runs.is_empty() {
        task.last_run.as_slice()
    } else {
        &task.runs
    }
}

/// "Run now" in the head of the saved task `key`'s page: it runs at once, unless the page holds
/// changes not saved, which open a dialog that asks what to run.
pub fn run_now(state: &mut AppState, drafts: &Drafts, key: TaskKey) -> Option<Outgoing> {
    let differs = tasks::form(state, TaskTab::Saved(key))
        .is_some_and(|form| tasks::form_differs(state, drafts, form));
    if differs {
        state.ui.dialog = Some(Dialog::RunTaskNow(key));
        return None;
    }
    tasks::run_now(state, key)
}

/// What the dialog of "Run now" over changes not saved shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunNowDialog {
    /// "Run "Deps update" now?"
    pub title: String,
    /// Why the changes cannot be saved, which greys "Save and run".
    pub refusal: Option<String>,
}

/// The dialog of the task `key`, `None` once its page or its task is gone.
pub fn run_now_dialog(
    state: &AppState,
    drafts: &Drafts,
    key: TaskKey,
    now: SystemTime,
) -> Option<RunNowDialog> {
    let form = tasks::form(state, TaskTab::Saved(key))?;
    let task = tasks::task(state, key)?;
    Some(RunNowDialog {
        title: format!("Run \u{201c}{}\u{201d} now?", task.spec.name),
        refusal: tasks::save_refusal(state, drafts, form, now),
    })
}

/// "Run the saved version": the task runs as the daemon keeps it, and the page keeps its changes.
pub fn run_saved(state: &mut AppState, key: TaskKey) -> Option<Outgoing> {
    state.ui.close_dialog();
    tasks::run_now(state, key)
}

/// "Save and run": the save goes, and the run follows once the daemon kept the task. A form that
/// would be refused keeps the dialog, whose button is greyed.
pub fn save_and_run(
    state: &mut AppState,
    drafts: &Drafts,
    key: TaskKey,
    now: SystemTime,
) -> Option<Outgoing> {
    let form = tasks::form(state, TaskTab::Saved(key))?;
    if tasks::save_refusal(state, drafts, form, now).is_some() {
        return None;
    }
    state.ui.close_dialog();
    tasks::save(state, drafts, TaskTab::Saved(key), AfterSave::RunNow, now)
}

/// A row of the Runs tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRow {
    /// "Tue 15 Dec 14:00".
    pub when: String,
    pub outcome: RunRowOutcome,
    /// The agent "Show" opens, while it exists.
    pub show: Option<AgentId>,
}

/// How a run went, as its row says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunRowOutcome {
    /// The prompt went to an existing agent, by its title.
    Sent {
        to: String,
    },
    /// The run started a new agent, by its title.
    Started {
        agent: String,
    },
    Skipped {
        reason: String,
    },
    NotSent {
        reason: String,
    },
}

impl RunRowOutcome {
    /// "Sent to Renew the certificates", "Skipped: the agent was working".
    pub fn text(&self) -> String {
        match self {
            Self::Sent { to } => format!("Sent to {to}"),
            Self::Started { agent } => format!("Started {agent}"),
            Self::Skipped { reason } => format!("Skipped: {reason}"),
            Self::NotSent { reason } => format!("Not sent: {reason}"),
        }
    }
}

/// What a run's row names in place of an agent that was closed since.
const AGENT_GONE: &str = "an agent closed since";

/// The rows of the task `key`'s runs, newest first.
pub fn run_rows(state: &AppState, key: TaskKey) -> Vec<RunRow> {
    let Some(task) = tasks::task(state, key) else {
        return Vec::new();
    };
    let target = match task.spec.runs_in {
        RunsIn::Agent { agent, .. } => Some(agent),
        RunsIn::NewAgent { .. } => None,
    };
    runs(task)
        .iter()
        .map(|run| {
            let when = format::day_and_time(run.at).unwrap_or_default();
            let (outcome, show) = match &run.outcome {
                RunOutcome::Started { agent } => {
                    let entry = state.agents.get(agent);
                    let title = entry.map_or_else(
                        || AGENT_GONE.to_owned(),
                        |entry| entry.summary.title.clone(),
                    );
                    // The agent's own record says whether the run started it, whatever the task
                    // does now.
                    let started = match entry {
                        Some(entry) => entry.summary.task == Some(key.task),
                        None => target.is_none(),
                    };
                    let outcome = if started {
                        RunRowOutcome::Started { agent: title }
                    } else {
                        RunRowOutcome::Sent { to: title }
                    };
                    (outcome, entry.map(|_| *agent))
                }
                RunOutcome::Skipped { reason } => (
                    RunRowOutcome::Skipped {
                        reason: reason.clone(),
                    },
                    None,
                ),
                RunOutcome::Failed { reason } => (
                    RunRowOutcome::NotSent {
                        reason: reason.clone(),
                    },
                    target.filter(|agent| state.agents.contains_key(agent)),
                ),
            };
            RunRow {
                when,
                outcome,
                show,
            }
        })
        .collect()
}

/// "Show" on the run at `index`: selects its agent, and scrolls its chat to the message the run
/// sent when the chat holds it.
pub fn show_run(state: &mut AppState, key: TaskKey, index: usize) {
    let Some(row) = run_rows(state, key).into_iter().nth(index) else {
        return;
    };
    let Some(agent) = row.show else {
        return;
    };
    // A run's message went at or after its time, and before the next run's.
    let bounds = tasks::task(state, key).and_then(|task| {
        let runs = runs(task);
        let run = runs.get(index)?;
        let sent = matches!(run.outcome, RunOutcome::Started { .. });
        let newer = index.checked_sub(1).and_then(|newer| runs.get(newer));
        sent.then_some((run.at, newer.map(|newer| newer.at)))
    });
    actions::select_agent(state, agent);
    let Some((from, until)) = bounds else {
        return;
    };
    let message = state.agents.get(&agent).and_then(|entry| {
        entry.transcript.items().find_map(|item| {
            let ItemBody::UserMessage(message) = &item.body else {
                return None;
            };
            let from_task = matches!(
                &message.origin,
                Some(MessageOrigin::Task { task, .. }) if *task == key.task
            );
            let in_run = message
                .sent_at
                .is_none_or(|sent| sent >= from && until.is_none_or(|until| sent < until));
            (item.parent.is_none() && from_task && in_run).then_some(item.id)
        })
    });
    if let Some(item) = message {
        chat_reveal::reveal(state, agent, item, RevealPlace::Top);
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::SystemTime;

    use cockpit_protocol::{
        AgentStatus, AgentWorks, HistoryPage, ItemId, KeepRuns, LastRunWorks, MissedRun,
        OlderItems, ProfileId, Schedule, TaskId, TaskSpec, TaskTime, TaskZone, Timestamp,
        TranscriptItem, UserMessage,
    };

    use cockpit_protocol::{
        Base64, Effort, Image, ImageMediaType, PermissionMode, Request, TaskParams,
    };

    use super::*;
    use crate::state::fixtures::{MACHINE, state_with, summary};
    use crate::state::folder_field::FieldOwner;
    use crate::state::pages::TaskTab;
    use crate::state::tasks::{Place, TaskSection};
    use crate::state::{Drafts, Purpose};

    const MONDAY: u64 = 1_797_238_800_000;
    const DAY: u64 = 86_400_000;

    fn at(millis: u64) -> Timestamp {
        Timestamp::from_unix_millis(millis)
    }

    fn key(task: u32) -> TaskKey {
        TaskKey {
            machine: MACHINE,
            task: TaskId::new(task),
        }
    }

    fn task(id: u32, runs_in: RunsIn, runs: Vec<TaskRun>) -> Task {
        Task {
            id: TaskId::new(id),
            spec: TaskSpec {
                name: "Check the certificates".to_owned(),
                prompt: "Check when the certificates expire.".to_owned(),
                model: None,
                effort: None,
                mode: None,
                runs_in,
                when: Schedule::Daily {
                    time: TaskTime::new(14, 0),
                },
                zone: TaskZone {
                    name: Some("UTC".to_owned()),
                    offset_seconds: 0,
                },
                if_missed: MissedRun::RunOnce,
            },
            paused: false,
            paused_because: None,
            next_run: Some(at(MONDAY + DAY)),
            last_run: runs.first().cloned(),
            runs,
            image_count: 0,
        }
    }

    fn run(day: u64, outcome: RunOutcome) -> TaskRun {
        TaskRun {
            at: at(MONDAY - day * DAY),
            outcome,
        }
    }

    fn new_agent() -> RunsIn {
        RunsIn::NewAgent {
            profile: ProfileId::DEFAULT,
            folder: PathBuf::from("/work/shop"),
            if_last_run_works: LastRunWorks::Skip,
            keep: KeepRuns::All,
        }
    }

    #[test]
    fn a_run_row_says_where_the_prompt_went_and_why_a_run_did_not_go() {
        let mut started = summary(2, AgentStatus::Idle);
        started.title = "Check the certificates, Sun 13 Dec".to_owned();
        started.task = Some(TaskId::new(1));
        let mut state = state_with(vec![summary(1, AgentStatus::Idle), started]);
        let to_agent = RunsIn::Agent {
            agent: AgentId::new(1),
            if_agent_works: AgentWorks::SendAfterTurn,
        };
        let sent = |agent: u32| RunOutcome::Started {
            agent: AgentId::new(agent),
        };
        tasks::changed(
            &mut state,
            MACHINE,
            vec![
                task(
                    1,
                    to_agent,
                    vec![
                        run(1, sent(1)),
                        run(2, sent(2)),
                        run(
                            3,
                            RunOutcome::Skipped {
                                reason: "the agent was working".to_owned(),
                            },
                        ),
                        run(
                            4,
                            RunOutcome::Failed {
                                reason: "the agent did not start".to_owned(),
                            },
                        ),
                        run(5, sent(9)),
                    ],
                ),
                task(2, new_agent(), vec![run(1, sent(9))]),
            ],
        );

        let rows = run_rows(&state, key(1));

        let texts: Vec<String> = rows.iter().map(|row| row.outcome.text()).collect();
        assert_eq!(
            texts,
            [
                "Sent to Agent 1",
                "Started Check the certificates, Sun 13 Dec",
                "Skipped: the agent was working",
                "Not sent: the agent did not start",
                "Sent to an agent closed since",
            ]
        );
        let shown: Vec<Option<u32>> = rows.iter().map(|row| row.show.map(AgentId::get)).collect();
        assert_eq!(shown, [Some(1), Some(2), None, Some(1), None]);
        assert_eq!(
            rows[0].when,
            format::day_and_time(at(MONDAY - DAY)).unwrap()
        );
        assert_eq!(
            run_rows(&state, key(2))[0].outcome.text(),
            "Started an agent closed since",
            "a task of new agents started the agent that is gone"
        );
    }

    /// "Show" selects the agent the run sent its prompt to, and scrolls to that message.
    #[test]
    fn show_opens_the_runs_agent_at_the_message_it_sent() {
        let mut state = state_with(vec![
            summary(1, AgentStatus::Idle),
            summary(2, AgentStatus::Idle),
        ]);
        let from_task = |id: u32, sent: u64| TranscriptItem {
            id: ItemId::new(id),
            parent: None,
            body: ItemBody::UserMessage(UserMessage {
                text: "Check when the certificates expire.".to_owned(),
                images: Vec::new(),
                sent_at: Some(at(sent)),
                origin: Some(MessageOrigin::Task {
                    task: TaskId::new(1),
                    name: "Check the certificates".to_owned(),
                }),
            }),
        };
        if let Some(entry) = state.agents.get_mut(&AgentId::new(1)) {
            entry.transcript.merge_page(HistoryPage {
                items: vec![from_task(4, MONDAY - 2 * DAY), from_task(9, MONDAY - DAY)],
                older_items: OlderItems::None,
                ancestors: Vec::new(),
            });
        }
        let to_agent = RunsIn::Agent {
            agent: AgentId::new(1),
            if_agent_works: AgentWorks::SendAfterTurn,
        };
        let sent = RunOutcome::Started {
            agent: AgentId::new(1),
        };
        tasks::changed(
            &mut state,
            MACHINE,
            vec![task(1, to_agent, vec![run(1, sent.clone()), run(2, sent)])],
        );

        show_run(&mut state, key(1), 0);

        assert_eq!(state.ui.selected, Some(AgentId::new(1)));
        let revealed = state
            .ui
            .chat_reveal
            .map(|reveal| (reveal.agent, reveal.item));
        assert_eq!(revealed, Some((AgentId::new(1), ItemId::new(9))));
    }

    /// A run that sent nothing, or whose message the chat does not hold, never shows the message
    /// of a later run.
    #[test]
    fn show_reveals_no_later_runs_message() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        if let Some(entry) = state.agents.get_mut(&AgentId::new(1)) {
            entry.transcript.merge_page(HistoryPage {
                items: vec![TranscriptItem {
                    id: ItemId::new(9),
                    parent: None,
                    body: ItemBody::UserMessage(UserMessage {
                        text: "Check when the certificates expire.".to_owned(),
                        images: Vec::new(),
                        sent_at: Some(at(MONDAY - DAY)),
                        origin: Some(MessageOrigin::Task {
                            task: TaskId::new(1),
                            name: "Check the certificates".to_owned(),
                        }),
                    }),
                }],
                older_items: OlderItems::None,
                ancestors: Vec::new(),
            });
        }
        let to_agent = RunsIn::Agent {
            agent: AgentId::new(1),
            if_agent_works: AgentWorks::SendAfterTurn,
        };
        let sent = RunOutcome::Started {
            agent: AgentId::new(1),
        };
        let failed = RunOutcome::Failed {
            reason: "the agent did not start".to_owned(),
        };
        tasks::changed(
            &mut state,
            MACHINE,
            vec![task(
                1,
                to_agent,
                vec![run(1, sent.clone()), run(2, failed), run(3, sent)],
            )],
        );

        show_run(&mut state, key(1), 1);
        let after_failed = state.ui.chat_reveal.map(|reveal| reveal.item);
        show_run(&mut state, key(1), 2);
        let after_unloaded = state.ui.chat_reveal.map(|reveal| reveal.item);

        assert_eq!(state.ui.selected, Some(AgentId::new(1)));
        assert_eq!(after_failed, None, "a run that sent nothing");
        assert_eq!(after_unloaded, None, "a run whose message is not loaded");
    }

    #[test]
    fn the_head_gives_the_state_and_a_new_task_has_none_and_no_runs_tab() {
        let mut state = state_with(Vec::new());
        let mut paused = task(2, new_agent(), Vec::new());
        paused.paused = true;
        paused.paused_because = Some("its agent was closed".to_owned());
        let mut older = task(3, new_agent(), Vec::new());
        older.last_run = Some(run(
            1,
            RunOutcome::Skipped {
                reason: "the machine was off at that time".to_owned(),
            },
        ));
        tasks::changed(
            &mut state,
            MACHINE,
            vec![
                task(
                    1,
                    new_agent(),
                    vec![run(
                        1,
                        RunOutcome::Skipped {
                            reason: "the last run still works".to_owned(),
                        },
                    )],
                ),
                paused,
                older,
            ],
        );
        let mut drafts = Drafts::default();
        let head_of = |state: &mut AppState, drafts: &mut Drafts, id: u32| {
            tasks::open_task(state, drafts, key(id), SystemTime::UNIX_EPOCH);
            let tab = TaskTab::Saved(key(id));
            tasks::show_section(state, tab, TaskSection::Runs);
            let form = tasks::form(state, tab).unwrap();
            (head(state, form), form.section)
        };

        let (active, section) = head_of(&mut state, &mut drafts, 1);
        let (paused, _) = head_of(&mut state, &mut drafts, 2);
        let (older, _) = head_of(&mut state, &mut drafts, 3);
        tasks::open_new(&mut state, &mut drafts, SystemTime::UNIX_EPOCH);
        tasks::show_section(&mut state, TaskTab::New, TaskSection::Runs);
        let new = tasks::form(&state, TaskTab::New).unwrap();

        assert_eq!(active.name, "Check the certificates");
        assert_eq!(
            active.status.map(|status| status.text()),
            Some(format!(
                "Active \u{b7} next run {}",
                format::day_and_time(at(MONDAY + DAY)).unwrap()
            ))
        );
        assert_eq!((active.runs, section), (1, TaskSection::Runs));
        assert_eq!(
            paused.status.map(|status| status.text()),
            Some("Paused: its agent was closed".to_owned())
        );
        assert_eq!(older.runs, 1, "an older daemon's last run counts");
        assert_eq!(head(&state, new).status, None);
        assert_eq!(head(&state, new).name, "New task");
        assert_eq!(new.section, TaskSection::Settings, "a new task has no runs");
    }

    /// A saved task its machine no longer lists, deleted or not listed again yet, is no new task.
    #[test]
    fn the_head_of_a_task_no_longer_listed_names_no_new_task() {
        let mut state = state_with(Vec::new());
        tasks::changed(&mut state, MACHINE, vec![task(1, new_agent(), Vec::new())]);
        let mut drafts = Drafts::default();
        tasks::open_task(&mut state, &mut drafts, key(1), SystemTime::UNIX_EPOCH);
        tasks::changed(&mut state, MACHINE, Vec::new());

        let form = tasks::form(&state, TaskTab::Saved(key(1))).unwrap();
        let head = head(&state, form);

        assert_eq!(head.name, "Scheduled task");
        assert_eq!(head.status, None);
    }

    fn monday() -> SystemTime {
        SystemTime::UNIX_EPOCH + std::time::Duration::from_millis(MONDAY)
    }

    /// A state that lists task 1, which runs in a new agent, with its page open.
    fn page_open() -> (AppState, Drafts) {
        let mut state = state_with(Vec::new());
        tasks::changed(&mut state, MACHINE, vec![task(1, new_agent(), Vec::new())]);
        let mut drafts = Drafts::default();
        tasks::open_task(&mut state, &mut drafts, key(1), monday());
        (state, drafts)
    }

    fn differs(state: &AppState, drafts: &Drafts) -> bool {
        let form = tasks::form(state, TaskTab::Saved(key(1))).unwrap();
        tasks::form_differs(state, drafts, form)
    }

    #[test]
    fn a_page_differs_from_its_task_once_a_setting_changes() {
        let (mut state, mut drafts) = page_open();
        let tab = TaskTab::Saved(key(1));
        let untouched = differs(&state, &drafts);

        drafts.task_mut(tab).name = "Check the certificates ".to_owned();
        let trailing_space = differs(&state, &drafts);
        drafts.task_mut(tab).prompt.text.push_str(" Then report.");
        let prompt = differs(&state, &drafts);
        drafts.task_mut(tab).prompt.text = "Check when the certificates expire.".to_owned();
        tasks::type_time(&mut state, tab, "25:00".to_owned());
        let bad_time = differs(&state, &drafts);
        tasks::type_time(&mut state, tab, "14:00".to_owned());
        tasks::with_form(&mut state, tab, |form| form.keep = KeepRuns::LastFive);
        let rule = differs(&state, &drafts);
        tasks::with_form(&mut state, tab, |form| form.keep = KeepRuns::All);
        let back = differs(&state, &drafts);

        assert!(!untouched);
        assert!(!trailing_space, "the save trims the name");
        assert!(prompt);
        assert!(bad_time);
        assert!(rule);
        assert!(!back, "the same settings again hold no change");
    }

    #[test]
    fn each_setting_a_save_sends_makes_the_page_differ() {
        fn tab() -> TaskTab {
            TaskTab::Saved(key(1))
        }
        fn form_change(change: fn(&mut TaskForm)) -> impl Fn(&mut AppState, &mut Drafts) {
            move |state, _| tasks::with_form(state, tab(), change)
        }
        let differs_after = |change: &dyn Fn(&mut AppState, &mut Drafts)| {
            let (mut state, mut drafts) = page_open();
            change(&mut state, &mut drafts);
            differs(&state, &drafts)
        };
        let image = Image {
            media_type: ImageMediaType::Png,
            data: Base64::new("iVBORw0KGgo=".to_owned()),
        };
        let added = image.clone();

        let model = differs_after(&form_change(|form| form.model = Some("opus".to_owned())));
        let effort = differs_after(&form_change(|form| form.effort = Some(Effort::High)));
        let mode = differs_after(&form_change(|form| form.mode = Some(PermissionMode::Plan)));
        let profile = differs_after(&form_change(|form| form.profile = ProfileId::new(2)));
        let started = differs_after(&form_change(|form| {
            form.if_last_run_works = LastRunWorks::RunAnyway;
        }));
        let missed = differs_after(&form_change(|form| form.if_missed = MissedRun::Skip));
        let agent = differs_after(&form_change(|form| {
            form.place = Place::Agent;
            form.agent = Some(AgentId::new(1));
        }));
        let folder = differs_after(&|_, drafts| {
            drafts.folder_mut(FieldOwner::Task(tab())).text = "/work/blog".to_owned();
        });
        let folder_spaces = differs_after(&|_, drafts| {
            drafts.folder_mut(FieldOwner::Task(tab())).text = " /work/shop ".to_owned();
        });
        let images = differs_after(&move |state, drafts| {
            tasks::add_image(state, drafts, tab(), image.clone()).unwrap();
        });
        let (mut state, mut drafts) = (state_with(Vec::new()), Drafts::default());
        let mut with_images = task(1, new_agent(), Vec::new());
        with_images.image_count = 2;
        tasks::changed(&mut state, MACHINE, vec![with_images]);
        tasks::open_task(&mut state, &mut drafts, key(1), monday());
        let loading = differs(&state, &drafts);
        drafts.task_mut(tab()).prompt.images.push(added);
        let added_while_loading = differs(&state, &drafts);

        assert!(model && effort && mode, "{model} {effort} {mode}");
        assert!(profile && started && missed, "{profile} {started} {missed}");
        assert!(agent && folder && images, "{agent} {folder} {images}");
        assert!(!folder_spaces, "the save trims the folder");
        assert!(!loading, "the task's own images stay with the daemon");
        assert!(added_while_loading);
    }

    /// The page compares its images with the task's as they loaded: an edit that ends where it
    /// started holds no change, and another image of the same size does.
    #[test]
    fn images_back_where_they_were_hold_no_change() {
        let png = |data: &str| Image {
            media_type: ImageMediaType::Png,
            data: Base64::new(data.to_owned()),
        };
        let tab = TaskTab::Saved(key(1));
        let (mut state, mut drafts) = (state_with(Vec::new()), Drafts::default());
        let mut with_image = task(1, new_agent(), Vec::new());
        with_image.image_count = 1;
        tasks::changed(&mut state, MACHINE, vec![with_image]);
        tasks::open_task(&mut state, &mut drafts, key(1), monday());
        tasks::images_answered(
            &mut state,
            &mut drafts,
            key(1),
            tasks::ImagesAnswer::Images(vec![png("iVBORw0KGgo=")]),
        );
        let loaded = differs(&state, &drafts);

        tasks::add_image(&mut state, &mut drafts, tab, png("R0lGODlhAQ==")).unwrap();
        tasks::remove_image(&mut state, &mut drafts, tab, 1);
        let added_then_removed = differs(&state, &drafts);
        tasks::remove_image(&mut state, &mut drafts, tab, 0);
        tasks::add_image(&mut state, &mut drafts, tab, png("iVBORw0KGgp=")).unwrap();
        let replaced = differs(&state, &drafts);

        assert!(!loaded);
        assert!(!added_then_removed, "the images are back where they were");
        assert!(replaced, "another image of the same size");
    }

    #[test]
    fn run_now_runs_at_once_without_changes_and_asks_with_them() {
        let (mut state, mut drafts) = page_open();

        let at_once = run_now(&mut state, &drafts, key(1)).map(|outgoing| outgoing.request);
        tasks::action_answered(&mut state, key(1), None);
        drafts.task_mut(TaskTab::Saved(key(1))).name = "Renew the certificates".to_owned();
        let asked = run_now(&mut state, &drafts, key(1));

        assert_eq!(
            at_once,
            Some(Request::TasksRunNow(TaskParams {
                task: TaskId::new(1)
            }))
        );
        assert_eq!(asked, None);
        assert_eq!(state.ui.dialog, Some(Dialog::RunTaskNow(key(1))));
        let dialog = run_now_dialog(&state, &drafts, key(1), monday()).unwrap();
        assert_eq!(
            dialog.title,
            "Run \u{201c}Check the certificates\u{201d} now?"
        );
        assert_eq!(dialog.refusal, None);
    }

    #[test]
    fn the_saved_version_runs_and_the_page_keeps_its_changes() {
        let (mut state, mut drafts) = page_open();
        drafts.task_mut(TaskTab::Saved(key(1))).name = "Renew the certificates".to_owned();
        run_now(&mut state, &drafts, key(1));

        let sent = run_saved(&mut state, key(1)).map(|outgoing| outgoing.request);

        assert_eq!(
            sent,
            Some(Request::TasksRunNow(TaskParams {
                task: TaskId::new(1)
            }))
        );
        assert_eq!(state.ui.dialog, None);
        assert!(differs(&state, &drafts));
    }

    #[test]
    fn save_and_run_runs_once_the_save_is_kept_and_nothing_after_a_refusal() {
        let (mut state, mut drafts) = page_open();
        let tab = TaskTab::Saved(key(1));
        drafts.task_mut(tab).name = "Renew the certificates".to_owned();
        run_now(&mut state, &drafts, key(1));

        let save = save_and_run(&mut state, &drafts, key(1), monday()).unwrap();
        let refused = save.clone();
        tasks::saved(
            &mut state,
            MACHINE,
            tab,
            AfterSave::RunNow,
            tasks::SaveAnswer::Refused("no task 1".to_owned()),
        );
        let after_refusal = state.ui.tasks.runs_to_send.clone();
        let error = tasks::form(&state, tab).and_then(|form| form.error.clone());
        tasks::with_form(&mut state, tab, |form| {
            form.saving = Some(AfterSave::RunNow)
        });
        tasks::saved(
            &mut state,
            MACHINE,
            tab,
            AfterSave::RunNow,
            tasks::SaveAnswer::Saved(TaskId::new(1)),
        );

        assert!(matches!(save.request, Request::TasksSave(_)));
        assert_eq!(
            refused.purpose,
            Purpose::TaskSaved {
                then: AfterSave::RunNow,
                tab
            }
        );
        assert_eq!(state.ui.dialog, None);
        assert!(after_refusal.is_empty(), "a refused save runs nothing");
        assert_eq!(error, Some("No task 1.".to_owned()));
        assert_eq!(state.ui.tasks.runs_to_send, [key(1)]);
    }

    /// The head's Run now shows on the Runs tab too, while a refusal shows on Settings alone.
    #[test]
    fn a_save_refused_from_the_runs_tab_shows_the_settings_and_its_reason() {
        let (mut state, mut drafts) = page_open();
        let tab = TaskTab::Saved(key(1));
        drafts.task_mut(tab).name = "Renew the certificates".to_owned();
        tasks::show_section(&mut state, tab, TaskSection::Runs);
        run_now(&mut state, &drafts, key(1));
        save_and_run(&mut state, &drafts, key(1), monday());

        tasks::saved(
            &mut state,
            MACHINE,
            tab,
            AfterSave::RunNow,
            tasks::SaveAnswer::Refused("no task 1".to_owned()),
        );

        let form = tasks::form(&state, tab).unwrap();
        assert_eq!(form.section, TaskSection::Settings);
        assert_eq!(form.error, Some("No task 1.".to_owned()));
    }

    #[test]
    fn changes_that_cannot_be_saved_grey_save_and_run() {
        let (mut state, mut drafts) = page_open();
        drafts.task_mut(TaskTab::Saved(key(1))).prompt.text = "  ".to_owned();
        run_now(&mut state, &drafts, key(1));

        let dialog = run_now_dialog(&state, &drafts, key(1), monday()).unwrap();
        let save = save_and_run(&mut state, &drafts, key(1), monday());

        assert_eq!(
            dialog.refusal,
            Some("Write the prompt the task sends.".to_owned())
        );
        assert_eq!(save, None);
        assert_eq!(
            state.ui.dialog,
            Some(Dialog::RunTaskNow(key(1))),
            "the dialog stays for another choice"
        );
    }
}
