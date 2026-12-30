//! Everything the window shows, in one value that the event and response handlers update.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use cockpit_protocol::{
    AgentDetails, AgentId, AgentStatus, AgentSummary, AnswerState, BackgroundTask,
    BackgroundTaskStatus, BuildCommit, DaemonId, FileEdit, FoundFile, HarnessInfo, HarnessKind,
    IgnoredSearch, IgnoredSearched, Image, ItemBody, ItemId, PastSession, PathOrigin, PendingId,
    PlanUsage, Profile, ProfileId, ReleaseVersion, ScheduledPrompt, Seq, SessionId,
    SessionSearchId, SessionUse, Settings, SlashCommand, Timestamp, ToolCallStatus, TranscriptItem,
    WaitingPrompt, list_order,
};

use super::chat_images::KeptImage;
use super::claude_command::ClaudeCommandToSend;
use super::claude_defaults::KnownDefaults;
use super::code_sign_in::CodeSignIns;
use super::daemon_probe::DaemonProbe;
use super::daemon_start::DaemonStart;
use super::daemon_update::DaemonUpdate;
use super::details_updates::EarlyUpdate;
use super::file_tree::FileTree;
use super::git::AgentGit;
use super::grouping::GroupKey;
use super::harnesses::{InstalledHarnesses, PublishedVersions};
use super::machine_sources::{SourceMachine, SourceState};
use super::machine_terminals::MachineTerminals;
use super::model_menu::KnownModels;
use super::model_servers::{ServerEdits, ServerListing, ServerPick, UnansweredPicks};
use super::move_progress::{FailedRun, LocalRun, WentOn};
use super::page_copy::PageCopies;
use super::past_sessions::{ConversationSearch, OlderSessions, SessionCounts};
use super::profile_usage::UsageRefresh;
use super::profiles::SignIns;
use super::relocate::FormId;
use super::resume::Resume;
use super::sending::Sending;
use super::server_setup::{InstallReport, ServerSetup};
use super::speech_hints::AgentSpeechHints;
use super::tasks::TaskListing;
use super::terminals::AgentTerminals;
use super::transcript::Transcript;
use super::transfer::{RunId, TransferRun};
use super::ui_state::{Popover, SelectionRule, UiState};
use super::update_offer::{ProgramBuild, VersionGap};
use super::update_plan::UpdatePlan;
use super::{file_edits, grouping, past_sessions, projects, tool_shape};
use crate::daemon_label::DaemonLabel;
use crate::format;
use crate::machine::MachineId;
use crate::machine_config::MachineConfig;
use crate::path_style::PathStyle;
use crate::prefs::{GroupBy, NotificationLevel, Prefs};

/// What is on its way to the daemon for a card that waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SentAnswer {
    Answer,
    /// The refusal of a whole question.
    Decline,
}

/// Data the app asks the daemon for when it needs it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Loadable<T> {
    #[default]
    NotRequested,
    Loading,
    Loaded(T),
    Failed(String),
}

impl<T> Loadable<T> {
    pub fn loaded(&self) -> Option<&T> {
        match self {
            Self::Loaded(value) => Some(value),
            Self::NotRequested | Self::Loading | Self::Failed(_) => None,
        }
    }

    pub fn loaded_mut(&mut self) -> Option<&mut T> {
        match self {
            Self::Loaded(value) => Some(value),
            Self::NotRequested | Self::Loading | Self::Failed(_) => None,
        }
    }
}

/// The statuses in the order of the sidebar's chips, the most urgent first.
const CHIP_ORDER: [AgentStatus; 4] = [
    AgentStatus::NeedsYou,
    AgentStatus::Working,
    AgentStatus::Idle,
    AgentStatus::Exited,
];

/// The sidebar's filter, as its chips show it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusChips {
    pub statuses: Vec<StatusChip>,
    /// How many agents are marked to handle, while some are or the filter keeps only them.
    pub to_handle: Option<usize>,
    /// The agents the filter hides.
    pub hidden_agents: usize,
}

/// A status's chip: its agents, and whether the filter hides them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatusChip {
    pub status: AgentStatus,
    pub count: usize,
    pub hidden: bool,
}

/// What the daemon answered for the file view's path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileRead {
    /// `edits` are the agent's edits of the file, oldest first, read with the text.
    Text {
        text: String,
        edits: Vec<FileEdit>,
    },
    Image(Image),
    /// A PDF's bytes, which the view opens outside the app.
    Pdf(Arc<[u8]>),
    /// Several files end with the path, which names none in the agent's folder: the user picks
    /// one. Absolute paths.
    Choices(Vec<PathBuf>),
    /// Files git ignores end with the path: the user picks one by when it changed and its size.
    /// Several, or one that a search cut short found. `cut_short`: other files may end with it.
    IgnoredChoices {
        matches: Vec<FoundFile>,
        cut_short: bool,
    },
    /// The path does not exist: the daemon's sentence that says so.
    Missing(String),
    /// No file ends with the path, which names none in the agent's folder.
    NotFound(NotFound),
}

/// The lookup of a name that found no file, and the search of the files git ignores that the user
/// may ask for next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotFound {
    /// How far the last lookup went.
    pub searched: IgnoredSearched,
    /// The search the user asked for, while it runs.
    pub search: Option<IgnoredSearchRun>,
    /// The agent changed files while the search ran, which looks only at the ignored ones: the
    /// lookup runs again once the search ends.
    pub look_again: bool,
    /// The searches the user started, stopped ones included.
    pub searches: u32,
}

impl NotFound {
    pub fn new(searched: IgnoredSearched) -> Self {
        Self {
            searched,
            search: None,
            look_again: false,
            searches: 0,
        }
    }
}

/// A search of the files git ignores, on its way to the daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IgnoredSearchRun {
    pub level: IgnoredSearch,
    pub since: Timestamp,
    /// Tells its answer from the one of a search the user stopped.
    pub number: u32,
}

/// Where the daemon's lookup found a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FoundAmong {
    /// The path itself, a file the agent read or changed, or one git lists.
    ListedFiles,
    IgnoredFiles,
}

impl FoundAmong {
    /// From the answer's `ignored` flag.
    pub fn of(ignored: bool) -> Self {
        if ignored {
            Self::IgnoredFiles
        } else {
            Self::ListedFiles
        }
    }
}

#[cfg(test)]
impl FileRead {
    /// A text the agent did not edit.
    pub fn unedited(text: &str) -> Self {
        Self::Text {
            text: text.to_owned(),
            edits: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionState {
    /// `attempt` counts from 1 since the last connection.
    Connecting {
        attempt: u32,
    },
    Connected,
    Disconnected {
        error: String,
        /// When the app tries again. `None` when it does not try again by itself.
        retry_at: Option<Instant>,
    },
    /// The user disconnected the machine: the app does not try it until they connect it again.
    Off,
}

/// A folder where an agent ran, for the new agent page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentFolder {
    pub folder: PathBuf,
    pub used: Timestamp,
    /// The profile of the last agent or past session there.
    pub profile: ProfileId,
}

/// When the file view read its shown file, and what reading it again changed. Reading it again
/// keeps the old text on screen until the new one arrives.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FileFreshness {
    /// When the shown text arrived.
    pub read_at: Option<Timestamp>,
    pub reread: Reread,
    /// The last read again that changed the text.
    pub update: Option<FileUpdate>,
    /// How the last read named the file: as a name to look up, or as a file the agent changed,
    /// which the daemon looks for only where the agent may have moved it.
    pub origin: PathOrigin,
}

/// Whether the shown file is to be read again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Reread {
    #[default]
    Idle,
    Wanted,
    /// A read is on its way. With `again`, the file changed since it left: another read follows.
    Reading {
        again: bool,
    },
}

