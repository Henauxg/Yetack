use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

#[cfg(unix)]
use cockpit_protocol::ProcessId;
use cockpit_protocol::{
    AgentId, BackgroundTaskId, CostUsd, DaemonId, ErrorBody, Frame, HarnessVersion, ModelServerId,
    MoveProgress, PastSession, PermissionMode, Profile, ProfileId, ProfileState, Repository,
    Request, ResponseBody, ResponseResult, Seq, SessionSearchParams, ShellChoice, SlashCommand,
    Snapshot, TaskId, TerminalId, Timestamp, TransferAction, TransferId,
};
use tokio::sync::{mpsc, oneshot};

use crate::blocking::BlockingError;
use crate::harness::{ChosenOption, PlanUsageRead};
use crate::hub::clients::ClientId;
use crate::hub::folders::{BeforeMove, Clearing, ForkCopied, ForkOf, MovedFiles};
use crate::hub::harnesses::AfterVersion;
use crate::hub::model_servers::ModelServerNews;
use crate::hub::past_sessions::SearchProgress;
use crate::hub::restart::{Restart, RestartChecked};
use crate::hub::start::{FolderRequest, Start};
use crate::hub::terminals::{SpawnedShell, TerminalKind};
use crate::hub::transfers::Landed;
use crate::process::{ProcessEvent, Spawned};
use crate::profiles::CheckedLogin;
use crate::session_transfer::{Incoming, Outgoing};
use crate::sessions::FoundSession;
use crate::store::DetailsFrame;

/// Where the answer to a client's request goes.
pub(crate) type Reply = oneshot::Sender<ResponseResult>;

