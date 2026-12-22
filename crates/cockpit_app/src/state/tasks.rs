//! Scheduled tasks: each machine's list, the "Scheduled" list's rows, the task page's form, and
//! what the sidebar shows of a task's agents. The daemon keeps the tasks and computes their next
//! run, so the app only shows them, and asks it to change them.

use std::collections::BTreeSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use cockpit_protocol::{
    AgentId, AgentStatus, AgentWorks, Effort, Image, KeepRuns, LastRunWorks, MissedRun,
    PermissionMode, ProfileId, Request, RunOutcome, RunsIn, Schedule, Task, TaskDate, TaskId,
    TaskParams, TaskPauseParams, TaskSaveParams, TaskSpec, TaskTime, TaskZone, Timestamp, Weekday,
    check_task_images,
};
use jiff::civil::Date;
use jiff::tz::TimeZone;
use strum::VariantArray;

use super::actions::{Direction, ImageTooLarge};
use super::app_state::AppState;
use super::drafts::{Drafts, FolderDraft};
use super::folder_field::{self, FieldOwner};
use super::list_search::{self, ListSearch};
use super::machine_picker::{self, MachineOption};
use super::machines::MachineName;
use super::model_menu::ModelMenu;
pub use super::pages::TaskTab;
use super::pages::{self, Page, PageKey};
use super::prompt_box::PromptDraft;
use super::requests::{Outgoing, Purpose};
use super::send_later::Pending;
use super::ui_state::{FolderList, Popover};
use super::{harnesses, profiles};
use crate::format;
use crate::machine::MachineId;

/// What a machine without tasks says in the list, for a daemon that predates them.
pub const OLDER_DAEMON: &str = "Update this machine's daemon to schedule tasks";
/// The help under the task page's prompt.
pub const PROMPT_HELP: &str = "Nobody answers during a run: say what to do when it is unsure. An approval or a question waits for you, and notifies you.";
/// How many next runs the page shows.
const PREVIEW_RUNS: usize = 2;
/// The time a new task runs at.
const DEFAULT_TIME: &str = "09:00";
/// The days "Some days" starts with.
const WORKDAYS: [Weekday; 5] = [
    Weekday::Monday,
    Weekday::Tuesday,
    Weekday::Wednesday,
    Weekday::Thursday,
    Weekday::Friday,
];
const WEEKEND: [Weekday; 2] = [Weekday::Saturday, Weekday::Sunday];

/// What the app holds of one machine's tasks.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum TaskListing {
    /// Since the last connection, nobody asked.
    #[default]
    NotAsked,
    Asking,
    Listed(Vec<Task>),
    /// The daemon answered `unknown method`: it predates tasks.
    OlderDaemon,
    Failed(String),
}

impl TaskListing {
    pub fn tasks(&self) -> &[Task] {
        match self {
            Self::Listed(tasks) => tasks,
            Self::NotAsked | Self::Asking | Self::OlderDaemon | Self::Failed(_) => &[],
        }
    }
}

/// A task of one machine: each daemon numbers its own tasks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TaskKey {
    pub machine: MachineId,
    pub task: TaskId,
}

/// What the task requests leave in the window's state between clicks.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TasksUi {
    /// The task whose row asks "Delete?", in the list.
    pub confirm_delete: Option<TaskKey>,
    /// The tasks the page's "Run now" saved, whose run goes with the next requests.
    pub runs_to_send: Vec<TaskKey>,
}

/// What `tasks.list` gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListAnswer {
    Tasks(Vec<Task>),
    OlderDaemon,
    /// The connection dropped: the next one asks again.
    Lost,
    Failed(String),
}

/// The machine connected: its tasks may have changed while the app was away.
pub fn connected(state: &mut AppState, machine: MachineId) {
    if let Some(known) = state.machines.get_mut(machine) {
        known.tasks = TaskListing::NotAsked;
    }
}

/// `TasksChanged` from the machine's daemon.
pub fn changed(state: &mut AppState, machine: MachineId, tasks: Vec<Task>) {
    if let Some(known) = state.machines.get_mut(machine) {
        known.tasks = TaskListing::Listed(tasks);
    }
}

pub fn listed(state: &mut AppState, machine: MachineId, answer: ListAnswer) {
    let Some(known) = state.machines.get_mut(machine) else {
        return;
    };
    known.tasks = match answer {
        ListAnswer::Tasks(tasks) => TaskListing::Listed(tasks),
        ListAnswer::OlderDaemon => TaskListing::OlderDaemon,
        ListAnswer::Lost => TaskListing::NotAsked,
        ListAnswer::Failed(message) => TaskListing::Failed(message),
    };
}

/// `tasks.list` to each connected machine that was not asked since it connected, and the runs the
/// page's "Run now" saved.
pub fn needed_requests(state: &mut AppState) -> Vec<Outgoing> {
    let mut requests = Vec::new();
    for (machine, known) in state.machines.all_mut() {
        if known.is_connected() && known.tasks == TaskListing::NotAsked {
            known.tasks = TaskListing::Asking;
            requests.push(Outgoing {
                request: Request::TasksList,
                purpose: Purpose::Tasks,
                to: machine,
            });
        }
    }
    requests.extend(images_requests(state));
    let runs = std::mem::take(&mut state.ui.tasks.runs_to_send);
    for key in runs {
        requests.extend(run_now(state, key));
    }
    requests
}

/// The task `key`, when its machine listed it.
pub fn task(state: &AppState, key: TaskKey) -> Option<&Task> {
    state
        .machines
        .get(key.machine)?
        .tasks
        .tasks()
        .iter()
        .find(|task| task.id == key.task)
}

/// Opens or closes the "Scheduled" list.
pub fn toggle_list(state: &mut AppState) {
    state.ui.tasks.confirm_delete = None;
    state.ui.toggle_popover(Popover::Scheduled);
}

/// The "Scheduled" list: every task of every machine that listed its tasks, the messages to send
/// later, and the machines whose daemon predates tasks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListView {
    pub tasks: Vec<TaskRow>,
    pub messages: Vec<MessageRow>,
    /// The names of the machines whose daemon predates tasks.
    pub older: Vec<String>,
    /// "3 tasks, 1 message".
    pub count: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskRow {
    pub key: TaskKey,
    pub name: String,
    /// When it runs next, `None` while paused or with no run left.
    pub next: Option<String>,
    pub paused: bool,
    /// Why the daemon paused it, as its tooltip.
    pub paused_because: Option<String>,
    /// "Weekdays at 02:00 · devbox · shop · new agent".
    pub how: String,
    pub last: LastRun,
    /// A request about it is on its way.
    pub busy: bool,
    /// Its row asks "Delete?".
    pub confirming: bool,
}

/// How a task's last run went, as its row says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LastRun {
    Never,
    /// The run's agent waits for you.
    NeedsYou,
    Ran {
        day: String,
    },
    Skipped {
        day: String,
        reason: String,
    },
    Failed {
        day: String,
        reason: String,
    },
}

/// An agent with a message to send later.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageRow {
    pub agent: AgentId,
    pub title: String,
    pub at: String,
}

pub fn list_view(state: &AppState, now: SystemTime) -> ListView {
    let mut tasks = Vec::new();
    let mut older = Vec::new();
    for (machine, known) in state.machines.all() {
        if known.tasks == TaskListing::OlderDaemon {
            older.push(MachineName::of(state, machine).name);
        }
        for task in known.tasks.tasks() {
            tasks.push(task_row(state, machine, task, now));
        }
    }
    let mut scheduled: Vec<(Timestamp, &str, AgentId)> = state
        .agents
        .values()
        .filter_map(|entry| {
            let at = entry.summary.next_scheduled_at?;
            Some((at, entry.summary.title.as_str(), entry.id()))
        })
        .collect();
    scheduled.sort();
    let messages: Vec<MessageRow> = scheduled
        .into_iter()
        .map(|(at, title, agent)| MessageRow {
            agent,
            title: title.to_owned(),
            at: format::scheduled_time(at, now).unwrap_or_default(),
        })
        .collect();
    let count = format!(
        "{}, {}",
        format::count(tasks.len(), "task", "tasks"),
        format::count(messages.len(), "message", "messages")
    );
    ListView {
        tasks,
        messages,
        older,
        count,
    }
}

fn task_row(state: &AppState, machine: MachineId, task: &Task, now: SystemTime) -> TaskRow {
    let key = TaskKey {
        machine,
        task: task.id,
    };
    TaskRow {
        key,
        name: task.spec.name.clone(),
        next: task
            .next_run
            .filter(|_| !task.paused)
            .and_then(|at| format::scheduled_time(at, now)),
        paused: task.paused,
        paused_because: task.paused_because.clone(),
        how: how_line(state, machine, &task.spec),
        last: last_run(state, task, now),
        busy: state.ui.pending.contains(&Pending::Task(key)),
        confirming: state.ui.tasks.confirm_delete == Some(key),
    }
}

/// "Weekdays at 02:00 · devbox · shop · new agent". The machine shows when the app reaches
/// several.
pub fn how_line(state: &AppState, machine: MachineId, spec: &TaskSpec) -> String {
    let mut parts = vec![describe_when(&spec.when)];
    if state.machines.len() > 1 {
        parts.push(MachineName::of(state, machine).name);
    }
    match &spec.runs_in {
        RunsIn::NewAgent { folder, .. } => {
            parts.push(folder_name(state, machine, folder));
            parts.push("new agent".to_owned());
        }
        RunsIn::Agent { agent, .. } => {
            let title = state.agents.get(agent).map_or_else(
                || "an agent that is gone".to_owned(),
                |entry| format!("\"{}\"", entry.summary.title),
            );
            parts.push(format!("in {title}"));
        }
    }
    parts.join(" · ")
}

/// The folder's own name, by the path rules of its machine.
fn folder_name(state: &AppState, machine: MachineId, folder: &Path) -> String {
    let text = folder.to_string_lossy();
    let style = state
        .machines
        .get(machine)
        .map(|known| known.daemon.path_style());
    style
        .and_then(|style| style.file_name(&text).map(str::to_owned))
        .unwrap_or_else(|| text.into_owned())
}

fn last_run(state: &AppState, task: &Task, now: SystemTime) -> LastRun {
    let Some(run) = &task.last_run else {
        return LastRun::Never;
    };
    let day = format::run_day(run.at, now).unwrap_or_default();
    match &run.outcome {
        RunOutcome::Started { agent } => {
            let needs_you = state
                .agents
                .get(agent)
                .is_some_and(|entry| entry.summary.status == AgentStatus::NeedsYou);
            if needs_you {
                LastRun::NeedsYou
            } else {
                LastRun::Ran { day }
            }
        }
        RunOutcome::Skipped { reason } => LastRun::Skipped {
            day,
            reason: reason.clone(),
        },
        RunOutcome::Failed { reason } => LastRun::Failed {
            day,
            reason: reason.clone(),
        },
    }
}