/// A read again that changed the shown text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileUpdate {
    pub at: Timestamp,
    /// Counts the updates, so that the view plays the highlight again for a new one.
    pub serial: u64,
    /// The new text's lines, from 1, that the read changed or added.
    pub lines: BTreeSet<u32>,
}

/// How long a request's card stays once answered, shrinking: at least the `--motion-out` of both
/// apps' style sheets.
pub const CARD_EXIT: Duration = Duration::from_millis(160);

#[derive(Debug, Clone, PartialEq)]
pub struct AgentEntry {
    pub summary: AgentSummary,
    pub transcript: Transcript,
    pub details: Loadable<AgentDetails>,
    /// The last details event that `details` hold: an update up to it is in them already.
    pub details_seq: Option<Seq>,
    /// The details updates that came while the details load, oldest first.
    pub early_details: Vec<EarlyUpdate>,
    /// An `agent.context_usage` request is on its way: the usage card shows that it loads.
    pub context_loading: bool,
    /// The file view's texts, by the path the view uses.
    pub files: BTreeMap<PathBuf, Loadable<FileRead>>,
    /// When the file views read the files they show, and what reading them again changed, by path.
    pub file_freshness: BTreeMap<PathBuf, FileFreshness>,
    /// The files a lookup found among the files git ignores, by the path the file views show:
    /// their bar says so. A read by that path later needs no lookup, and says nothing of it.
    pub ignored_files: BTreeSet<PathBuf>,
    /// When the app saw each running tool call start, for the timer on its card. A call already
    /// running when the app connected has none.
    pub calls_running_since: BTreeMap<ItemId, Instant>,
    /// The slash commands and skills, for the palette: from `CommandsChanged`, or asked with
    /// `agent.commands` when the palette opens on none.
    pub commands: Vec<SlashCommand>,
    /// An `agent.commands` request is on its way.
    pub commands_requested: bool,
    /// The terminal pane's tabs.
    pub terminals: AgentTerminals,
    /// When the app saw the agent's current turn start, for a daemon that does not send
    /// `turn_started_at`. `None` between turns, and for a turn already running when the app
    /// connected.
    pub turn_started: Option<Instant>,
    /// The end of the turn whose message the sign-in card sent again: the card sends it once.
    pub sent_again: Option<ItemId>,
    /// The cards whose answer the app sent, until the daemon refuses it or its update closes the
    /// card: a second Enter, key or click meanwhile sends nothing, and the card shows that it went.
    pub answers_sent: BTreeMap<PendingId, SentAnswer>,
    /// Why the daemon refused the last answer to a question that still waits, for its card to say.
    pub answers_refused: BTreeMap<PendingId, String>,
    /// The requests answered while the app showed them, and when: their card stays for its exit
    /// animation (`CARD_EXIT`), so the chat does not jump.
    pub cards_leaving: BTreeMap<ItemId, Instant>,
    /// The finish the app announces later, unless a turn starts before. Set when the last
    /// background task of an idle agent ends.
    pub held_finish: Option<HeldFinish>,
    /// The images its messages show, the least recently shown first.
    pub images: VecDeque<KeptImage>,
    /// The files pane's tree of its folder.
    pub tree: FileTree,
    pub git: AgentGit,
    /// The messages sent that the daemon has not echoed yet.
    pub sending: Sending,
    /// The Resume of the agent, while it has exited.
    pub resume: Resume,
    /// The names of its project that dictation favors.
    pub speech_hints: AgentSpeechHints,
}

/// When the agent's running turn started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnStart {
    /// The daemon's record, which a reconnect keeps.
    Daemon(Timestamp),
    /// When the app saw the turn start, from a daemon that does not send its own.
    Seen(Instant),
}

impl TurnStart {
    /// How long the turn has run at `now`, the daemon's start read on the daemon's clock.
    pub fn elapsed(self, now: SystemTime) -> Duration {
        match self {
            Self::Daemon(moment) => format::since(moment, now),
            Self::Seen(started) => started.elapsed(),
        }
    }
}

/// An agent's finish, held until `due` in case a turn starts before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeldFinish {
    pub due: Instant,
    /// How the app heard that the last background task ended.
    pub arrival: Arrival,
}

/// How the app heard of a daemon's event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arrival {
    /// As it happened.
    Live,
    /// In the replay after a reconnect: it happened while the app was away, so it raises no
    /// notification.
    Replayed,
}

/// What holds a message the agent has: it reads the message at its next step, once these end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MessageHold {
    /// An approval, a question or a plan waits for the user's answer.
    Answer { item: ItemId },
    /// The agent's own calls run.
    Calls(BlockingCall),
}

/// The running call of the agent's own that started first in its step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockingCall {
    pub item: ItemId,
    /// Its name as the chat says it, such as `Bash`.
    pub name: String,
    /// When the app saw it start, `None` for a call already running when the app connected.
    pub since: Option<Instant>,
    /// The step's other running calls.
    pub others: usize,
}

/// The agent's own session. `None` for a fork that has not started its own yet: its summary names
/// the session it copies, which another agent may hold.
pub fn own_session(summary: &AgentSummary) -> Option<&SessionId> {
    match summary.session_use {
        SessionUse::Own => summary.session.as_ref(),
        SessionUse::Fork => None,
    }
}

impl AgentEntry {
    /// What the agent's next step waits for, `None` when nothing does. Codex reads a message
    /// without waiting for its next step, and an ACP agent once its turn ended.
    pub fn message_hold(&self) -> Option<MessageHold> {
        if self.summary.harness != HarnessKind::ClaudeCode {
            return None;
        }
        let running: Vec<_> = self.transcript.running_calls().collect();
        let calls: Vec<ItemId> = running.iter().map(|(item, _)| *item).collect();
        if let Some(waiting) = self.transcript.waiting_in_step(&calls) {
            return Some(MessageHold::Answer { item: waiting.item });
        }
        let (others, (item, call)) = (running.len().checked_sub(1)?, running.last()?);
        Some(MessageHold::Calls(BlockingCall {
            item: *item,
            name: tool_shape::call_name(call),
            since: self.calls_running_since.get(item).copied(),
            others,
        }))
    }

    /// The running task that a running tool call started: stopping the task stops the call. `None`
    /// for a subagent, which the agent map stops with the subagents under it, and once the call
    /// ends, though a task it launched in the background runs on.
    pub fn call_task(&self, item: ItemId) -> Option<&BackgroundTask> {
        let ItemBody::ToolCall(call) = &self.transcript.get(item)?.body else {
            return None;
        };
        if call.status != ToolCallStatus::Running {
            return None;
        }
        self.details
            .loaded()?
            .background_tasks
            .iter()
            .find(|task| task.call == Some(item) && task.status == BackgroundTaskStatus::Running)
    }

    /// Keeps when a tool call started running, as the app saw it at `now`, and forgets it once the
    /// call ends. A call that waits for approval has not started: it starts at the answer.
    pub fn note_call(&mut self, item: &TranscriptItem, now: Instant) {
        match &item.body {
            ItemBody::ToolCall(call) | ItemBody::Subagent(call)
                if call.status == ToolCallStatus::Running =>
            {
                self.calls_running_since.entry(item.id).or_insert(now);
            }
            ItemBody::ToolCall(_) | ItemBody::Subagent(_) => {
                self.calls_running_since.remove(&item.id);
            }
            ItemBody::Approval(approval) => {
                let Some(call) = approval.tool_call else {
                    return;
                };
                let running = self.transcript.get(call).is_some_and(|item| {
                    matches!(&item.body, ItemBody::ToolCall(call) if call.status == ToolCallStatus::Running)
                });
                if approval.answer == AnswerState::Waiting || !running {
                    self.calls_running_since.remove(&call);
                } else {
                    self.calls_running_since.insert(call, now);
                }
            }
            _ => {}
        }
    }

