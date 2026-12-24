//! The demo's scheduled tasks: a nightly task on the server whose last run needs you, a task that
//! sends its prompt to an existing agent, a paused one, and two on this computer, one of which
//! sends to the selected agent. Their runs went, were skipped and failed. The messages they sent,
//! and one sent later, show in the chat. The daemons would keep them: the demo answers their
//! requests from the state.

use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use cockpit_app::machine::MachineId;
use cockpit_app::sample::{self, FAILING_TEST_PNG, PARSER_FOLDER, SummaryParts};
use cockpit_app::state::tasks::{self, TaskListing};
use cockpit_app::state::{AgentEntry, AppState};
use cockpit_client::RequestError;
use cockpit_protocol::{
    AgentId, AgentStatus, AgentWorks, AllowOnce, AnswerState, Approval, Base64, ErrorCode,
    HistoryPage, Image, ImageMediaType, ItemBody, KeepRuns, LastRunWorks, MAX_RUN_HISTORY,
    MessageOrigin, MissedRun, OlderItems, PendingId, Position, ProfileId, Request, ResponseBody,
    RunOutcome, RunsIn, Schedule, SendTrigger, Task, TaskId, TaskRun, TaskSpec, TaskTime,
    Timestamp, Weekday,
};
use jiff::tz::TimeZone;
use serde_json::Value;

use super::{SERVER, SERVER_FOLDER, refused, server_session};
use crate::local;

/// The server's agents that a run of the nightly task started, after its three own.
const RUN_AGENTS: [u32; 2] = [4, 5];
/// The server's agent the error triage task sends its prompt to.
pub(super) const TRIAGE_AGENT: u32 = 3;
/// The server's task that triages the new errors.
pub(super) const TRIAGE_TASK: u32 = 2;
/// The hour the triage task runs, every day.
const TRIAGE_HOUR: u8 = 9;
const TRIAGE_NAME: &str = "Triage the new errors";
const TRIAGE_PROMPT: &str = "Look at the errors the invoice service logged since your last check. Say which ones are new, find the cause of each, and fix what is safe to fix on a branch.";
/// The triage agent's own first message, and its answer, days before the task's runs.
pub(super) const TRIAGE_ASKED: &str =
    "Look at the invoice service's error log, and tell me what keeps failing.";
pub(super) const TRIAGE_ANSWER: &str =
    "Most errors are the PDF export timing out on long invoices. The others happened once each.";
/// The server's agent the paused task watches.
const WATCHED_AGENT: u32 = 1;
/// The server's agent that got a message sent later.
const SENT_LATER_AGENT: u32 = 2;
/// This computer's agent the demo selects, which a task of this computer sends to.
const SELECTED_AGENT: u32 = 1;
const DAY: u64 = 24 * 60 * 60;