/// A schedule in words: "Weekdays at 02:00", "Every 3 hours from 08:00", "Once, Tue 15 Dec at
/// 09:00".
pub fn describe_when(when: &Schedule) -> String {
    match when {
        Schedule::Once { date, time } => {
            let day = Date::new(
                date.year,
                i8::try_from(date.month).unwrap_or(0),
                i8::try_from(date.day).unwrap_or(0),
            );
            let day = day.map_or_else(
                |_| format!("{}-{:02}-{:02}", date.year, date.month, date.day),
                |day| day.strftime("%a %-d %b").to_string(),
            );
            format!("Once, {day} at {}", clock(*time))
        }
        Schedule::Daily { time } => format!("Every day at {}", clock(*time)),
        Schedule::Weekly { days, time } => {
            format!("{} at {}", describe_days(days), clock(*time))
        }
        Schedule::Hourly { every: 24, from } => format!("Every day at {}", clock(*from)),
        Schedule::Hourly { every: 1, from } if *from == TaskTime::new(0, 0) => {
            "Every hour".to_owned()
        }
        Schedule::Hourly { every: 1, from } => format!("Every hour from {}", clock(*from)),
        Schedule::Hourly { every, from } => {
            format!("Every {every} hours from {}", clock(*from))
        }
    }
}

/// "Weekdays", "Weekends", "Every day", "Mondays", or "Mon, Wed and Fri".
fn describe_days(days: &[Weekday]) -> String {
    let set: BTreeSet<Weekday> = days.iter().copied().collect();
    if set.len() == Weekday::VARIANTS.len() {
        return "Every day".to_owned();
    }
    if set == WORKDAYS.into_iter().collect() {
        return "Weekdays".to_owned();
    }
    if set == WEEKEND.into_iter().collect() {
        return "Weekends".to_owned();
    }
    let days: Vec<Weekday> = set.into_iter().collect();
    if let [day] = days.as_slice() {
        return plural_day(*day).to_owned();
    }
    let names: Vec<&str> = days.iter().map(|day| weekday_label(*day)).collect();
    match names.split_last() {
        Some((last, first)) if !first.is_empty() => format!("{} and {last}", first.join(", ")),
        Some((last, _)) => (*last).to_owned(),
        None => "No day".to_owned(),
    }
}

/// A day's short name on its chip: "Mon".
pub fn weekday_label(day: Weekday) -> &'static str {
    match day {
        Weekday::Monday => "Mon",
        Weekday::Tuesday => "Tue",
        Weekday::Wednesday => "Wed",
        Weekday::Thursday => "Thu",
        Weekday::Friday => "Fri",
        Weekday::Saturday => "Sat",
        Weekday::Sunday => "Sun",
    }
}

fn plural_day(day: Weekday) -> &'static str {
    match day {
        Weekday::Monday => "Mondays",
        Weekday::Tuesday => "Tuesdays",
        Weekday::Wednesday => "Wednesdays",
        Weekday::Thursday => "Thursdays",
        Weekday::Friday => "Fridays",
        Weekday::Saturday => "Saturdays",
        Weekday::Sunday => "Sundays",
    }
}

/// "02:00".
pub fn clock(time: TaskTime) -> String {
    format!("{:02}:{:02}", time.hour, time.minute)
}

/// Asks before the task leaves.
pub fn ask_delete(state: &mut AppState, key: TaskKey) {
    state.ui.tasks.confirm_delete = Some(key);
}

/// "Keep" on the row that asked.
pub fn keep(state: &mut AppState) {
    state.ui.tasks.confirm_delete = None;
}

/// `tasks.run_now`, unless a request about the task is on its way.
pub fn run_now(state: &mut AppState, key: TaskKey) -> Option<Outgoing> {
    let request = Request::TasksRunNow(TaskParams { task: key.task });
    action(state, key, request)
}

pub fn set_paused(state: &mut AppState, key: TaskKey, paused: bool) -> Option<Outgoing> {
    let request = Request::TasksSetPaused(TaskPauseParams {
        task: key.task,
        paused,
    });
    action(state, key, request)
}

pub fn remove(state: &mut AppState, key: TaskKey) -> Option<Outgoing> {
    state.ui.tasks.confirm_delete = None;
    action(
        state,
        key,
        Request::TasksRemove(TaskParams { task: key.task }),
    )
}

fn action(state: &mut AppState, key: TaskKey, request: Request) -> Option<Outgoing> {
    if !state.ui.pending.insert(Pending::Task(key)) {
        return None;
    }
    Some(Outgoing {
        request,
        purpose: Purpose::TaskAction { task: key },
        to: key.machine,
    })
}

/// The answer to a request of the list: its buttons take clicks again, and a failure shows.
pub fn action_answered(state: &mut AppState, key: TaskKey, failure: Option<String>) {
    state.ui.pending.remove(&Pending::Task(key));
    if let Some(message) = failure {
        state.ui.report(message);
    }
}

/// Where the task page's runs go.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Place {
    #[default]
    NewAgent,
    Agent,
}

/// The task page's "When".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, VariantArray)]
pub enum WhenKind {
    Once,
    #[default]
    EveryDay,
    SomeDays,
    EveryFewHours,
}

impl WhenKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Once => "Once",
            Self::EveryDay => "Every day",
            Self::SomeDays => "Some days",
            Self::EveryFewHours => "Every few hours",
        }
    }
}

/// A menu of the task page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskMenu {
    Machine,
    Profile,
    Agent,
    Model,
    Mode,
}

/// The task page's tabs: a saved task's settings, and its last runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TaskSection {
    #[default]
    Settings,
    Runs,
}

/// What the page does once the daemon saved the task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterSave {
    Close,
    /// "Run now": the task runs once saved.
    RunNow,
}

/// The task page. Its name, prompt and folder are in the drafts, by its tab (`TaskTab`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskForm {
    pub machine: MachineId,
    /// The task it edits, `None` for a new one.
    pub task: Option<TaskId>,
    pub model: Option<String>,
    pub effort: Option<Effort>,
    pub mode: Option<PermissionMode>,
    pub place: Place,
    pub profile: ProfileId,
    /// The app's id of the existing agent the runs go to.
    pub agent: Option<AgentId>,
    pub when: WhenKind,
    pub days: BTreeSet<Weekday>,
    /// As typed, such as "02:00".
    pub time: String,
    pub date: TaskDate,
    /// Every how many hours, for "Every few hours".
    pub every: u8,
    pub if_last_run_works: LastRunWorks,
    pub keep: KeepRuns,
    pub if_agent_works: AgentWorks,
    pub if_missed: MissedRun,
    pub menu: Option<TaskMenu>,
    pub folders: Option<FolderList>,
    /// A `tasks.save` is on its way.
    pub saving: Option<AfterSave>,
    pub images: FormImages,
    /// Why the form or the daemon refused the task.
    pub error: Option<String>,
    /// The tab the page shows. A new task has its settings alone.
    pub section: TaskSection,
}

impl TaskForm {
    /// The tab of its page.
    pub fn tab(&self) -> TaskTab {
        match self.task {
            Some(task) => TaskTab::Saved(TaskKey {
                machine: self.machine,
                task,
            }),
            None => TaskTab::New,
        }
    }
}

/// What a list of images holds, to tell the page's images from the task's without keeping a copy
/// of their bytes in the form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImagesPrint {
    sizes: Vec<usize>,
    hash: u64,
}

impl ImagesPrint {
    pub fn of(images: &[Image]) -> Self {
        let mut hasher = DefaultHasher::new();
        for image in images {
            image.media_type.hash(&mut hasher);
            image.data.as_str().hash(&mut hasher);
        }
        Self {
            sizes: images
                .iter()
                .map(|image| image.data.as_str().len())
                .collect(),
            hash: hasher.finish(),
        }
    }
}

/// Where the page's images stand against the task's own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormImages {
    /// The draft holds every image. A save sends them once they differ from the task's, `saved`,
    /// which a new task has none of.
    InDraft { saved: ImagesPrint },
    /// The task's `count` images stay with the daemon until `tasks.images` answers, which is
    /// `asked`. A save meanwhile keeps them.
    Fetching { count: u32, asked: bool },
    /// `tasks.images` failed for `why`. The task's `count` images stay with the daemon, and a save
    /// keeps them, until a retry loads them.
    NotLoaded { count: u32, why: String },
}

/// What the task page's text fields hold.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TaskDraft {
    pub name: String,
    pub prompt: PromptDraft,
    /// The existing agent menu's search, while it is open.
    pub agents: ListSearch,
}

/// Opens the task page for a new task, on the selected agent's machine, profile and folder.
pub fn open_new(state: &mut AppState, drafts: &mut Drafts, now: SystemTime) {
    if state.ui.pages.contains(&PageKey::Task(TaskTab::New)) {
        pages::show(state, PageKey::Task(TaskTab::New));
        return;
    }
    let selected = state
        .ui
        .selected
        .and_then(|agent| state.agents.get(&agent))
        .map(|entry| {
            (
                entry.id(),
                entry.summary.profile,
                entry.summary.folder.clone(),
            )
        });
    let machine = selected
        .as_ref()
        .map(|(agent, ..)| MachineId::of(*agent))
        .or_else(|| state.machines.first());
    // No machine can run a task.
    let Some(machine) = machine else {
        return;
    };
    let (profile, folder) = selected.map_or(
        (ProfileId::DEFAULT, PathBuf::new()),
        |(_, profile, folder)| (profile, folder),
    );
    let form = TaskForm {
        machine,
        task: None,
        model: None,
        effort: None,
        mode: None,
        place: Place::NewAgent,
        profile,
        agent: None,
        when: WhenKind::default(),
        days: WORKDAYS.into_iter().collect(),
        time: DEFAULT_TIME.to_owned(),
        date: tomorrow(now),
        every: 1,
        if_last_run_works: LastRunWorks::default(),
        keep: KeepRuns::default(),
        if_agent_works: AgentWorks::default(),
        if_missed: MissedRun::default(),
        menu: None,
        folders: None,
        saving: None,
        error: None,
        images: FormImages::InDraft {
            saved: ImagesPrint::of(&[]),
        },
        section: TaskSection::Settings,
    };
    *drafts.task_mut(TaskTab::New) = TaskDraft::default();
    *drafts.folder_mut(FieldOwner::Task(TaskTab::New)) = FolderDraft {
        text: shown_folder(&folder),
        highlighted: None,
    };
    pages::open(state, Page::Task(Box::new(form)));
}