    pub fn new(summary: AgentSummary) -> Self {
        Self {
            summary,
            transcript: Transcript::default(),
            details: Loadable::NotRequested,
            details_seq: None,
            early_details: Vec::new(),
            context_loading: false,
            files: BTreeMap::new(),
            file_freshness: BTreeMap::new(),
            ignored_files: BTreeSet::new(),
            calls_running_since: BTreeMap::new(),
            commands: Vec::new(),
            commands_requested: false,
            terminals: AgentTerminals::default(),
            turn_started: None,
            sent_again: None,
            answers_sent: BTreeMap::new(),
            answers_refused: BTreeMap::new(),
            cards_leaving: BTreeMap::new(),
            held_finish: None,
            images: VecDeque::new(),
            tree: FileTree::default(),
            git: AgentGit::default(),
            sending: Sending::default(),
            resume: Resume::default(),
            speech_hints: AgentSpeechHints::default(),
        }
    }

    /// The files the agent changed, by the paths the file view uses.
    pub fn changed_paths(&self) -> Vec<PathBuf> {
        let folder = &self.summary.folder;
        self.details
            .loaded()
            .into_iter()
            .flat_map(|details| details.changed_files.iter())
            .map(|file| file_edits::relative_path(folder, &file.path))
            .collect()
    }

    /// Whether the agent changed the file at `path`, a path the file view uses.
    pub fn has_changed(&self, path: &Path) -> bool {
        let style = PathStyle::of(&self.summary.folder);
        let path = path.to_string_lossy();
        self.changed_paths()
            .iter()
            .any(|changed| style.same_path(&changed.to_string_lossy(), &path))
    }

    /// The prompts the agent has not read yet, oldest first.
    pub fn waiting_prompts(&self) -> &[WaitingPrompt] {
        self.details
            .loaded()
            .map_or(&[], |details| details.waiting_prompts.as_slice())
    }

    /// The messages the daemon sends later, soonest first.
    pub fn scheduled_prompts(&self) -> &[ScheduledPrompt] {
        self.details
            .loaded()
            .map_or(&[], |details| details.scheduled_prompts.as_slice())
    }

    /// Whether the commands and skills are on their way.
    pub fn commands_loading(&self) -> bool {
        self.commands_requested
    }

    pub fn id(&self) -> AgentId {
        self.summary.id
    }

    /// The requests whose card is leaving.
    pub fn cards_leaving_ids(&self) -> BTreeSet<ItemId> {
        self.cards_leaving.keys().copied().collect()
    }

    /// Drops the cards whose exit animation has ended.
    pub fn drop_cards_left(&mut self) {
        let now = Instant::now();
        self.cards_leaving
            .retain(|_, answered| now.duration_since(*answered) < CARD_EXIT);
    }

    /// The daemon's start of the running turn, else the app's own record of it.
    pub fn turn_start(&self) -> Option<TurnStart> {
        self.summary
            .turn_started_at
            .map(TurnStart::Daemon)
            .or(self.turn_started.map(TurnStart::Seen))
    }
}

/// What an attempt to connect does with the error the last one failed with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LastError {
    /// A retry: the line keeps the error while the attempt runs.
    Keep,
    /// A first attempt, such as with a new config: the line shows none.
    Forget,
}

/// What the app knows of one machine's daemon.
#[derive(Debug, Clone, PartialEq)]
pub struct MachineState {
    pub daemon: DaemonLabel,
    pub connection: ConnectionState,
    /// The error the last attempt failed with, while the next one runs. `None` once connected.
    pub last_failure: Option<String>,
    /// The user asked for the attempt that runs or comes next, as "Retry now" does. The machine
    /// then says that it connects. An attempt the app makes by itself keeps the words of the
    /// failure before it, so that the machine's line does not change at each one.
    pub attempt_asked: bool,
    /// The release the daemon said it runs, at its last connection.
    pub daemon_version: Option<ReleaseVersion>,
    /// The commit the daemon said its program was built from, at its last connection. `None`
    /// when that build did not know it.
    pub daemon_commit: Option<BuildCommit>,
    /// The end of the replay that caught up at the last connection: the events up to it happened
    /// while the app was away, so they raise no notification. `None` after a snapshot, and from a
    /// daemon that does not say.
    pub replayed_through: Option<Seq>,
    /// The last event the app applied from this machine, kept across its connections.
    pub last_event: Option<Seq>,
    /// The app holds the daemon's state as of the connection: its snapshot, or the last event its
    /// replay covers. Until then, an agent missing here may come in the replay.
    pub caught_up: bool,
    /// Whether the daemon gives each agent's `claude` the MCP server that reads the terminals the
    /// user shares, as its last welcome said. Without it, the app offers no sharing.
    pub agent_tools: bool,
    /// The daemon's id, which its welcome gives. `None` until the first connection.
    pub daemon_id: Option<DaemonId>,
    /// The harnesses the daemon runs agents in, with what the app may offer for each, as its
    /// last welcome said. Empty until the first connection.
    pub harnesses: Vec<HarnessInfo>,
    /// How the daemon runs `claude`, from its welcome and its changes. `None` when unset, and
    /// from a daemon older than the Claude command.
    pub claude_command: Option<String>,
    /// A change of the Claude command the app sends the daemon once it answers.
    pub claude_command_to_send: Option<ClaudeCommandToSend>,
    /// The number of the user's last change of the Claude command. A lost request goes again
    /// only when it carries it.
    pub claude_command_change: u32,
    /// The daemon user's home folder, from its welcome, from which a folder field expands a
    /// typed `~`. `None` until it connects, and from a daemon that does not say.
    pub home: Option<PathBuf>,
    /// The terminals of this machine that belong to none of its agents, and its shells.
    pub terminals: MachineTerminals,
    /// The default profile's plan usage.
    pub plan_usage: PlanUsage,
    pub settings: Settings,
    /// The daemon's profiles, the default one first. Empty from a daemon that predates
    /// profiles.
    pub profiles: Vec<Profile>,
    /// The plan usage of each profile other than the default one.
    pub other_plan_usage: BTreeMap<ProfileId, PlanUsage>,
    /// What `profiles.list` last answered: whether each profile is signed in, and how.
    pub sign_ins: SignIns,
    /// The refreshes of a plan's usage the user asked for, on their way or failed, by profile.
    pub usage_refreshes: BTreeMap<ProfileId, UsageRefresh>,
    /// Past sessions, for the new agent page: the newest of every Claude Code profile, then the
    /// ones "Show older sessions" and the programs that keep their own brought.
    pub sessions: Loadable<Vec<PastSession>>,
    /// Each profile's count of sessions, which `sessions.list` gives. `None` from a daemon older
    /// than the search inside the conversations, the lookup by id and `sessions.older`.
    pub session_counts: Option<SessionCounts>,
    /// `sessions.older` of each profile that is loading a page or failed to: absent is idle.
    pub older_sessions: BTreeMap<ProfileId, OlderSessions>,
    /// The last search inside the conversations: one at a time per machine, as the daemon runs one
    /// per connection.
    pub session_search: Option<ConversationSearch>,
    pub next_search: SessionSearchId,
    /// The daemon is older than `folders.list`: the folder field lists nothing until the app
    /// connects again.
    pub folders_unknown: bool,
    /// What Claude Code gives a new agent, for the new agent page.
    pub claude_defaults: KnownDefaults,
    /// The models of the profiles whose program lists them.
    pub models: KnownModels,
    pub code_sign_ins: CodeSignIns,
    /// How the daemon stands against this app, when it does not run this app's build: from the
    /// protocol of a refusal, or from the build a connection told.
    pub version_gap: Option<VersionGap>,
    /// How an update of this machine's daemon runs, `None` when the app cannot update it. The
    /// connection task sets it from the daemon it reaches.
    pub update_plan: Option<UpdatePlan>,
    /// Where a server's daemon is installed and who owns it, which a server's update needs first.
    pub daemon_probe: DaemonProbe,
    /// The update of this machine's daemon: waiting for idle agents, under way, or failed.
    pub update: Option<DaemonUpdate>,
    /// The resting agents that may hold a scheduled job, which a restart loses, as the app last
    /// read their raw logs. Only an update of this computer's background service reads them: a
    /// server's script checks its own.
    pub job_holders: Vec<AgentId>,
    /// The app reads the raw logs of this computer's resting agents before it restarts its
    /// service: the update's buttons and the machine's line show it as under way.
    pub checking_jobs: bool,
    /// The daemon builds the app started an update of by itself, for the machine's source, in
    /// this run. `None` stands for a daemon that named no build.
    ///
    /// The app replaces each build at most once:
    /// - after a failure, or a wait the user stops, the update waits for the user;
    /// - two apps built from other commits of one release, which each count the other's daemon
    ///   as older, replace each other's daemon once, not forever.
    pub replaced_by_itself: Vec<Option<ProgramBuild>>,
    /// How many times the app connected to the daemon in this run. An update of this computer's
    /// service compares it with its count at the stop, to tell a connection to the daemon that
    /// started since from one to the stopped daemon.
    pub connections: u32,
    /// The server's entry in the config, which the Machines page edits. `None` for this
    /// computer.
    pub server: Option<MachineConfig>,
    /// The source that lists the machine, `None` for a server the config names and for this
    /// computer.
    pub source: Option<SourceMachine>,
    /// "Start the daemon" on a server where no daemon runs.
    pub start: DaemonStart,
    /// After a start without systemd, the server's report while it has a start at boot to offer,
    /// which the Machines page shows under the server.
    pub boot_offer: Option<InstallReport>,
    /// The daemon's scheduled tasks, from `tasks.list` and `TasksChanged` messages.
    pub tasks: TaskListing,
    /// The model servers its daemon starts, from `model_servers.list` and `ModelServersChanged`
    /// messages.
    pub model_servers: ServerListing,
    /// Goes with the next requests.
    pub server_to_pick: Option<ServerPick>,
    pub server_picks: UnansweredPicks,
    pub server_edits: ServerEdits,
    /// The programs the machine runs agents in, from `machine.harnesses`.
    pub installed_harnesses: InstalledHarnesses,
}

