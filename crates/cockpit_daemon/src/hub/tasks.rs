//! Scheduled tasks: prompts the daemon runs on a schedule, even with no client connected. Each run
//! starts a new agent through the path of `agent.start`, or sends the prompt to an existing agent
//! through its scheduled prompts, as Send later does.

use std::path::{Path, PathBuf};

use cockpit_protocol::{
    AgentId, AgentStatus, AgentWorks, ErrorBody, ErrorCode, Image, KEPT_RUNS, KeepRuns,
    LastRunWorks, MAX_RUN_HISTORY, MAX_SCHEDULED_PROMPTS, MAX_TASKS, MissedRun, Prompt,
    ResponseBody, ResponseResult, RunOf, RunOutcome, RunsIn, SendTrigger, ServerMessage,
    StartParams, Task, TaskId, TaskParams, TaskPauseParams, TaskRun, TaskSaveParams, TaskZone,
    Timestamp, check_task_images,
};
use tokio::runtime::Handle;
use tokio::sync::oneshot;

use crate::hub::agents::{self, respond};
use crate::hub::input::{HubInput, Reply};
use crate::hub::model_servers::awaits_model;
use crate::hub::restart::awaits_restart;
use crate::hub::start::FolderRequest;
use crate::hub::state::{Agent, Hub};
use crate::hub::{errors, state};
use crate::store::{StateDir, TaskImagesFile, TasksFile};

/// How late a run may come and still count as on time. Later, the daemon was not running or the
/// machine slept at the run's time, and [`MissedRun`] decides.
const MISSED_AFTER_MILLIS: u64 = 60 * 1000;
/// The run agent's day in its title: "Mon 14 Dec".
const TITLE_DAY: &str = "%a %-d %b";
/// Added to the name of a tasks file that does not read, as it moves aside.
const UNREADABLE_SUFFIX: &str = ".unreadable";

pub(super) const LAST_RUN_WORKS: &str = "the last run still works";
pub(super) const AGENT_WORKS: &str = "the agent was working";
pub(super) const MACHINE_WAS_OFF: &str = "the machine was off at that time";
pub(super) const AGENT_GONE: &str = "its agent no longer exists";
pub(super) const AGENT_CLOSED: &str = "its agent was closed";

/// A `tasks.save` whose new agents' folder resolves off the hub.
pub(crate) struct TaskSave {
    params: TaskSaveParams,
    now: Timestamp,
}

/// A run's new agent, whose folder resolves off the hub.
pub(crate) struct TaskStart {
    pub(super) task: TaskId,
    /// The task's name as the run starts, which the agent's first message names.
    pub(super) name: String,
    pub(super) params: StartParams,
}

/// Whether the rules on a run that would wait for a working agent apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Asked {
    /// The run's time came: the rules apply.
    BySchedule,
    /// `tasks.run_now`: the user asked for it.
    ByUser,
}

impl Hub {
    pub(super) fn list_tasks(&self) -> ResponseBody {
        ResponseBody::Tasks {
            tasks: self.tasks.tasks.clone(),
        }
    }

    pub(super) fn save_task(&mut self, params: TaskSaveParams, reply: Reply) {
        self.save_task_at(params, state::now(), reply);
    }

    /// Checks what needs no file system, then resolves a new agents' folder off the hub. The task
    /// is kept in [`Hub::store_task`].
    pub(super) fn save_task_at(
        &mut self,
        mut params: TaskSaveParams,
        now: Timestamp,
        reply: Reply,
    ) {
        params.spec.name = params.spec.name.trim().to_owned();
        if let Err(error) = self.check_task(&params, now) {
            return respond(reply, Err(error));
        }
        match &params.spec.runs_in {
            RunsIn::NewAgent { folder, .. } => {
                let folder = folder.clone();
                let save = TaskSave { params, now };
                self.resolve_folder(folder, FolderRequest::SaveTask(Box::new(save)), reply);
            }
            RunsIn::Agent { .. } => respond(reply, self.store_task(params, now)),
        }
    }

    /// A task's folder resolved: the task keeps the resolved folder.
    pub(super) fn task_folder_resolved(&mut self, save: TaskSave, resolved: PathBuf, reply: Reply) {
        let TaskSave { mut params, now } = save;
        if let RunsIn::NewAgent { folder, .. } = &mut params.spec.runs_in {
            *folder = resolved;
        }
        respond(reply, self.store_task(params, now));
    }

    fn check_task(&self, params: &TaskSaveParams, now: Timestamp) -> Result<(), ErrorBody> {
        let spec = &params.spec;
        spec.check(now)
            .map_err(|error| errors::invalid(error.to_string()))?;
        if let Some(images) = &params.images {
            check_task_images(images).map_err(|error| errors::invalid(error.to_string()))?;
        }
        if let Some(model) = &spec.model {
            agents::check_model(model)?;
        }
        match params.task {
            Some(id) if self.tasks.get(id).is_none() => return Err(task_not_found(id)),
            Some(_) => {}
            None if self.tasks.tasks.len() >= MAX_TASKS => {
                return Err(errors::invalid(format!(
                    "a machine keeps at most {MAX_TASKS} tasks"
                )));
            }
            None => {}
        }
        match &spec.runs_in {
            RunsIn::NewAgent { profile, .. } => self.profile(*profile).map(|_| ()),
            RunsIn::Agent { agent, .. } => self.agent(*agent).map(|_| ()),
        }
    }

    /// Adds the task or replaces it, checked again since a task may have changed while its
    /// folder resolved.
    fn store_task(
        &mut self,
        params: TaskSaveParams,
        now: Timestamp,
    ) -> Result<ResponseBody, ErrorBody> {
        self.check_task(&params, now)?;
        let TaskSaveParams { task, spec, images } = params;
        let task = match task {
            Some(id) => {
                let image_count = images
                    .map(|images| self.keep_task_images(id, images))
                    .transpose()?;
                let found = self.tasks.get_mut(id).ok_or(task_not_found(id))?;
                if let Some(image_count) = image_count {
                    found.image_count = image_count;
                }
                found.next_run = if found.paused {
                    None
                } else {
                    spec.when.next_after(&spec.zone.time_zone(), now)
                };
                found.spec = spec;
                found.clone()
            }
            None => {
                let id = self
                    .tasks
                    .take_id()
                    .ok_or_else(|| errors::internal("no task id is left".to_owned()))?;
                let image_count = self.keep_task_images(id, images.unwrap_or_default())?;
                let task = Task {
                    id,
                    next_run: spec.when.next_after(&spec.zone.time_zone(), now),
                    spec,
                    paused: false,
                    paused_because: None,
                    last_run: None,
                    runs: Vec::new(),
                    image_count,
                };
                self.tasks.tasks.push(task.clone());
                task
            }
        };
        self.tasks_changed();
        Ok(ResponseBody::Task(Box::new(task)))
    }

    /// Removes the task. Its run agents stay.
    pub(super) fn remove_task(&mut self, params: TaskParams) -> Result<ResponseBody, ErrorBody> {
        let before = self.tasks.tasks.len();
        self.tasks.tasks.retain(|task| task.id != params.task);
        if self.tasks.tasks.len() == before {
            return Err(task_not_found(params.task));
        }
        if let Err(error) = TaskImagesFile::remove(&self.state.task_images_file(params.task)) {
            tracing::warn!(%error, "cannot delete a task's images");
        }
        self.tasks_changed();
        Ok(ResponseBody::Done)
    }

    pub(super) fn set_task_paused(
        &mut self,
        params: TaskPauseParams,
    ) -> Result<ResponseBody, ErrorBody> {
        self.set_task_paused_at(params, state::now())
    }

    /// Pauses the task, or resumes it from its first time after `now`.
    pub(super) fn set_task_paused_at(
        &mut self,
        params: TaskPauseParams,
        now: Timestamp,
    ) -> Result<ResponseBody, ErrorBody> {
        let id = params.task;
        let task = self.tasks.get(id).ok_or(task_not_found(id))?;
        if !params.paused
            && let RunsIn::Agent { agent, .. } = task.spec.runs_in
            && !self.agents.contains_key(&agent)
        {
            return Err(errors::invalid(format!(
                "{AGENT_GONE}: choose another existing agent for the task"
            )));
        }
        let task = self.tasks.get_mut(id).ok_or(task_not_found(id))?;
        task.paused = params.paused;
        task.paused_because = None;
        task.next_run = if params.paused {
            None
        } else {
            task.spec.when.next_after(&task.spec.zone.time_zone(), now)
        };
        self.tasks_changed();
        Ok(ResponseBody::Done)
    }

    pub(super) fn run_task_now(&mut self, params: TaskParams, reply: Reply) {
        self.run_task_now_at(params, state::now(), reply);
    }

    /// Runs the task at once, paused or not. `reply` gets `Done` once the run started.
    pub(super) fn run_task_now_at(&mut self, params: TaskParams, now: Timestamp, reply: Reply) {
        if self.tasks.get(params.task).is_none() {
            return respond(reply, Err(task_not_found(params.task)));
        }
        self.run_task(params.task, now, now, Asked::ByUser, Some(reply));
    }