/// Opens the task page for a new task whose runs go to `agent`, from the agent's schedules.
pub fn open_new_for_agent(
    state: &mut AppState,
    drafts: &mut Drafts,
    agent: AgentId,
    now: SystemTime,
) {
    open_new(state, drafts, now);
    with_form(state, TaskTab::New, |form| {
        form.machine = MachineId::of(agent);
        form.place = Place::Agent;
        form.agent = Some(agent);
        form.menu = None;
        form.folders = None;
    });
}

/// Opens the task page on a task of the list.
pub fn open_task(state: &mut AppState, drafts: &mut Drafts, key: TaskKey, now: SystemTime) {
    let tab = TaskTab::Saved(key);
    if state.ui.pages.contains(&PageKey::Task(tab)) {
        pages::show(state, PageKey::Task(tab));
        return;
    }
    let Some(task) = task(state, key).cloned() else {
        return;
    };
    let spec = task.spec;
    let mut form = TaskForm {
        machine: key.machine,
        task: Some(task.id),
        model: spec.model,
        effort: spec.effort,
        mode: spec.mode,
        place: Place::NewAgent,
        profile: ProfileId::DEFAULT,
        agent: None,
        when: WhenKind::default(),
        days: WORKDAYS.into_iter().collect(),
        time: DEFAULT_TIME.to_owned(),
        date: tomorrow(now),
        every: 1,
        if_last_run_works: LastRunWorks::default(),
        keep: KeepRuns::default(),
        if_agent_works: AgentWorks::default(),
        if_missed: spec.if_missed,
        menu: None,
        folders: None,
        saving: None,
        error: None,
        images: if task.image_count == 0 {
            FormImages::InDraft {
                saved: ImagesPrint::of(&[]),
            }
        } else {
            FormImages::Fetching {
                count: task.image_count,
                asked: false,
            }
        },
        section: TaskSection::Settings,
    };
    let mut folder = PathBuf::new();
    match spec.runs_in {
        RunsIn::NewAgent {
            profile,
            folder: task_folder,
            if_last_run_works,
            keep,
        } => {
            form.profile = profile;
            folder = task_folder;
            form.if_last_run_works = if_last_run_works;
            form.keep = keep;
        }
        RunsIn::Agent {
            agent,
            if_agent_works,
        } => {
            form.place = Place::Agent;
            form.agent = Some(agent);
            form.if_agent_works = if_agent_works;
        }
    }
    match spec.when {
        Schedule::Once { date, time } => {
            form.when = WhenKind::Once;
            form.date = date;
            form.time = clock(time);
        }
        Schedule::Daily { time } => {
            form.when = WhenKind::EveryDay;
            form.time = clock(time);
        }
        Schedule::Weekly { days, time } => {
            form.when = WhenKind::SomeDays;
            form.days = days.into_iter().collect();
            form.time = clock(time);
        }
        Schedule::Hourly { every, from } => {
            form.when = WhenKind::EveryFewHours;
            form.every = every;
            form.time = clock(from);
        }
    }
    *drafts.task_mut(tab) = TaskDraft {
        name: spec.name,
        prompt: PromptDraft {
            text: spec.prompt,
            ..PromptDraft::default()
        },
        agents: ListSearch::default(),
    };
    *drafts.folder_mut(FieldOwner::Task(tab)) = FolderDraft {
        text: shown_folder(&folder),
        highlighted: None,
    };
    pages::open(state, Page::Task(Box::new(form)));
}

fn shown_folder(folder: &Path) -> String {
    if folder.as_os_str().is_empty() {
        String::new()
    } else {
        crate::path_style::shown(folder)
    }
}

/// The day after `now`'s, for a new single run.
fn tomorrow(now: SystemTime) -> TaskDate {
    let day = format::local_day(now)
        .tomorrow()
        .unwrap_or(format::local_day(now));
    TaskDate::new(
        day.year(),
        u8::try_from(day.month()).unwrap_or(1),
        u8::try_from(day.day()).unwrap_or(1),
    )
}

/// Changes the form of the task page `tab`. A change clears the refusal it showed.
pub fn with_form(state: &mut AppState, tab: TaskTab, change: impl FnOnce(&mut TaskForm)) {
    if let Some(form) = state.ui.pages.task_mut(tab) {
        change(form);
        form.error = None;
    }
}

/// The form of the task page `tab`, while it is open.
pub fn form(state: &AppState, tab: TaskTab) -> Option<&TaskForm> {
    state.ui.pages.task(tab)
}

/// Shows the page's settings or its runs. A new task has no runs to show.
pub fn show_section(state: &mut AppState, tab: TaskTab, section: TaskSection) {
    if let Some(form) = state.ui.pages.task_mut(tab) {
        form.section = if form.task.is_some() {
            section
        } else {
            TaskSection::Settings
        };
        form.menu = None;
    }
}

/// Opens `menu`, or closes it when it is open.
pub fn toggle_menu(state: &mut AppState, tab: TaskTab, menu: TaskMenu) {
    with_form(state, tab, |form| {
        form.menu = (form.menu != Some(menu)).then_some(menu);
    });
}

/// Picks the machine the task runs on. Its profile and its agent are that machine's own. A saved
/// task stays on its machine, since another daemon gives its id to a task of its own.
pub fn pick_machine(state: &mut AppState, tab: TaskTab, machine: MachineId) {
    change_profile(state, tab, |form| {
        if form.task.is_some() {
            form.menu = None;
            return;
        }
        if form.machine != machine {
            form.profile = ProfileId::DEFAULT;
            form.agent = None;
            form.folders = None;
        }
        form.machine = machine;
        form.menu = None;
    });
}

pub fn pick_profile(state: &mut AppState, tab: TaskTab, profile: ProfileId) {
    change_profile(state, tab, |form| {
        form.profile = profile;
        form.menu = None;
    });
}

/// Picks the model of the runs. An effort it lacks goes back to the default.
pub fn pick_model(state: &mut AppState, tab: TaskTab, model: Option<String>) {
    let Some(form) = form(state, tab) else {
        return;
    };
    let efforts = ModelMenu::of(state, form.machine, form.profile).efforts(model.as_deref());
    with_form(state, tab, |form| {
        form.model = model;
        form.effort = form.effort.filter(|effort| efforts.contains(effort));
    });
}

/// Changes the form's profile. A model or an effort of one harness means nothing to another: both
/// go back to the default when the change ends in another harness. A profile of the same harness
/// keeps those it has too.
fn change_profile(state: &mut AppState, tab: TaskTab, change: impl FnOnce(&mut TaskForm)) {
    let runs = |state: &AppState| {
        let form = form(state, tab)?;
        let harness = profiles::harness(state, form.machine, form.profile);
        Some((form.machine, form.profile, harness))
    };
    let before = runs(state);
    with_form(state, tab, change);
    let after = runs(state);
    let Some((machine, profile, harness)) = after.filter(|_| after != before) else {
        return;
    };
    let same_harness = before.is_some_and(|(.., before)| before == harness);
    let menu = ModelMenu::of(state, machine, profile);
    with_form(state, tab, |form| {
        if same_harness {
            (form.model, form.effort) = menu.kept(form.model.take(), form.effort);
        } else {
            form.model = None;
            form.effort = None;
            form.mode = harnesses::accepted_mode(harness, form.mode);
        }
    });
}

pub fn pick_agent(state: &mut AppState, tab: TaskTab, agent: AgentId) {
    with_form(state, tab, |form| {
        // A saved task stays on its machine, as `pick_machine` says.
        if form.task.is_some() && form.machine != MachineId::of(agent) {
            form.menu = None;
            return;
        }
        form.machine = MachineId::of(agent);
        form.agent = Some(agent);
        form.menu = None;
    });
}

pub fn toggle_day(state: &mut AppState, tab: TaskTab, day: Weekday) {
    with_form(state, tab, |form| {
        if !form.days.remove(&day) {
            form.days.insert(day);
        }
    });
}

pub fn type_time(state: &mut AppState, tab: TaskTab, text: String) {
    with_form(state, tab, |form| form.time = text);
}

/// The hours between two runs, as typed. A text that is no number gives 0, which the form
/// refuses as a step.
pub fn type_every(state: &mut AppState, tab: TaskTab, text: &str) {
    let every: u8 = text.trim().parse().unwrap_or(0);
    with_form(state, tab, |form| form.every = every);
}

/// "2026-12-15" as a date field gives it.
pub fn parse_date(text: &str) -> Option<TaskDate> {
    let mut parts = text.trim().splitn(3, '-');
    let year: i16 = parts.next()?.parse().ok()?;
    let month: u8 = parts.next()?.parse().ok()?;
    let day: u8 = parts.next()?.parse().ok()?;
    Some(TaskDate::new(year, month, day))
}

/// A date as a date field takes it: "2026-12-15".
pub fn date_text(date: TaskDate) -> String {
    format!("{:04}-{:02}-{:02}", date.year, date.month, date.day)
}

/// The form's schedule, or why its time is no time.
pub fn schedule(form: &TaskForm) -> Result<Schedule, String> {
    let typed = format::parse_clock(&form.time).ok_or(format::CLOCK_REFUSAL)?;
    let time = TaskTime::new(
        u8::try_from(typed.hour()).unwrap_or(u8::MAX),
        u8::try_from(typed.minute()).unwrap_or(u8::MAX),
    );
    Ok(match form.when {
        WhenKind::Once => Schedule::Once {
            date: form.date,
            time,
        },
        WhenKind::EveryDay => Schedule::Daily { time },
        WhenKind::SomeDays => Schedule::Weekly {
            days: form.days.iter().copied().collect(),
            time,
        },
        WhenKind::EveryFewHours => Schedule::Hourly {
            every: form.every,
            from: time,
        },
    })
}

/// This computer's time zone, with its offset at `now`.
pub fn user_zone(now: SystemTime) -> TaskZone {
    let now = Timestamp::from_system_time(now).unwrap_or(Timestamp::from_unix_millis(0));
    TaskZone::of(&TimeZone::system(), now)
}

/// The form's next runs in `zone`, or why it has none.
pub fn next_runs(
    form: &TaskForm,
    zone: &TimeZone,
    now: Timestamp,
) -> Result<Vec<Timestamp>, String> {
    let schedule = schedule(form)?;
    schedule
        .check()
        .map_err(|error| format::sentence(&error.to_string()))?;
    let runs = schedule.runs_after(zone, now, PREVIEW_RUNS);
    if runs.is_empty() {
        return Err("That time has passed.".to_owned());
    }
    Ok(runs)
}