impl MachineState {
    pub fn new(daemon: DaemonLabel) -> Self {
        Self {
            daemon,
            connection: ConnectionState::Connecting { attempt: 1 },
            last_failure: None,
            attempt_asked: false,
            daemon_version: None,
            daemon_commit: None,
            replayed_through: None,
            last_event: None,
            caught_up: false,
            agent_tools: false,
            daemon_id: None,
            harnesses: Vec::new(),
            claude_command: None,
            claude_command_to_send: None,
            claude_command_change: 0,
            home: None,
            terminals: MachineTerminals::default(),
            plan_usage: PlanUsage::default(),
            settings: Settings::default(),
            profiles: Vec::new(),
            other_plan_usage: BTreeMap::new(),
            sign_ins: SignIns::default(),
            usage_refreshes: BTreeMap::new(),
            sessions: Loadable::NotRequested,
            session_counts: None,
            older_sessions: BTreeMap::new(),
            session_search: None,
            next_search: SessionSearchId::new(1),
            folders_unknown: false,
            claude_defaults: KnownDefaults::default(),
            models: KnownModels::default(),
            code_sign_ins: CodeSignIns::default(),
            version_gap: None,
            update_plan: None,
            daemon_probe: DaemonProbe::Unknown,
            update: None,
            job_holders: Vec::new(),
            checking_jobs: false,
            replaced_by_itself: Vec::new(),
            connections: 0,
            server: None,
            source: None,
            start: DaemonStart::default(),
            boot_offer: None,
            tasks: TaskListing::NotAsked,
            model_servers: ServerListing::NotAsked,
            server_to_pick: None,
            server_picks: UnansweredPicks::default(),
            server_edits: ServerEdits::default(),
            installed_harnesses: InstalledHarnesses::default(),
        }
    }

    pub fn is_connected(&self) -> bool {
        self.connection == ConnectionState::Connected
    }

    /// Whether the user disconnected the machine.
    pub fn is_off(&self) -> bool {
        self.connection == ConnectionState::Off
    }

    /// An attempt to connect begins. A retry keeps the error the last attempt failed with. A
    /// first attempt, such as with a new config, has none.
    pub fn connecting(&mut self, attempt: u32, last_error: LastError) {
        if self.is_off() {
            return;
        }
        match (last_error, &self.connection) {
            (LastError::Forget, _) => self.last_failure = None,
            (LastError::Keep, ConnectionState::Disconnected { error, retry_at }) => {
                self.last_failure = Some(error.clone());
                // The app planned no attempt: this one follows what the user did.
                self.attempt_asked |= retry_at.is_none();
            }
            (LastError::Keep, _) => {}
        }
        self.connection = ConnectionState::Connecting { attempt };
    }

    /// The connection ended, or an attempt failed. The app tries again at `retry_at`.
    pub fn lost(&mut self, error: String, retry_at: Option<Instant>) {
        if self.is_off() {
            return;
        }
        self.caught_up = false;
        self.attempt_asked = false;
        self.connection = ConnectionState::Disconnected { error, retry_at };
    }

    /// The error of the last attempt, until the machine answers.
    pub fn failure(&self) -> Option<&str> {
        match &self.connection {
            ConnectionState::Disconnected { error, .. } => Some(error),
            ConnectionState::Connecting { .. } => self.last_failure.as_deref(),
            ConnectionState::Connected | ConnectionState::Off => None,
        }
    }

    /// Whether the attempt that runs is one the app makes by itself after a failure.
    pub fn retries_by_itself(&self) -> bool {
        matches!(self.connection, ConnectionState::Connecting { .. })
            && self.last_failure.is_some()
            && !self.attempt_asked
    }
}

/// The machines the app reaches, by number.
#[derive(Debug, Clone, PartialEq)]
pub struct Machines {
    known: BTreeMap<MachineId, MachineState>,
    /// The setup of a server from "Add a server", which outlives the Machines page.
    pub setup: Option<ServerSetup>,
    /// The commands that list more machines, in the config's order.
    pub sources: Vec<SourceState>,
}

impl Machines {
    pub fn get(&self, machine: MachineId) -> Option<&MachineState> {
        self.known.get(&machine)
    }

    pub fn get_mut(&mut self, machine: MachineId) -> Option<&mut MachineState> {
        self.known.get_mut(&machine)
    }

    /// `machine`, or the first machine when the app does not know it, as after its removal.
    pub fn get_or_first(&self, machine: MachineId) -> Option<&MachineState> {
        self.get(machine).or_else(|| self.known.values().next())
    }

    /// `machine`, which `new` makes when the app does not know it yet.
    pub fn get_or_insert(
        &mut self,
        machine: MachineId,
        new: impl FnOnce() -> MachineState,
    ) -> &mut MachineState {
        self.known.entry(machine).or_insert_with(new)
    }

    pub fn insert(&mut self, machine: MachineId, known: MachineState) {
        self.known.insert(machine, known);
    }

    pub fn remove(&mut self, machine: MachineId) {
        self.known.remove(&machine);
    }

    /// Every machine, by number: the config's order.
    pub fn all(&self) -> impl Iterator<Item = (MachineId, &MachineState)> {
        self.known.iter().map(|(machine, known)| (*machine, known))
    }

