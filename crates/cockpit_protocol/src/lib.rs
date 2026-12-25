//! The daemon API: ids, the transcript model, requests, responses, events and line framing.
//!
//! A connection carries one JSON object per line ([`FrameReader`], [`FrameWriter`]):
//!
//! ```text
//! client: {"type":"hello","protocol_version":4,"last_seq":41,"heartbeat":true}
//! daemon: {"type":"welcome","protocol_version":4,"catchup":{"type":"replay"}}
//! daemon: {"type":"event","seq":42,"event":{"type":"agent_removed","agent":3}}
//! client: {"type":"request","id":1,"request":{"method":"agent.interrupt","params":{"agent":2}}}
//! daemon: {"type":"response","id":1,"result":{"ok":{"type":"done"}}}
//! daemon: {"type":"ping"}
//! client: {"type":"pong"}
//! ```
//!
//! [`ClientMessage`] and [`ServerMessage`] are the two directions. This crate does not know
//! Claude Code's wire format: the daemon converts it into these types.

mod acp_program;
mod agent;
mod agent_ids;
mod agent_option;
mod base64_bytes;
mod build_commit;
mod claude_command;
mod details;
mod details_change;
mod event;
mod frame;
mod git;
mod harness;
mod ids;
mod machine_load;
mod model_server;
mod move_progress;
mod position;
mod profile;
mod program;
mod repository;
mod request;
mod response;
mod schedule;
mod session;
mod session_search;
mod settings;
mod speech_hints;
mod stored_bool;
mod task;
mod terminal;
mod terminal_ids;
mod time;
mod transcript;
mod transfer;
mod usage;