/// What the hub's other tasks send it.
pub(crate) enum HubInput {
    /// A client passed the handshake. The reply registers it for live events.
    Connect {
        last_seq: Option<Seq>,
        /// Whether the client gets the output of only the terminals it attaches to.
        attached_output_only: bool,
        reply: oneshot::Sender<Registration>,
    },
    Request {
        request: Request,
        reply: Reply,
    },
    /// `sessions.search` from a client's connection, which keeps `cancel` to stop the search,
    /// and writes the progress the search sends to `progress`.
    SessionsSearch {
        params: SessionSearchParams,
        cancel: Arc<AtomicBool>,
        progress: SearchProgress,
        reply: Reply,
    },
    /// A request from `client`, for those whose effect depends on who asks.
    ClientRequest {
        client: ClientId,
        request: Request,
        reply: Reply,
    },
    /// The connection of `client` ended.
    ClientLeft {
        client: ClientId,
    },
    /// A connection from under the daemon asks which agent's `claude` is `process`, the daemon's
    /// child it descends from. `None` when it is no agent's.
    #[cfg(unix)]
    AgentOfProcess {
        process: ProcessId,
        reply: oneshot::Sender<Option<AgentSession>>,
    },
    /// From the process task of one of an agent's processes, `generation` telling which.
    Process {
        agent: AgentId,
        generation: u32,
        event: ProcessEvent<ControlPurpose>,
    },
    /// `sessions.resume` found the session on disk, and read its transcript.
    SessionFound {
        found: Box<FoundSession>,
        /// The session's folder, resolved off the hub: a new agent for the session starts there.
        folder: Result<PathBuf, ErrorBody>,
        /// When the request came, from which a closed agent's choices count their time.
        asked_at: Instant,
        reply: Reply,
    },
    /// The program of a profile, as it was when it was asked, listed the sessions it keeps, newest
    /// first.
    ProgramSessionsListed {
        asked: Box<Profile>,
        listed: Result<Vec<PastSession>, ErrorBody>,
    },
    /// `profiles.list` checked the profiles' logins. The hub answers once the agents that waited
    /// for a sign-in that happened since no longer wait.
    ProfilesChecked {
        profiles: Vec<ProfileState>,
        logins: Vec<CheckedLogin>,
        reply: Reply,
    },
    /// The folder the app sent with `agent.start`, `agent.fork` or `agent.change_folder`, resolved
    /// off the hub.
    FolderResolved {
        folder: Result<PathBuf, ErrorBody>,
        request: FolderRequest,
        reply: Reply,
    },
    /// A task checked an agent's folder and started `claude` in it, or could not.
    ProcessStarted {
        start: Box<Start>,
        started: Result<Spawned<ControlPurpose>, ErrorBody>,
    },
    /// What an `agent.fork` starts from is ready, or could not be made.
    ForkCopied {
        fork: Box<ForkOf>,
        copied: Result<ForkCopied, String>,
        reply: Reply,
    },
    /// `agent.change_folder` copied the agent's session to its new place, or failed to.
    MoveCopied {
        agent: AgentId,
        before: BeforeMove,
        /// Where the copy is, for a close that came meanwhile.
        there: Option<Clearing>,
        copied: Result<MovedFiles, String>,
        reply: Reply,
    },
    /// What a task says of the model server it brings up or stops.
    ModelServer {
        server: ModelServerId,
        news: ModelServerNews,
    },
    /// How far the copy of a fork or a move is.
    CopyProgress(MoveProgress),
    /// An agent moved, and the original of its conversation was set aside, or could not be.
    OriginalSetAside {
        agent: AgentId,
        clearing: Clearing,
        kept: Result<(), String>,
        reply: Reply,
    },
    /// A session's file left its place, or could not.
    PlaceCleared {
        clearing: Clearing,
    },
    /// The files of a conversation that leaves are listed, or could not be.
    ExportListed {
        agent: AgentId,
        action: TransferAction,
        files: Result<Vec<Outgoing>, ErrorBody>,
        reply: Reply,
    },
    /// The conversation of an agent that left is set aside, or could not be.
    Left {
        agent: AgentId,
        kept: Result<(), ErrorBody>,
        reply: Reply,
    },
    /// An import's folder was made, or a chunk written to it.
    ImportWritten {
        transfer: TransferId,
        incoming: Result<Incoming, ErrorBody>,
        answer: ResponseBody,
        reply: Reply,
    },
    /// An import is whole and in place.
    ImportLanded {
        transfer: TransferId,
        landed: Result<Landed, ErrorBody>,
        reply: Reply,
    },
    /// A scheduled task's run started its new agent, or could not. `reply` is `tasks.run_now`'s.
    TaskRunStarted {
        task: TaskId,
        at: Timestamp,
        result: ResponseResult,
        reply: Option<Reply>,
    },
    /// `profiles.refresh_usage` read the profile's plan usage, or could not.
    UsageRead {
        profile: ProfileId,
        read: Result<PlanUsageRead, ErrorBody>,
        reply: Reply,
    },
    /// A sign-in from the app ended by itself, `error` saying why it failed.
    CodeSignInEnded {
        profile: ProfileId,
        serial: u64,
        error: Option<String>,
    },
    /// A task asked `claude` for its version.
    VersionRead {
        version: Result<HarnessVersion, String>,
        then: AfterVersion,
    },
    /// `claude update` ended: what it wrote, or why it failed, and the version after it.
    HarnessUpdated {
        ran: Result<String, String>,
        version: Result<HarnessVersion, String>,
    },
    /// A task looked at an agent that `agent.restart` names.
    RestartChecked {
        checked: RestartChecked,
        restart: Restart,
    },
    /// The periodic check found the profiles' logins. `None` when it could not run.
    SignInsChecked(Option<Vec<CheckedLogin>>),
    /// The cost Claude Code restored as one of the agent's processes resumed its session.
    RestoredCost {
        agent: AgentId,
        generation: u32,
        cost: CostUsd,
    },
    /// A task found the shells a terminal can run, for `agent.terminals`, or for
    /// `machine.terminals` when `agent` is `None`.
    ShellsFound {
        agent: Option<AgentId>,
        shells: Vec<ShellChoice>,
        reply: Reply,
    },
    /// A task started a terminal's shell in its folder, or could not.
    TerminalSpawned {
        /// The client that asked for the terminal.
        client: ClientId,
        kind: TerminalKind,
        terminal: TerminalId,
        spawned: Result<SpawnedShell, ErrorBody>,
        reply: Reply,
    },
    /// A terminal's shell wrote `data`.
    TerminalOutput {
        terminal: TerminalId,
        data: Vec<u8>,
    },
    /// A terminal's shell ended, with its exit code when it has one.
    TerminalExited {
        terminal: TerminalId,
        code: Option<i32>,
    },
    /// An agent's details change that waited for its turn may go out.
    DetailsDue {
        agent: AgentId,
    },
    /// The repository of `folder`, an agent's folder, read off the hub.
    RepositoryRead {
        folder: PathBuf,
        read: Result<Option<Repository>, BlockingError>,
    },
}