    pub fn all_mut(&mut self) -> impl Iterator<Item = (MachineId, &mut MachineState)> {
        self.known
            .iter_mut()
            .map(|(machine, known)| (*machine, known))
    }

    /// The machine a choice that names none takes: the first one. `None` while the app knows
    /// none.
    pub fn first(&self) -> Option<MachineId> {
        self.known.keys().next().copied()
    }

    pub fn len(&self) -> usize {
        self.known.len()
    }

    pub fn is_empty(&self) -> bool {
        self.known.is_empty()
    }

    /// The app reaches more than one machine: the interface then names them.
    pub fn several(&self) -> bool {
        self.known.len() > 1
    }
}

/// A header in the sidebar, a machine's or a project's, and the rows under it.
#[derive(Debug, Clone, PartialEq)]
pub struct SidebarGroup<'state> {
    pub key: GroupKey,
    pub rows: Vec<&'state AgentEntry>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AppState {
    pub machines: Machines,
    pub agents: BTreeMap<AgentId, AgentEntry>,
    pub ui: UiState,
    /// The choices the app saves on this machine.
    pub prefs: Prefs,
    /// The app's notification level from the config file, until the window saves one. Never
    /// saved.
    pub config_notifications: NotificationLevel,
    /// This app's release and commit, which the daemons' builds compare with.
    pub app_build: ProgramBuild,
    /// The newest version of each program agents run in, which the app looks for once a day.
    pub published: PublishedVersions,
    /// The copies of server pages whose files the daemons are reading, for "Open in browser".
    pub page_copies: PageCopies,
    /// The conversation on its way to another machine.
    pub transfer: Option<TransferRun>,
    /// The forks and moves of this app on an agent's own machine, until the daemon answers.
    pub local_moves: Vec<LocalRun>,
    /// The forks and moves that failed once a step had started, until dismissed.
    pub failed_moves: Vec<FailedRun>,
    /// The last conversation that the app went on showing in another agent.
    pub went_on: Option<WentOn>,
    /// The next transfer's number.
    pub(super) next_transfer: RunId,
    /// The number of the next page that forks or moves a conversation.
    pub(super) next_relocate: FormId,
}