    /// Runs each task whose time came by `now`, once however many of its times passed, and
    /// moves its next run after `now`. A time less than a minute before `now` runs on time,
    /// even after missed ones.
    pub(super) fn run_due_tasks(&mut self, now: Timestamp) {
        let due: Vec<(TaskId, Timestamp)> = self
            .tasks
            .tasks
            .iter()
            .filter(|task| !task.paused)
            .filter_map(|task| Some((task.id, task.next_run?)))
            .filter(|(_, at)| *at <= now)
            .collect();
        if due.is_empty() {
            return;
        }
        for (id, at) in due {
            let Some(task) = self.tasks.get_mut(id) else {
                continue;
            };
            let zone = task.spec.zone.time_zone();
            task.next_run = task.spec.when.next_after(&zone, now);
            let late = |time: Timestamp| {
                now.unix_millis().saturating_sub(time.unix_millis()) > MISSED_AFTER_MILLIS
            };
            let earliest_on_time =
                Timestamp::from_unix_millis(now.unix_millis().saturating_sub(MISSED_AFTER_MILLIS));
            let on_time = task
                .spec
                .when
                .next_after(&zone, earliest_on_time)
                .filter(|time| *time <= now);
            let at = if late(at) { on_time.unwrap_or(at) } else { at };
            if late(at) && task.spec.if_missed == MissedRun::Skip {
                record_run(
                    task,
                    TaskRun {
                        at,
                        outcome: skipped(MACHINE_WAS_OFF),
                    },
                );
            } else {
                self.run_task(id, at, now, Asked::BySchedule, None);
            }
        }
        // A run that starts a new agent records its outcome later: its next run is saved now.
        self.tasks_changed();
    }

    /// Runs the task due `at`. `reply`, from `tasks.run_now`, gets the run's outcome.
    fn run_task(
        &mut self,
        id: TaskId,
        at: Timestamp,
        now: Timestamp,
        asked: Asked,
        reply: Option<Reply>,
    ) {
        let Some(Task { spec, .. }) = self.tasks.get(id).cloned() else {
            return;
        };
        match spec.runs_in {
            RunsIn::NewAgent {
                profile,
                folder,
                if_last_run_works,
                ..
            } => {
                let skip = asked == Asked::BySchedule && if_last_run_works == LastRunWorks::Skip;
                if skip && self.last_run_works(id) {
                    return self.ran(id, at, skipped(LAST_RUN_WORKS), reply);
                }
                let params = StartParams {
                    folder,
                    title: Some(run_title(&spec.name, &spec.zone, at)),
                    model: spec.model,
                    effort: spec.effort,
                    mode: spec.mode,
                    prompt: Some(Prompt {
                        text: spec.prompt,
                        images: self.run_images(id),
                    }),
                    profile,
                };
                self.start_run(id, spec.name, at, params, reply);
            }
            RunsIn::Agent {
                agent,
                if_agent_works,
            } => {
                let prompt = Prompt {
                    text: spec.prompt,
                    images: self.run_images(id),
                };
                let run = RunOf {
                    task: id,
                    name: spec.name,
                };
                self.send_run_to(run, at, now, agent, if_agent_works, prompt, asked, reply);
            }
        }
    }

    /// Sends the run's prompt to the existing agent through its scheduled prompts: queued after a
    /// working turn, after a resume when it exited.
    #[expect(
        clippy::too_many_arguments,
        reason = "one run's parts, from one caller"
    )]
    fn send_run_to(
        &mut self,
        run: RunOf,
        at: Timestamp,
        now: Timestamp,
        agent: AgentId,
        if_agent_works: AgentWorks,
        prompt: Prompt,
        asked: Asked,
        reply: Option<Reply>,
    ) {
        let id = run.task;
        let Some(found) = self.agents.get_mut(&agent) else {
            if let Some(task) = self.tasks.get_mut(id) {
                pause(task, AGENT_GONE);
            }
            return self.ran(id, at, failed(AGENT_GONE), reply);
        };
        let working = is_busy(found);
        if asked == Asked::BySchedule && if_agent_works == AgentWorks::Skip && working {
            return self.ran(id, at, skipped(AGENT_WORKS), reply);
        }
        if found.scheduled.prompts.len() >= MAX_SCHEDULED_PROMPTS {
            let full = format!(
                "agent {} already has {MAX_SCHEDULED_PROMPTS} scheduled messages",
                agent.get()
            );
            return self.ran(id, at, failed(&full), reply);
        }
        if found
            .scheduled
            .add(prompt, now, SendTrigger::Time, now, Some(run))
            .is_none()
        {
            return self.ran(id, at, failed("no scheduled prompt id is left"), reply);
        }
        self.scheduled_changed(agent);
        self.send_due_of(agent, now);
        self.ran(id, at, RunOutcome::Started { agent }, reply);
    }

    /// Starts the run's new agent as `agent.start` does, and hears back in
    /// [`Hub::task_run_started`].
    fn start_run(
        &mut self,
        id: TaskId,
        name: String,
        at: Timestamp,
        params: StartParams,
        reply: Option<Reply>,
    ) {
        let title = params
            .title
            .as_deref()
            .map(agents::client_title)
            .transpose();
        let model = params.model.as_deref().map(agents::check_model).transpose();
        let mut params = params;
        match (title, model) {
            (Ok(title), Ok(_)) => params.title = title,
            (Err(error), _) | (_, Err(error)) => {
                return self.ran(id, at, failed(&error.message), reply);
            }
        }
        let Ok(runtime) = Handle::try_current() else {
            return self.ran(id, at, failed("the daemon is stopping"), reply);
        };
        let (start_reply, answered) = oneshot::channel();
        let inputs = self.inputs.clone();
        runtime.spawn(async move {
            let result = answered
                .await
                .unwrap_or_else(|_| ResponseResult::Error(errors::stopping()));
            let input = HubInput::TaskRunStarted {
                task: id,
                at,
                result,
                reply,
            };
            if let Err(unsent) = inputs.send(input).await
                && let HubInput::TaskRunStarted {
                    reply: Some(reply), ..
                } = unsent.0
            {
                respond(reply, Err(errors::stopping()));
            }
        });
        self.task_runs_starting.insert(id);
        let folder = params.folder.clone();
        let start = TaskStart {
            task: id,
            name,
            params,
        };
        self.resolve_folder(folder, FolderRequest::TaskRun(Box::new(start)), start_reply);
    }

    /// The run's new agent started, or could not.
    pub(super) fn task_run_started(
        &mut self,
        id: TaskId,
        at: Timestamp,
        result: ResponseResult,
        reply: Option<Reply>,
    ) {
        self.task_runs_starting.remove(&id);
        let outcome = match result.into_result() {
            Ok(ResponseBody::AgentStarted { agent }) => RunOutcome::Started { agent },
            Ok(_) => failed("the start gave an unexpected answer"),
            Err(error) => failed(&error.message),
        };
        let started = matches!(outcome, RunOutcome::Started { .. });
        self.ran(id, at, outcome, reply);
        if started {
            self.prune_runs(id);
        }
    }

    /// Records the run's outcome, and answers `tasks.run_now`.
    fn ran(&mut self, id: TaskId, at: Timestamp, outcome: RunOutcome, reply: Option<Reply>) {
        let answer = match &outcome {
            RunOutcome::Started { .. } | RunOutcome::Skipped { .. } => Ok(ResponseBody::Done),
            RunOutcome::Failed { reason } => {
                Err(ErrorBody::new(ErrorCode::HarnessFailed, reason.clone()))
            }
        };
        if let RunOutcome::Failed { reason } = &outcome {
            tracing::warn!(task = id.get(), %reason, "a task's run did not start");
        }
        if let Some(task) = self.tasks.get_mut(id) {
            record_run(task, TaskRun { at, outcome });
        }
        self.tasks_changed();
        if let Some(reply) = reply {
            respond(reply, answer);
        }
    }

    /// Whether a run of the task is starting, or its newest run agent works or waits for you.
    fn last_run_works(&self, id: TaskId) -> bool {
        if self.task_runs_starting.contains(&id) {
            return true;
        }
        self.agents
            .values()
            .filter(|agent| agent.record.task == Some(id))
            .max_by_key(|agent| agent.record.id)
            .is_some_and(is_busy)
    }

    /// Closes the run agents past the newest [`KEPT_RUNS`] of a task that keeps the last five,
    /// except one that needs you, is marked to handle, works, starts, moves or holds scheduled
    /// prompts.
    fn prune_runs(&mut self, id: TaskId) {
        let keeps_five = self.tasks.get(id).is_some_and(|task| {
            matches!(
                task.spec.runs_in,
                RunsIn::NewAgent {
                    keep: KeepRuns::LastFive,
                    ..
                }
            )
        });
        if !keeps_five {
            return;
        }
        let mut runs: Vec<AgentId> = self
            .agents
            .values()
            .filter(|agent| agent.record.task == Some(id))
            .map(|agent| agent.record.id)
            .collect();
        runs.sort_unstable_by(|a, b| b.cmp(a));
        let old: Vec<AgentId> = runs
            .into_iter()
            .skip(KEPT_RUNS)
            .filter(|run| {
                self.agents.get(run).is_some_and(|agent| {
                    let summary = agent.view.summary();
                    let spared = is_busy(agent)
                        || summary.background_running > 0
                        || summary.mark.is_to_handle()
                        || agent.starting
                        || agent.moving.is_some()
                        || agent.restarting.is_some()
                        || !agent.scheduled.prompts.is_empty();
                    !spared
                })
            })
            .collect();
        for run in old {
            if let Err(error) = self.close(run) {
                tracing::warn!(agent = run.get(), error = %error.message, "cannot close an old run");
            }
        }
    }

    /// The agent `id` left: the tasks that send to it pause.
    pub(super) fn task_agent_gone(&mut self, id: AgentId) {
        let mut paused = false;
        for task in &mut self.tasks.tasks {
            if matches!(task.spec.runs_in, RunsIn::Agent { agent, .. } if agent == id)
                && !task.paused
            {
                pause(task, AGENT_CLOSED);
                paused = true;
            }
        }
        if paused {
            self.tasks_changed();
        }
    }

    /// For `tasks.images`.
    pub(super) fn images_of_task(&self, params: TaskParams) -> Result<ResponseBody, ErrorBody> {
        if self.tasks.get(params.task).is_none() {
            return Err(task_not_found(params.task));
        }
        let images = read_task_images(&self.state, params.task)
            .map_err(|error| errors::internal(format!("cannot read the task's images: {error}")))?;
        Ok(ResponseBody::TaskImages { images })
    }

    /// The images a run of the task sends. A file that does not read leaves them out.
    fn run_images(&self, id: TaskId) -> Vec<Image> {
        read_task_images(&self.state, id).unwrap_or_else(|error| {
            tracing::error!(%error, task = id.get(), "the run goes without the task's images");
            Vec::new()
        })
    }

    /// Writes the task's images in place of those it had, before the task changes, and answers
    /// how many there are.
    fn keep_task_images(&self, id: TaskId, images: Vec<Image>) -> Result<u32, ErrorBody> {
        let file = TaskImagesFile { images };
        file.save(&self.state.task_images_file(id))
            .map_err(|error| errors::internal(errors::chain(&error)))?;
        Ok(count(&file.images))
    }

    /// Saves the tasks, and tells the clients.
    fn tasks_changed(&mut self) {
        if let Err(error) = self.tasks.save(&self.state.tasks_file()) {
            tracing::error!(error = %errors::chain(&error), "cannot save the tasks");
        }
        let tasks = self.tasks.tasks.clone();
        self.clients
            .send_unnumbered(&ServerMessage::TasksChanged { tasks }, 0);
    }
}