/// Adds the tasks, and the agents the nightly task's runs started on the server.
pub fn add(state: &mut AppState, now: SystemTime) {
    let zone = tasks::user_zone(now);
    let now_stamp = Timestamp::from_system_time(now).unwrap_or(Timestamp::from_unix_millis(0));
    let task = |id: u32, spec: TaskSpec, last_run: Option<TaskRun>| {
        let next_run = spec.when.next_after(&spec.zone.time_zone(), now_stamp);
        Task {
            id: TaskId::new(id),
            spec,
            paused: false,
            paused_because: None,
            next_run,
            runs: last_run.iter().cloned().collect(),
            last_run,
            image_count: 0,
        }
    };
    let spec = |name: &str, prompt: &str, runs_in: RunsIn, when: Schedule| TaskSpec {
        name: name.to_owned(),
        prompt: prompt.to_owned(),
        model: Some("sonnet".to_owned()),
        effort: None,
        mode: None,
        runs_in,
        when,
        zone: zone.clone(),
        if_missed: MissedRun::RunOnce,
    };
    let new_agent = |folder: &str| RunsIn::NewAgent {
        profile: ProfileId::DEFAULT,
        folder: PathBuf::from(folder),
        if_last_run_works: LastRunWorks::Skip,
        keep: KeepRuns::All,
    };
    // The app gives the server's agents ids of their own, which its tasks then hold.
    let server = |agent: u32| SERVER.app_agent(AgentId::new(agent));
    let existing = |agent: AgentId| RunsIn::Agent {
        agent,
        if_agent_works: AgentWorks::SendAfterTurn,
    };
    let started = |agent: AgentId, seconds_ago: u64| {
        Some(TaskRun {
            at: sample::at(now, seconds_ago),
            outcome: RunOutcome::Started { agent },
        })
    };
    let skipped = |reason: &str, seconds_ago: u64| TaskRun {
        at: sample::at(now, seconds_ago),
        outcome: RunOutcome::Skipped {
            reason: reason.to_owned(),
        },
    };
    let failed = |reason: &str, seconds_ago: u64| TaskRun {
        at: sample::at(now, seconds_ago),
        outcome: RunOutcome::Failed {
            reason: reason.to_owned(),
        },
    };
    let mut nightly = task(
        1,
        spec(
            "Deps update",
            "Update the Rust dependencies that have a new patch or minor version, run `just check`, and commit on a new branch. If a check fails and the fix is not obvious, stop and write what failed.",
            new_agent(SERVER_FOLDER),
            Schedule::Weekly {
                days: vec![
                    Weekday::Monday,
                    Weekday::Tuesday,
                    Weekday::Wednesday,
                    Weekday::Thursday,
                    Weekday::Friday,
                ],
                time: TaskTime::new(2, 0),
            },
        ),
        started(server(RUN_AGENTS[0]), DAY),
    );
    nightly.image_count = 1;
    nightly.runs.extend([
        skipped("the last run still works", 2 * DAY),
        failed(
            "the folder /home/dev/services/invoices did not answer",
            3 * DAY,
        ),
    ]);
    nightly.runs.extend(started(server(RUN_AGENTS[1]), 4 * DAY));
    let triage = task(
        TRIAGE_TASK,
        spec(
            TRIAGE_NAME,
            TRIAGE_PROMPT,
            existing(server(TRIAGE_AGENT)),
            Schedule::Daily {
                time: TaskTime::new(TRIAGE_HOUR, 0),
            },
        ),
        started(server(TRIAGE_AGENT), triage_run_ago(now, 1)),
    );
    let mut triage = triage;
    triage
        .runs
        .extend(started(server(TRIAGE_AGENT), triage_run_ago(now, 2)));
    triage.runs.extend([
        skipped("the machine was off at that time", 3 * DAY),
        failed("the agent did not start", 4 * DAY),
    ]);
    let mut watch = task(
        3,
        spec(
            "Watch the CI of the migration",
            "Look at the CI of the migration branch, and fix what broke since the last look.",
            existing(server(WATCHED_AGENT)),
            Schedule::Hourly {
                every: 1,
                from: TaskTime::new(0, 0),
            },
        ),
        started(server(WATCHED_AGENT), 3 * 60 * 60),
    );
    watch.paused = true;
    watch.next_run = None;
    let sweep = task(
        1,
        spec(
            "Flaky test sweep",
            "Run the test suite 5 times, and list the tests that failed in some runs but not all.",
            new_agent(PARSER_FOLDER),
            Schedule::Weekly {
                days: vec![Weekday::Monday],
                time: TaskTime::new(9, 0),
            },
        ),
        // Its agent was closed since.
        started(AgentId::new(900), 7 * DAY),
    );
    if let Some(known) = state.machines.get_mut(SERVER) {
        known.tasks = TaskListing::Listed(vec![nightly, triage, watch]);
    }
    let ci = task(
        2,
        spec(
            "Check the CI of PR 412",
            "Look at the CI of PR 412. When a job failed, find why and fix it on the branch.",
            existing(AgentId::new(SELECTED_AGENT)),
            Schedule::Hourly {
                every: 1,
                from: TaskTime::new(0, 0),
            },
        ),
        started(AgentId::new(SELECTED_AGENT), 40 * 60),
    );
    if let Some(known) = state.machines.get_mut(local::THIS) {
        known.tasks = TaskListing::Listed(vec![sweep, ci]);
    }
    add_runs(state, now);
    add_sent_messages(state, now);
}