/// Agents that wait for you come first, then working, idle and exited ones.
pub fn attention_rank(status: AgentStatus) -> u8 {
    match status {
        AgentStatus::NeedsYou => 0,
        AgentStatus::Working => 1,
        AgentStatus::Idle => 2,
        AgentStatus::Exited => 3,
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

impl AppState {
    /// The state of an app that reaches no machine yet: `Machines::insert` adds them.
    pub fn new() -> Self {
        Self {
            machines: Machines {
                known: BTreeMap::new(),
                setup: None,
                sources: Vec::new(),
            },
            agents: BTreeMap::new(),
            ui: UiState::default(),
            prefs: Prefs::default(),
            config_notifications: NotificationLevel::All,
            app_build: ProgramBuild::this_program(),
            published: PublishedVersions::default(),
            page_copies: PageCopies::default(),
            transfer: None,
            local_moves: Vec::new(),
            failed_moves: Vec::new(),
            went_on: None,
            next_transfer: RunId::default(),
            next_relocate: FormId::default(),
        }
    }

    /// The sidebar's order, which the user sets and the daemon keeps.
    pub fn agents_in_order(&self) -> Vec<&AgentEntry> {
        let mut agents: Vec<&AgentEntry> = self.agents.values().collect();
        agents.sort_by(|left, right| {
            MachineId::of(left.id())
                .cmp(&MachineId::of(right.id()))
                .then_with(|| list_order(left.summary.place(), right.summary.place()))
        });
        agents
    }

    /// Every agent in the sidebar's order: each daemon's when grouped by machine, else the app's.
    pub fn sidebar_order(&self) -> Vec<&AgentEntry> {
        match self.prefs.sidebar.group_by {
            GroupBy::Machine => self.agents_in_order(),
            GroupBy::Project | GroupBy::None => grouping::app_order(self),
        }
    }

    /// The headers the sidebar shows, with the rows under each. Grouped by machine: this computer
    /// first, then the others in the config's order, this computer alone included. Grouped by
    /// project: the projects that have agents. Not grouped: none.
    pub fn sidebar_groups(&self) -> Vec<SidebarGroup<'_>> {
        let shown = self.sidebar_agents();
        match self.prefs.sidebar.group_by {
            GroupBy::None => Vec::new(),
            GroupBy::Machine => self
                .machines
                .all()
                .map(|(machine, _)| SidebarGroup {
                    key: GroupKey::Machine(machine),
                    rows: shown
                        .iter()
                        .copied()
                        .filter(|entry| MachineId::of(entry.id()) == machine)
                        .collect(),
                })
                .collect(),
            GroupBy::Project => projects::shown_projects(self)
                .into_iter()
                .map(|project| SidebarGroup {
                    rows: shown
                        .iter()
                        .copied()
                        .filter(|entry| projects::project_of(self, entry) == project)
                        .collect(),
                    key: GroupKey::Project(project),
                })
                .collect(),
        }
    }

    /// The machine of the selected agent, else the first one. `None` while the app knows no
    /// machine.
    pub fn selected_machine(&self) -> Option<MachineId> {
        self.ui
            .selected
            .map(MachineId::of)
            .or_else(|| self.machines.first())
    }

    /// What the app knows of the selected agent's machine, else of the first one.
    pub fn selected_machine_state(&self) -> Option<&MachineState> {
        self.machines.get_or_first(self.selected_machine()?)
    }

    /// The name of the daemon machine `agent` is on, which keys the agent's preferences. `None`
    /// for a machine the app no longer knows.
    pub fn daemon_machine(&self, agent: AgentId) -> Option<&str> {
        let machine = self.machines.get(MachineId::of(agent))?;
        Some(&machine.daemon.machine)
    }

    /// Whether the daemon of the machine `agent` is on lets its agents read the terminals the user
    /// shares.
    pub fn agent_reads_terminals(&self, agent: AgentId) -> bool {
        self.machines
            .get(MachineId::of(agent))
            .is_some_and(|machine| machine.agent_tools)
    }

    /// Whether the user disconnected `machine`.
    pub fn is_off(&self, machine: MachineId) -> bool {
        self.machines.get(machine).is_some_and(MachineState::is_off)
    }

    /// Whether the app is connected to the daemon of the machine `agent` is on.
    pub fn reaches_agent(&self, agent: AgentId) -> bool {
        self.machines
            .get(MachineId::of(agent))
            .is_some_and(MachineState::is_connected)
    }

    /// The agents the sidebar shows, from top to bottom: those its filter keeps. Grouped
    /// by project, the rows follow their groups, whatever the app's order puts between them.
    /// Split by machine, they follow their machines inside each group: this computer first.
    pub fn sidebar_agents(&self) -> Vec<&AgentEntry> {
        let sidebar = self.prefs.sidebar;
        let mut agents = self.sidebar_order();
        agents.retain(|entry| sidebar.admits(&entry.summary));
        if self.prefs.sidebar.group_by == GroupBy::Project {
            let groups = projects::shown_projects(self);
            let split = grouping::splits_by_machine(self);
            agents.sort_by_cached_key(|entry| {
                let project = projects::project_of(self, entry);
                let machine = split.then(|| MachineId::of(entry.id()));
                (groups.iter().position(|group| *group == project), machine)
            });
        }
        agents
    }

    /// The sidebar's filter: a chip per status, the agents to handle, and how many agents it
    /// hides. Every status keeps its chip, so that the bar does not move as agents change status.
    /// `None` while there is nothing to filter: agents of one status at most, none to handle, and
    /// nothing hidden.
    pub fn status_chips(&self) -> Option<StatusChips> {
        let sidebar = self.prefs.sidebar;
        let count = |status: AgentStatus| {
            self.agents
                .values()
                .filter(|entry| entry.summary.status == status)
                .count()
        };
        let statuses: Vec<StatusChip> = CHIP_ORDER
            .iter()
            .map(|&status| StatusChip {
                status,
                count: count(status),
                hidden: sidebar.hidden.contains(status),
            })
            .collect();
        let with_agents = statuses.iter().filter(|chip| chip.count > 0).count();
        let marked = self
            .agents
            .values()
            .filter(|entry| entry.summary.mark.is_to_handle())
            .count();
        let to_handle = (marked > 0 || sidebar.to_handle_only).then_some(marked);
        // While its menu is open, the bar stays: the menu hangs from it.
        let listing = self.ui.popover == Some(Popover::ShownStatuses);
        if with_agents < 2 && to_handle.is_none() && !sidebar.hides_any() && !listing {
            return None;
        }
        let shown = self
            .agents
            .values()
            .filter(|entry| sidebar.admits(&entry.summary))
            .count();
        Some(StatusChips {
            statuses,
            to_handle,
            hidden_agents: self.agents.len() - shown,
        })
    }

    /// Whether the sidebar's filter hides the selected agent, which the center still shows.
    pub fn selected_is_hidden(&self) -> bool {
        let sidebar = self.prefs.sidebar;
        self.selected()
            .is_some_and(|entry| !sidebar.admits(&entry.summary))
    }

    /// The agent switcher's order: by attention, unread first within a status, then by id.
    pub fn agents_by_attention(&self) -> Vec<&AgentEntry> {
        let mut agents: Vec<&AgentEntry> = self.agents.values().collect();
        agents.sort_by_key(|entry| {
            (
                attention_rank(entry.summary.status),
                !self.ui.unread.contains(&entry.id()),
                entry.id(),
            )
        });
        agents
    }

    pub fn selected(&self) -> Option<&AgentEntry> {
        self.agents.get(&self.ui.selected?)
    }

    pub fn is_unread(&self, agent: AgentId) -> bool {
        self.ui.unread.contains(&agent)
    }

    /// Keeps the selection on an agent that exists. Else, with `SelectionRule::FirstRow`, it
    /// selects the sidebar's first row and marks it read. When the filter hides every agent, it
    /// takes the first of the whole order. With `SelectionRule::Explicit`, it selects none.
    pub fn fix_selection(&mut self) {
        let valid = self
            .ui
            .selected
            .is_some_and(|selected| self.agents.contains_key(&selected));
        if !valid {
            // What is open belonged to the agent that is gone, such as its typed palette.
            self.ui.leave_agent();
            if self.ui.selection == SelectionRule::Explicit {
                self.ui.selected = None;
                return;
            }
            let first_row = self.sidebar_agents().first().map(|entry| entry.id());
            let first =
                first_row.or_else(|| self.agents_in_order().first().map(|entry| entry.id()));
            self.ui.selected = first;
            // An agent you marked unread while it was selected stays unread: only a new selection
            // reads it.
            if let Some(selected) = first {
                self.ui.unread.remove(&selected);
            }
        }
    }

    /// The agent the new agent page copies: the selected one, else the last one started.
    pub fn copied_agent(&self) -> Option<&AgentSummary> {
        self.selected()
            .or_else(|| {
                self.agents
                    .values()
                    .max_by_key(|entry| entry.summary.started_at)
            })
            .map(|entry| &entry.summary)
    }

    /// Folders where agents ran on `machine`, with their last use and the profile of that use,
    /// most recent first, for the new agent page. One folder written two ways, as `C:\Work` and
    /// `c:/work`, shows once.
    pub fn recent_folders(&self, machine: MachineId) -> Vec<RecentFolder> {
        let mut uses: Vec<RecentFolder> = Vec::new();
        let agent_uses = self
            .agents
            .values()
            .filter(|entry| MachineId::of(entry.id()) == machine)
            .map(|entry| {
                let summary = &entry.summary;
                (&summary.folder, summary.started_at, summary.profile)
            });
        let session_uses = self
            .machines
            .get(machine)
            .into_iter()
            .flat_map(|known| known.sessions.loaded())
            .flatten()
            .filter_map(|session: &PastSession| {
                let used = past_sessions::last_used(session)?;
                Some((&session.folder, used, session.profile))
            });
        for (folder, moment, profile) in agent_uses.chain(session_uses) {
            let raw = folder.to_string_lossy();
            let style = PathStyle::of_text(&raw);
            let text = style.shown(&raw);
            let seen = uses
                .iter_mut()
                .find(|seen| style.same_path(&seen.folder.to_string_lossy(), &text));
            match seen {
                Some(seen) if moment > seen.used => {
                    seen.used = moment;
                    seen.profile = profile;
                }
                Some(_) => {}
                None => uses.push(RecentFolder {
                    folder: PathBuf::from(text.as_ref()),
                    used: moment,
                    profile,
                }),
            }
        }
        uses.sort_by(|left, right| {
            right
                .used
                .cmp(&left.used)
                .then_with(|| left.folder.cmp(&right.folder))
        });
        uses
    }
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::{
        AllowOnce, AnswerState, Approval, ApprovalAnswer, ApprovalDecision, BackgroundTaskId,
        BackgroundTaskKind, Mark, PendingId,
    };

    use super::*;
    use crate::state::fixtures::{MACHINE, ids, placed, state_with, summary, the_machine_mut};

    const CALL: u32 = 4;

    fn bash_call(status: ToolCallStatus) -> TranscriptItem {
        TranscriptItem {
            id: ItemId::new(CALL),
            parent: None,
            body: ItemBody::ToolCall(cockpit_protocol::ToolCall {
                tool: "Bash".to_owned(),
                summary: "cargo build".to_owned(),
                kind: None,
                input: serde_json::Value::Null,
                status,
                output: None,
                exit_code: None,
                edit: None,
            }),
        }
    }

    fn approval_of_the_call(answer: AnswerState<ApprovalAnswer>) -> TranscriptItem {
        TranscriptItem {
            id: ItemId::new(CALL + 1),
            parent: None,
            body: ItemBody::Approval(Approval {
                pending: PendingId::new("approval-1".to_owned()),
                tool: "Bash".to_owned(),
                summary: "cargo build".to_owned(),
                input: serde_json::Value::Null,
                edit: None,
                reason: None,
                answer,
                tool_call: Some(ItemId::new(CALL)),
                always: Vec::new(),
                allow_once: AllowOnce::Offered,
            }),
        }
    }

    #[test]
    fn an_app_without_a_machine_makes_none_up() {
        use crate::state::pages::PageKey;
        use crate::state::{Drafts, actions, profiles};

        let mut state = AppState::new();
        actions::open_new_agent(&mut state, &mut Drafts::default());

        assert_eq!(state.machines.first(), None);
        assert_eq!(state.selected_machine(), None);
        assert!(state.selected_machine_state().is_none());
        assert!(!profiles::shows_labels(&state, MachineId::new(0)));
        assert!(profiles::ordered_ids(&state, MachineId::new(0)).is_empty());
        assert!(
            state.ui.pages.dock_of(&PageKey::NewAgent).is_none(),
            "no machine can start an agent"
        );
    }

    #[test]
    fn a_message_waits_for_the_running_call_and_its_task_stops_it() {
        let mut entry = AgentEntry::new(summary(1, AgentStatus::Working));
        let start = Instant::now();
        let task = |call: Option<u32>, status| BackgroundTask {
            id: BackgroundTaskId::new(format!("task-{status:?}")),
            kind: BackgroundTaskKind::Command,
            description: "cargo build".to_owned(),
            status,
            started_at: Timestamp::from_unix_millis(0),
            ended_at: None,
            tool_calls: 0,
            call: call.map(ItemId::new),
        };
        entry.details = Loadable::Loaded(AgentDetails {
            background_tasks: vec![
                task(Some(CALL), BackgroundTaskStatus::Stopped),
                task(Some(CALL), BackgroundTaskStatus::Running),
                task(None, BackgroundTaskStatus::Done),
            ],
            ..AgentDetails::default()
        });
        assert_eq!(entry.message_hold(), None);

        entry.transcript.append(bash_call(ToolCallStatus::Running));
        entry.note_call(&bash_call(ToolCallStatus::Running), start);

        assert_eq!(
            entry.message_hold(),
            Some(MessageHold::Calls(BlockingCall {
                item: ItemId::new(CALL),
                name: "Bash".to_owned(),
                since: Some(start),
                others: 0,
            }))
        );
        entry.summary.harness = HarnessKind::Codex;
        assert_eq!(entry.message_hold(), None, "Codex reads it at once");
        entry.summary.harness = HarnessKind::ClaudeCode;
        assert_eq!(
            entry.call_task(ItemId::new(CALL)).map(|task| task.status),
            Some(BackgroundTaskStatus::Running)
        );
        assert!(entry.call_task(ItemId::new(CALL + 1)).is_none());

        entry
            .transcript
            .append(approval_of_the_call(AnswerState::Waiting));
        assert_eq!(
            entry.message_hold(),
            Some(MessageHold::Answer {
                item: ItemId::new(CALL + 1)
            })
        );
    }

    #[test]
    fn a_task_stops_its_call_only_while_the_call_runs() {
        let mut entry = AgentEntry::new(summary(1, AgentStatus::Working));
        entry.details = Loadable::Loaded(AgentDetails {
            background_tasks: vec![BackgroundTask {
                id: BackgroundTaskId::new("task-1".to_owned()),
                kind: BackgroundTaskKind::Command,
                description: "cargo build".to_owned(),
                status: BackgroundTaskStatus::Running,
                started_at: Timestamp::from_unix_millis(0),
                ended_at: None,
                tool_calls: 0,
                call: Some(ItemId::new(CALL)),
            }],
            ..AgentDetails::default()
        });
        assert!(entry.call_task(ItemId::new(CALL)).is_none());

        entry.transcript.append(bash_call(ToolCallStatus::Running));
        assert!(entry.call_task(ItemId::new(CALL)).is_some());

        // A command launched in the background ends its call at once, while its task runs on.
        entry.transcript.append(bash_call(ToolCallStatus::Done));
        assert!(entry.call_task(ItemId::new(CALL)).is_none());

        let ItemBody::ToolCall(call) = bash_call(ToolCallStatus::Running).body else {
            panic!("bash_call makes a tool call");
        };
        entry.transcript.append(TranscriptItem {
            body: ItemBody::Subagent(call),
            ..bash_call(ToolCallStatus::Running)
        });
        assert!(entry.call_task(ItemId::new(CALL)).is_none());
    }

    #[test]
    fn a_running_call_keeps_when_it_started_until_it_ends() {
        let mut entry = AgentEntry::new(summary(1, AgentStatus::Working));
        let start = Instant::now();
        let later = start + Duration::from_secs(5);

        entry.note_call(&bash_call(ToolCallStatus::Running), start);
        entry.note_call(&bash_call(ToolCallStatus::Running), later);
        assert_eq!(
            entry.calls_running_since.get(&ItemId::new(CALL)),
            Some(&start)
        );

        entry.note_call(&bash_call(ToolCallStatus::Done), later);
        assert!(entry.calls_running_since.is_empty());
    }

    #[test]
    fn a_call_that_waits_for_approval_counts_from_the_answer() {
        let mut entry = AgentEntry::new(summary(1, AgentStatus::Working));
        let start = Instant::now();
        let answered = start + Duration::from_secs(90);
        let running = bash_call(ToolCallStatus::Running);
        entry.note_call(&running, start);
        entry.transcript.append(running);

        entry.note_call(&approval_of_the_call(AnswerState::Waiting), start);
        assert!(entry.calls_running_since.is_empty());

        let allow = ApprovalAnswer {
            decision: ApprovalDecision::Allow,
            message: None,
            always: None,
        };
        let answer = approval_of_the_call(AnswerState::Answered(allow));
        entry.note_call(&answer, answered);
        assert_eq!(
            entry.calls_running_since.get(&ItemId::new(CALL)),
            Some(&answered)
        );
    }

    #[test]
    fn the_sidebar_follows_the_positions_whatever_the_status() {
        let mut state = state_with(vec![
            placed(1, AgentStatus::NeedsYou, 1024),
            placed(2, AgentStatus::Exited, 3072),
            placed(3, AgentStatus::Idle, 2048),
        ]);
        state.ui.unread.insert(AgentId::new(1));
        let before = ids(&state.agents_in_order());

        if let Some(entry) = state.agents.get_mut(&AgentId::new(2)) {
            entry.summary.status = AgentStatus::Working;
        }

        assert_eq!(before, [2, 3, 1]);
        assert_eq!(ids(&state.agents_in_order()), [2, 3, 1]);
    }

    #[test]
    fn the_filter_hides_rows_without_changing_their_order() {
        let mut state = state_with(vec![
            placed(1, AgentStatus::Idle, 1024),
            placed(2, AgentStatus::Working, 2048),
            placed(3, AgentStatus::Idle, 3072),
            placed(4, AgentStatus::NeedsYou, 4096),
        ]);
        state.ui.selected = Some(AgentId::new(2));

        state.prefs.sidebar.hidden = [AgentStatus::Working, AgentStatus::NeedsYou]
            .into_iter()
            .collect();

        assert_eq!(ids(&state.sidebar_agents()), [3, 1]);
        assert!(state.selected_is_hidden());
        assert_eq!(state.selected().map(AgentEntry::id), Some(AgentId::new(2)));
        assert_eq!(
            state.status_chips().map(|chips| chips.hidden_agents),
            Some(2)
        );
    }

    /// Hiding the exited agents keeps every other row.
    #[test]
    fn the_chips_count_their_agents_and_say_which_statuses_are_hidden() {
        let mut state = state_with(vec![
            placed(1, AgentStatus::Idle, 1024),
            placed(2, AgentStatus::Working, 2048),
            placed(3, AgentStatus::Exited, 3072),
            placed(4, AgentStatus::Exited, 4096),
        ]);

        state.prefs.sidebar.hidden = [AgentStatus::Exited].into_iter().collect();
        let chips = state.status_chips().unwrap();

        let shown: Vec<(AgentStatus, usize, bool)> = chips
            .statuses
            .iter()
            .map(|chip| (chip.status, chip.count, chip.hidden))
            .collect();
        assert_eq!(
            shown,
            [
                (AgentStatus::NeedsYou, 0, false),
                (AgentStatus::Working, 1, false),
                (AgentStatus::Idle, 1, false),
                (AgentStatus::Exited, 2, true),
            ]
        );
        assert_eq!(chips.to_handle, None);
        assert_eq!(chips.hidden_agents, 2);
        assert_eq!(ids(&state.sidebar_agents()), [2, 1]);
    }

    /// The marked agents narrow the statuses shown: an exited agent marked to handle stays hidden.
    #[test]
    fn to_handle_only_keeps_the_marked_agents_of_the_statuses_shown() {
        let mut state = state_with(vec![
            placed(1, AgentStatus::Idle, 1024),
            placed(2, AgentStatus::Idle, 2048),
            placed(3, AgentStatus::Exited, 3072),
        ]);
        for id in [1, 3] {
            if let Some(entry) = state.agents.get_mut(&AgentId::new(id)) {
                entry.summary.mark = Mark::ToHandle;
            }
        }

        state.prefs.sidebar.hidden = [AgentStatus::Exited].into_iter().collect();
        state.prefs.sidebar.to_handle_only = true;
        let chips = state.status_chips().unwrap();

        assert_eq!(ids(&state.sidebar_agents()), [1]);
        assert_eq!(chips.to_handle, Some(2));
        assert_eq!(chips.hidden_agents, 2);
    }

    /// With one status and nothing marked or hidden, the chips have nothing to filter. Once a
    /// status is hidden, every status has its chip, those without agents too.
    #[test]
    fn the_chips_hide_while_there_is_nothing_to_filter() {
        let mut state = state_with(vec![placed(1, AgentStatus::Idle, 1024)]);
        let alone = state.status_chips();

        state.prefs.sidebar.hidden = [AgentStatus::Exited].into_iter().collect();
        let statuses: Vec<AgentStatus> = state
            .status_chips()
            .map(|chips| chips.statuses.iter().map(|chip| chip.status).collect())
            .unwrap_or_default();

        assert_eq!(alone, None);
        assert_eq!(statuses, CHIP_ORDER);
    }

    /// The last hidden status shown again from the eye's menu leaves one status: the bar stays
    /// while the menu that hangs from it is open.
    #[test]
    fn the_chips_stay_while_their_menu_is_open() {
        let mut state = state_with(vec![placed(1, AgentStatus::Idle, 1024)]);
        state.ui.popover = Some(Popover::ShownStatuses);

        let shown = state.status_chips();

        assert!(shown.is_some());
    }

    #[test]
    fn fix_selection_picks_the_first_row_the_filter_shows() {
        let mut state = state_with(vec![
            placed(1, AgentStatus::Idle, 1024),
            placed(2, AgentStatus::Working, 2048),
        ]);
        state.prefs.sidebar.hidden = crate::prefs::HiddenStatuses::all_but(AgentStatus::Idle);

        state.fix_selection();
        let shown = state.ui.selected;
        state.prefs.sidebar.hidden = crate::prefs::HiddenStatuses::all_but(AgentStatus::Exited);
        state.ui.selected = None;
        state.fix_selection();

        assert_eq!(shown, Some(AgentId::new(1)));
        assert_eq!(state.ui.selected, Some(AgentId::new(2)));
    }

    #[test]
    fn with_the_explicit_rule_only_the_user_selects_and_a_gone_agent_leaves_none() {
        use crate::state::{Drafts, actions};

        let mut state = state_with(vec![
            placed(1, AgentStatus::Idle, 1024),
            placed(2, AgentStatus::Working, 2048),
        ]);
        state.ui.selection = SelectionRule::Explicit;
        state.ui.unread.insert(AgentId::new(1));

        state.fix_selection();
        let at_start = state.ui.selected;
        actions::select_agent(&mut state, AgentId::new(2));
        actions::close_agent(&mut state, &mut Drafts::default(), AgentId::new(2));

        assert_eq!(at_start, None);
        assert_eq!(state.ui.selected, None, "no neighbour takes its place");
        assert!(
            state.is_unread(AgentId::new(1)),
            "nothing reads an agent by itself"
        );
    }

    #[test]
    fn agents_sort_by_attention_then_unread_then_id() {
        let mut state = state_with(vec![
            summary(1, AgentStatus::Exited),
            summary(2, AgentStatus::Idle),
            summary(3, AgentStatus::Working),
            summary(4, AgentStatus::NeedsYou),
            summary(5, AgentStatus::Idle),
        ]);
        state.ui.unread.insert(AgentId::new(5));

        assert_eq!(ids(&state.agents_by_attention()), [4, 3, 5, 2, 1]);
    }

    #[test]
    fn fix_selection_picks_the_sidebars_first_and_marks_it_read() {
        let mut state = state_with(vec![
            placed(1, AgentStatus::NeedsYou, 1024),
            placed(2, AgentStatus::Idle, 2048),
        ]);
        state.ui.selected = Some(AgentId::new(9));
        state.ui.unread.insert(AgentId::new(2));

        state.fix_selection();

        assert_eq!(state.ui.selected, Some(AgentId::new(2)));
        assert!(!state.is_unread(AgentId::new(2)));
    }

    #[test]
    fn recent_folders_put_the_latest_use_first_without_duplicates() {
        let mut first = summary(1, AgentStatus::Idle);
        first.folder = PathBuf::from("/work/shared");
        let mut second = summary(2, AgentStatus::Idle);
        second.folder = PathBuf::from("/work/other");
        let mut third = summary(3, AgentStatus::Idle);
        third.folder = PathBuf::from("/work/shared");
        let state = state_with(vec![first, second, third]);

        let folders: Vec<PathBuf> = state
            .recent_folders(MACHINE)
            .into_iter()
            .map(|recent| recent.folder)
            .collect();
        assert_eq!(
            folders,
            [PathBuf::from("/work/shared"), PathBuf::from("/work/other")]
        );
    }

    /// A program that keeps its own sessions may give no date.
    #[test]
    fn a_session_without_a_date_brings_no_recent_folder() {
        let mut agent = summary(1, AgentStatus::Idle);
        agent.folder = PathBuf::from("/work/shared");
        let mut state = state_with(vec![agent]);
        let session = |folder: &str, last_activity: u64| PastSession {
            id: SessionId::new(format!("session of {folder}")),
            title: "Fix the lexer".to_owned(),
            folder: folder.into(),
            last_activity: Timestamp::from_unix_millis(last_activity),
            turns: 0,
            first_prompt: None,
            profile: ProfileId::DEFAULT,
        };
        the_machine_mut(&mut state).sessions = Loadable::Loaded(vec![
            session("/work/undated", 0),
            session("/work/dated", 5_000_000_000_000),
        ]);

        let folders: Vec<PathBuf> = state
            .recent_folders(MACHINE)
            .into_iter()
            .map(|recent| recent.folder)
            .collect();

        assert_eq!(
            folders,
            [PathBuf::from("/work/dated"), PathBuf::from("/work/shared")]
        );
    }

    #[test]
    fn a_windows_folder_and_its_verbatim_form_are_one_recent_folder() {
        let mut plain = summary(1, AgentStatus::Idle);
        plain.folder = PathBuf::from(r"D:\Images\Screenshots");
        let mut verbatim = summary(2, AgentStatus::Idle);
        verbatim.folder = PathBuf::from(r"\\?\D:\Images\Screenshots");
        let state = state_with(vec![plain, verbatim]);

        let folders: Vec<PathBuf> = state
            .recent_folders(MACHINE)
            .into_iter()
            .map(|recent| recent.folder)
            .collect();

        assert_eq!(folders, [PathBuf::from(r"D:\Images\Screenshots")]);
    }

    #[test]
    fn the_turn_counts_from_the_daemon_start_when_it_sends_one() {
        let daemon_start = Timestamp::from_unix_millis(1_000_000);
        let seen = Instant::now();
        let mut entry = AgentEntry::new(summary(1, AgentStatus::Working));
        assert_eq!(entry.turn_start(), None);

        entry.turn_started = Some(seen);
        assert_eq!(entry.turn_start(), Some(TurnStart::Seen(seen)));

        entry.summary.turn_started_at = Some(daemon_start);
        assert_eq!(entry.turn_start(), Some(TurnStart::Daemon(daemon_start)));

        // A turn already running when the app connected.
        entry.turn_started = None;
        assert_eq!(entry.turn_start(), Some(TurnStart::Daemon(daemon_start)));
    }

    #[test]
    fn the_daemon_turn_start_reads_on_the_daemon_clock() {
        let start = TurnStart::Daemon(Timestamp::from_unix_millis(1_000_000));
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_252);

        assert_eq!(start.elapsed(now), Duration::from_secs(252));
    }
}