/// The line under "When": the next runs, and whose times they are.
pub fn preview(state: &AppState, form: &TaskForm, now: SystemTime) -> String {
    let Some(now_stamp) = Timestamp::from_system_time(now) else {
        return String::new();
    };
    let runs = match next_runs(form, &TimeZone::system(), now_stamp) {
        Ok(runs) => runs,
        Err(why) => return why,
    };
    let shown: Vec<String> = runs.into_iter().filter_map(format::day_and_time).collect();
    let runs = if form.when == WhenKind::Once {
        format!("Runs {}.", shown.join(", "))
    } else {
        format!("Next runs: {}.", shown.join(", "))
    };
    let MachineName { name, local } = MachineName::of(state, form.machine);
    if local {
        format!("{runs} Times are yours.")
    } else {
        format!("{runs} Times are yours, and {name} runs them at the same moment.")
    }
}

/// The task the form describes, or why it cannot be saved.
pub fn spec(
    state: &AppState,
    drafts: &Drafts,
    form: &TaskForm,
    now: SystemTime,
) -> Result<TaskSpec, String> {
    let runs_in = match form.place {
        Place::NewAgent => {
            let folder = folder_field::typed(state, drafts, FieldOwner::Task(form.tab()))?;
            RunsIn::NewAgent {
                profile: form.profile,
                folder,
                if_last_run_works: form.if_last_run_works,
                keep: form.keep,
            }
        }
        Place::Agent => {
            let Some(agent) = form.agent else {
                return Err("Pick the agent the task sends its prompt to.".to_owned());
            };
            RunsIn::Agent {
                agent,
                if_agent_works: form.if_agent_works,
            }
        }
    };
    let spec = TaskSpec {
        name: drafts.task(form.tab()).name.trim().to_owned(),
        prompt: drafts.task(form.tab()).prompt.text.clone(),
        model: form.model.clone(),
        effort: form.effort,
        mode: form.mode,
        runs_in,
        when: schedule(form)?,
        zone: user_zone(now),
        if_missed: form.if_missed,
    };
    let now = Timestamp::from_system_time(now).unwrap_or(Timestamp::from_unix_millis(0));
    spec.check(now)
        .map_err(|error| format::sentence(&error.to_string()))?;
    Ok(spec)
}

/// "Save the task" or "Run now": sends the task, unless the form refuses it.
pub fn save(
    state: &mut AppState,
    drafts: &Drafts,
    tab: TaskTab,
    then: AfterSave,
    now: SystemTime,
) -> Option<Outgoing> {
    let form = form(state, tab)?;
    if form.saving.is_some() {
        return None;
    }
    let task = form.task;
    let machine = form.machine;
    let images = match images_to_send(form, drafts) {
        Ok(images) => images,
        Err(why) => {
            if let Some(form) = state.ui.pages.task_mut(tab) {
                form.error = Some(why);
            }
            return None;
        }
    };
    let spec = match spec(state, drafts, form, now) {
        Ok(spec) => spec,
        Err(why) => {
            if let Some(form) = state.ui.pages.task_mut(tab) {
                form.error = Some(why);
            }
            return None;
        }
    };
    if let Some(open) = state.ui.pages.task_mut(tab) {
        open.saving = Some(then);
        open.error = None;
        open.menu = None;
    }
    Some(Outgoing {
        request: Request::TasksSave(TaskSaveParams { task, spec, images }),
        purpose: Purpose::TaskSaved { then, tab },
        to: machine,
    })
}

/// Why a save of the form would be refused, before it goes: its images, or what the daemon would
/// refuse too. `None` when it can be saved.
pub fn save_refusal(
    state: &AppState,
    drafts: &Drafts,
    form: &TaskForm,
    now: SystemTime,
) -> Option<String> {
    images_to_send(form, drafts)
        .err()
        .or_else(|| spec(state, drafts, form, now).err())
}

/// Whether the page of a saved task holds changes its task does not: its name, prompt, images,
/// model, effort, mode, where it runs, its schedule or its rules. A page of a new task, or of a task
/// its machine no longer lists, holds none.
pub fn form_differs(state: &AppState, drafts: &Drafts, form: &TaskForm) -> bool {
    let Some(task) = form.task.and_then(|task| {
        self::task(
            state,
            TaskKey {
                machine: form.machine,
                task,
            },
        )
    }) else {
        return false;
    };
    let saved = &task.spec;
    let draft = drafts.task(form.tab());
    let runs_in_differs = match (&saved.runs_in, form.place) {
        (
            RunsIn::NewAgent {
                profile,
                folder,
                if_last_run_works,
                keep,
            },
            Place::NewAgent,
        ) => {
            let typed = drafts.folder(FieldOwner::Task(form.tab())).trim();
            *profile != form.profile
                || typed != shown_folder(folder)
                || *if_last_run_works != form.if_last_run_works
                || *keep != form.keep
        }
        (
            RunsIn::Agent {
                agent,
                if_agent_works,
            },
            Place::Agent,
        ) => Some(*agent) != form.agent || *if_agent_works != form.if_agent_works,
        (RunsIn::NewAgent { .. }, Place::Agent) | (RunsIn::Agent { .. }, Place::NewAgent) => true,
    };
    draft.name.trim() != saved.name
        || draft.prompt.text != saved.prompt
        || match &form.images {
            FormImages::InDraft { saved } => ImagesPrint::of(&draft.prompt.images) != *saved,
            FormImages::Fetching { .. } | FormImages::NotLoaded { .. } => {
                !draft.prompt.images.is_empty()
            }
        }
        || form.model != saved.model
        || form.effort != saved.effort
        || form.mode != saved.mode
        || runs_in_differs
        || schedule(form).ok().as_ref() != Some(&saved.when)
        || form.if_missed != saved.if_missed
}

/// The images a save sends: `None` keeps the task's own.
fn images_to_send(form: &TaskForm, drafts: &Drafts) -> Result<Option<Vec<Image>>, String> {
    let images = &drafts.task(form.tab()).prompt.images;
    // A save sends a task's whole list: the images added meanwhile cannot go without its own.
    let send = match &form.images {
        FormImages::Fetching { .. } if !images.is_empty() => {
            return Err("Wait for the task's images to load, then save.".to_owned());
        }
        FormImages::NotLoaded { .. } if !images.is_empty() => {
            return Err(
                "Load the task's images again with Retry, or remove the images added, then save."
                    .to_owned(),
            );
        }
        FormImages::Fetching { .. } | FormImages::NotLoaded { .. } => false,
        FormImages::InDraft { saved } => ImagesPrint::of(images) != *saved,
    };
    if !send {
        return Ok(None);
    }
    check_task_images(images).map_err(|error| format::sentence(&error.to_string()))?;
    Ok(Some(images.clone()))
}

/// Adds an image to the page's prompt, unless it is over a prompt's limit. While a save is on its
/// way the image is ignored: the save already left without it, and its answer closes the page.
pub fn add_image(
    state: &mut AppState,
    drafts: &mut Drafts,
    tab: TaskTab,
    image: Image,
) -> Result<(), ImageTooLarge> {
    ImageTooLarge::check(image.data.decoded_len())?;
    if form(state, tab).is_none_or(|form| form.saving.is_some()) {
        return Ok(());
    }
    drafts.task_mut(tab).prompt.images.push(image);
    with_form(state, tab, |_| {});
    Ok(())
}

/// Takes the image at `index` out of the page's prompt. While the task's own images load, the
/// draft holds only the images added meanwhile.
pub fn remove_image(state: &mut AppState, drafts: &mut Drafts, tab: TaskTab, index: usize) {
    if form(state, tab).is_none() || index >= drafts.task(tab).prompt.images.len() {
        return;
    }
    drafts.task_mut(tab).prompt.images.remove(index);
    with_form(state, tab, |_| {});
}

/// `tasks.images` for each task page that opened a task with images, once.
fn images_requests(state: &mut AppState) -> Vec<Outgoing> {
    let connected: Vec<MachineId> = state
        .machines
        .all_mut()
        .filter(|(_, known)| known.is_connected())
        .map(|(machine, _)| machine)
        .collect();
    let mut requests = Vec::new();
    for form in state.ui.pages.tasks_mut() {
        let machine = form.machine;
        let (FormImages::Fetching { asked, .. }, Some(task)) = (&mut form.images, form.task) else {
            continue;
        };
        if *asked || !connected.contains(&machine) {
            continue;
        }
        *asked = true;
        requests.push(Outgoing {
            request: Request::TasksImages(TaskParams { task }),
            purpose: Purpose::TaskImages {
                task: TaskKey { machine, task },
            },
            to: machine,
        });
    }
    requests
}

/// What `tasks.images` gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImagesAnswer {
    Images(Vec<Image>),
    /// The connection dropped: the next one asks again.
    Lost,
    Failed(String),
}

/// The task's images arrived: they come before any image added meanwhile. An answer for a task
/// the page no longer shows changes nothing.
pub fn images_answered(
    state: &mut AppState,
    drafts: &mut Drafts,
    key: TaskKey,
    answer: ImagesAnswer,
) {
    let tab = TaskTab::Saved(key);
    let Some(form) = state.ui.pages.task_mut(tab) else {
        return;
    };
    let waits = matches!(form.images, FormImages::Fetching { .. });
    if !waits {
        return;
    }
    match answer {
        ImagesAnswer::Images(mut images) => {
            let draft = drafts.task_mut(tab);
            let added = std::mem::take(&mut draft.prompt.images);
            let saved = ImagesPrint::of(&images);
            images.extend(added);
            draft.prompt.images = images;
            form.images = FormImages::InDraft { saved };
        }
        ImagesAnswer::Lost => {
            if let FormImages::Fetching { asked, .. } = &mut form.images {
                *asked = false;
            }
        }
        ImagesAnswer::Failed(why) => {
            if let FormImages::Fetching { count, .. } = form.images {
                form.images = FormImages::NotLoaded {
                    count,
                    why: format::sentence(&why),
                };
            }
        }
    }
}

/// Asks `tasks.images` again after it failed.
pub fn retry_images(state: &mut AppState, tab: TaskTab) {
    with_form(state, tab, |form| {
        if let FormImages::NotLoaded { count, .. } = form.images {
            form.images = FormImages::Fetching {
                count,
                asked: false,
            };
        }
    });
}

/// What `tasks.save` gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveAnswer {
    Saved(TaskId),
    OlderDaemon,
    Refused(String),
}