/// The tasks file of the state folder, with ids above those `runs` name. A file that does not
/// read moves aside, so that the next save keeps it, and the daemon starts with no task.
pub(super) fn load_tasks(path: &Path, runs: impl IntoIterator<Item = TaskId>) -> TasksFile {
    let mut file = TasksFile::load(path).unwrap_or_else(|error| {
        let mut aside = path.as_os_str().to_owned();
        aside.push(UNREADABLE_SUFFIX);
        let aside = PathBuf::from(aside);
        tracing::error!(
            error = %errors::chain(&error),
            aside = %aside.display(),
            "cannot read the tasks: the file moves aside"
        );
        if let Err(error) = std::fs::rename(path, &aside) {
            tracing::error!(%error, "cannot move the unreadable tasks aside");
        }
        TasksFile::default()
    });
    file.number_above(runs);
    file
}

/// Sets each task's `image_count` to the images its file holds, one file at a time. A file that
/// does not read, or holds images past a prompt's limits, counts none.
pub(super) fn count_task_images(state: &StateDir, tasks: &mut TasksFile) {
    for task in &mut tasks.tasks {
        task.image_count = read_task_images(state, task.id).map_or_else(
            |error| {
                tracing::error!(%error, task = task.id.get(), "cannot read a task's images");
                0
            },
            |images| count(&images),
        );
    }
}

/// The task's images from `task-images/`, refused past a prompt's limits.
fn read_task_images(state: &StateDir, id: TaskId) -> Result<Vec<Image>, String> {
    let file =
        TaskImagesFile::load(&state.task_images_file(id)).map_err(|error| errors::chain(&error))?;
    check_task_images(&file.images).map_err(|error| error.to_string())?;
    Ok(file.images)
}

fn count(images: &[Image]) -> u32 {
    u32::try_from(images.len()).unwrap_or(u32::MAX)
}

/// "Deps update, Mon 14 Dec": the task's name and the run's day in the task's time zone.
fn run_title(name: &str, zone: &TaskZone, at: Timestamp) -> String {
    let day = i64::try_from(at.unix_millis())
        .ok()
        .and_then(|millis| jiff::Timestamp::from_millisecond(millis).ok())
        .map(|moment| {
            let civil = zone.time_zone().to_datetime(moment);
            civil.strftime(TITLE_DAY).to_string()
        });
    match day {
        Some(day) => format!("{name}, {day}"),
        None => name.to_owned(),
    }
}

/// Keeps `run` as the task's newest, and its last [`MAX_RUN_HISTORY`] runs.
fn record_run(task: &mut Task, run: TaskRun) {
    task.runs.insert(0, run.clone());
    task.runs.truncate(MAX_RUN_HISTORY);
    task.last_run = Some(run);
}

fn pause(task: &mut Task, reason: &str) {
    task.paused = true;
    task.paused_because = Some(reason.to_owned());
    task.next_run = None;
}

/// Whether the agent is in a turn, or has a message that waits for its model or its restart.
fn is_busy(agent: &Agent) -> bool {
    matches!(
        agent.view.summary().status,
        AgentStatus::Working | AgentStatus::NeedsYou
    ) || awaits_model(agent)
        || (awaits_restart(agent) && !agent.queue.is_empty())
}

fn skipped(reason: &str) -> RunOutcome {
    RunOutcome::Skipped {
        reason: reason.to_owned(),
    }
}

fn failed(reason: &str) -> RunOutcome {
    RunOutcome::Failed {
        reason: reason.to_owned(),
    }
}