/// The messages the error triage task sent to its agent, and one sent later.
fn add_sent_messages(state: &mut AppState, now: SystemTime) {
    let from_task = |text: &str, seconds_ago: u64| {
        let mut body = sample::user(text);
        if let ItemBody::UserMessage(message) = &mut body {
            message.sent_at = Some(sample::at(now, seconds_ago));
            message.origin = Some(MessageOrigin::Task {
                task: TaskId::new(TRIAGE_TASK),
                name: TRIAGE_NAME.to_owned(),
            });
        }
        body
    };
    let triage = state
        .agents
        .get_mut(&SERVER.app_agent(AgentId::new(TRIAGE_AGENT)));
    if let Some(entry) = triage {
        // The agent's own conversation came days before the task's runs.
        let mut asked = sample::user(TRIAGE_ASKED);
        if let ItemBody::UserMessage(message) = &mut asked {
            message.sent_at = Some(sample::at(now, 5 * DAY));
        }
        entry.transcript.change(sample::item(1, None, asked));
        entry.transcript.change(sample::item(
            2,
            None,
            ItemBody::AssistantText {
                markdown: TRIAGE_ANSWER.to_owned(),
                sent_at: Some(sample::at(now, 5 * DAY - 40)),
            },
        ));
        let check = TRIAGE_PROMPT;
        entry.transcript.merge_page(HistoryPage {
            items: vec![
                sample::item(3, None, from_task(check, triage_run_ago(now, 2))),
                sample::item(4, None, sample::text("2 new errors. The PDF export times out on invoices over 200 lines, because it renders each line on its own: fixed on `fix/pdf-batch`. The other is a customer with no country, which is a data error, not a code one.")),
                sample::item(5, None, from_task(check, triage_run_ago(now, 1))),
                sample::item(6, None, sample::text("1 new error: a payment split in two rounds each part, and the parts add up to a cent less than the total. Fixed on `fix/split-rounding`. The PDF timeout is gone since you merged `fix/pdf-batch`.")),
            ],
            older_items: OlderItems::None,
            ancestors: Vec::new(),
        });
    }
    let slow_query = state
        .agents
        .get_mut(&SERVER.app_agent(AgentId::new(SENT_LATER_AGENT)));
    if let Some(entry) = slow_query {
        let mut later = sample::user("Run the invoice tests again once the index is in.");
        if let ItemBody::UserMessage(message) = &mut later {
            message.sent_at = Some(sample::at(now, 2 * 60));
            message.origin = Some(MessageOrigin::SendLater {
                set_at: sample::at(now, 3 * 60 * 60),
                trigger: SendTrigger::LimitReset,
            });
        }
        entry.transcript.merge_page(HistoryPage {
            items: vec![
                sample::item(3, None, later),
                sample::item(
                    4,
                    None,
                    sample::text("The index is in, and the invoice tests pass."),
                ),
            ],
            older_items: OlderItems::None,
            ancestors: Vec::new(),
        });
    }
}