/// The daemon kept the task, and the page closes, or it refused it, and the page's Settings tab
/// says why. A page closed and opened again since the save takes no part in it.
pub fn saved(
    state: &mut AppState,
    machine: MachineId,
    tab: TaskTab,
    then: AfterSave,
    answer: SaveAnswer,
) {
    let waits = state
        .ui
        .pages
        .task(tab)
        .is_some_and(|form| form.machine == machine && form.saving == Some(then));
    let error = match answer {
        SaveAnswer::Saved(task) => {
            if waits {
                pages::close(state, PageKey::Task(tab));
            }
            if then == AfterSave::RunNow {
                state.ui.tasks.runs_to_send.push(TaskKey { machine, task });
            }
            return;
        }
        SaveAnswer::OlderDaemon => {
            let name = MachineName::of(state, machine).name;
            format!("{name}'s daemon is older than this app: update it to schedule tasks.")
        }
        SaveAnswer::Refused(why) => format::sentence(&why),
    };
    if !waits {
        state.ui.report(error);
        return;
    }
    if let Some(form) = state.ui.pages.task_mut(tab) {
        form.saving = None;
        form.error = Some(error);
        form.section = TaskSection::Settings;
    }
}

/// An agent the task page can pick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentChoice {
    pub agent: AgentId,
    pub title: String,
    pub status: AgentStatus,
    /// Its folder, as the machine writes paths.
    pub folder: String,
    pub last_activity: Option<Timestamp>,
    /// The scheduled task whose run started it, for its calendar mark.
    pub run_of: Option<String>,
}

impl AgentChoice {
    /// What its row says on its right: the state of a busy agent, else how long it has been
    /// still.
    pub fn state_text(&self, now: SystemTime) -> String {
        match self.status {
            AgentStatus::Working => "working".to_owned(),
            AgentStatus::NeedsYou => "needs you".to_owned(),
            AgentStatus::Idle | AgentStatus::Exited => self
                .last_activity
                .map(|moment| format::elapsed(format::since(moment, now)))
                .unwrap_or_default(),
        }
    }
}

/// The agents of `machine`, by title.
pub fn agent_choices(state: &AppState, machine: MachineId) -> Vec<AgentChoice> {
    let mut choices: Vec<AgentChoice> = state
        .agents
        .values()
        .filter(|entry| MachineId::of(entry.id()) == machine)
        .map(|entry| AgentChoice {
            agent: entry.id(),
            title: entry.summary.title.clone(),
            status: entry.summary.status,
            folder: shown_folder(&entry.summary.folder),
            last_activity: entry.summary.last_activity_at,
            run_of: run_mark(state, entry.id()),
        })
        .collect();
    choices.sort_by(|left, right| left.title.cmp(&right.title));
    choices
}

/// The agents the existing agent menu of the page `tab` lists: those of its machine whose title,
/// folder or machine holds the search.
pub fn agent_rows(state: &AppState, drafts: &Drafts, tab: TaskTab) -> Vec<AgentChoice> {
    let Some(form) = form(state, tab) else {
        return Vec::new();
    };
    let machine = MachineName::of(state, form.machine).name;
    let query = &drafts.task(tab).agents.query;
    agent_choices(state, form.machine)
        .into_iter()
        .filter(|choice| list_search::matches(query, &[&choice.title, &choice.folder, &machine]))
        .collect()
}

/// Opens the existing agent menu with an empty search on the picked agent, or closes it.
pub fn toggle_agent_menu(state: &mut AppState, drafts: &mut Drafts, tab: TaskTab) {
    toggle_menu(state, tab, TaskMenu::Agent);
    let Some(form) = form(state, tab).filter(|form| form.menu == Some(TaskMenu::Agent)) else {
        return;
    };
    let picked = form.agent;
    let highlighted = agent_choices(state, form.machine)
        .iter()
        .position(|choice| Some(choice.agent) == picked)
        .unwrap_or_default();
    drafts.task_mut(tab).agents = ListSearch {
        query: String::new(),
        highlighted,
    };
}

/// Typing in the existing agent menu's search changes the drafts alone.
pub fn type_agent_query(drafts: &mut Drafts, tab: TaskTab, query: String) {
    drafts.task_mut(tab).agents.type_query(query);
}

pub fn agent_step(state: &AppState, drafts: &mut Drafts, tab: TaskTab, direction: Direction) {
    let count = agent_rows(state, drafts, tab).len();
    drafts.task_mut(tab).agents.step(count, direction);
}

/// The pointer moved onto the row at `index`. Returns whether the highlight moved.
pub fn agent_point(state: &AppState, drafts: &mut Drafts, tab: TaskTab, index: usize) -> bool {
    let count = agent_rows(state, drafts, tab).len();
    drafts.task_mut(tab).agents.point(index, count)
}

/// Picks the agent at `index` of the rows, or the highlighted one, which closes the menu.
pub fn agent_pick(state: &mut AppState, drafts: &Drafts, tab: TaskTab, index: Option<usize>) {
    let rows = agent_rows(state, drafts, tab);
    let search = &drafts.task(tab).agents;
    let index = index.or_else(|| search.picked(rows.len()));
    if let Some(choice) = index.and_then(|index| rows.get(index)) {
        pick_agent(state, tab, choice.agent);
    }
}

/// The machines the page can pick, those whose daemon predates tasks greyed. A saved task
/// offers only its own machine.
pub fn machine_options(state: &AppState, form: &TaskForm) -> Vec<MachineOption> {
    machine_picker::all_options(state)
        .into_iter()
        .map(|mut option| {
            if form.task.is_some() && option.machine != form.machine {
                option.blocked = Some("the task stays on its machine");
                return option;
            }
            let older = state
                .machines
                .get(option.machine)
                .is_some_and(|known| known.tasks == TaskListing::OlderDaemon);
            option.or_blocked(older.then_some("older than tasks"))
        })
        .collect()
}

/// The profile the form names, or the default one when its machine lost it.
pub fn form_profile(state: &AppState, form: &TaskForm) -> ProfileId {
    let known = profiles::label_of(state, form.machine, form.profile).is_some();
    if known {
        form.profile
    } else {
        ProfileId::DEFAULT
    }
}

/// The task whose run started `agent`, for the calendar mark's tooltip.
pub fn run_mark(state: &AppState, agent: AgentId) -> Option<String> {
    let entry = state.agents.get(&agent)?;
    let key = TaskKey {
        machine: MachineId::of(agent),
        task: entry.summary.task?,
    };
    Some(task(state, key).map_or_else(
        || "Run of a scheduled task".to_owned(),
        |task| format!("Run of {}", task.spec.name),
    ))
}

/// The next run of a task that sends its prompt to an agent.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct NextRun {
    pub at: Timestamp,
    pub task_name: String,
}