fn task_not_found(id: TaskId) -> ErrorBody {
    ErrorBody::new(ErrorCode::NotFound, format!("no task {}", id.get()))
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::time::Duration;
    use std::time::Instant;

    use cockpit_protocol::{
        Base64, Frame, HarnessKind, ImageMediaType, MAX_TASK_IMAGES, Mark, MissedRun, Position,
        ProfileId, PromptId, Schedule, SessionId, TaskDate, TaskSpec, TaskTime, TaskZone, Weekday,
    };
    #[cfg(unix)]
    use cockpit_protocol::{ItemBody, MessageOrigin, PromptDelivery, Request};
    use tokio::sync::mpsc;

    use crate::harness::ProcessSession;
    use crate::hub::folders::{MoveStage, PendingMove};
    use crate::hub::model_servers::ModelGate;
    use crate::hub::restart::OldLogin;
    use crate::hub::state::QueuedPrompt;
    use crate::store::{AgentRecord, AgentsFile, LogName, ResumeAs, StateDir};
    #[cfg(unix)]
    use crate::test_script;
    use crate::windows_path;

    use super::*;

    /// Monday 14 December 2026, 00:00 UTC.
    const MIDNIGHT: u64 = 1_797_206_400_000;
    const HOUR: u64 = 60 * 60 * 1000;
    const DAY: u64 = 24 * HOUR;
    /// Appends each line it reads to `claude.stdin` in its folder, and keeps its output open, so
    /// that an agent stays working once it has a prompt.
    #[cfg(unix)]
    const RECORDING_CLAUDE: &str =
        "#!/bin/sh\nwhile read -r line; do printf '%s\\n' \"$line\" >> claude.stdin; done\n";
    const PROMPT: &str = "Update the dependencies";

    fn at(millis: u64) -> Timestamp {
        Timestamp::from_unix_millis(millis)
    }

    fn nine_on(day: u64) -> Timestamp {
        at(MIDNIGHT + day * DAY + 9 * HOUR)
    }

    fn spec(runs_in: RunsIn) -> TaskSpec {
        TaskSpec {
            name: "Deps update".to_owned(),
            prompt: PROMPT.to_owned(),
            model: None,
            effort: None,
            mode: None,
            runs_in,
            when: Schedule::Daily {
                time: TaskTime::new(9, 0),
            },
            zone: TaskZone {
                name: Some("UTC".to_owned()),
                offset_seconds: 0,
            },
            if_missed: MissedRun::RunOnce,
        }
    }

    fn new_agent(folder: &Path, if_last_run_works: LastRunWorks, keep: KeepRuns) -> RunsIn {
        RunsIn::NewAgent {
            profile: ProfileId::DEFAULT,
            folder: folder.to_owned(),
            if_last_run_works,
            keep,
        }
    }

    fn existing_agent(agent: AgentId, if_agent_works: AgentWorks) -> RunsIn {
        RunsIn::Agent {
            agent,
            if_agent_works,
        }
    }

    /// Adds a task as the file would hold it, due at `next_run`.
    fn put_task(hub: &mut Hub, spec: TaskSpec, next_run: Timestamp) -> TaskId {
        let id = hub.tasks.take_id().unwrap();
        hub.tasks.tasks.push(Task {
            id,
            spec,
            paused: false,
            paused_because: None,
            next_run: Some(next_run),
            last_run: None,
            runs: Vec::new(),
            image_count: 0,
        });
        id
    }

    /// A tasks file in `state_dir` that holds the task `id`.
    fn tasks_file_with(state_dir: &Path, id: TaskId, spec: TaskSpec) {
        let task = Task {
            id,
            spec,
            paused: false,
            paused_because: None,
            next_run: Some(nine_on(0)),
            last_run: None,
            runs: Vec::new(),
            image_count: 0,
        };
        TasksFile {
            next_id: id.next().unwrap(),
            tasks: vec![task],
        }
        .save(&state_dir.join("tasks.json"))
        .unwrap();
    }

    /// Saves a task whose answer needs no file system.
    fn save_at(
        hub: &mut Hub,
        task: Option<TaskId>,
        spec: TaskSpec,
        now: Timestamp,
    ) -> Result<ResponseBody, ErrorBody> {
        let (reply, mut answered) = oneshot::channel();
        hub.save_task_at(
            TaskSaveParams {
                task,
                spec,
                images: None,
            },
            now,
            reply,
        );
        answered.try_recv().expect("answered at once").into_result()
    }

    fn task(hub: &Hub, id: TaskId) -> &Task {
        hub.tasks.get(id).unwrap()
    }

    #[cfg(unix)]
    fn outcome(hub: &Hub, id: TaskId) -> Option<RunOutcome> {
        task(hub, id).last_run.clone().map(|run| run.outcome)
    }

    #[cfg(unix)]
    fn runs_of(hub: &Hub, id: TaskId) -> Vec<AgentId> {
        hub.agents
            .values()
            .filter(|agent| agent.record.task == Some(id))
            .map(|agent| agent.record.id)
            .collect()
    }

    #[cfg(unix)]
    fn origins(hub: &Hub, agent: AgentId) -> Vec<Option<MessageOrigin>> {
        hub.agents[&agent]
            .view
            .items()
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::UserMessage(message) => Some(message.origin.clone()),
                _ => None,
            })
            .collect()
    }

    #[cfg(unix)]
    fn user_messages(hub: &Hub, agent: AgentId) -> Vec<String> {
        hub.agents[&agent]
            .view
            .items()
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::UserMessage(message) => Some(message.text.clone()),
                _ => None,
            })
            .collect()
    }

    fn record(id: u32, folder: &Path, task: Option<TaskId>) -> AgentRecord {
        AgentRecord {
            id: AgentId::new(id),
            title: format!("Agent {id}"),
            folder: folder.to_owned(),
            session: Some(SessionId::new(format!("11111111-2222-3333-4444-{id:012}"))),
            model: None,
            effort: None,
            mode: None,
            running: false,
            started_at: at(0),
            past: None,
            position: Position::default(),
            process: None,
            profile: ProfileId::DEFAULT,
            harness: HarnessKind::ClaudeCode,
            mark: Mark::Unmarked,
            resume_as: ResumeAs::Same,
            task,
            named: false,
            taken_up: None,
            options: Vec::new(),
            subagent_calls: Vec::new(),
        }
    }

    /// A state folder at `state_dir` with these stopped agents.
    fn state_with(state_dir: &Path, agents: Vec<AgentRecord>) {
        let state = StateDir::create(state_dir).unwrap();
        let next = agents.iter().map(|agent| agent.id.get()).max().unwrap_or(0) + 1;
        AgentsFile {
            next_agent: AgentId::new(next),
            replay_floor: None,
            agents,
        }
        .save(&state.agents_file())
        .unwrap();
    }

    /// A hub whose `claude` records its stdin, and the inputs its tasks send it.
    #[cfg(unix)]
    fn recording_hub(temp: &Path) -> (Hub, mpsc::Receiver<HubInput>) {
        let (mut hub, inputs) = Hub::for_tests_with_inputs(&temp.join("state"));
        let claude = temp.join("claude");
        test_script::write_script(&claude, RECORDING_CLAUDE);
        hub.config.claude_program = claude;
        (hub, inputs)
    }

    #[cfg(unix)]
    async fn started(
        hub: &mut Hub,
        inputs: &mut mpsc::Receiver<HubInput>,
        folder: &Path,
    ) -> AgentId {
        let params = StartParams {
            folder: folder.to_owned(),
            title: None,
            model: None,
            effort: None,
            mode: None,
            prompt: None,
            profile: ProfileId::DEFAULT,
        };
        match hub.ask(inputs, Request::AgentStart(params)).await {
            Ok(ResponseBody::AgentStarted { agent }) => agent,
            other => panic!("the agent did not start: {other:?}"),
        }
    }

    /// Hands the hub its inputs until `done` holds, within 10 seconds.
    #[cfg(unix)]
    async fn until(
        hub: &mut Hub,
        inputs: &mut mpsc::Receiver<HubInput>,
        done: impl Fn(&Hub) -> bool,
    ) {
        while !done(hub) {
            let input = tokio::time::timeout(Duration::from_secs(10), inputs.recv())
                .await
                .expect("an input came in time")
                .expect("the hub's inputs are open");
            hub.handle(input);
        }
    }

    /// Whether `claude` in `folder` read a line holding `text`, within 10 seconds.
    #[cfg(unix)]
    async fn claude_read(folder: &Path, text: &str) -> bool {
        let stdin = folder.join("claude.stdin");
        for _ in 0..1000 {
            if std::fs::read_to_string(&stdin).is_ok_and(|read| read.contains(text)) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        false
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_run_starts_a_new_agent_at_its_time_named_after_the_task_and_its_day() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs) = recording_hub(temp.path());
        let runs_in = new_agent(temp.path(), LastRunWorks::Skip, KeepRuns::All);
        let id = put_task(&mut hub, spec(runs_in), nine_on(0));

        hub.run_due_tasks(at(nine_on(0).unix_millis() - 1));
        let before = (hub.agents.len(), task(&hub, id).last_run.clone());
        hub.run_due_tasks(nine_on(0));
        until(&mut hub, &mut inputs, |hub| {
            task(hub, id).last_run.is_some()
        })
        .await;

        assert_eq!(before, (0, None));
        let runs = runs_of(&hub, id);
        let [run] = runs.as_slice() else {
            panic!("one run agent, got {runs:?}");
        };
        let summary = hub.agents[run].view.summary();
        assert_eq!(summary.title, "Deps update, Mon 14 Dec");
        assert_eq!(summary.task, Some(id));
        assert_eq!(
            task(&hub, id).last_run,
            Some(TaskRun {
                at: nine_on(0),
                outcome: RunOutcome::Started { agent: *run },
            })
        );
        assert_eq!(task(&hub, id).next_run, Some(nine_on(1)));
        assert!(
            claude_read(temp.path(), PROMPT).await,
            "claude got the prompt"
        );
    }

    /// The run agent's first message names the task as it was named when the run went, through a
    /// rename and a restart: the event log holds it.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_new_agents_first_message_names_its_task_through_a_rename_and_a_restart() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs) = recording_hub(temp.path());
        let runs_in = new_agent(temp.path(), LastRunWorks::Skip, KeepRuns::All);
        let id = put_task(&mut hub, spec(runs_in), nine_on(0));
        hub.run_due_tasks(nine_on(0));
        until(&mut hub, &mut inputs, |hub| {
            task(hub, id).last_run.is_some()
        })
        .await;
        let runs = runs_of(&hub, id);
        let [run] = runs.as_slice() else {
            panic!("one run agent, got {runs:?}");
        };

        if let Some(task) = hub.tasks.get_mut(id) {
            task.spec.name = "Nightly deps".to_owned();
        }
        let live = origins(&hub, *run);
        drop(hub);
        let restarted = Hub::for_tests(&temp.path().join("state"));

        let origin = MessageOrigin::Task {
            task: id,
            name: "Deps update".to_owned(),
        };
        assert_eq!(live, [Some(origin.clone())]);
        assert_eq!(origins(&restarted, *run), [Some(origin)]);
    }

    /// An idle agent gets the run's prompt at once, through its scheduled prompts.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_run_to_an_existing_agent_names_its_task_on_the_message() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs) = recording_hub(temp.path());
        let agent = started(&mut hub, &mut inputs, temp.path()).await;
        let id = put_task(
            &mut hub,
            spec(existing_agent(agent, AgentWorks::SendAfterTurn)),
            nine_on(0),
        );

        hub.run_due_tasks(nine_on(0));

        assert_eq!(outcome(&hub, id), Some(RunOutcome::Started { agent }));
        assert_eq!(
            origins(&hub, agent),
            [Some(MessageOrigin::Task {
                task: id,
                name: "Deps update".to_owned(),
            })]
        );
        assert!(hub.agents[&agent].scheduled.prompts.is_empty());
    }

    /// Each run's outcome joins the task's runs, newest first, which keep the last 10.
    #[test]
    fn a_task_keeps_its_last_ten_runs_newest_first() {
        let temp = tempfile::tempdir().unwrap();
        let mut hub = Hub::for_tests(&temp.path().join("state"));
        let skips = TaskSpec {
            if_missed: MissedRun::Skip,
            ..spec(new_agent(temp.path(), LastRunWorks::Skip, KeepRuns::All))
        };
        let id = put_task(&mut hub, skips, nine_on(0));

        for day in 0..12 {
            if let Some(task) = hub.tasks.get_mut(id) {
                task.next_run = Some(nine_on(day));
            }
            hub.run_due_tasks(at(nine_on(day).unix_millis() + 2 * HOUR));
        }

        let task = task(&hub, id);
        let days: Vec<Timestamp> = task.runs.iter().map(|run| run.at).collect();
        let expected: Vec<Timestamp> = (2..12).rev().map(nine_on).collect();
        assert_eq!(days, expected);
        assert_eq!(task.last_run.as_ref(), task.runs.first());
        assert!(
            task.runs
                .iter()
                .all(|run| run.outcome == skipped(MACHINE_WAS_OFF))
        );
        let saved = TasksFile::load(&temp.path().join("state").join("tasks.json")).unwrap();
        assert_eq!(saved.tasks[0].runs, task.runs);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_run_skips_while_the_last_run_works_unless_the_task_runs_anyway() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs) = recording_hub(temp.path());
        let runs_in = new_agent(temp.path(), LastRunWorks::Skip, KeepRuns::All);
        let id = put_task(&mut hub, spec(runs_in), nine_on(0));
        hub.run_due_tasks(nine_on(0));
        until(&mut hub, &mut inputs, |hub| {
            task(hub, id).last_run.is_some()
        })
        .await;
        let first = runs_of(&hub, id)[0];
        let working = hub.agents[&first].view.summary().status;

        hub.run_due_tasks(nine_on(1));
        let while_working = outcome(&hub, id);
        let after_skip = runs_of(&hub, id).len();
        let anyway = new_agent(temp.path(), LastRunWorks::RunAnyway, KeepRuns::All);
        hub.tasks.get_mut(id).unwrap().spec.runs_in = anyway;
        hub.run_due_tasks(nine_on(2));
        until(
            &mut hub,
            &mut inputs,
            |hub| matches!(outcome(hub, id), Some(RunOutcome::Started { agent }) if agent != first),
        )
        .await;

        assert_eq!(working, AgentStatus::Working);
        assert_eq!(while_working, Some(skipped(LAST_RUN_WORKS)));
        assert_eq!(after_skip, 1);
        assert_eq!(runs_of(&hub, id).len(), 2);
        assert_eq!(task(&hub, id).next_run, Some(nine_on(3)));
    }

    /// The daemon was down from Monday's run to Thursday morning.
    #[cfg(unix)]
    #[tokio::test]
    async fn runs_missed_while_the_machine_was_off_run_once_or_skip() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs) = recording_hub(temp.path());
        let runs_in = new_agent(temp.path(), LastRunWorks::Skip, KeepRuns::All);
        let once = put_task(&mut hub, spec(runs_in.clone()), nine_on(0));
        let skipping = TaskSpec {
            if_missed: MissedRun::Skip,
            ..spec(runs_in)
        };
        let skip = put_task(&mut hub, skipping, nine_on(0));
        let thursday = at(MIDNIGHT + 3 * DAY + 8 * HOUR);

        hub.run_due_tasks(thursday);
        until(&mut hub, &mut inputs, |hub| {
            task(hub, once).last_run.is_some()
        })
        .await;
        hub.run_due_tasks(at(thursday.unix_millis() + 1000));

        assert_eq!(runs_of(&hub, once).len(), 1, "one run for the three missed");
        assert!(runs_of(&hub, skip).is_empty());
        assert_eq!(
            task(&hub, skip).last_run,
            Some(TaskRun {
                at: nine_on(0),
                outcome: skipped(MACHINE_WAS_OFF),
            })
        );
        assert_eq!(task(&hub, once).next_run, Some(nine_on(3)));
        assert_eq!(task(&hub, skip).next_run, Some(nine_on(3)));
    }

    /// The daemon was down from Monday's run, and came back 30 seconds after Thursday's.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_run_on_time_after_missed_ones_runs_even_when_missed_runs_skip() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs) = recording_hub(temp.path());
        let runs_in = new_agent(temp.path(), LastRunWorks::Skip, KeepRuns::All);
        let skipping = TaskSpec {
            if_missed: MissedRun::Skip,
            ..spec(runs_in)
        };
        let id = put_task(&mut hub, skipping, nine_on(0));

        hub.run_due_tasks(at(nine_on(3).unix_millis() + 30_000));
        until(&mut hub, &mut inputs, |hub| {
            task(hub, id).last_run.is_some()
        })
        .await;

        let Some(TaskRun {
            at: ran_at,
            outcome: RunOutcome::Started { agent },
        }) = task(&hub, id).last_run.clone()
        else {
            panic!(
                "Thursday's run did not start: {:?}",
                task(&hub, id).last_run
            );
        };
        assert_eq!(ran_at, nine_on(3));
        assert_eq!(
            hub.agents[&agent].view.summary().title,
            "Deps update, Thu 17 Dec"
        );
        assert_eq!(task(&hub, id).next_run, Some(nine_on(4)));
    }

    /// Each run adds a prompt to the agent's schedule, which keeps at most
    /// [`MAX_SCHEDULED_PROMPTS`], as `agent.schedule_prompt` does.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_run_to_an_agent_whose_schedule_is_full_fails() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs) = recording_hub(temp.path());
        let agent = started(&mut hub, &mut inputs, temp.path()).await;
        let later = Prompt {
            text: "Check the build".to_owned(),
            images: Vec::new(),
        };
        let scheduled = &mut hub.agents.get_mut(&agent).unwrap().scheduled;
        for _ in 0..MAX_SCHEDULED_PROMPTS {
            scheduled
                .add(
                    later.clone(),
                    nine_on(9),
                    SendTrigger::Time,
                    at(MIDNIGHT),
                    None,
                )
                .unwrap();
        }
        let id = put_task(
            &mut hub,
            spec(existing_agent(agent, AgentWorks::SendAfterTurn)),
            nine_on(0),
        );

        hub.run_due_tasks(nine_on(0));

        let Some(RunOutcome::Failed { reason }) = outcome(&hub, id) else {
            panic!("the run did not fail: {:?}", outcome(&hub, id));
        };
        assert!(reason.contains("scheduled messages"), "{reason}");
        assert!(user_messages(&hub, agent).is_empty());
        assert_eq!(
            hub.agents[&agent].scheduled.prompts.len(),
            MAX_SCHEDULED_PROMPTS
        );
        assert!(!task(&hub, id).paused);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_existing_agent_that_works_gets_the_prompt_after_its_turn_or_the_run_skips() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs) = recording_hub(temp.path());
        let agent = started(&mut hub, &mut inputs, temp.path()).await;
        let busy = Prompt {
            text: "Fix the cart".to_owned(),
            images: Vec::new(),
        };
        hub.prompt(agent, busy, PromptDelivery::Steer).unwrap();
        let queue = put_task(
            &mut hub,
            spec(existing_agent(agent, AgentWorks::SendAfterTurn)),
            nine_on(0),
        );
        let skip = put_task(
            &mut hub,
            spec(existing_agent(agent, AgentWorks::Skip)),
            nine_on(0),
        );

        hub.run_due_tasks(nine_on(0));

        assert_eq!(
            hub.agents[&agent].view.summary().status,
            AgentStatus::Working
        );
        assert_eq!(outcome(&hub, skip), Some(skipped(AGENT_WORKS)));
        assert_eq!(outcome(&hub, queue), Some(RunOutcome::Started { agent }));
        assert_eq!(hub.agents[&agent].queue.len(), 1, "it waits for the turn");
        assert!(hub.agents[&agent].scheduled.prompts.is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_existing_agent_that_exited_resumes_then_gets_the_prompt() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("app");
        std::fs::create_dir_all(&folder).unwrap();
        state_with(&temp.path().join("state"), vec![record(1, &folder, None)]);
        let (mut hub, mut inputs) = recording_hub(temp.path());
        let agent = AgentId::new(1);
        let id = put_task(
            &mut hub,
            spec(existing_agent(agent, AgentWorks::SendAfterTurn)),
            nine_on(0),
        );

        hub.run_due_tasks(nine_on(0));
        let starting = hub.agents[&agent].starting;
        until(&mut hub, &mut inputs, |hub| !hub.agents[&agent].starting).await;

        assert!(starting);
        assert_eq!(outcome(&hub, id), Some(RunOutcome::Started { agent }));
        assert!(hub.agents[&agent].record.running);
        assert_eq!(user_messages(&hub, agent), [PROMPT]);
        assert!(claude_read(&folder, PROMPT).await, "claude got the prompt");
    }

    #[test]
    fn a_paused_task_does_not_run_and_a_closed_agent_pauses_its_task() {
        let temp = tempfile::tempdir().unwrap();
        let state_dir = temp.path().join("state");
        state_with(&state_dir, vec![record(1, temp.path(), None)]);
        let mut hub = Hub::for_tests(&state_dir);
        let agent = AgentId::new(1);
        let saved = save_at(
            &mut hub,
            None,
            spec(existing_agent(agent, AgentWorks::SendAfterTurn)),
            at(MIDNIGHT),
        );
        let Ok(ResponseBody::Task(saved)) = saved else {
            panic!("the task was not saved: {saved:?}");
        };
        let id = saved.id;
        let pause = |paused| TaskPauseParams { task: id, paused };

        hub.set_task_paused_at(pause(true), at(MIDNIGHT)).unwrap();
        let while_paused = task(&hub, id).next_run;
        hub.run_due_tasks(nine_on(2));
        let ran_while_paused = task(&hub, id).last_run.clone();
        hub.set_task_paused_at(pause(false), at(MIDNIGHT + DAY + 10 * HOUR))
            .unwrap();
        let resumed = task(&hub, id).next_run;
        hub.discard(agent);
        let closed = task(&hub, id).clone();
        let resume_again = hub.set_task_paused_at(pause(false), at(MIDNIGHT));

        assert_eq!(saved.next_run, Some(nine_on(0)));
        assert_eq!((while_paused, ran_while_paused), (None, None));
        assert_eq!(resumed, Some(nine_on(2)), "the next time after the resume");
        assert!(closed.paused);
        assert_eq!(closed.paused_because.as_deref(), Some(AGENT_CLOSED));
        assert_eq!(closed.next_run, None);
        assert_eq!(
            resume_again.map_err(|error| error.code),
            Err(ErrorCode::InvalidRequest)
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_now_runs_a_paused_task_and_a_run_that_cannot_start_keeps_the_task() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs) = recording_hub(temp.path());
        let agent = started(&mut hub, &mut inputs, temp.path()).await;
        let to_agent = put_task(
            &mut hub,
            spec(existing_agent(agent, AgentWorks::Skip)),
            nine_on(0),
        );
        hub.set_task_paused_at(
            TaskPauseParams {
                task: to_agent,
                paused: true,
            },
            at(MIDNIGHT),
        )
        .unwrap();
        let gone = temp.path().join("gone");
        let runs_in = new_agent(&gone, LastRunWorks::Skip, KeepRuns::All);
        let no_folder = put_task(&mut hub, spec(runs_in), nine_on(0));

        let (reply, answered) = oneshot::channel();
        hub.run_task_now_at(TaskParams { task: to_agent }, at(MIDNIGHT), reply);
        let sent = hub.await_answer(&mut inputs, answered).await;
        let (reply, answered) = oneshot::channel();
        hub.run_task_now_at(TaskParams { task: no_folder }, at(MIDNIGHT), reply);
        let failed_run = hub.await_answer(&mut inputs, answered).await;

        assert_eq!(sent, Ok(ResponseBody::Done));
        assert_eq!(user_messages(&hub, agent), [PROMPT]);
        assert_eq!(task(&hub, to_agent).next_run, None, "it stays paused");
        let Err(error) = failed_run else {
            panic!("the run started without its folder");
        };
        let Some(RunOutcome::Failed { reason }) = outcome(&hub, no_folder) else {
            panic!("the run is not marked failed");
        };
        assert_eq!(reason, error.message);
        assert!(reason.contains("gone"), "{reason}");
        assert!(!task(&hub, no_folder).paused);
        assert_eq!(task(&hub, no_folder).next_run, Some(nine_on(0)));
    }

    /// Nine runs: the five newest stay, and of the four older ones, those that need you, are
    /// marked, work or start stay too.
    #[test]
    fn keeping_the_last_five_closes_older_runs_but_spares_those_in_use() {
        let temp = tempfile::tempdir().unwrap();
        let state_dir = temp.path().join("state");
        let id = TaskId::new(1);
        let mut agents: Vec<AgentRecord> = (1..=9)
            .map(|agent| record(agent, temp.path(), Some(id)))
            .collect();
        agents[0].mark = Mark::ToHandle;
        agents.push(record(10, temp.path(), None));
        state_with(&state_dir, agents);
        let runs_in = new_agent(temp.path(), LastRunWorks::Skip, KeepRuns::LastFive);
        tasks_file_with(&state_dir, id, spec(runs_in));
        let mut hub = Hub::for_tests(&state_dir);
        hub.agents.get_mut(&AgentId::new(2)).unwrap().starting = true;
        let agent = hub.agents.get_mut(&AgentId::new(3)).unwrap();
        agent
            .harness
            .process_started(&mut agent.view, ProcessSession::Resumed);
        let working = &mut agent.view;
        working.add_prompt(
            &Prompt {
                text: "Go on".to_owned(),
                images: Vec::new(),
            },
            at(MIDNIGHT),
        );
        working.take_events();

        hub.prune_runs(id);

        let left: Vec<u32> = hub.agents.keys().map(|agent| agent.get()).collect();
        assert_eq!(left, [1, 2, 3, 5, 6, 7, 8, 9, 10]);
    }

    /// It has the status of an idle agent until the model runs.
    #[test]
    fn a_run_that_waits_for_its_model_counts_as_working() {
        let temp = tempfile::tempdir().unwrap();
        let state_dir = temp.path().join("state");
        let id = TaskId::new(1);
        let agents = (1..=6)
            .map(|agent| record(agent, temp.path(), Some(id)))
            .collect();
        state_with(&state_dir, agents);
        let runs_in = new_agent(temp.path(), LastRunWorks::Skip, KeepRuns::LastFive);
        tasks_file_with(&state_dir, id, spec(runs_in));
        let mut hub = Hub::for_tests(&state_dir);
        for agent in [1, 6] {
            let agent = hub.agents.get_mut(&AgentId::new(agent)).unwrap();
            agent.model_gate = ModelGate::HoldsStart;
        }

        let last_run_works = hub.last_run_works(id);
        hub.prune_runs(id);

        assert!(last_run_works);
        assert_eq!(hub.agents.len(), 6, "the oldest run waits too");
    }

    /// Its login is not the one its profile chose, so its message goes to its next process.
    #[test]
    fn a_run_whose_message_waits_for_its_restart_counts_as_working() {
        let temp = tempfile::tempdir().unwrap();
        let state_dir = temp.path().join("state");
        let id = TaskId::new(1);
        state_with(&state_dir, vec![record(1, temp.path(), Some(id))]);
        let runs_in = new_agent(temp.path(), LastRunWorks::Skip, KeepRuns::LastFive);
        tasks_file_with(&state_dir, id, spec(runs_in));
        let mut hub = Hub::for_tests(&state_dir);
        let agent = hub.agents.get_mut(&AgentId::new(1)).unwrap();
        agent.old_login = Some(OldLogin::new(Instant::now()));
        let prompt = Prompt {
            text: PROMPT.to_owned(),
            images: Vec::new(),
        };
        let line = agent.harness.kind().prompt_line(&prompt).unwrap();

        let without_message = hub.last_run_works(id);
        let agent = hub.agents.get_mut(&AgentId::new(1)).unwrap();
        agent.queue.push_back(QueuedPrompt {
            id: Some(PromptId::new(1)),
            line,
            prompt,
        });
        let with_message = hub.last_run_works(id);

        assert_eq!((without_message, with_message), (false, true));
    }

    /// Closing an agent that moves to another folder would end the move the user asked for.
    #[test]
    fn keeping_the_last_five_spares_an_older_run_that_moves() {
        let temp = tempfile::tempdir().unwrap();
        let state_dir = temp.path().join("state");
        let id = TaskId::new(1);
        let agents = (1..=7)
            .map(|agent| record(agent, temp.path(), Some(id)))
            .collect();
        state_with(&state_dir, agents);
        let runs_in = new_agent(temp.path(), LastRunWorks::Skip, KeepRuns::LastFive);
        tasks_file_with(&state_dir, id, spec(runs_in));
        let mut hub = Hub::for_tests(&state_dir);
        hub.agents.get_mut(&AgentId::new(1)).unwrap().moving =
            Some(PendingMove::leaving(MoveStage::Copying));

        hub.prune_runs(id);

        let left: Vec<u32> = hub.agents.keys().map(|agent| agent.get()).collect();
        assert_eq!(left, [1, 3, 4, 5, 6, 7]);
    }

    /// Closing an agent deletes its scheduled prompts, which the user wrote for later.
    #[test]
    fn keeping_the_last_five_spares_an_older_run_with_scheduled_prompts() {
        let temp = tempfile::tempdir().unwrap();
        let state_dir = temp.path().join("state");
        let id = TaskId::new(1);
        let agents = (1..=8)
            .map(|agent| record(agent, temp.path(), Some(id)))
            .collect();
        state_with(&state_dir, agents);
        let runs_in = new_agent(temp.path(), LastRunWorks::Skip, KeepRuns::LastFive);
        tasks_file_with(&state_dir, id, spec(runs_in));
        let mut hub = Hub::for_tests(&state_dir);
        let later = Prompt {
            text: "Check the build".to_owned(),
            images: Vec::new(),
        };
        for agent in [1, 2] {
            let scheduled = &mut hub.agents.get_mut(&AgentId::new(agent)).unwrap().scheduled;
            let prompt = scheduled
                .add(
                    later.clone(),
                    nine_on(1),
                    SendTrigger::Time,
                    at(MIDNIGHT),
                    None,
                )
                .unwrap();
            if agent == 2 {
                scheduled.set_failed(prompt, Some("claude did not start".to_owned()));
            }
        }

        hub.prune_runs(id);

        let left: Vec<u32> = hub.agents.keys().map(|agent| agent.get()).collect();
        assert_eq!(left, [1, 2, 4, 5, 6, 7, 8]);
    }

    #[test]
    fn keeping_every_run_closes_none() {
        let temp = tempfile::tempdir().unwrap();
        let state_dir = temp.path().join("state");
        let id = TaskId::new(1);
        let agents = (1..=7)
            .map(|agent| record(agent, temp.path(), Some(id)))
            .collect();
        state_with(&state_dir, agents);
        let runs_in = new_agent(temp.path(), LastRunWorks::Skip, KeepRuns::All);
        tasks_file_with(&state_dir, id, spec(runs_in));
        let mut hub = Hub::for_tests(&state_dir);

        hub.prune_runs(id);

        assert_eq!(hub.agents.len(), 7);
    }

    /// The app asks `tasks.list` at each connection, so a change needs no number and no log, and
    /// every task's prompt stays out of the replays.
    #[test]
    fn a_change_of_the_tasks_reaches_every_client_and_stays_out_of_the_logs() {
        let temp = tempfile::tempdir().unwrap();
        let state_dir = temp.path().join("state");
        state_with(&state_dir, vec![record(1, temp.path(), None)]);
        let mut hub = Hub::for_tests(&state_dir);
        let mut clients: Vec<mpsc::Receiver<Frame>> = (0..2)
            .map(|_| {
                let (client, frames) = mpsc::channel(16);
                hub.clients.push(client);
                frames
            })
            .collect();
        let seq_before = hub.last_seq;

        let to_agent = spec(existing_agent(AgentId::new(1), AgentWorks::SendAfterTurn));
        save_at(&mut hub, None, to_agent, at(MIDNIGHT)).unwrap();

        for frames in &mut clients {
            let frame = frames.try_recv().expect("the client got the change");
            let message: serde_json::Value = serde_json::from_slice(frame.as_bytes()).unwrap();
            assert_eq!(message["type"], "tasks_changed", "{message}");
            assert_eq!(message["tasks"][0]["spec"]["prompt"], PROMPT);
            assert!(frames.try_recv().is_err(), "one message");
        }
        assert_eq!(hub.last_seq, seq_before);
        let log = std::fs::read_to_string(hub.logs.path(LogName::Daemon)).unwrap_or_default();
        assert!(!log.contains(PROMPT), "{log}");
    }

    #[test]
    fn tasks_survive_a_restart_and_their_ids_never_come_back() {
        let temp = tempfile::tempdir().unwrap();
        let state_dir = temp.path().join("state");
        state_with(&state_dir, vec![record(1, temp.path(), None)]);
        let agent = AgentId::new(1);
        let mut hub = Hub::for_tests(&state_dir);
        let to_agent = spec(existing_agent(agent, AgentWorks::SendAfterTurn));
        save_at(&mut hub, None, to_agent.clone(), at(MIDNIGHT)).unwrap();
        save_at(&mut hub, None, to_agent.clone(), at(MIDNIGHT)).unwrap();
        hub.remove_task(TaskParams {
            task: TaskId::new(2),
        })
        .unwrap();
        let renamed = TaskSpec {
            name: "  Nightly check ".to_owned(),
            ..to_agent.clone()
        };
        save_at(&mut hub, Some(TaskId::new(1)), renamed, at(MIDNIGHT)).unwrap();
        let before = hub.tasks.tasks.clone();

        let mut restarted = Hub::for_tests(&state_dir);
        let added = save_at(&mut restarted, None, to_agent, at(MIDNIGHT));

        assert_eq!(before.len(), 1);
        assert_eq!(before[0].spec.name, "Nightly check");
        assert_eq!(restarted.tasks.tasks[0], before[0]);
        let Ok(ResponseBody::Task(added)) = added else {
            panic!("the task was not saved: {added:?}");
        };
        assert_eq!(added.id, TaskId::new(3), "an id never comes back");
        assert_eq!(
            restarted.list_tasks(),
            ResponseBody::Tasks {
                tasks: vec![before[0].clone(), *added],
            }
        );
    }

    /// A `tasks.json` that does not read, as one a newer daemon wrote: the next save must not
    /// replace it, and a new task must not take the id of an old task whose runs remain.
    #[test]
    fn an_unreadable_tasks_file_stays_and_ids_stay_above_the_runs() {
        let temp = tempfile::tempdir().unwrap();
        let state_dir = temp.path().join("state");
        state_with(
            &state_dir,
            vec![
                record(1, temp.path(), Some(TaskId::new(3))),
                record(2, temp.path(), None),
            ],
        );
        let tasks_file = state_dir.join("tasks.json");
        let unreadable =
            r#"{"next_id": 4, "tasks": [{"id": 3, "spec": {"when": {"kind": "monthly"}}}]}"#;
        std::fs::write(&tasks_file, unreadable).unwrap();
        let mut hub = Hub::for_tests(&state_dir);

        let added = save_at(
            &mut hub,
            None,
            spec(existing_agent(AgentId::new(2), AgentWorks::SendAfterTurn)),
            at(MIDNIGHT),
        );

        let Ok(ResponseBody::Task(added)) = added else {
            panic!("the task was not saved: {added:?}");
        };
        assert_eq!(added.id, TaskId::new(4));
        assert_eq!(
            std::fs::read_to_string(state_dir.join("tasks.json.unreadable")).unwrap(),
            unreadable
        );
    }

    #[test]
    fn a_task_that_cannot_run_is_refused_with_its_reason() {
        let temp = tempfile::tempdir().unwrap();
        let state_dir = temp.path().join("state");
        state_with(&state_dir, vec![record(1, temp.path(), None)]);
        let mut hub = Hub::for_tests(&state_dir);
        let to_agent = spec(existing_agent(AgentId::new(1), AgentWorks::SendAfterTurn));
        let mut refusal = |spec: TaskSpec| {
            save_at(&mut hub, None, spec, at(MIDNIGHT)).map_err(|error| (error.code, error.message))
        };
        let invalid = |message: &str| Err((ErrorCode::InvalidRequest, message.to_owned()));

        let no_name = refusal(TaskSpec {
            name: " ".to_owned(),
            ..to_agent.clone()
        });
        let no_prompt = refusal(TaskSpec {
            prompt: String::new(),
            ..to_agent.clone()
        });
        let too_slow = refusal(TaskSpec {
            when: Schedule::Hourly {
                every: 25,
                from: TaskTime::new(0, 0),
            },
            ..to_agent.clone()
        });
        let passed = refusal(TaskSpec {
            when: Schedule::Once {
                date: TaskDate::new(2026, 12, 13),
                time: TaskTime::new(9, 0),
            },
            ..to_agent.clone()
        });
        let no_day = refusal(TaskSpec {
            when: Schedule::Weekly {
                days: Vec::<Weekday>::new(),
                time: TaskTime::new(9, 0),
            },
            ..to_agent.clone()
        });
        let no_profile = refusal(spec(RunsIn::NewAgent {
            profile: ProfileId::new(9),
            folder: temp.path().to_owned(),
            if_last_run_works: LastRunWorks::Skip,
            keep: KeepRuns::All,
        }));
        let no_agent = refusal(spec(existing_agent(AgentId::new(7), AgentWorks::Skip)));
        let unknown_task = save_at(
            &mut hub,
            Some(TaskId::new(4)),
            to_agent.clone(),
            at(MIDNIGHT),
        );
        for _ in 0..MAX_TASKS {
            save_at(&mut hub, None, to_agent.clone(), at(MIDNIGHT)).unwrap();
        }
        let one_more = save_at(&mut hub, None, to_agent, at(MIDNIGHT));

        assert_eq!(no_name, invalid("give the task a name"));
        assert_eq!(no_prompt, invalid("write the prompt the task sends"));
        assert_eq!(
            too_slow,
            invalid("a task runs every 1 to 24 hours, not every 25")
        );
        assert_eq!(passed, invalid("that time has passed"));
        assert_eq!(no_day, invalid("pick at least one day of the week"));
        assert_eq!(
            no_profile,
            Err((ErrorCode::NotFound, "no profile 9".to_owned()))
        );
        assert_eq!(
            no_agent,
            Err((ErrorCode::NotFound, "no agent 7".to_owned()))
        );
        assert_eq!(
            unknown_task.map_err(|error| error.code),
            Err(ErrorCode::NotFound)
        );
        assert_eq!(
            one_more.map_err(|error| error.message),
            Err(format!("a machine keeps at most {MAX_TASKS} tasks"))
        );
        assert_eq!(hub.tasks.tasks.len(), MAX_TASKS);
    }

    #[tokio::test]
    async fn a_new_agents_folder_must_be_a_folder_and_is_kept_resolved() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs) = Hub::for_tests_with_inputs(&temp.path().join("state"));
        let file = temp.path().join("notes.txt");
        std::fs::write(&file, "x").unwrap();
        let folder = temp.path().join("shop");
        std::fs::create_dir_all(&folder).unwrap();
        let in_folder = |folder: &Path| spec(new_agent(folder, LastRunWorks::Skip, KeepRuns::All));
        let save = |hub: &mut Hub, spec: TaskSpec| {
            let (reply, answered) = oneshot::channel();
            hub.save_task_at(
                TaskSaveParams {
                    task: None,
                    spec,
                    images: None,
                },
                at(MIDNIGHT),
                reply,
            );
            answered
        };

        let answered = save(&mut hub, in_folder(&file));
        let not_a_folder = hub.await_answer(&mut inputs, answered).await;
        let answered = save(&mut hub, in_folder(&temp.path().join("shop/../shop")));
        let saved = hub.await_answer(&mut inputs, answered).await;

        assert_eq!(
            not_a_folder.map_err(|error| error.code),
            Err(ErrorCode::InvalidRequest)
        );
        let Ok(ResponseBody::Task(saved)) = saved else {
            panic!("the task was not saved: {saved:?}");
        };
        let RunsIn::NewAgent { folder: kept, .. } = saved.spec.runs_in else {
            panic!("the task changed its place");
        };
        // As an agent's folder: resolved, and on Windows in the form a user writes.
        assert_eq!(
            kept,
            windows_path::shown_path(&folder.canonicalize().unwrap())
        );
        assert_eq!(hub.tasks.tasks.len(), 1);
    }

    /// A PNG's base64, which a run's line to `claude` holds as it is.
    const PNG: &str = "iVBORw0KGgo=";

    fn png() -> Image {
        Image {
            media_type: ImageMediaType::Png,
            data: Base64::new(PNG.to_owned()),
        }
    }

    /// Saves a task with `images`, whose answer needs no file system.
    fn save_images_at(
        hub: &mut Hub,
        task: Option<TaskId>,
        spec: TaskSpec,
        images: Option<Vec<Image>>,
    ) -> Result<ResponseBody, ErrorBody> {
        let (reply, mut answered) = oneshot::channel();
        let params = TaskSaveParams { task, spec, images };
        hub.save_task_at(params, at(MIDNIGHT), reply);
        answered.try_recv().expect("answered at once").into_result()
    }

    fn images_of(hub: &Hub, task: TaskId) -> Result<ResponseBody, ErrorBody> {
        hub.images_of_task(TaskParams { task })
    }

    #[test]
    fn a_tasks_images_survive_a_restart_answer_for_editing_and_leave_with_the_task() {
        let temp = tempfile::tempdir().unwrap();
        let state_dir = temp.path().join("state");
        state_with(&state_dir, vec![record(1, temp.path(), None)]);
        let mut hub = Hub::for_tests(&state_dir);
        let to_agent = spec(existing_agent(AgentId::new(1), AgentWorks::SendAfterTurn));
        let id = TaskId::new(1);
        let file = state_dir.join("task-images").join("1.json");
        save_images_at(&mut hub, None, to_agent.clone(), Some(vec![png(), png()])).unwrap();
        let renamed = TaskSpec {
            name: "Nightly check".to_owned(),
            ..to_agent
        };
        // An edit that leaves the images out keeps them.
        save_images_at(&mut hub, Some(id), renamed, None).unwrap();

        let mut restarted = Hub::for_tests(&state_dir);
        let count = restarted.tasks.get(id).map(|task| task.image_count);
        let for_editing = images_of(&restarted, id);
        let kept = file.exists();
        restarted.remove_task(TaskParams { task: id }).unwrap();

        assert_eq!(count, Some(2));
        assert_eq!(
            for_editing,
            Ok(ResponseBody::TaskImages {
                images: vec![png(), png()]
            })
        );
        assert!(kept);
        assert!(!file.exists(), "the images leave with the task");
        assert_eq!(
            images_of(&restarted, id).map_err(|error| error.code),
            Err(ErrorCode::NotFound)
        );
    }

    #[test]
    fn an_empty_set_of_images_clears_them() {
        let temp = tempfile::tempdir().unwrap();
        let state_dir = temp.path().join("state");
        state_with(&state_dir, vec![record(1, temp.path(), None)]);
        let mut hub = Hub::for_tests(&state_dir);
        let to_agent = spec(existing_agent(AgentId::new(1), AgentWorks::SendAfterTurn));
        save_images_at(&mut hub, None, to_agent.clone(), Some(vec![png()])).unwrap();

        save_images_at(&mut hub, Some(TaskId::new(1)), to_agent, Some(Vec::new())).unwrap();

        assert_eq!(hub.tasks.tasks[0].image_count, 0);
        assert!(!state_dir.join("task-images").join("1.json").exists());
        assert_eq!(Hub::for_tests(&state_dir).tasks.tasks[0].image_count, 0);
    }

    #[test]
    fn images_past_a_prompts_limits_are_refused() {
        let temp = tempfile::tempdir().unwrap();
        let state_dir = temp.path().join("state");
        state_with(&state_dir, vec![record(1, temp.path(), None)]);
        let mut hub = Hub::for_tests(&state_dir);
        let to_agent = spec(existing_agent(AgentId::new(1), AgentWorks::SendAfterTurn));

        let many = save_images_at(
            &mut hub,
            None,
            to_agent,
            Some(vec![png(); MAX_TASK_IMAGES + 1]),
        );

        let error = many.unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(error.message, "a task holds at most 10 images, not 11");
        assert!(hub.tasks.tasks.is_empty());
    }

    #[test]
    fn a_file_with_images_past_a_prompts_limits_counts_none_and_does_not_answer() {
        let temp = tempfile::tempdir().unwrap();
        let state_dir = temp.path().join("state");
        state_with(&state_dir, vec![record(1, temp.path(), None)]);
        let mut hub = Hub::for_tests(&state_dir);
        let to_agent = spec(existing_agent(AgentId::new(1), AgentWorks::SendAfterTurn));
        save_images_at(&mut hub, None, to_agent, Some(vec![png()])).unwrap();
        let file = TaskImagesFile {
            images: vec![png(); MAX_TASK_IMAGES + 1],
        };
        file.save(&state_dir.join("task-images").join("1.json"))
            .unwrap();

        let restarted = Hub::for_tests(&state_dir);

        assert_eq!(restarted.tasks.tasks[0].image_count, 0);
        assert_eq!(
            images_of(&restarted, TaskId::new(1)).map_err(|error| error.code),
            Err(ErrorCode::Internal)
        );
    }

    #[test]
    fn tasks_images_reads_the_file_at_each_request() {
        let temp = tempfile::tempdir().unwrap();
        let state_dir = temp.path().join("state");
        state_with(&state_dir, vec![record(1, temp.path(), None)]);
        let mut hub = Hub::for_tests(&state_dir);
        let to_agent = spec(existing_agent(AgentId::new(1), AgentWorks::SendAfterTurn));
        save_images_at(&mut hub, None, to_agent, Some(vec![png()])).unwrap();
        let file = state_dir.join("task-images").join("1.json");
        let saved = images_of(&hub, TaskId::new(1));

        std::fs::remove_file(&file).unwrap();

        assert_eq!(
            saved,
            Ok(ResponseBody::TaskImages {
                images: vec![png()]
            })
        );
        assert_eq!(
            images_of(&hub, TaskId::new(1)),
            Ok(ResponseBody::TaskImages { images: Vec::new() })
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_new_agents_run_after_a_restart_sends_the_images_with_its_first_message() {
        let temp = tempfile::tempdir().unwrap();
        let runs_in = new_agent(temp.path(), LastRunWorks::Skip, KeepRuns::All);
        let id = {
            let (mut hub, _inputs) = recording_hub(temp.path());
            let id = put_task(&mut hub, spec(runs_in), nine_on(0));
            let image_count = hub.keep_task_images(id, vec![png()]).unwrap();
            hub.tasks.get_mut(id).unwrap().image_count = image_count;
            hub.tasks_changed();
            id
        };
        let (mut hub, mut inputs) = recording_hub(temp.path());

        hub.run_due_tasks(nine_on(0));
        until(&mut hub, &mut inputs, |hub| {
            task(hub, id).last_run.is_some()
        })
        .await;

        assert!(matches!(
            outcome(&hub, id),
            Some(RunOutcome::Started { .. })
        ));
        assert!(claude_read(temp.path(), PNG).await, "claude got the image");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_existing_agents_run_sends_the_images_with_the_prompt() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs) = recording_hub(temp.path());
        let agent = started(&mut hub, &mut inputs, temp.path()).await;
        let id = put_task(
            &mut hub,
            spec(existing_agent(agent, AgentWorks::SendAfterTurn)),
            nine_on(0),
        );
        hub.keep_task_images(id, vec![png()]).unwrap();

        hub.run_due_tasks(nine_on(0));

        assert_eq!(outcome(&hub, id), Some(RunOutcome::Started { agent }));
        assert!(claude_read(temp.path(), PNG).await, "claude got the image");
    }
}
