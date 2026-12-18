use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

#[cfg(unix)]
use cockpit_protocol::ProcessId;
use cockpit_protocol::{
    AccountId, AccountState, AgentId, CostUsd, DaemonId, ErrorBody, Frame, MoveProgress,
    PermissionMode, Repository, Request, ResponseBody, ResponseResult, Seq, SessionSearchParams,
    ShellChoice, SignIn, SlashCommand, Snapshot, TaskId, TerminalId, Timestamp, TransferAction,
    TransferId,
};
use tokio::sync::{mpsc, oneshot};

use crate::blocking::BlockingError;
use crate::hub::folders::{BeforeMove, Clearing, ForkCopied, ForkOf};
use crate::hub::past_sessions::SearchProgress;
use crate::hub::start::{FolderRequest, Start};
use crate::hub::terminals::{SpawnedShell, TerminalKind};
use crate::hub::transfers::Landed;
use crate::process::{ProcessEvent, Spawned};
use crate::session_copy::Copied;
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
    /// `accounts.list` read the accounts' folders. The hub answers once the agents that waited
    /// for a sign-in that happened since no longer wait.
    AccountsChecked {
        accounts: Vec<AccountState>,
        logins: Vec<AccountLogin>,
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
    /// `agent.fork` copied the session to the fork's place, and read its transcript there.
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
        copied: Result<Copied, String>,
        reply: Reply,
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
    /// The periodic check read the accounts' folders. `None` when it could not run.
    SignInsChecked(Option<SignInCheck>),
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

/// Whether each account is signed in, and when its login was written.
pub(crate) struct SignInCheck {
    pub(crate) sign_ins: BTreeMap<AccountId, SignIn>,
    pub(crate) logins: Vec<AccountLogin>,
}

/// When an account's login was last written.
pub(crate) struct AccountLogin {
    pub(crate) account: AccountId,
    pub(crate) written: Timestamp,
}

/// A client's place among the hub's clients.
pub(crate) struct Registration {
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
    /// A request answered by `Done`.
    Done(Reply),
    /// The user's stop, answered by `Done`. Its answer lists the prompts Claude Code still holds.
    Interrupt(Reply),
    SetModel {
        model: String,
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