/// A client's place among the hub's clients.
pub(crate) struct Registration {
    pub(crate) client: ClientId,
    pub(crate) joined: Joined,
    pub(crate) daemon_id: DaemonId,
    /// Whether each agent's `claude` gets the daemon's MCP server, as the welcome says.
    pub(crate) agent_tools: bool,
    /// The Claude command, as the welcome gives it.
    pub(crate) claude_command: Option<String>,
    /// The daemon user's home folder, as the welcome gives it.
    pub(crate) home: Option<PathBuf>,
    /// Live events, each after the last one the catch-up covers. The hub drops a client whose
    /// queue is full, which ends this channel.
    pub(crate) frames: mpsc::Receiver<Frame>,
}

/// The agent a connection from under the daemon serves.
#[cfg(unix)]
pub(crate) struct AgentSession {
    pub(crate) agent: AgentId,
    pub(crate) daemon_id: DaemonId,
    /// Whether each agent's `claude` gets the daemon's MCP server, as the welcome says.
    pub(crate) agent_tools: bool,
}

/// How the client catches up.
pub(crate) enum Joined {
    /// The logs in `events` hold every event after `after`, up to `upto`, but the details:
    /// `details` holds each agent's latest `DetailsChanged` frame and its sequence number.
    Replay {
        after: Seq,
        upto: Option<Seq>,
        events: PathBuf,
        details: Vec<DetailsFrame>,
    },
    Snapshot(Box<Snapshot>),
}

/// Why the hub sent a control request to Claude Code, and where the answer goes.
#[derive(Debug)]
pub(crate) enum ControlPurpose {
    Initialize,
    /// The context usage for the summary, after a start or a turn.
    ContextRefresh,
    /// The effort Claude Code applies to an agent that was given none, after a start or a model
    /// change.
    DefaultEffort,
    /// The user's stop, answered by `Done`. Its answer lists the prompts Claude Code still holds.
    Interrupt(Reply),
    /// The stop of one task, answered by `Done`. `reply` is `None` for a subagent that waited for
    /// the user, which the stop of its agent stops too.
    StopTask {
        task: BackgroundTaskId,
        reply: Option<Reply>,
    },
    SetModel {
        model: String,
        reply: Reply,
    },
    SetOption {
        choice: ChosenOption,
        reply: Reply,
    },
    /// `reply` is `None` for the mode change after an approved plan.
    SetMode {
        mode: PermissionMode,
        reply: Option<Reply>,
    },
    ContextUsage(Reply),
    /// `reply` is `None` for a refresh after an MCP change.
    McpStatus(Option<Reply>),
    /// A reconnect or a toggle, answered by `Done` and followed by a refresh.
    McpChanged(Reply),
    /// The start of a sign-in, answered by `McpSignIn`.
    McpSignIn(Reply),
    /// The end of a sign-in. Claude Code then holds the token but does not reconnect the server
    /// when the code came this way, so the daemon asks it to, and answers `Done` once it tried.
    McpSignInFinished {
        server: String,
        reply: Reply,
    },
    /// The reconnect after a sign-in, answered by `Done` whatever its outcome: the token is kept,
    /// and the refresh that follows says whether the server connected.
    McpSignInReconnect(Reply),
    /// `agent.reload_skills`, answered by `SkillsReloaded`. `before` holds the commands as the
    /// request leaves: Claude Code sends the changed ones before it answers.
    ReloadSkills {
        reply: Reply,
        before: Vec<SlashCommand>,
    },
    /// `agent.reload_plugins`, answered by `PluginsReloaded`, with `before` as for `ReloadSkills`.
    ReloadPlugins {
        reply: Reply,
        before: Vec<SlashCommand>,
    },
    /// The interrupt that ends a working agent's turn as it closes. The agent is gone when the
    /// answer comes.
    Closing,
}