/// Two runs of the nightly task on the server, below its own agents: yesterday's, on top, waits for
/// an approval.
fn add_runs(state: &mut AppState, now: SystemTime) {
    let runs = [
        (RUN_AGENTS[1], 4 * DAY, AgentStatus::Idle, None, 0),
        (
            RUN_AGENTS[0],
            DAY,
            AgentStatus::NeedsYou,
            Some("Waiting for approval: Bash"),
            1,
        ),
    ];
    for (step, (id, seconds_ago, status, activity, pending)) in (1_u32..).zip(runs) {
        let started = now
            .checked_sub(Duration::from_secs(seconds_ago))
            .unwrap_or(now);
        let title = format!("Deps update, {}", short_day(started));
        let mut summary = sample::summary(
            SummaryParts {
                id,
                title: &title,
                folder: SERVER_FOLDER,
                status,
                activity,
                pending,
                since: Duration::from_secs(seconds_ago - 2 * 60 * 60),
            },
            now,
        );
        summary.session = Some(server_session(SERVER, summary.id));
        summary.id = SERVER.app_agent(summary.id);
        summary.task = Some(TaskId::new(1));
        summary.position = Position::new(step * 256);
        let mut items = vec![
            sample::item(
                1,
                None,
                sample::user(
                    "Update the Rust dependencies that have a new patch or minor version, run `just check`, and commit on a new branch.",
                ),
            ),
            sample::item(
                2,
                None,
                sample::text(
                    "Three crates have a patch release. I update them, then run `just check`.",
                ),
            ),
        ];
        if status == AgentStatus::NeedsYou {
            items.push(sample::item(
                3,
                None,
                ItemBody::Approval(Approval {
                    pending: PendingId::new("demo-run-approval".to_owned()),
                    tool: "Bash".to_owned(),
                    summary: "cargo update -p serde -p tokio -p regex".to_owned(),
                    input: Value::Null,
                    edit: None,
                    reason: Some("Update the three crates with a patch release.".to_owned()),
                    answer: AnswerState::Waiting,
                    tool_call: None,
                    always: Vec::new(),
                    allow_once: AllowOnce::Offered,
                }),
            ));
        }
        sample::date_messages(&mut items, now);
        let mut entry = AgentEntry::new(summary);
        entry.transcript.merge_page(HistoryPage {
            items,
            older_items: OlderItems::None,
            ancestors: Vec::new(),
        });
        state.agents.insert(entry.id(), entry);
    }
}

/// How long ago the triage task's run `days` days before today began: at `TRIAGE_HOUR`, in this
/// computer's time zone.
fn triage_run_ago(now: SystemTime, days: i64) -> u64 {
    let fallback = u64::try_from(days).unwrap_or(0) * DAY;
    let Ok(stamp) = jiff::Timestamp::try_from(now) else {
        return fallback;
    };
    let zone = TimeZone::system();
    let run = zone
        .to_datetime(stamp)
        .date()
        .checked_sub(jiff::Span::new().days(days))
        .and_then(|date| {
            zone.to_timestamp(date.at(i8::try_from(TRIAGE_HOUR).unwrap_or(0), 0, 0, 0))
        });
    run.ok()
        .and_then(|run| u64::try_from(stamp.as_second() - run.as_second()).ok())
        .unwrap_or(fallback)
}

/// "Mon 14 Dec", in this computer's time zone.
fn short_day(moment: SystemTime) -> String {
    jiff::Timestamp::try_from(moment)
        .map(|moment| {
            TimeZone::system()
                .to_datetime(moment)
                .strftime("%a %-d %b")
                .to_string()
        })
        .unwrap_or_default()
}

/// The images of a task's prompt: the nightly task holds last night's failing check.
fn task_images(machine: MachineId, task: TaskId) -> Vec<Image> {
    if machine != SERVER || task != TaskId::new(1) {
        return Vec::new();
    }
    vec![Image {
        media_type: ImageMediaType::Png,
        data: Base64::encode(FAILING_TEST_PNG),
    }]
}