/// The soonest next run of the tasks that send their prompt to `agent`.
pub fn next_run_to(state: &AppState, agent: AgentId) -> Option<NextRun> {
    let known = state.machines.get(MachineId::of(agent))?;
    known
        .tasks
        .tasks()
        .iter()
        .filter(|task| !task.paused)
        .filter(|task| {
            matches!(task.spec.runs_in, RunsIn::Agent { agent: picked, .. } if picked == agent)
        })
        .filter_map(|task| {
            Some(NextRun {
                at: task.next_run?,
                task_name: task.spec.name.clone(),
            })
        })
        .min()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use cockpit_protocol::{Base64, HarnessKind, ImageMediaType, MAX_PROMPT_IMAGE_BYTES, TaskRun};

    use super::*;
    use crate::state::ConnectionState;
    use crate::state::fixtures::{MACHINE, profile_of, state_with, summary, the_machine_mut};

    fn paris() -> TimeZone {
        TimeZone::get("Europe/Paris").unwrap()
    }

    fn at(millis: u64) -> Timestamp {
        Timestamp::from_unix_millis(millis)
    }

    /// Monday 14 December 2026, 09:00 UTC.
    const MONDAY: u64 = 1_797_238_800_000;

    fn a_task(id: u32, runs_in: RunsIn, when: Schedule) -> Task {
        Task {
            id: TaskId::new(id),
            spec: TaskSpec {
                name: format!("Task {id}"),
                prompt: "Update the dependencies.".to_owned(),
                model: None,
                effort: None,
                mode: None,
                runs_in,
                when,
                zone: TaskZone {
                    name: Some("Europe/Paris".to_owned()),
                    offset_seconds: 3600,
                },
                if_missed: MissedRun::RunOnce,
            },
            paused: false,
            paused_because: None,
            next_run: Some(at(MONDAY + 3_600_000)),
            last_run: None,
            runs: Vec::new(),
            image_count: 0,
        }
    }

    fn new_agent(folder: &str) -> RunsIn {
        RunsIn::NewAgent {
            profile: ProfileId::DEFAULT,
            folder: PathBuf::from(folder),
            if_last_run_works: LastRunWorks::Skip,
            keep: KeepRuns::All,
        }
    }

    fn daily() -> Schedule {
        Schedule::Daily {
            time: TaskTime::new(2, 0),
        }
    }

    fn now() -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_millis(MONDAY)
    }

    #[test]
    fn schedules_read_as_words() {
        let weekly = |days: &[Weekday]| Schedule::Weekly {
            days: days.to_vec(),
            time: TaskTime::new(2, 0),
        };
        let hourly = |every, from| Schedule::Hourly { every, from };

        assert_eq!(describe_when(&weekly(&WORKDAYS)), "Weekdays at 02:00");
        assert_eq!(describe_when(&weekly(&WEEKEND)), "Weekends at 02:00");
        assert_eq!(
            describe_when(&weekly(&[Weekday::Monday])),
            "Mondays at 02:00"
        );
        assert_eq!(
            describe_when(&weekly(&[
                Weekday::Friday,
                Weekday::Monday,
                Weekday::Wednesday
            ])),
            "Mon, Wed and Fri at 02:00"
        );
        assert_eq!(
            describe_when(&weekly(Weekday::VARIANTS)),
            "Every day at 02:00"
        );
        assert_eq!(describe_when(&daily()), "Every day at 02:00");
        assert_eq!(describe_when(&hourly(1, TaskTime::new(0, 0))), "Every hour");
        assert_eq!(
            describe_when(&hourly(3, TaskTime::new(8, 0))),
            "Every 3 hours from 08:00"
        );
        assert_eq!(
            describe_when(&Schedule::Once {
                date: TaskDate::new(2026, 12, 15),
                time: TaskTime::new(9, 0),
            }),
            "Once, Tue 15 Dec at 09:00"
        );
    }

    /// A run on a model, an effort or a mode of the other harness fails.
    #[test]
    fn a_profile_of_another_harness_takes_back_the_choices_of_the_last() {
        let mut state = state_with(Vec::new());
        the_machine_mut(&mut state).profiles = vec![
            profile_of(HarnessKind::ClaudeCode, 0, "Main"),
            profile_of(HarnessKind::ClaudeCode, 1, "Work"),
            profile_of(HarnessKind::Codex, 2, "Side"),
        ];
        open_new(&mut state, &mut Drafts::default(), now());
        with_form(&mut state, TaskTab::New, |form| {
            form.model = Some("opus".to_owned());
            form.effort = Some(Effort::Max);
            form.mode = Some(PermissionMode::Plan);
        });
        let choices = |state: &AppState| {
            let form = form(state, TaskTab::New).unwrap();
            (form.model.clone(), form.effort, form.mode)
        };

        pick_profile(&mut state, TaskTab::New, ProfileId::new(1));
        let same = choices(&state);
        pick_profile(&mut state, TaskTab::New, ProfileId::new(2));
        let codex = choices(&state);

        assert_eq!(
            same,
            (
                Some("opus".to_owned()),
                Some(Effort::Max),
                Some(PermissionMode::Plan)
            )
        );
        assert_eq!(codex, (None, None, Some(PermissionMode::Default)));
    }

    /// Two logins to Codex may have other models.
    #[test]
    fn a_task_keeps_a_model_only_for_a_profile_that_has_it() {
        let mut state = crate::state::model_menu::tests::listed_state();
        let lab = profile_of(HarnessKind::Codex, 2, "Lab");
        the_machine_mut(&mut state).profiles.push(lab);
        open_new(&mut state, &mut Drafts::default(), now());
        pick_model(&mut state, TaskTab::New, Some("model-large".to_owned()));
        with_form(&mut state, TaskTab::New, |form| {
            form.effort = Some(Effort::Ultra);
        });
        let choices = |state: &AppState| {
            let form = form(state, TaskTab::New).unwrap();
            (form.model.clone(), form.effort)
        };

        pick_profile(&mut state, TaskTab::New, ProfileId::new(1));
        let same = choices(&state);
        pick_profile(&mut state, TaskTab::New, ProfileId::new(2));

        assert_eq!(same, (Some("model-large".to_owned()), Some(Effort::Ultra)));
        assert_eq!(choices(&state), (None, None));
    }

    /// The agent's schedules open a new task that sends its prompt to the agent, on its machine.
    #[test]
    fn a_new_task_for_an_agent_sends_its_runs_to_that_agent() {
        let mut state = state_with(vec![
            summary(1, AgentStatus::Idle),
            summary(2, AgentStatus::Idle),
        ]);
        state.ui.selected = Some(AgentId::new(2));
        let mut drafts = Drafts::default();

        open_new_for_agent(&mut state, &mut drafts, AgentId::new(1), now());

        let form = form(&state, TaskTab::New).unwrap();
        assert_eq!(form.place, Place::Agent);
        assert_eq!(form.agent, Some(AgentId::new(1)));
        assert_eq!(form.machine, MACHINE);
        assert_eq!(form.section, TaskSection::Settings);
    }

    #[test]
    fn a_connection_asks_for_the_tasks_once_and_an_older_daemon_says_so() {
        let mut state = state_with(Vec::new());
        crate::state::fixtures::the_machine_mut(&mut state).connection =
            crate::state::ConnectionState::Connected;

        connected(&mut state, MACHINE);
        let first = needed_requests(&mut state);
        let again = needed_requests(&mut state);
        listed(&mut state, MACHINE, ListAnswer::OlderDaemon);

        assert_eq!(first.len(), 1);
        assert_eq!(first[0].request, Request::TasksList);
        assert!(again.is_empty(), "asked once");
        assert_eq!(list_view(&state, now()).older, ["build-box"]);
    }

    #[test]
    fn a_row_says_where_the_task_runs_and_how_its_last_run_went() {
        let needs = summary(4, AgentStatus::NeedsYou);
        let mut state = state_with(vec![needs, summary(5, AgentStatus::Idle)]);
        let mut ran = a_task(1, new_agent("/srv/shop"), daily());
        ran.last_run = Some(TaskRun {
            at: at(MONDAY - 3_600_000),
            outcome: RunOutcome::Started {
                agent: AgentId::new(4),
            },
        });
        let mut picked = a_task(
            2,
            RunsIn::Agent {
                agent: AgentId::new(5),
                if_agent_works: AgentWorks::SendAfterTurn,
            },
            daily(),
        );
        picked.paused = true;
        changed(&mut state, MACHINE, vec![ran, picked]);

        let view = list_view(&state, now());

        assert_eq!(view.count, "2 tasks, 0 messages");
        assert_eq!(view.tasks[0].how, "Every day at 02:00 · shop · new agent");
        assert_eq!(view.tasks[0].last, LastRun::NeedsYou);
        assert_eq!(view.tasks[1].how, "Every day at 02:00 · in \"Agent 5\"");
        assert!(view.tasks[1].paused);
        assert_eq!(view.tasks[1].next, None, "a paused task shows no next run");
    }

    #[test]
    fn a_button_of_a_row_takes_no_second_click_until_the_answer() {
        let mut state = state_with(Vec::new());
        let key = TaskKey {
            machine: MACHINE,
            task: TaskId::new(1),
        };

        let first = run_now(&mut state, key);
        let second = set_paused(&mut state, key, true);
        action_answered(&mut state, key, None);
        let after = set_paused(&mut state, key, true);

        assert!(first.is_some());
        assert!(second.is_none());
        assert!(after.is_some());
    }

    const NEW: TaskTab = TaskTab::New;

    /// The new task's page, filled in.
    fn opened(state: &mut AppState, drafts: &mut Drafts) {
        open_new(state, drafts, now());
        let draft = drafts.task_mut(NEW);
        draft.name = "Deps update".to_owned();
        draft.prompt.text = "Update the dependencies.".to_owned();
        drafts.folder_mut(FieldOwner::Task(NEW)).text = "/srv/shop".to_owned();
    }

    #[test]
    fn the_form_refuses_what_the_daemon_would_and_saves_the_rest() {
        let mut state = state_with(Vec::new());
        let mut drafts = Drafts::default();
        opened(&mut state, &mut drafts);
        let tab = NEW;

        drafts.folder_mut(FieldOwner::Task(tab)).text = "shop".to_owned();
        let relative = save(&mut state, &drafts, tab, AfterSave::Close, now());
        let relative_error = form(&state, tab).and_then(|form| form.error.clone());
        drafts.folder_mut(FieldOwner::Task(tab)).text = "/srv/shop".to_owned();
        with_form(&mut state, tab, |form| {
            form.when = WhenKind::SomeDays;
            form.days.clear();
        });
        let no_day = save(&mut state, &drafts, tab, AfterSave::Close, now());
        let no_day_error = form(&state, tab).and_then(|form| form.error.clone());
        with_form(&mut state, tab, |form| {
            form.days.insert(Weekday::Monday);
        });
        let sent = save(&mut state, &drafts, tab, AfterSave::Close, now());
        let again = save(&mut state, &drafts, tab, AfterSave::Close, now());

        assert!(relative.is_none());
        assert_eq!(relative_error.as_deref(), Some(folder_field::WHOLE_PATH));
        assert!(no_day.is_none());
        assert_eq!(
            no_day_error.as_deref(),
            Some("Pick at least one day of the week.")
        );
        let Some(Outgoing {
            request: Request::TasksSave(params),
            ..
        }) = sent
        else {
            panic!("the task went: {sent:?}");
        };
        assert_eq!(params.spec.name, "Deps update");
        assert!(matches!(params.spec.when, Schedule::Weekly { .. }));
        assert!(again.is_none(), "one save at a time");
    }

    #[test]
    fn run_now_saves_then_runs_and_a_refusal_shows_in_the_page() {
        let mut state = state_with(Vec::new());
        let mut drafts = Drafts::default();
        opened(&mut state, &mut drafts);
        let tab = NEW;

        save(&mut state, &drafts, tab, AfterSave::RunNow, now());
        saved(
            &mut state,
            MACHINE,
            tab,
            AfterSave::RunNow,
            SaveAnswer::Refused("the profile 4 does not exist".to_owned()),
        );
        let refused = form(&state, tab).and_then(|form| form.error.clone());
        save(&mut state, &drafts, tab, AfterSave::RunNow, now());
        saved(
            &mut state,
            MACHINE,
            tab,
            AfterSave::RunNow,
            SaveAnswer::Saved(TaskId::new(7)),
        );
        let runs = needed_requests(&mut state);

        assert_eq!(refused.as_deref(), Some("The profile 4 does not exist."));
        assert_eq!(form(&state, tab), None, "the page closes once saved");
        assert!(runs.iter().any(|outgoing| outgoing.request
            == Request::TasksRunNow(TaskParams {
                task: TaskId::new(7)
            })));
    }

    #[test]
    fn the_preview_gives_the_next_two_runs_or_why_there_is_none() {
        let mut state = state_with(Vec::new());
        let mut drafts = Drafts::default();
        opened(&mut state, &mut drafts);
        let tab = NEW;
        type_time(&mut state, tab, "02:00".to_owned());
        let form_now = form(&state, tab).cloned().unwrap();
        let mut past = form_now.clone();
        past.when = WhenKind::Once;
        past.date = TaskDate::new(2026, 12, 1);

        let runs = next_runs(&form_now, &paris(), at(MONDAY));

        // 02:00 in Paris is 01:00 UTC in winter.
        assert_eq!(
            runs,
            Ok(vec![
                at(MONDAY + 16 * 3_600_000),
                at(MONDAY + 40 * 3_600_000)
            ])
        );
        assert_eq!(
            next_runs(&past, &paris(), at(MONDAY)),
            Err("That time has passed.".to_owned())
        );
    }

    #[test]
    fn an_existing_agent_shows_its_tasks_next_run_and_a_run_agent_its_task() {
        let mut run = summary(4, AgentStatus::Idle);
        run.task = Some(TaskId::new(1));
        let mut state = state_with(vec![run, summary(5, AgentStatus::Idle)]);
        let picked = a_task(
            2,
            RunsIn::Agent {
                agent: AgentId::new(5),
                if_agent_works: AgentWorks::SendAfterTurn,
            },
            daily(),
        );
        changed(
            &mut state,
            MACHINE,
            vec![a_task(1, new_agent("/srv/shop"), daily()), picked],
        );

        assert_eq!(
            run_mark(&state, AgentId::new(4)).as_deref(),
            Some("Run of Task 1")
        );
        assert_eq!(run_mark(&state, AgentId::new(5)), None);
        assert_eq!(
            next_run_to(&state, AgentId::new(5)),
            Some(NextRun {
                at: at(MONDAY + 3_600_000),
                task_name: "Task 2".to_owned(),
            })
        );
        assert_eq!(next_run_to(&state, AgentId::new(4)), None);
    }

    #[test]
    fn dates_read_as_their_field_writes_them() {
        assert_eq!(parse_date("2026-12-15"), Some(TaskDate::new(2026, 12, 15)));
        assert_eq!(date_text(TaskDate::new(2026, 1, 5)), "2026-01-05");
    }

    #[test]
    fn the_time_reads_as_hh_mm_and_any_other_text_is_refused_under_when_and_on_save() {
        let mut state = state_with(Vec::new());
        let mut drafts = Drafts::default();
        opened(&mut state, &mut drafts);
        let tab = NEW;

        type_time(&mut state, tab, " 7:05 ".to_owned());
        let typed = form(&state, tab).map(schedule);
        type_time(&mut state, tab, "02:00 AM".to_owned());
        let preview = next_runs(form(&state, tab).unwrap(), &paris(), at(MONDAY));
        let sent = save(&mut state, &drafts, tab, AfterSave::Close, now());

        assert_eq!(
            typed,
            Some(Ok(Schedule::Daily {
                time: TaskTime::new(7, 5)
            }))
        );
        assert_eq!(preview, Err(format::CLOCK_REFUSAL.to_owned()));
        assert!(sent.is_none());
        assert_eq!(
            form(&state, tab).and_then(|form| form.error.as_deref()),
            Some(format::CLOCK_REFUSAL)
        );
    }

    #[test]
    fn hours_that_are_no_number_are_refused_rather_than_kept_from_before() {
        let mut state = state_with(Vec::new());
        let mut drafts = Drafts::default();
        opened(&mut state, &mut drafts);
        let tab = NEW;
        with_form(&mut state, tab, |form| form.when = WhenKind::EveryFewHours);
        type_every(&mut state, tab, "3");

        type_every(&mut state, tab, "");
        let sent = save(&mut state, &drafts, tab, AfterSave::Close, now());

        assert!(sent.is_none());
        assert_eq!(
            form(&state, tab).and_then(|form| form.error.as_deref()),
            Some("A task runs every 1 to 24 hours, not every 0.")
        );
    }

    /// The page of saved task 3, open. Returns its tab.
    fn editing(state: &mut AppState, drafts: &mut Drafts) -> TaskTab {
        let key = TaskKey {
            machine: MACHINE,
            task: TaskId::new(3),
        };
        changed(
            state,
            MACHINE,
            vec![a_task(3, new_agent("/srv/shop"), daily())],
        );
        open_task(state, drafts, key, now());
        TaskTab::Saved(key)
    }

    /// A saved task stays on its machine, so its page has nowhere left to save it.
    #[test]
    fn a_removed_machine_closes_the_pages_of_its_tasks() {
        let mut state = state_with(Vec::new());
        let mut drafts = Drafts::default();
        let tab = editing(&mut state, &mut drafts);
        open_new(&mut state, &mut drafts, now());

        crate::state::machines::forget(&mut state, &mut drafts, MACHINE);

        assert_eq!(form(&state, tab), None);
        assert!(!drafts.tasks.contains_key(&tab));
        assert!(!drafts.folders.contains_key(&FieldOwner::Task(tab)));
        assert!(
            form(&state, TaskTab::New).is_some(),
            "a new task picks another machine"
        );
    }

    #[test]
    fn a_window_left_without_tabs_by_a_removed_machine_closes() {
        let mut state = state_with(Vec::new());
        let mut drafts = Drafts::default();
        let tab = editing(&mut state, &mut drafts);
        pages::move_to_window(&mut state, PageKey::Task(tab), None, None);

        crate::state::machines::forget(&mut state, &mut drafts, MACHINE);

        assert!(state.ui.popouts.is_empty());
    }

    /// Each daemon numbers its own tasks: task 3 of this computer sent to a server would replace
    /// the server's task 3.
    #[test]
    fn a_saved_task_stays_on_its_machine() {
        use crate::daemon_label::DaemonLabel;
        use crate::state::MachineState;

        let devbox = MachineId::new(1);
        let mut state = state_with(Vec::new());
        state.machines.insert(
            devbox,
            MachineState::new(DaemonLabel::ssh("devbox".to_owned())),
        );
        for (_, known) in state.machines.all_mut() {
            known.connection = crate::state::ConnectionState::Connected;
        }
        let mut drafts = Drafts::default();
        let tab = editing(&mut state, &mut drafts);

        pick_machine(&mut state, tab, devbox);
        let options = machine_options(&state, form(&state, tab).unwrap());
        let sent = save(&mut state, &drafts, tab, AfterSave::Close, now());

        assert_eq!(sent.map(|outgoing| outgoing.to), Some(MACHINE));
        let blocked: Vec<(MachineId, Option<&str>)> = options
            .iter()
            .map(|option| (option.machine, option.blocked))
            .collect();
        assert_eq!(
            blocked,
            [
                (MACHINE, None),
                (devbox, Some("the task stays on its machine"))
            ]
        );
    }

    #[test]
    fn a_save_answer_leaves_a_page_opened_since_alone() {
        let mut state = state_with(Vec::new());
        let mut drafts = Drafts::default();
        let tab = editing(&mut state, &mut drafts);
        save(&mut state, &drafts, tab, AfterSave::RunNow, now());
        pages::close(&mut state, PageKey::Task(tab));
        editing(&mut state, &mut drafts);
        opened(&mut state, &mut drafts);

        saved(
            &mut state,
            MACHINE,
            tab,
            AfterSave::RunNow,
            SaveAnswer::Refused("no task 3".to_owned()),
        );
        let refusals = [tab, NEW].map(|tab| form(&state, tab).and_then(|form| form.error.clone()));
        saved(
            &mut state,
            MACHINE,
            tab,
            AfterSave::RunNow,
            SaveAnswer::Saved(TaskId::new(3)),
        );

        assert_eq!(
            refusals,
            [None, None],
            "the pages opened since show no refusal"
        );
        assert_eq!(
            state
                .ui
                .errors
                .iter()
                .map(|note| note.text.as_str())
                .collect::<Vec<_>>(),
            ["No task 3."],
            "the refusal shows as a note"
        );
        assert!(
            form(&state, tab).is_some(),
            "the task opened again stays open"
        );
        assert!(
            form(&state, NEW).is_some(),
            "the new task's page stays open"
        );
        assert_eq!(
            state.ui.tasks.runs_to_send,
            [TaskKey {
                machine: MACHINE,
                task: TaskId::new(3)
            }],
            "the saved task still runs"
        );
    }

    /// A server's daemon numbers its agents from 1: the app reads its tasks with its own ids.
    #[test]
    fn a_servers_task_names_its_agents_by_the_apps_ids() {
        use cockpit_client::SessionUpdate;

        use crate::daemon_label::DaemonLabel;
        use crate::state::{Drafts, MachineState, apply_update};

        let devbox = MachineId::new(1);
        let app_id = devbox.app_agent(AgentId::new(5));
        let mut picked = summary(5, AgentStatus::Idle);
        picked.id = app_id;
        let mut state = state_with(vec![picked]);
        state.machines.insert(
            devbox,
            MachineState::new(DaemonLabel::ssh("devbox".to_owned())),
        );
        let task = a_task(
            2,
            RunsIn::Agent {
                agent: AgentId::new(5),
                if_agent_works: AgentWorks::SendAfterTurn,
            },
            daily(),
        );
        let mut update = SessionUpdate::TasksChanged(vec![task]);

        devbox.update_to_app(&mut update);
        apply_update(
            &mut state,
            &mut Drafts::default(),
            update,
            std::time::Instant::now(),
            devbox,
        );

        assert_eq!(
            next_run_to(&state, app_id)
                .map(|next| next.task_name)
                .as_deref(),
            Some("Task 2")
        );
        assert_eq!(
            list_view(&state, now()).tasks[0].how,
            "Every day at 02:00 · devbox · in \"Agent 5\""
        );
    }

    fn png(text: &str) -> Image {
        Image {
            media_type: ImageMediaType::Png,
            data: Base64::new(text.to_owned()),
        }
    }

    /// The images a `tasks.save` carries.
    fn sent_images(outgoing: Option<Outgoing>) -> Option<Vec<Image>> {
        match outgoing.map(|outgoing| outgoing.request) {
            Some(Request::TasksSave(params)) => params.images,
            other => panic!("expected a save, got {other:?}"),
        }
    }

    fn connect(state: &mut AppState) {
        crate::state::fixtures::the_machine_mut(state).connection = ConnectionState::Connected;
    }

    #[test]
    fn a_new_tasks_images_are_attached_removed_and_sent_with_it() {
        let mut state = state_with(Vec::new());
        let mut drafts = Drafts::default();
        opened(&mut state, &mut drafts);
        let tab = NEW;
        let too_large = Image {
            media_type: ImageMediaType::Png,
            data: Base64::new("A".repeat(MAX_PROMPT_IMAGE_BYTES / 3 * 4 + 8)),
        };

        add_image(&mut state, &mut drafts, tab, png("AAAA")).unwrap();
        add_image(&mut state, &mut drafts, tab, png("BBBB")).unwrap();
        let refused = add_image(&mut state, &mut drafts, tab, too_large);
        remove_image(&mut state, &mut drafts, tab, 0);
        let sent = sent_images(save(&mut state, &drafts, tab, AfterSave::Close, now()));

        assert!(refused.is_err(), "a prompt's limit holds");
        assert_eq!(sent, Some(vec![png("BBBB")]));
    }

    #[test]
    fn an_edited_task_fetches_its_images_once_and_sends_them_only_once_changed() {
        let mut state = state_with(Vec::new());
        connect(&mut state);
        let mut drafts = Drafts::default();
        let mut with_images = a_task(1, new_agent("/srv/shop"), daily());
        with_images.image_count = 2;
        changed(&mut state, MACHINE, vec![with_images]);
        let key = TaskKey {
            machine: MACHINE,
            task: TaskId::new(1),
        };
        open_task(&mut state, &mut drafts, key, now());
        let tab = TaskTab::Saved(key);

        let asked = needed_requests(&mut state);
        let asked_again = needed_requests(&mut state);
        let before_they_load = sent_images(save(&mut state, &drafts, tab, AfterSave::Close, now()));
        with_form(&mut state, tab, |form| form.saving = None);
        images_answered(
            &mut state,
            &mut drafts,
            key,
            ImagesAnswer::Images(vec![png("AAAA"), png("BBBB")]),
        );
        let loaded = drafts.task(tab).prompt.images.clone();
        let unchanged = sent_images(save(&mut state, &drafts, tab, AfterSave::Close, now()));
        with_form(&mut state, tab, |form| form.saving = None);
        remove_image(&mut state, &mut drafts, tab, 1);
        let after_removal = sent_images(save(&mut state, &drafts, tab, AfterSave::Close, now()));

        assert_eq!(
            asked
                .iter()
                .map(|outgoing| outgoing.request.clone())
                .collect::<Vec<_>>(),
            [Request::TasksImages(TaskParams {
                task: TaskId::new(1)
            })]
        );
        assert!(asked_again.is_empty(), "asked once");
        assert_eq!(before_they_load, None, "a save keeps the task's images");
        assert_eq!(loaded, [png("AAAA"), png("BBBB")]);
        assert_eq!(unchanged, None, "unchanged images do not travel again");
        assert_eq!(after_removal, Some(vec![png("AAAA")]));
    }

    #[test]
    fn an_image_added_while_the_tasks_load_comes_after_them() {
        let mut state = state_with(Vec::new());
        connect(&mut state);
        let mut drafts = Drafts::default();
        let mut with_images = a_task(1, new_agent("/srv/shop"), daily());
        with_images.image_count = 1;
        changed(&mut state, MACHINE, vec![with_images]);
        let key = TaskKey {
            machine: MACHINE,
            task: TaskId::new(1),
        };
        open_task(&mut state, &mut drafts, key, now());
        let tab = TaskTab::Saved(key);
        needed_requests(&mut state);

        add_image(&mut state, &mut drafts, tab, png("NEW0")).unwrap();
        let while_loading = save(&mut state, &drafts, tab, AfterSave::Close, now());
        let error = form(&state, tab).and_then(|form| form.error.clone());
        images_answered(
            &mut state,
            &mut drafts,
            key,
            ImagesAnswer::Images(vec![png("OLD0")]),
        );
        let sent = sent_images(save(&mut state, &drafts, tab, AfterSave::Close, now()));

        assert!(while_loading.is_none());
        assert_eq!(
            error.as_deref(),
            Some("Wait for the task's images to load, then save.")
        );
        assert_eq!(sent, Some(vec![png("OLD0"), png("NEW0")]));
    }

    #[test]
    fn an_image_added_while_the_tasks_fail_to_load_can_go_again_so_that_a_save_keeps_them() {
        let mut state = state_with(Vec::new());
        connect(&mut state);
        let mut drafts = Drafts::default();
        let mut with_images = a_task(1, new_agent("/srv/shop"), daily());
        with_images.image_count = 1;
        changed(&mut state, MACHINE, vec![with_images]);
        let key = TaskKey {
            machine: MACHINE,
            task: TaskId::new(1),
        };
        open_task(&mut state, &mut drafts, key, now());
        let tab = TaskTab::Saved(key);
        needed_requests(&mut state);
        images_answered(
            &mut state,
            &mut drafts,
            key,
            ImagesAnswer::Failed("disk error".to_owned()),
        );

        add_image(&mut state, &mut drafts, tab, png("NEW0")).unwrap();
        remove_image(&mut state, &mut drafts, tab, 0);
        let sent = sent_images(save(&mut state, &drafts, tab, AfterSave::Close, now()));

        assert!(drafts.task(tab).prompt.images.is_empty());
        assert_eq!(sent, None, "a save keeps the task's images");
    }

    #[test]
    fn a_failed_load_of_the_tasks_images_stays_shown_saves_without_them_and_retries() {
        let mut state = state_with(Vec::new());
        connect(&mut state);
        let mut drafts = Drafts::default();
        let mut with_images = a_task(1, new_agent("/srv/shop"), daily());
        with_images.image_count = 2;
        changed(&mut state, MACHINE, vec![with_images]);
        let key = TaskKey {
            machine: MACHINE,
            task: TaskId::new(1),
        };
        open_task(&mut state, &mut drafts, key, now());
        let tab = TaskTab::Saved(key);
        needed_requests(&mut state);

        images_answered(
            &mut state,
            &mut drafts,
            key,
            ImagesAnswer::Failed("disk error".to_owned()),
        );
        with_form(&mut state, tab, |form| form.menu = None);
        let shown = form(&state, tab).map(|form| form.images.clone());
        let asked_before_retry = needed_requests(&mut state);
        add_image(&mut state, &mut drafts, tab, png("NEW0")).unwrap();
        let with_added = save(&mut state, &drafts, tab, AfterSave::Close, now());
        let refusal = form(&state, tab).and_then(|form| form.error.clone());
        remove_image(&mut state, &mut drafts, tab, 0);
        let without_added = sent_images(save(&mut state, &drafts, tab, AfterSave::Close, now()));
        with_form(&mut state, tab, |form| form.saving = None);
        retry_images(&mut state, tab);
        let asked_on_retry = needed_requests(&mut state);
        images_answered(
            &mut state,
            &mut drafts,
            key,
            ImagesAnswer::Images(vec![png("OLD0"), png("OLD1")]),
        );

        assert_eq!(
            shown,
            Some(FormImages::NotLoaded {
                count: 2,
                why: "Disk error.".to_owned()
            }),
            "the failure outlasts a change of the form"
        );
        assert!(asked_before_retry.is_empty());
        assert!(with_added.is_none());
        assert_eq!(
            refusal.as_deref(),
            Some("Load the task's images again with Retry, or remove the images added, then save.")
        );
        assert_eq!(without_added, None, "a save keeps the task's images");
        assert_eq!(asked_on_retry.len(), 1);
        assert_eq!(drafts.task(tab).prompt.images, [png("OLD0"), png("OLD1")]);
    }

    #[test]
    fn an_image_attached_while_a_save_is_on_its_way_is_ignored() {
        let mut state = state_with(Vec::new());
        let mut drafts = Drafts::default();
        opened(&mut state, &mut drafts);
        let tab = NEW;
        add_image(&mut state, &mut drafts, tab, png("AAAA")).unwrap();

        let sent = sent_images(save(&mut state, &drafts, tab, AfterSave::Close, now()));
        add_image(&mut state, &mut drafts, tab, png("BBBB")).unwrap();

        assert_eq!(sent, Some(vec![png("AAAA")]));
        assert_eq!(drafts.task(tab).prompt.images, [png("AAAA")]);
    }

    /// Three agents of the machine "build-box", and the new task page open on it.
    fn agent_search_state(drafts: &mut Drafts) -> AppState {
        let mut cart = summary(1, AgentStatus::Idle);
        cart.title = "Fix the cart".to_owned();
        cart.folder = PathBuf::from("/work/shop");
        let mut blog = summary(2, AgentStatus::Working);
        blog.title = "Write the post".to_owned();
        blog.folder = PathBuf::from("/work/blog");
        let mut deps = summary(3, AgentStatus::Idle);
        deps.title = "Review deps".to_owned();
        deps.folder = PathBuf::from("/srv/tools");
        let mut state = state_with(vec![cart, blog, deps]);
        open_new(&mut state, drafts, now());
        with_form(&mut state, TaskTab::New, |form| form.place = Place::Agent);
        state
    }

    fn agents_listed(state: &AppState, drafts: &Drafts) -> Vec<u32> {
        agent_rows(state, drafts, TaskTab::New)
            .iter()
            .map(|choice| choice.agent.get())
            .collect()
    }

    #[test]
    fn the_agent_search_filters_by_title_folder_and_machine() {
        let mut drafts = Drafts::default();
        let state = agent_search_state(&mut drafts);

        let all = agents_listed(&state, &drafts);
        type_agent_query(&mut drafts, TaskTab::New, "shop".to_owned());
        let by_folder = agents_listed(&state, &drafts);
        type_agent_query(&mut drafts, TaskTab::New, "POST".to_owned());
        let by_title = agents_listed(&state, &drafts);
        type_agent_query(&mut drafts, TaskTab::New, "build-box".to_owned());
        let by_machine = agents_listed(&state, &drafts);
        type_agent_query(&mut drafts, TaskTab::New, "nothing".to_owned());
        let none = agents_listed(&state, &drafts);

        assert_eq!(all, [1, 3, 2], "by title");
        assert_eq!(by_folder, [1]);
        assert_eq!(by_title, [2]);
        assert_eq!(by_machine, [1, 3, 2]);
        assert!(none.is_empty());
    }

    #[test]
    fn the_keys_move_through_the_agents_and_enter_picks_one() {
        let mut drafts = Drafts::default();
        let mut state = agent_search_state(&mut drafts);
        toggle_agent_menu(&mut state, &mut drafts, TaskTab::New);

        agent_step(&state, &mut drafts, TaskTab::New, Direction::Down);
        agent_step(&state, &mut drafts, TaskTab::New, Direction::Down);
        agent_step(&state, &mut drafts, TaskTab::New, Direction::Down);
        let bottom = drafts.task(TaskTab::New).agents.highlighted;
        let pointed_out = agent_point(&state, &mut drafts, TaskTab::New, 7);
        agent_pick(&mut state, &drafts, TaskTab::New, None);

        let form = form(&state, TaskTab::New);
        assert_eq!(bottom, 2, "the highlight stops at the last row");
        assert!(!pointed_out);
        assert_eq!(form.and_then(|form| form.agent), Some(AgentId::new(2)));
        assert_eq!(
            form.and_then(|form| form.menu),
            None,
            "a pick closes the menu"
        );
    }

    /// The menu opens on an empty search, with the picked agent highlighted.
    #[test]
    fn the_agent_menu_opens_on_the_picked_agent() {
        let mut drafts = Drafts::default();
        let mut state = agent_search_state(&mut drafts);
        pick_agent(&mut state, TaskTab::New, AgentId::new(3));
        drafts.task_mut(TaskTab::New).agents.query = "shop".to_owned();

        toggle_agent_menu(&mut state, &mut drafts, TaskTab::New);
        let opened = drafts.task(TaskTab::New).agents.clone();
        toggle_agent_menu(&mut state, &mut drafts, TaskTab::New);

        assert_eq!(
            opened,
            ListSearch {
                query: String::new(),
                highlighted: 1
            }
        );
        assert_eq!(form(&state, TaskTab::New).and_then(|form| form.menu), None);
    }

    /// A busy agent says its state, a still one how long it has been still, and a run's agent
    /// carries its task.
    #[test]
    fn an_agent_row_says_its_state_or_how_long_it_has_been_still() {
        let mut drafts = Drafts::default();
        let mut state = agent_search_state(&mut drafts);
        if let Some(entry) = state.agents.get_mut(&AgentId::new(3)) {
            entry.summary.last_activity_at = Some(at(MONDAY - 11 * 60_000));
            entry.summary.task = Some(TaskId::new(1));
        }
        changed(
            &mut state,
            MACHINE,
            vec![a_task(1, new_agent("/srv/tools"), daily())],
        );

        let rows = agent_rows(&state, &drafts, TaskTab::New);
        let texts: Vec<String> = rows.iter().map(|row| row.state_text(now())).collect();
        let runs: Vec<Option<String>> = rows.iter().map(|row| row.run_of.clone()).collect();

        assert_eq!(texts, ["", "11 min", "working"]);
        assert_eq!(runs, [None, Some("Run of Task 1".to_owned()), None]);
    }
}