pub use acp_program::{AcpProgram, FolderVariable, MAX_FOLDER_VARIABLES, NotAVariable};
pub use agent::{
    AgentStatus, AgentSummary, Effort, EffortSource, ForkSupport, HarnessVersion, Mark,
    PermissionMode, SessionUse, SignInWait, TaskProgress,
};
pub use agent_option::{AgentOption, AgentOptionCategory, AgentOptionChoice, AgentOptionValue};
pub use base64_bytes::{Base64, NotBase64};
pub use build_commit::{RELEASE_VERSION, build_commit, version_text};
pub use claude_command::{ClaudeCommandError, ClaudeCommandLine, MAX_CLAUDE_COMMAND_CHARS};
pub use details::{
    AgentDetails, BackgroundTask, BackgroundTaskKind, BackgroundTaskStatus, ChangedFile,
    CommandKind, ContextCategory, ContextUsage, McpScope, McpServer, McpServerStatus, McpTool,
    McpTransport, ScheduledPrompt, SendTrigger, SlashCommand, Subagent, SubagentRun,
    SubagentStatus, SubagentToolCall, TaskListItem, TaskStatus, WaitingPrompt, WaitingState,
};
pub use details_change::DetailsChange;
pub use event::{Event, EventRecord};
pub use frame::{Frame, FrameError, FrameReader, FrameWriter, MAX_LINE_BYTES};
pub use git::{
    BlameRun, BranchState, CheckoutKind, CheckoutState, Commit, CommitHash, CommitTexts,
    FileChange, FileStatus, GitBlame, GitCommitFile, GitFile, GitFileParams, GitShowParams,
    GitStatus, LineCounts, LogEntry, MAX_COMMIT_BODY_BYTES, MAX_LOG_COMMITS, MAX_STATUS_FILES,
    MAX_UNPUSHED_COMMITS, OnRemote, Remote, Upstream,
};
pub use harness::{
    Capability, HarnessInfo, HarnessInstall, HarnessKind, HarnessModel, HarnessModels,
    HarnessParams, HarnessUpdate, MachineHarness,
};
pub use ids::{
    AgentId, AgentOptionId, AlwaysChoiceId, BackgroundTaskId, ItemId, PendingId, ProcessId,
    ProfileId, PromptId, RequestId, ScheduledPromptId, Seq, SessionId, TaskId,
};
pub use machine_load::{
    AgentHistory, AgentLoad, CommandLoad, Cores, HarnessLoad, LoadAverage, LoadHistory,
    MachineLoad, ResourceUse, ServerLoad, ServerPoint,
};
pub use model_server::{
    DEFAULT_IDLE_MINUTES, MAX_IDLE_MINUTES, MAX_MODEL_SERVER_NAME_CHARS, ModelFailure, ModelServer,
    ModelServerChoice, ModelServerId, ModelServerLogin, ModelServerSettings, ModelServerState,
    ModelServerStatus, ModelWait, ReadyAddress, ReadyAddressError, StartedBy,
};
pub use move_progress::{ByteCount, MoveProgress, MoveStep};
pub use position::{Placed, Position, list_order, move_agent, place_on_top};
pub use profile::{
    CLAUDE_HOME_FOLDER, CONSOLE_LOGIN_FLAG, ClaudeRoute, CredentialSource, EnvironmentCredentials,
    FOLDER_SEPARATOR, LoginKind, MAX_PROFILE_NAME_CHARS, Profile, ProfileSpend, ProfileState,
    SignIn, profile_folder_name,
};
pub use program::{MCP_SERVER_NAME, NOT_SERVING_HINT, PROGRAM, SERVE_SUBCOMMAND};
pub use repository::Repository;
pub use request::{
    AgentParams, Answer, AnswerParams, COMMAND_PREFIX, ClaudeCommandParams, ClaudeDefaultsParams,
    DEFAULT_TITLE_MAX_CHARS, FindFilesParams, FoldersListParams, HistoryParams, IgnoredSearch,
    ListDirParams, LocateFilesParams, MAX_LOCATED_FILES, MAX_SCHEDULE_AHEAD, MAX_SCHEDULED_PROMPTS,
    MAX_TITLE_CHARS, MarkParams, McpCallbackParams, McpRemoveParams, McpServerParams,
    McpToggleAction, McpToggleParams, MemoryCopy, Method, ModelServerChangeParams,
    ModelServerParams, MoveParams, PathOrigin, PlaceParams, ProfileAddParams, ProfileChangeParams,
    ProfileParams, Prompt, PromptDelivery, PromptParams, QueuedPromptParams, ReadFileParams,
    RenameParams, Request, ScheduleParams, ScheduledPromptParams, SessionResumeParams,
    SetEffortParams, SetModeParams, SetModelParams, SetOptionParams, StartParams,
    StopProcessParams, StopTaskParams, default_title,
};
pub use response::{
    ClaudeDefaults, CommandChanges, Completeness, DirEntry, DirListing, EntryKind, EntryLink,
    ErrorBody, ErrorCode, FileLocation, FileNow, FoundFile, GitIgnore, HistoryPage,
    IgnoredSearched, MAX_FIRST_PROMPT_CHARS, McpSignIn, OlderItems, PastSession, ResponseBody,
    ResponseResult, is_pdf_name,
};
pub use schedule::{
    MAX_EVERY_HOURS, Schedule, ScheduleError, TaskDate, TaskTime, TaskZone, Weekday,
};
pub use session::{
    BuildCommit, Catchup, ClientMessage, PROTOCOL_VERSION, ReleaseVersion, ServerMessage, Snapshot,
};
pub use session_search::{
    MAX_SEARCH_QUERY_CHARS, MIN_SEARCH_QUERY_CHARS, MatchedLine, SearchOutcome, SearchScope,
    SessionCount, SessionCursor, SessionLookupParams, SessionMatch, SessionSearchEnd,
    SessionSearchId, SessionSearchParams, SessionSearchProgress, SessionsOlderParams, Speaker,
};
pub use settings::Settings;
pub use speech_hints::{
    MAX_SPEECH_HINTS_BYTES, SPEECH_HINTS_FILE, SPEECH_HINTS_FOLDER, SpeechHintsFile,
    SpeechHintsParams,
};
pub use stored_bool::{FromStoredBool, enum_or_stored_bool};
pub use task::{
    AgentWorks, KEPT_RUNS, KeepRuns, LastRunWorks, MAX_RUN_HISTORY, MAX_TASK_IMAGES,
    MAX_TASK_NAME_CHARS, MAX_TASK_PROMPT_BYTES, MAX_TASKS, MAX_ZONE_NAME_CHARS, MissedRun, RunOf,
    RunOutcome, RunsIn, Task, TaskError, TaskParams, TaskPauseParams, TaskRun, TaskSaveParams,
    TaskSpec, check_task_images,
};
pub use terminal::{
    DaemonId, MAX_TEXT_LINES, MAX_WAIT_MS, MachineTerminalInfo, MachineTerminalOpenParams,
    SHARE_LABEL, ShellChoice, TERMINAL_WORD, TerminalChange, TerminalCursor, TerminalExit,
    TerminalId, TerminalInfo, TerminalInputParams, TerminalOpenParams, TerminalOwner,
    TerminalParams, TerminalReadParams, TerminalRenameParams, TerminalResizeParams,
    TerminalShareParams, TerminalSize, TerminalSizeAt, TerminalUpdate, TextRead,
};
pub use time::Timestamp;
pub use transcript::{
    AllowOnce, AlwaysChoice, AnswerState, Approval, ApprovalAnswer, ApprovalDecision,
    AskedQuestion, Decline, EditTexts, FileEdit, FreeText, Image, ImageMediaType, ItemBody,
    MAX_PROMPT_IMAGE_BYTES, MAX_PROMPT_IMAGES_BYTES, McpToolId, MessageOrigin, NoticeKind, Plan,
    PlanAnswer, PlanDecision, Question, QuestionAnswer, QuestionOption, Requirement, Selection,
    ToolCall, ToolCallStatus, ToolKind, TranscriptItem, TurnEnd, TurnOutcome, UserMessage,
    skill_instructions_title,
};
pub use transfer::{
    Conversation, ConversationParams, ConversationPlace, ConversationSize, ExportEndParams,
    ExportOutcome, ExportReadParams, ExportStartParams, ImportStartParams, ImportWriteParams,
    MAX_CHUNK_BYTES, Notes, TransferAction, TransferFile, TransferId, TransferParams, TransferPart,
};
pub use usage::{
    CostUsd, PlanUsage, ProfilePlanUsage, RateLimitStatus, TokenUsage, UsageWindow, WindowUsage,
};