/// What the machine's daemon answers to a task request, `None` for another request.
pub fn answer(
    state: &AppState,
    machine: MachineId,
    request: &Request,
) -> Option<Result<ResponseBody, RequestError>> {
    let listed: &[Task] = state
        .machines
        .get(machine)
        .map_or(&[], |known| known.tasks.tasks());
    let known = |task: TaskId| listed.iter().any(|listed| listed.id == task);
    let no_task = || Err(refused(ErrorCode::NotFound, "The demo has no such task."));
    Some(match request {
        Request::TasksList => Ok(ResponseBody::Tasks {
            tasks: listed.to_vec(),
        }),
        Request::TasksSave(params) => {
            if params.task.is_some_and(|task| !known(task)) {
                return Some(no_task());
            }
            match saved(state, machine, request) {
                Some(task) => Ok(ResponseBody::Task(Box::new(task))),
                None => no_task(),
            }
        }
        Request::TasksRemove(params) | Request::TasksRunNow(params) if !known(params.task) => {
            no_task()
        }
        Request::TasksSetPaused(params) if !known(params.task) => no_task(),
        Request::TasksImages(params) if !known(params.task) => no_task(),
        Request::TasksImages(params) => Ok(ResponseBody::TaskImages {
            images: task_images(machine, params.task),
        }),
        Request::TasksRemove(_) | Request::TasksRunNow(_) | Request::TasksSetPaused(_) => {
            Ok(ResponseBody::Done)
        }
        _ => return None,
    })
}

/// The task `tasks.save` keeps: a new one takes the next id.
fn saved(state: &AppState, machine: MachineId, request: &Request) -> Option<Task> {
    let Request::TasksSave(params) = request else {
        return None;
    };
    let listed = state.machines.get(machine)?.tasks.tasks();
    let id = params.task.unwrap_or_else(|| {
        let highest = listed.iter().map(|task| task.id.get()).max().unwrap_or(0);
        TaskId::new(highest + 1)
    });
    let before = listed.iter().find(|task| task.id == id);
    let now = Timestamp::from_system_time(SystemTime::now())?;
    let paused = before.is_some_and(|task| task.paused);
    let next_run = (!paused)
        .then(|| {
            params
                .spec
                .when
                .next_after(&params.spec.zone.time_zone(), now)
        })
        .flatten();
    Some(Task {
        id,
        spec: params.spec.clone(),
        paused,
        paused_because: before.and_then(|task| task.paused_because.clone()),
        next_run,
        last_run: before.and_then(|task| task.last_run.clone()),
        runs: before.map(|task| task.runs.clone()).unwrap_or_default(),
        image_count: params.images.as_ref().map_or_else(
            || before.map_or(0, |task| task.image_count),
            |images| u32::try_from(images.len()).unwrap_or(u32::MAX),
        ),
    })
}

/// Changes the machine's tasks as its daemon would, once it answered.
pub fn apply(state: &mut AppState, machine: MachineId, request: &Request) {
    let saved = saved(state, machine, request);
    let now = Timestamp::from_system_time(SystemTime::now());
    let Some(known) = state.machines.get_mut(machine) else {
        return;
    };
    let TaskListing::Listed(listed) = &mut known.tasks else {
        return;
    };
    match request {
        Request::TasksSave(_) => {
            if let Some(task) = saved {
                match listed.iter_mut().find(|listed| listed.id == task.id) {
                    Some(old) => *old = task,
                    None => listed.push(task),
                }
            }
        }
        Request::TasksRemove(params) => listed.retain(|task| task.id != params.task),
        Request::TasksSetPaused(params) => {
            if let Some(task) = listed.iter_mut().find(|task| task.id == params.task) {
                task.paused = params.paused;
                task.paused_because = None;
                task.next_run = match (params.paused, now) {
                    (false, Some(now)) => {
                        task.spec.when.next_after(&task.spec.zone.time_zone(), now)
                    }
                    _ => None,
                };
            }
        }
        Request::TasksRunNow(params) => {
            if let (Some(task), Some(now)) =
                (listed.iter_mut().find(|task| task.id == params.task), now)
            {
                let run = TaskRun {
                    at: now,
                    outcome: RunOutcome::Failed {
                        reason: "the demo starts no agent".to_owned(),
                    },
                };
                task.runs.insert(0, run.clone());
                task.runs.truncate(MAX_RUN_HISTORY);
                task.last_run = Some(run);
            }
        }
        _ => {}
    }
}
