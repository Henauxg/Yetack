//! What a client asks the daemon.
//!
//! A request is `{"method": "agent.prompt", "params": {...}}`. `Method` holds the method names,
//! so `Request` serializes by hand through it.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use strum::{Display, EnumString, IntoStaticStr, VariantArray};

use crate::acp_program::AcpProgram;
use crate::agent::{Effort, Mark, PermissionMode};
use crate::agent_option::AgentOptionValue;
use crate::details::{McpScope, SendTrigger};
use crate::git::{GitFileParams, GitShowParams};
use crate::harness::{HarnessKind, HarnessParams};
use crate::ids::{
    AgentId, AgentOptionId, BackgroundTaskId, ItemId, PendingId, ProcessId, ProfileId, PromptId,
    ScheduledPromptId, SessionId,
};
use crate::model_server::{
    ModelServerChoice, ModelServerId, ModelServerLogin, ModelServerSettings,
};
use crate::profile::CredentialSource;
use crate::session_search::{SessionLookupParams, SessionSearchParams, SessionsOlderParams};
use crate::settings::Settings;
use crate::speech_hints::SpeechHintsParams;
use crate::task::{TaskParams, TaskPauseParams, TaskSaveParams};
use crate::terminal::{
    MachineTerminalOpenParams, TerminalInputParams, TerminalOpenParams, TerminalParams,
    TerminalReadParams, TerminalRenameParams, TerminalResizeParams, TerminalShareParams,
};
use crate::time::Timestamp;
use crate::transcript::{ApprovalAnswer, Image, PlanAnswer, QuestionAnswer};
use crate::transfer::{
    ConversationParams, ExportEndParams, ExportReadParams, ExportStartParams, ImportStartParams,
    ImportWriteParams, TransferParams,
};

/// One variant per method. Each says which `ResponseBody` answers it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    /// Answered by `AgentStarted`.
    AgentStart(StartParams),
    /// Answered by `Done`. While the agent works, the prompt waits in `waiting_prompts` until
    /// Claude reads it.
    AgentPrompt(PromptParams),
    /// Removes a queued prompt before Claude Code gets it. Answered by `Done`.
    AgentCancelQueued(QueuedPromptParams),
    /// Sends a queued prompt now, for Claude to read at its next step. Answered by `Done`.
    AgentSendQueued(QueuedPromptParams),
    /// Keeps a prompt until `at`, then sends it as a queued prompt, after resuming an exited
    /// agent. A time already past sends it at once. Answered by `Done`.
    AgentSchedulePrompt(ScheduleParams),
    /// Removes a scheduled prompt. Answered by `CancelledPrompt`, with its text and images.
    AgentCancelScheduled(ScheduledPromptParams),
    /// Sends a scheduled prompt now, as when its time comes. Answered by `Done`.
    AgentSendScheduled(ScheduledPromptParams),
    /// Answers an approval, a question or a plan. Answered by `Done`.
    AgentAnswer(AnswerParams),
    /// Stops the current turn; the process keeps running. Between two turns, the subagents that
    /// wait for the user stop too. Answered by `Done`.
    AgentInterrupt(AgentParams),
    /// Ends the `claude` process; the agent stays listed as exited. Answered by `Done`.
    AgentStop(AgentParams),
    /// Restarts an exited agent with `--resume`. Answered by `Done`.
    AgentResume(AgentParams),
    /// Ends the `claude` of an idle agent and starts it again on the same session, as after an
    /// update of Claude Code. Refused with `AgentRunning` for an agent that
    /// [`AgentSummary::can_restart`](crate::AgentSummary::can_restart) says no of, that starts or
    /// moves, or that may hold a scheduled job, which the restart would lose. Answered by `Done`
    /// once the new `claude` runs.
    AgentRestart(AgentParams),
    /// Removes an exited agent from the list. Its Claude session stays on disk, for
    /// `sessions.resume`. Answered by `Done`.
    AgentRemove(AgentParams),
    /// Ends the agent's `claude`, if it runs, and removes the agent at once. Its Claude session
    /// stays on disk, for `sessions.resume`. A working agent's turn is interrupted first. Answered
    /// by `Done`, after the `AgentRemoved` event.
    AgentClose(AgentParams),
    /// Answered by `History`, once the program that keeps the conversation of a past session gave
    /// it.
    AgentHistory(HistoryParams),
    /// Answered by `Details`. The details events after its `last_seq` keep them current.
    AgentDetails(AgentParams),
    /// Answered by `Done`.
    AgentSetModel(SetModelParams),
    /// Answered by `Done`.
    AgentSetEffort(SetEffortParams),
    /// Answered by `Done`.
    AgentSetMode(SetModeParams),
    /// Changes one of the settings of the agent's program that its details list. Answered by
    /// `Done`.
    AgentSetOption(SetOptionParams),
    /// Renames the agent, and its Claude session when its process runs. Answered by `Done`, and
    /// an `AgentUpdated` event to every client.
    AgentRename(RenameParams),
    /// Marks the agent as one you have to handle, or clears the mark. Sending the agent a prompt
    /// clears it too. Answered by `Done`, and an `AgentUpdated` event to every client.
    AgentMark(MarkParams),
    /// Starts a new agent in another working folder or profile, on the agent's conversation under
    /// a new Claude session. The daemon copies the session there. Answered by `AgentStarted`.
    AgentFork(PlaceParams),
    /// Runs the agent in another working folder or profile, on the same Claude session: the
    /// daemon stops its process, copies the session there, and starts it again. It sets the
    /// original aside once Claude Code answers there, and else the agent goes back. Refused while
    /// the agent works. Answered by `Done` once it runs there.
    AgentChangeFolder(PlaceParams),
    /// What a fork or a move of the conversation would take. Answered by `Conversation`.
    AgentConversation(ConversationParams),
    /// Starts sending the agent's conversation to another machine. A move stops the agent first,
    /// and is refused while it works. Answered by `ExportStarted`. An export left alone for two
    /// minutes ends as a cancelled one, or for seven once its last file was read: the other machine
    /// may take that long to start the conversation.
    AgentExportStart(ExportStartParams),
    /// Reads a part of a file of an export. Answered by `TransferChunk`.
    SessionsExportRead(ExportReadParams),
    /// Ends an export: a move closes the agent once it arrived, and starts it again when it was
    /// cancelled. Answered by `Done`.
    SessionsExportEnd(ExportEndParams),
    /// Starts taking a conversation from another machine. Answered by `ImportStarted`.
    SessionsImportStart(ImportStartParams),
    /// Adds to a file of an import. Answered by `Done`. A refused part ends the import.
    SessionsImportWrite(ImportWriteParams),
    /// Puts the whole conversation in place, and starts its agent. Answered by `AgentStarted` once
    /// Claude Code answers, and at once for a stopped agent.
    SessionsImportFinish(TransferParams),
    /// Drops an import and its files, and its agent until Claude Code answers there. Answered by
    /// `Done`.
    SessionsImportCancel(TransferParams),
    /// Places the agent in the list. Answered by `Done`, and an `AgentUpdated` event for each
    /// agent whose position changed: the moved one alone, unless its new neighbours leave no room.
    AgentMove(MoveParams),
    /// Asks Claude Code for the context usage now. Answered by `ContextUsage`.
    AgentContextUsage(AgentParams),
    /// Stops one background task, or one subagent by its task. Answered by `Done`, also when it
    /// ended meanwhile.
    AgentStopTask(StopTaskParams),
    /// Sends SIGTERM to a process under the agent's `claude`, which the daemon checks at the
    /// moment of the request. Answered by `Done`, or by `NotFound` for any other process.
    AgentStopProcess(StopProcessParams),
    /// Asks Claude Code for the MCP servers' status now. Answered by `McpServers`.
    AgentMcpStatus(AgentParams),
    /// Answered by `Done`.
    AgentMcpReconnect(McpServerParams),
    /// Enables or disables an MCP server for this agent only. Answered by `Done`.
    AgentMcpToggle(McpToggleParams),
    /// Starts the server's OAuth sign-in in the agent's `claude`. Answered by `McpSignIn`, which
    /// holds the link to open in a browser.
    AgentMcpSignIn(McpServerParams),
    /// Finishes the sign-in with the address the browser went to once the user approved, which
    /// carries the authorization code. The daemon then has Claude Code reconnect the server, and
    /// answers `Done` once it tried.
    AgentMcpSignInCallback(McpCallbackParams),
    /// The slash commands and skills, for the palette. Answered by `Commands`.
    AgentCommands(AgentParams),
    /// Has Claude Code read its skill folders again. Answered by `SkillsReloaded`, and a
    /// `CommandsChanged` event when the commands changed. Needs a running `claude`.
    AgentReloadSkills(AgentParams),
    /// Has Claude Code read its plugins again. Answered by `PluginsReloaded`, and a
    /// `CommandsChanged` event when the commands changed. Needs a running `claude`.
    AgentReloadPlugins(AgentParams),
    /// Answered by `File`, `Image` or `Pdf` as the file's extension says, or by `FileMatches`
    /// when the path is relative, names no file in the agent's folder, and several files
    /// elsewhere end with it.
    AgentReadFile(ReadFileParams),
    /// The entries of a folder the daemon reads files in. Answered by `Directory`.
    AgentListDir(ListDirParams),
    /// The files whose name holds a text, in the agent's folder and the checkouts it worked in.
    /// Answered by `FileMatches`.
    AgentFindFiles(FindFilesParams),
    /// Where each of some files the agent changed is now: still at its path, moved, or gone.
    /// Answered by `FileLocations`.
    AgentLocateFiles(LocateFilesParams),
    /// The hints file nearest to the agent's folder, for dictation: the first
    /// `.yetack/speech-hints.txt` from the folder up to the top folder of its git checkout.
    /// Answered by `SpeechHints`.
    AgentSpeechHints(SpeechHintsParams),
    /// A file's text in the last commit of its checkout. Answered by `GitFile`.
    AgentGitFile(GitFileParams),
    /// Who last changed each line of a file's last committed text. Answered by `GitBlame`.
    AgentGitBlame(GitFileParams),
    /// The last commits that changed a file, newest first. Answered by `GitLog`.
    AgentGitLog(GitFileParams),
    /// A file before and after one commit. Answered by `GitCommitFile`.
    AgentGitShow(GitShowParams),
    /// The branch and the changed files of the agent's checkout and of the checkouts it worked
    /// in. Answered by `GitStatus`.
    AgentGitStatus(AgentParams),
    /// Starts a shell on a PTY in the agent's folder. The client leads the terminal until the user
    /// types on another one: see `TerminalResize`. Answered by `TerminalOpened`.
    AgentTerminalOpen(TerminalOpenParams),
    /// The agent's terminals. Answered by `Terminals`.
    AgentTerminals(AgentParams),
    /// The output the daemon keeps of a terminal, to show it again. A client whose hello says
    /// `attached_output_only` also gets the terminal's output and sizes from then on. Answered by
    /// `TerminalScreen`.
    TerminalAttach(TerminalParams),
    /// Stops the output that `terminal.attach` started on this connection, however many times the
    /// client attached. A client that gets every terminal's output goes on getting it. Answered by
    /// `Done`, for a closed terminal too.
    TerminalDetach(TerminalParams),
    /// Writes to a terminal what the user typed, and has the client lead it. Answered by `Done`.
    TerminalInput(TerminalInputParams),
    /// Says the size of the client's screen. The terminal takes the size of the client that leads
    /// it, the one typed on last, and that of the one before once it detaches or leaves. Answered
    /// by `Done`, and a `TerminalChange::Resized` to the clients that get the terminal's output.
    TerminalResize(TerminalResizeParams),
    /// Ends a terminal's shell and forgets the terminal. Answered by `Done`.
    TerminalClose(TerminalParams),
    /// Lets the agent read a terminal, or stops it. Answered by `Done`, and a
    /// `TerminalChange::Shared` to every client.
    TerminalShare(TerminalShareParams),
    /// Names a terminal's tab, or gives it back the shell's title. Answered by `Done`, and a
    /// `TerminalChange::Renamed` to every client.
    TerminalRename(TerminalRenameParams),
    /// The agent's terminals that it may read. Answered by `SharedTerminals`.
    TerminalListShared(AgentParams),
    /// The last lines of a terminal the agent may read, from its scrollback and its screen, or the
    /// lines that changed after a cursor, at once or once the shell writes. Answered by
    /// `TerminalText`.
    TerminalReadText(TerminalReadParams),
    /// Runs `claude mcp remove <server> -s <scope>` in the agent's folder. Answered by `Done`.
    McpRemove(McpRemoveParams),
    /// Replaces the settings. Answered by `Done`, and a `SettingsChanged` event to every client.
    SettingsSet(Settings),
    /// Sets the Claude command the daemon runs `claude` with, or unsets it with `None` or blanks.
    /// Its next `claude` takes it, and running agents keep theirs. Answered by `Done`, and a
    /// `ClaudeCommandChanged` event to every client when it changed. A text that does not split
    /// into words is refused.
    DaemonSetClaudeCommand(ClaudeCommandParams),
    /// The newest past sessions the daemon reads itself, those of Claude Code, with the count of
    /// each of its profiles. A profile without a count keeps its own: `sessions.older` asks its
    /// program. Answered by `Sessions`.
    SessionsList,
    /// Starts an agent from a past session. Answered by `AgentStarted`.
    SessionsResume(SessionResumeParams),
    /// Searches the text of a profile's sessions, newest first, and sends its progress to this
    /// client alone. A new search, or the end of the connection, cancels the one that runs.
    /// Answered by `SessionSearchEnded` once it ends.
    SessionsSearch(SessionSearchParams),
    /// Cancels this client's running search, if any. Answered by `Done`.
    SessionsSearchCancel,
    /// The session with this id, in each profile that has one. Answered by `Sessions`, without
    /// counts.
    SessionsLookup(SessionLookupParams),
    /// The next sessions of a profile after the ones listed. The first page of a program that
    /// keeps its own sessions starts that program, which can take a minute. Answered by
    /// `Sessions`, with the profile's count.
    SessionsOlder(SessionsOlderParams),
    /// The folders inside a folder of the daemon's machine, for the new agent page. Answered by
    /// `Directory`, which holds folders alone. Any folder the daemon's user can read lists: an
    /// agent can start in any of them.
    FoldersList(FoldersListParams),
    /// The model and the effort Claude Code gives an agent started with these choices, for the
    /// new agent page. The daemon starts a `claude` that loads no MCP server and runs no hook,
    /// asks it `get_settings`, then ends it. Answered by `ClaudeDefaults`.
    ClaudeDefaults(ClaudeDefaultsParams),
    /// The machine's load now and over the last five minutes. Answered by `MachineLoad`, or by
    /// `Unsupported` on a machine without `/proc`. The daemon samples only while clients ask.
    MachineLoad,
    /// The harnesses on the machine, each with its version, which the daemon asks the program for,
    /// and its last update. Answered by `Harnesses`.
    MachineHarnesses,
    /// Has a harness update itself, as `claude update` does. Running agents keep the version they
    /// started with. Answered by `Done` as the update starts, or when one runs already. A
    /// `HarnessesChanged` message tells every client that it started, and how it ended.
    MachineUpdateHarness(HarnessParams),
    /// Starts a shell on a PTY in a folder of the machine, for an agent of another daemon.
    /// Answered by `TerminalOpened`.
    MachineTerminalOpen(MachineTerminalOpenParams),
    /// The machine's terminals, and the shells a terminal can run. Answered by
    /// `MachineTerminals`.
    MachineTerminals,
    /// Every profile, with whether it is signed in. Answered by `Profiles`.
    ProfilesList,
    /// Adds a profile, which the user then signs in to with its sign-in command. Answered by
    /// `Profile`, and a `ProfilesChanged` event to every client.
    ProfilesAdd(ProfileAddParams),
    /// Renames a profile, or changes whether it uses the daemon's API key. Its agents get a new
    /// key setting at their next start. Answered by `Profile`, and a `ProfilesChanged` event.
    ProfilesChange(ProfileChangeParams),
    /// Removes a profile that no agent uses, and leaves its folder as it is. Answered by
    /// `Done`, and a `ProfilesChanged` event, or by `ProfileInUse`.
    ProfilesRemove(ProfileParams),
    /// Reads the profile's plan usage from Claude Code now, as a `claude` started for that alone
    /// says it, without spending tokens. Answered by `Done` once read, and by the usage event
    /// of the profile, or by `Unsupported` when Claude Code reports no plan usage for its login,
    /// as for an API key's.
    ProfilesRefreshUsage(ProfileParams),
    /// Starts the profile's spend count again from zero, now. Answered by `Done`, and a
    /// `ProfileSpendChanged` event.
    ProfilesResetSpend(ProfileParams),
    /// The models of a profile whose harness offers `ModelList`. Answered by `Models`.
    ProfilesModels(ProfileParams),
    /// Starts a sign-in to a profile whose harness offers `CodeSignIn`, in place of the one that
    /// waits, if any. Answered by `CodeSignIn`. A `ProfileSignInEnded` event then tells how it
    /// went.
    ProfilesSignIn(ProfileParams),
    /// Gives up the sign-in of a profile, if one waits. Answered by `Done`.
    ProfilesSignInCancel(ProfileParams),
    /// Every model server, with what it does. Answered by `ModelServers`. A daemon that predates
    /// them answers `unknown method`.
    ModelServersList,
    /// Answered by `ModelServer`, and `ModelServersChanged` to every client. Refused for the
    /// address or the name of another server.
    ModelServersAdd(ModelServerSettings),
    /// Answered as `model_servers.add`. A server that the daemon runs changes its name and its time
    /// without use alone, and its stop command once a stop failed.
    ModelServersChange(ModelServerChangeParams),
    /// Answered by `Done`. Refused while a profile picks the server, or while it runs.
    ModelServersRemove(ModelServerParams),
    /// Starts the server now, for the messages that wait for it too. Answered by `Done` before it
    /// runs: `ModelServersChanged` tells the rest.
    ModelServersStart(ModelServerParams),
    /// Stops the server now, whoever uses it. Answered as `model_servers.start`.
    ModelServersStop(ModelServerParams),
    /// Every scheduled task. Answered by `Tasks`.
    TasksList,
    /// Adds a task, or replaces one, and computes its next run. Answered by `Task`, and a
    /// `TasksChanged` message to every client.
    TasksSave(TaskSaveParams),
    /// Removes a task. Its run agents stay. Answered by `Done`, and a `TasksChanged` message.
    TasksRemove(TaskParams),
    /// Runs a task now, paused or not, whatever its rules on a run that still works. Answered
    /// by `Done` once the run started, or by the run's error when it could not start. Its
    /// `last_run` says the same. Its next run stays.
    TasksRunNow(TaskParams),
    /// Pauses or resumes a task. A resumed task runs next at its first time from now. Answered
    /// by `Done`, and a `TasksChanged` message.
    TasksSetPaused(TaskPauseParams),
    /// The images of a task's prompt, for its dialog. Answered by `TaskImages`.
    TasksImages(TaskParams),
}

/// The method names on the wire.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, IntoStaticStr, VariantArray,
)]
pub enum Method {
    #[strum(serialize = "agent.start")]
    AgentStart,
    #[strum(serialize = "agent.prompt")]
    AgentPrompt,
    #[strum(serialize = "agent.cancel_queued")]
    AgentCancelQueued,
    #[strum(serialize = "agent.send_queued")]
    AgentSendQueued,
    #[strum(serialize = "agent.schedule_prompt")]
    AgentSchedulePrompt,
    #[strum(serialize = "agent.cancel_scheduled")]
    AgentCancelScheduled,
    #[strum(serialize = "agent.send_scheduled")]
    AgentSendScheduled,
    #[strum(serialize = "agent.answer")]
    AgentAnswer,
    #[strum(serialize = "agent.interrupt")]
    AgentInterrupt,
    #[strum(serialize = "agent.stop")]
    AgentStop,
    #[strum(serialize = "agent.resume")]
    AgentResume,
    #[strum(serialize = "agent.restart")]
    AgentRestart,
    #[strum(serialize = "agent.remove")]
    AgentRemove,
    #[strum(serialize = "agent.close")]
    AgentClose,
    #[strum(serialize = "agent.history")]
    AgentHistory,
    #[strum(serialize = "agent.details")]
    AgentDetails,
    #[strum(serialize = "agent.set_model")]
    AgentSetModel,
    #[strum(serialize = "agent.set_effort")]
    AgentSetEffort,
    #[strum(serialize = "agent.set_mode")]
    AgentSetMode,
    #[strum(serialize = "agent.set_option")]
    AgentSetOption,
    #[strum(serialize = "agent.rename")]
    AgentRename,
    #[strum(serialize = "agent.mark")]
    AgentMark,
    #[strum(serialize = "agent.fork")]
    AgentFork,
    #[strum(serialize = "agent.change_folder")]
    AgentChangeFolder,
    #[strum(serialize = "agent.conversation")]
    AgentConversation,
    #[strum(serialize = "agent.export_start")]
    AgentExportStart,
    #[strum(serialize = "sessions.export_read")]
    SessionsExportRead,
    #[strum(serialize = "sessions.export_end")]
    SessionsExportEnd,
    #[strum(serialize = "sessions.import_start")]
    SessionsImportStart,
    #[strum(serialize = "sessions.import_write")]
    SessionsImportWrite,
    #[strum(serialize = "sessions.import_finish")]
    SessionsImportFinish,
    #[strum(serialize = "sessions.import_cancel")]
    SessionsImportCancel,
    #[strum(serialize = "agent.move")]
    AgentMove,
    #[strum(serialize = "agent.context_usage")]
    AgentContextUsage,
    #[strum(serialize = "agent.stop_task")]
    AgentStopTask,
    #[strum(serialize = "agent.stop_process")]
    AgentStopProcess,
    #[strum(serialize = "agent.mcp_status")]
    AgentMcpStatus,
    #[strum(serialize = "agent.mcp_reconnect")]
    AgentMcpReconnect,
    #[strum(serialize = "agent.mcp_toggle")]
    AgentMcpToggle,
    #[strum(serialize = "agent.mcp_sign_in")]
    AgentMcpSignIn,
    #[strum(serialize = "agent.mcp_sign_in_callback")]
    AgentMcpSignInCallback,
    #[strum(serialize = "agent.commands")]
    AgentCommands,
    #[strum(serialize = "agent.reload_skills")]
    AgentReloadSkills,
    #[strum(serialize = "agent.reload_plugins")]
    AgentReloadPlugins,
    #[strum(serialize = "agent.read_file")]
    AgentReadFile,
    #[strum(serialize = "agent.list_dir")]
    AgentListDir,
    #[strum(serialize = "agent.find_files")]
    AgentFindFiles,
    #[strum(serialize = "agent.locate_files")]
    AgentLocateFiles,
    #[strum(serialize = "agent.speech_hints")]
    AgentSpeechHints,
    #[strum(serialize = "agent.git_file")]
    AgentGitFile,
    #[strum(serialize = "agent.git_blame")]
    AgentGitBlame,
    #[strum(serialize = "agent.git_log")]
    AgentGitLog,
    #[strum(serialize = "agent.git_show")]
    AgentGitShow,
    #[strum(serialize = "agent.git_status")]
    AgentGitStatus,
    #[strum(serialize = "agent.terminal_open")]
    AgentTerminalOpen,
    #[strum(serialize = "agent.terminals")]
    AgentTerminals,
    #[strum(serialize = "terminal.attach")]
    TerminalAttach,
    #[strum(serialize = "terminal.detach")]
    TerminalDetach,
    #[strum(serialize = "terminal.input")]
    TerminalInput,
    #[strum(serialize = "terminal.resize")]
    TerminalResize,
    #[strum(serialize = "terminal.close")]
    TerminalClose,
    #[strum(serialize = "terminal.share")]
    TerminalShare,
    #[strum(serialize = "terminal.rename")]
    TerminalRename,
    #[strum(serialize = "terminal.list_shared")]
    TerminalListShared,
    #[strum(serialize = "terminal.read_text")]
    TerminalReadText,
    #[strum(serialize = "mcp.remove")]
    McpRemove,
    #[strum(serialize = "settings.set")]
    SettingsSet,
    #[strum(serialize = "daemon.set_claude_command")]
    DaemonSetClaudeCommand,
    #[strum(serialize = "sessions.list")]
    SessionsList,
    #[strum(serialize = "sessions.resume")]
    SessionsResume,
    #[strum(serialize = "sessions.search")]
    SessionsSearch,
    #[strum(serialize = "sessions.search_cancel")]
    SessionsSearchCancel,
    #[strum(serialize = "sessions.lookup")]
    SessionsLookup,
    #[strum(serialize = "sessions.older")]
    SessionsOlder,
    #[strum(serialize = "folders.list")]
    FoldersList,
    #[strum(serialize = "claude.defaults")]
    ClaudeDefaults,
    #[strum(serialize = "machine.load")]
    MachineLoad,
    #[strum(serialize = "machine.harnesses")]
    MachineHarnesses,
    #[strum(serialize = "machine.update_harness")]
    MachineUpdateHarness,
    #[strum(serialize = "machine.terminal_open")]
    MachineTerminalOpen,
    #[strum(serialize = "machine.terminals")]
    MachineTerminals,
    #[strum(serialize = "profiles.list")]
    ProfilesList,
    #[strum(serialize = "profiles.add")]
    ProfilesAdd,
    #[strum(serialize = "profiles.change")]
    ProfilesChange,
    #[strum(serialize = "profiles.remove")]
    ProfilesRemove,
    #[strum(serialize = "profiles.refresh_usage")]
    ProfilesRefreshUsage,
    #[strum(serialize = "profiles.reset_spend")]
    ProfilesResetSpend,
    #[strum(serialize = "profiles.models")]
    ProfilesModels,
    #[strum(serialize = "profiles.sign_in")]
    ProfilesSignIn,
    #[strum(serialize = "profiles.sign_in_cancel")]
    ProfilesSignInCancel,
    #[strum(serialize = "model_servers.list")]
    ModelServersList,
    #[strum(serialize = "model_servers.add")]
    ModelServersAdd,
    #[strum(serialize = "model_servers.change")]
    ModelServersChange,
    #[strum(serialize = "model_servers.remove")]
    ModelServersRemove,
    #[strum(serialize = "model_servers.start")]
    ModelServersStart,
    #[strum(serialize = "model_servers.stop")]
    ModelServersStop,
    #[strum(serialize = "tasks.list")]
    TasksList,
    #[strum(serialize = "tasks.save")]
    TasksSave,
    #[strum(serialize = "tasks.remove")]
    TasksRemove,
    #[strum(serialize = "tasks.run_now")]
    TasksRunNow,
    #[strum(serialize = "tasks.set_paused")]
    TasksSetPaused,
    #[strum(serialize = "tasks.images")]
    TasksImages,
}

impl Method {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        self.into()
    }

    /// The start of the error a daemon sends for a method `name` it does not know. A client
    /// tells an older daemon by it, so the text never changes.
    #[must_use]
    pub fn unknown_message(name: &str) -> String {
        format!("unknown method `{name}`")
    }
}

impl Serialize for Method {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for Method {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error;

        let name = String::deserialize(deserializer)?;
        name.parse()
            .map_err(|_| D::Error::custom(Method::unknown_message(&name)))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartParams {
    pub folder: PathBuf,
    /// `None` lets the daemon name the agent. The daemon collapses a title's whitespace and trims
    /// it, and refuses it empty or over [`MAX_TITLE_CHARS`] characters.
    pub title: Option<String>,
    /// `None` keeps Claude Code's default, as do `effort` and `mode`.
    pub model: Option<String>,
    pub effort: Option<Effort>,
    pub mode: Option<PermissionMode>,
    pub prompt: Option<Prompt>,
    /// The default profile when missing.
    #[serde(default)]
    pub profile: ProfileId,
}

/// The first character of a slash command, such as `/effort high`. Such a prompt always waits
/// for the turn's end: Claude Code does not echo every one, so the daemon could not tell when it
/// was read.
pub const COMMAND_PREFIX: char = '/';

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Prompt {
    pub text: String,
    pub images: Vec<Image>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptParams {
    pub agent: AgentId,
    pub prompt: Prompt,
    /// How the prompt reaches a working agent. An idle agent gets it at once either way.
    #[serde(default)]
    pub delivery: PromptDelivery,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, VariantArray,
)]
#[serde(rename_all = "snake_case")]
pub enum PromptDelivery {
    /// Goes to Claude Code now: Claude reads it at its next step, in the current turn. A slash
    /// command is queued instead: Claude Code does not echo every one, so the daemon could not
    /// tell when it was read.
    #[default]
    Steer,
    /// Waits until the turn ends and every earlier prompt has been read.
    Queue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueuedPromptParams {
    pub agent: AgentId,
    pub prompt: PromptId,
}

/// The most prompts an agent may have scheduled at once.
pub const MAX_SCHEDULED_PROMPTS: usize = 20;
/// How far ahead a prompt may be scheduled.
pub const MAX_SCHEDULE_AHEAD: Duration = Duration::from_secs(30 * 24 * 60 * 60);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleParams {
    pub agent: AgentId,
    pub prompt: Prompt,
    /// On the daemon's clock.
    pub at: Timestamp,
    pub trigger: SendTrigger,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduledPromptParams {
    pub agent: AgentId,
    pub prompt: ScheduledPromptId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnswerParams {
    pub agent: AgentId,
    pub pending: PendingId,
    pub answer: Answer,
}

/// Its kind matches the item that waits: an `Approval`, a `Question` or a `Plan`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Answer {
    Approval(ApprovalAnswer),
    /// One answer per question, in the order of the questions.
    Question {
        answers: Vec<QuestionAnswer>,
    },
    /// Refuses a question that offers it.
    Decline,
    Plan(PlanAnswer),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentParams {
    pub agent: AgentId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryParams {
    pub agent: AgentId,
    /// Items older than this one; `None` for the latest page.
    pub before: Option<ItemId>,
    pub limit: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetModelParams {
    pub agent: AgentId,
    pub model: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetEffortParams {
    pub agent: AgentId,
    pub effort: Effort,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetModeParams {
    pub agent: AgentId,
    pub mode: PermissionMode,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetOptionParams {
    pub agent: AgentId,
    pub option: AgentOptionId,
    pub value: AgentOptionValue,
}

/// The longest title the daemon keeps, for an agent or a past session: every title goes into
/// every snapshot.
pub const MAX_TITLE_CHARS: usize = 200;

/// The longest title the daemon gives an agent started without one.
pub const DEFAULT_TITLE_MAX_CHARS: usize = 60;

/// The title of an agent started without one: the first line of its first message, cut to
/// [`DEFAULT_TITLE_MAX_CHARS`], else its folder's name. The app shows it in the new agent
/// dialog's name field before anything is typed there.
pub fn default_title(prompt: Option<&str>, folder: &Path) -> String {
    let first_line =
        prompt.and_then(|text| text.lines().map(str::trim).find(|line| !line.is_empty()));
    if let Some(line) = first_line {
        if line.chars().count() <= DEFAULT_TITLE_MAX_CHARS {
            return line.to_owned();
        }
        let mut title: String = line.chars().take(DEFAULT_TITLE_MAX_CHARS - 1).collect();
        title.push('…');
        return title;
    }
    folder.file_name().map_or_else(
        || folder.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// The daemon collapses the title's whitespace and trims it, and refuses it empty or over
/// [`MAX_TITLE_CHARS`] characters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenameParams {
    pub agent: AgentId,
    pub title: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkParams {
    pub agent: AgentId,
    pub mark: Mark,
}

/// An agent, and the working folder and profile its conversation goes to on the same machine.
/// `folder` is absolute: the daemon refuses a relative path, and one that starts with `~`, as
/// `agent.start` does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaceParams {
    pub agent: AgentId,
    pub folder: PathBuf,
    /// The agent's own profile when missing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<ProfileId>,
    #[serde(default)]
    pub memory: MemoryCopy,
}

/// Whether the notes of the project's memory go along with a conversation. A note the target
/// already has stays as it is.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, VariantArray,
)]
#[serde(rename_all = "snake_case")]
pub enum MemoryCopy {
    #[default]
    Leave,
    Copy,
}

/// The agent goes just above `before`, or to the bottom of the list when `before` is `None`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveParams {
    pub agent: AgentId,
    pub before: Option<AgentId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StopTaskParams {
    pub agent: AgentId,
    pub task: BackgroundTaskId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StopProcessParams {
    pub agent: AgentId,
    pub pid: ProcessId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerParams {
    pub agent: AgentId,
    pub server: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpToggleParams {
    pub agent: AgentId,
    pub server: String,
    pub action: McpToggleAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, VariantArray)]
#[serde(rename_all = "snake_case")]
pub enum McpToggleAction {
    Enable,
    Disable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpCallbackParams {
    pub agent: AgentId,
    pub server: String,
    /// The whole address, such as `http://localhost:50123/callback?code=…&state=…`.
    pub callback_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadFileParams {
    pub agent: AgentId,
    /// Absolute, or relative to the agent's folder. A relative path that names no file there is
    /// looked up in the files the agent read or changed, then searched for in the checkouts it
    /// worked in, then in the files they ignore as far as `ignored` says.
    pub path: PathBuf,
    /// How far the lookup goes in the files git ignores.
    #[serde(default)]
    pub ignored: IgnoredSearch,
    /// Where the path comes from, which decides where the lookup goes when no file is there.
    #[serde(default)]
    pub origin: PathOrigin,
}

/// Where the path of an `agent.read_file` comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, VariantArray)]
#[serde(rename_all = "snake_case")]
pub enum PathOrigin {
    /// A name or a path the agent wrote, looked up as `ReadFileParams::path` says.
    #[default]
    Text,
    /// The path of a file the agent changed. When it is gone, the agent may have moved it: the
    /// lookup goes only through the files of its name in the git checkout that held it, nearest
    /// first, and answers that the path does not exist when it finds none.
    Changed,
}

/// How far `agent.read_file` looks for a relative path in the files git ignores.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, VariantArray)]
#[serde(rename_all = "snake_case")]
pub enum IgnoredSearch {
    /// After the other steps find nothing: in each ignored folder, and in its folders one level
    /// down. As quick as the other steps.
    #[default]
    Quick,
    /// Searches all the ignored files and skips the other steps, for up to 15 seconds. The user
    /// asks for it.
    All,
    /// The same, for up to a minute, after a search that ran out of time.
    Longer,
}

impl IgnoredSearch {
    /// How long the search of all the ignored files may run. `None` for the quick look, which
    /// takes no more time than the other steps.
    pub fn full_search_time(self) -> Option<Duration> {
        match self {
            Self::Quick => None,
            Self::All => Some(Duration::from_secs(15)),
            Self::Longer => Some(Duration::from_secs(60)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListDirParams {
    pub agent: AgentId,
    /// Absolute, or relative to the agent's folder.
    pub path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FindFilesParams {
    pub agent: AgentId,
    /// Matched against file names, whatever their case.
    pub name: String,
}

/// The daemon looks each path up as `agent.read_file` does a path of [`PathOrigin::Changed`],
/// without reading the file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocateFilesParams {
    pub agent: AgentId,
    /// Absolute, or relative to the agent's folder. At most [`MAX_LOCATED_FILES`].
    pub paths: Vec<PathBuf>,
}

/// The most paths an `agent.locate_files` looks up. The daemon looks up only the first ones.
pub const MAX_LOCATED_FILES: usize = 200;

/// The agent gives the folder that `project` and `local` scopes depend on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpRemoveParams {
    pub agent: AgentId,
    pub server: String,
    pub scope: McpScope,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionResumeParams {
    pub session: SessionId,
    /// The profile whose folder holds the session, which the agent runs with. The default
    /// profile when missing.
    #[serde(default)]
    pub profile: ProfileId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoldersListParams {
    /// Absolute. The daemon refuses a relative path, and one that starts with `~`, as
    /// `agent.start` does.
    pub path: PathBuf,
}

/// What `claude.defaults` asks about: an agent of `profile` started in `folder` on `model`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ClaudeDefaultsParams {
    pub profile: ProfileId,
    /// The folder the agent would start in. A path that names no folder gives the defaults of
    /// the daemon's home folder.
    pub folder: PathBuf,
    /// `None` for Claude Code's default model.
    pub model: Option<String>,
}

/// The daemon trims the name, and refuses it empty, over [`crate::MAX_PROFILE_NAME_CHARS`]
/// characters, or another profile's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileAddParams {
    pub name: String,
    /// Absolute, on the daemon's machine, and no other profile's. `None` takes the one the daemon
    /// proposes: `.claude-<name>`, `.codex-<name>` or `.acp-<name>` in the home folder, with the
    /// name made safe for a folder name.
    pub folder: Option<PathBuf>,
    /// `SignIn` when missing.
    #[serde(default)]
    pub credentials: CredentialSource,
    /// The program its agents run in. Claude Code when missing.
    #[serde(default)]
    pub harness: HarnessKind,
    /// An ACP profile needs one, and no other takes one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program: Option<AcpProgram>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_server: Option<ModelServerId>,
    #[serde(default, skip_serializing_if = "ModelServerLogin::is_placeholder")]
    pub model_server_login: ModelServerLogin,
}

/// `None` leaves that setting as it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileChangeParams {
    pub profile: ProfileId,
    pub name: Option<String>,
    pub credentials: Option<CredentialSource>,
    /// For an ACP profile. Its running agents keep theirs until they start again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program: Option<AcpProgram>,
    /// Its agents' next turns wait for this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_server: Option<ModelServerChoice>,
    /// Its running agents start again with it once they rest. `None` with another server gives
    /// `Placeholder`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_server_login: Option<ModelServerLogin>,
}

/// Every setting of a model server, in place of those it has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelServerChangeParams {
    pub server: ModelServerId,
    pub settings: ModelServerSettings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelServerParams {
    pub server: ModelServerId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileParams {
    pub profile: ProfileId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaudeCommandParams {
    /// As the user wrote it. `None` or blanks unset it.
    pub command: Option<String>,
}

/// A request on the wire. `params` is absent for a method without parameters.
#[derive(Serialize, Deserialize)]
struct Tagged<P> {
    method: Method,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    params: Option<P>,
}

impl Request {
    #[must_use]
    pub fn method(&self) -> Method {
        match self {
            Self::AgentStart(_) => Method::AgentStart,
            Self::AgentPrompt(_) => Method::AgentPrompt,
            Self::AgentCancelQueued(_) => Method::AgentCancelQueued,
            Self::AgentSendQueued(_) => Method::AgentSendQueued,
            Self::AgentSchedulePrompt(_) => Method::AgentSchedulePrompt,
            Self::AgentCancelScheduled(_) => Method::AgentCancelScheduled,
            Self::AgentSendScheduled(_) => Method::AgentSendScheduled,
            Self::AgentAnswer(_) => Method::AgentAnswer,
            Self::AgentInterrupt(_) => Method::AgentInterrupt,
            Self::AgentStop(_) => Method::AgentStop,
            Self::AgentResume(_) => Method::AgentResume,
            Self::AgentRestart(_) => Method::AgentRestart,
            Self::AgentRemove(_) => Method::AgentRemove,
            Self::AgentClose(_) => Method::AgentClose,
            Self::AgentHistory(_) => Method::AgentHistory,
            Self::AgentDetails(_) => Method::AgentDetails,
            Self::AgentSetModel(_) => Method::AgentSetModel,
            Self::AgentSetEffort(_) => Method::AgentSetEffort,
            Self::AgentSetMode(_) => Method::AgentSetMode,
            Self::AgentSetOption(_) => Method::AgentSetOption,
            Self::AgentRename(_) => Method::AgentRename,
            Self::AgentMark(_) => Method::AgentMark,
            Self::AgentFork(_) => Method::AgentFork,
            Self::AgentChangeFolder(_) => Method::AgentChangeFolder,
            Self::AgentConversation(_) => Method::AgentConversation,
            Self::AgentExportStart(_) => Method::AgentExportStart,
            Self::SessionsExportRead(_) => Method::SessionsExportRead,
            Self::SessionsExportEnd(_) => Method::SessionsExportEnd,
            Self::SessionsImportStart(_) => Method::SessionsImportStart,
            Self::SessionsImportWrite(_) => Method::SessionsImportWrite,
            Self::SessionsImportFinish(_) => Method::SessionsImportFinish,
            Self::SessionsImportCancel(_) => Method::SessionsImportCancel,
            Self::AgentMove(_) => Method::AgentMove,
            Self::AgentContextUsage(_) => Method::AgentContextUsage,
            Self::AgentStopTask(_) => Method::AgentStopTask,
            Self::AgentStopProcess(_) => Method::AgentStopProcess,
            Self::AgentMcpStatus(_) => Method::AgentMcpStatus,
            Self::AgentMcpReconnect(_) => Method::AgentMcpReconnect,
            Self::AgentMcpToggle(_) => Method::AgentMcpToggle,
            Self::AgentMcpSignIn(_) => Method::AgentMcpSignIn,
            Self::AgentMcpSignInCallback(_) => Method::AgentMcpSignInCallback,
            Self::AgentCommands(_) => Method::AgentCommands,
            Self::AgentReloadSkills(_) => Method::AgentReloadSkills,
            Self::AgentReloadPlugins(_) => Method::AgentReloadPlugins,
            Self::AgentReadFile(_) => Method::AgentReadFile,
            Self::AgentListDir(_) => Method::AgentListDir,
            Self::AgentFindFiles(_) => Method::AgentFindFiles,
            Self::AgentLocateFiles(_) => Method::AgentLocateFiles,
            Self::AgentSpeechHints(_) => Method::AgentSpeechHints,
            Self::AgentGitFile(_) => Method::AgentGitFile,
            Self::AgentGitBlame(_) => Method::AgentGitBlame,
            Self::AgentGitLog(_) => Method::AgentGitLog,
            Self::AgentGitShow(_) => Method::AgentGitShow,
            Self::AgentGitStatus(_) => Method::AgentGitStatus,
            Self::AgentTerminalOpen(_) => Method::AgentTerminalOpen,
            Self::AgentTerminals(_) => Method::AgentTerminals,
            Self::TerminalAttach(_) => Method::TerminalAttach,
            Self::TerminalDetach(_) => Method::TerminalDetach,
            Self::TerminalInput(_) => Method::TerminalInput,
            Self::TerminalResize(_) => Method::TerminalResize,
            Self::TerminalClose(_) => Method::TerminalClose,
            Self::TerminalShare(_) => Method::TerminalShare,
            Self::TerminalRename(_) => Method::TerminalRename,
            Self::TerminalListShared(_) => Method::TerminalListShared,
            Self::TerminalReadText(_) => Method::TerminalReadText,
            Self::McpRemove(_) => Method::McpRemove,
            Self::SettingsSet(_) => Method::SettingsSet,
            Self::DaemonSetClaudeCommand(_) => Method::DaemonSetClaudeCommand,
            Self::SessionsList => Method::SessionsList,
            Self::SessionsResume(_) => Method::SessionsResume,
            Self::SessionsSearch(_) => Method::SessionsSearch,
            Self::SessionsSearchCancel => Method::SessionsSearchCancel,
            Self::SessionsLookup(_) => Method::SessionsLookup,
            Self::SessionsOlder(_) => Method::SessionsOlder,
            Self::FoldersList(_) => Method::FoldersList,
            Self::ClaudeDefaults(_) => Method::ClaudeDefaults,
            Self::MachineLoad => Method::MachineLoad,
            Self::MachineHarnesses => Method::MachineHarnesses,
            Self::MachineUpdateHarness(_) => Method::MachineUpdateHarness,
            Self::MachineTerminalOpen(_) => Method::MachineTerminalOpen,
            Self::MachineTerminals => Method::MachineTerminals,
            Self::ProfilesList => Method::ProfilesList,
            Self::ProfilesAdd(_) => Method::ProfilesAdd,
            Self::ProfilesChange(_) => Method::ProfilesChange,
            Self::ProfilesRemove(_) => Method::ProfilesRemove,
            Self::ProfilesRefreshUsage(_) => Method::ProfilesRefreshUsage,
            Self::ProfilesResetSpend(_) => Method::ProfilesResetSpend,
            Self::ProfilesModels(_) => Method::ProfilesModels,
            Self::ProfilesSignIn(_) => Method::ProfilesSignIn,
            Self::ProfilesSignInCancel(_) => Method::ProfilesSignInCancel,
            Self::ModelServersList => Method::ModelServersList,
            Self::ModelServersAdd(_) => Method::ModelServersAdd,
            Self::ModelServersChange(_) => Method::ModelServersChange,
            Self::ModelServersRemove(_) => Method::ModelServersRemove,
            Self::ModelServersStart(_) => Method::ModelServersStart,
            Self::ModelServersStop(_) => Method::ModelServersStop,
            Self::TasksList => Method::TasksList,
            Self::TasksSave(_) => Method::TasksSave,
            Self::TasksRemove(_) => Method::TasksRemove,
            Self::TasksRunNow(_) => Method::TasksRunNow,
            Self::TasksSetPaused(_) => Method::TasksSetPaused,
            Self::TasksImages(_) => Method::TasksImages,
        }
    }
}

impl Serialize for Request {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        fn tagged<P: Serialize, S: Serializer>(
            method: Method,
            params: &P,
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            Tagged {
                method,
                params: Some(params),
            }
            .serialize(serializer)
        }

        let method = self.method();
        match self {
            Self::AgentStart(params) => tagged(method, params, serializer),
            Self::AgentPrompt(params) => tagged(method, params, serializer),
            Self::AgentCancelQueued(params) => tagged(method, params, serializer),
            Self::AgentSendQueued(params) => tagged(method, params, serializer),
            Self::AgentSchedulePrompt(params) => tagged(method, params, serializer),
            Self::AgentCancelScheduled(params) | Self::AgentSendScheduled(params) => {
                tagged(method, params, serializer)
            }
            Self::AgentAnswer(params) => tagged(method, params, serializer),
            Self::AgentInterrupt(params) => tagged(method, params, serializer),
            Self::AgentStop(params) => tagged(method, params, serializer),
            Self::AgentResume(params) => tagged(method, params, serializer),
            Self::AgentRestart(params) => tagged(method, params, serializer),
            Self::AgentRemove(params) => tagged(method, params, serializer),
            Self::AgentClose(params) => tagged(method, params, serializer),
            Self::AgentHistory(params) => tagged(method, params, serializer),
            Self::AgentDetails(params) => tagged(method, params, serializer),
            Self::AgentSetModel(params) => tagged(method, params, serializer),
            Self::AgentSetEffort(params) => tagged(method, params, serializer),
            Self::AgentSetMode(params) => tagged(method, params, serializer),
            Self::AgentSetOption(params) => tagged(method, params, serializer),
            Self::AgentRename(params) => tagged(method, params, serializer),
            Self::AgentMark(params) => tagged(method, params, serializer),
            Self::AgentFork(params) | Self::AgentChangeFolder(params) => {
                tagged(method, params, serializer)
            }
            Self::AgentConversation(params) => tagged(method, params, serializer),
            Self::AgentExportStart(params) => tagged(method, params, serializer),
            Self::SessionsExportRead(params) => tagged(method, params, serializer),
            Self::SessionsExportEnd(params) => tagged(method, params, serializer),
            Self::SessionsImportStart(params) => tagged(method, params, serializer),
            Self::SessionsImportWrite(params) => tagged(method, params, serializer),
            Self::SessionsImportFinish(params) | Self::SessionsImportCancel(params) => {
                tagged(method, params, serializer)
            }
            Self::AgentMove(params) => tagged(method, params, serializer),
            Self::AgentContextUsage(params) => tagged(method, params, serializer),
            Self::AgentStopTask(params) => tagged(method, params, serializer),
            Self::AgentStopProcess(params) => tagged(method, params, serializer),
            Self::AgentMcpStatus(params) => tagged(method, params, serializer),
            Self::AgentMcpReconnect(params) => tagged(method, params, serializer),
            Self::AgentMcpToggle(params) => tagged(method, params, serializer),
            Self::AgentMcpSignIn(params) => tagged(method, params, serializer),
            Self::AgentMcpSignInCallback(params) => tagged(method, params, serializer),
            Self::AgentCommands(params)
            | Self::AgentReloadSkills(params)
            | Self::AgentReloadPlugins(params) => tagged(method, params, serializer),
            Self::AgentReadFile(params) => tagged(method, params, serializer),
            Self::AgentListDir(params) => tagged(method, params, serializer),
            Self::AgentFindFiles(params) => tagged(method, params, serializer),
            Self::AgentLocateFiles(params) => tagged(method, params, serializer),
            Self::AgentSpeechHints(params) => tagged(method, params, serializer),
            Self::AgentGitFile(params)
            | Self::AgentGitBlame(params)
            | Self::AgentGitLog(params) => tagged(method, params, serializer),
            Self::AgentGitShow(params) => tagged(method, params, serializer),
            Self::AgentGitStatus(params) => tagged(method, params, serializer),
            Self::AgentTerminalOpen(params) => tagged(method, params, serializer),
            Self::AgentTerminals(params) => tagged(method, params, serializer),
            Self::TerminalAttach(params) | Self::TerminalDetach(params) => {
                tagged(method, params, serializer)
            }
            Self::TerminalInput(params) => tagged(method, params, serializer),
            Self::TerminalResize(params) => tagged(method, params, serializer),
            Self::TerminalClose(params) => tagged(method, params, serializer),
            Self::TerminalShare(params) => tagged(method, params, serializer),
            Self::TerminalRename(params) => tagged(method, params, serializer),
            Self::TerminalListShared(params) => tagged(method, params, serializer),
            Self::TerminalReadText(params) => tagged(method, params, serializer),
            Self::McpRemove(params) => tagged(method, params, serializer),
            Self::SettingsSet(params) => tagged(method, params, serializer),
            Self::DaemonSetClaudeCommand(params) => tagged(method, params, serializer),
            Self::MachineUpdateHarness(params) => tagged(method, params, serializer),
            Self::SessionsList
            | Self::SessionsSearchCancel
            | Self::MachineLoad
            | Self::MachineHarnesses
            | Self::MachineTerminals
            | Self::ProfilesList
            | Self::ModelServersList
            | Self::TasksList => Tagged::<()> {
                method,
                params: None,
            }
            .serialize(serializer),
            Self::SessionsResume(params) => tagged(method, params, serializer),
            Self::SessionsSearch(params) => tagged(method, params, serializer),
            Self::SessionsLookup(params) => tagged(method, params, serializer),
            Self::SessionsOlder(params) => tagged(method, params, serializer),
            Self::FoldersList(params) => tagged(method, params, serializer),
            Self::ClaudeDefaults(params) => tagged(method, params, serializer),
            Self::MachineTerminalOpen(params) => tagged(method, params, serializer),
            Self::ProfilesAdd(params) => tagged(method, params, serializer),
            Self::ProfilesChange(params) => tagged(method, params, serializer),
            Self::ProfilesRemove(params) => tagged(method, params, serializer),
            Self::ProfilesRefreshUsage(params)
            | Self::ProfilesResetSpend(params)
            | Self::ProfilesModels(params)
            | Self::ProfilesSignIn(params)
            | Self::ProfilesSignInCancel(params) => tagged(method, params, serializer),
            Self::ModelServersAdd(params) => tagged(method, params, serializer),
            Self::ModelServersChange(params) => tagged(method, params, serializer),
            Self::ModelServersRemove(params)
            | Self::ModelServersStart(params)
            | Self::ModelServersStop(params) => tagged(method, params, serializer),
            Self::TasksSave(params) => tagged(method, params, serializer),
            Self::TasksRemove(params) | Self::TasksRunNow(params) | Self::TasksImages(params) => {
                tagged(method, params, serializer)
            }
            Self::TasksSetPaused(params) => tagged(method, params, serializer),
        }
    }
}

impl<'de> Deserialize<'de> for Request {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::{DeserializeOwned, Error};

        fn params<P: DeserializeOwned, E: Error>(params: Option<Value>) -> Result<P, E> {
            serde_json::from_value(params.unwrap_or(Value::Null)).map_err(E::custom)
        }

        let Tagged {
            method,
            params: raw,
        } = Tagged::<Value>::deserialize(deserializer)?;
        let request = match method {
            Method::AgentStart => Self::AgentStart(params(raw)?),
            Method::AgentPrompt => Self::AgentPrompt(params(raw)?),
            Method::AgentCancelQueued => Self::AgentCancelQueued(params(raw)?),
            Method::AgentSendQueued => Self::AgentSendQueued(params(raw)?),
            Method::AgentSchedulePrompt => Self::AgentSchedulePrompt(params(raw)?),
            Method::AgentCancelScheduled => Self::AgentCancelScheduled(params(raw)?),
            Method::AgentSendScheduled => Self::AgentSendScheduled(params(raw)?),
            Method::AgentAnswer => Self::AgentAnswer(params(raw)?),
            Method::AgentInterrupt => Self::AgentInterrupt(params(raw)?),
            Method::AgentStop => Self::AgentStop(params(raw)?),
            Method::AgentResume => Self::AgentResume(params(raw)?),
            Method::AgentRestart => Self::AgentRestart(params(raw)?),
            Method::AgentRemove => Self::AgentRemove(params(raw)?),
            Method::AgentClose => Self::AgentClose(params(raw)?),
            Method::AgentHistory => Self::AgentHistory(params(raw)?),
            Method::AgentDetails => Self::AgentDetails(params(raw)?),
            Method::AgentSetModel => Self::AgentSetModel(params(raw)?),
            Method::AgentSetEffort => Self::AgentSetEffort(params(raw)?),
            Method::AgentSetMode => Self::AgentSetMode(params(raw)?),
            Method::AgentSetOption => Self::AgentSetOption(params(raw)?),
            Method::AgentRename => Self::AgentRename(params(raw)?),
            Method::AgentMark => Self::AgentMark(params(raw)?),
            Method::AgentFork => Self::AgentFork(params(raw)?),
            Method::AgentChangeFolder => Self::AgentChangeFolder(params(raw)?),
            Method::AgentConversation => Self::AgentConversation(params(raw)?),
            Method::AgentExportStart => Self::AgentExportStart(params(raw)?),
            Method::SessionsExportRead => Self::SessionsExportRead(params(raw)?),
            Method::SessionsExportEnd => Self::SessionsExportEnd(params(raw)?),
            Method::SessionsImportStart => Self::SessionsImportStart(params(raw)?),
            Method::SessionsImportWrite => Self::SessionsImportWrite(params(raw)?),
            Method::SessionsImportFinish => Self::SessionsImportFinish(params(raw)?),
            Method::SessionsImportCancel => Self::SessionsImportCancel(params(raw)?),
            Method::AgentMove => Self::AgentMove(params(raw)?),
            Method::AgentContextUsage => Self::AgentContextUsage(params(raw)?),
            Method::AgentStopTask => Self::AgentStopTask(params(raw)?),
            Method::AgentStopProcess => Self::AgentStopProcess(params(raw)?),
            Method::AgentMcpStatus => Self::AgentMcpStatus(params(raw)?),
            Method::AgentMcpReconnect => Self::AgentMcpReconnect(params(raw)?),
            Method::AgentMcpToggle => Self::AgentMcpToggle(params(raw)?),
            Method::AgentMcpSignIn => Self::AgentMcpSignIn(params(raw)?),
            Method::AgentMcpSignInCallback => Self::AgentMcpSignInCallback(params(raw)?),
            Method::AgentCommands => Self::AgentCommands(params(raw)?),
            Method::AgentReloadSkills => Self::AgentReloadSkills(params(raw)?),
            Method::AgentReloadPlugins => Self::AgentReloadPlugins(params(raw)?),
            Method::AgentReadFile => Self::AgentReadFile(params(raw)?),
            Method::AgentListDir => Self::AgentListDir(params(raw)?),
            Method::AgentFindFiles => Self::AgentFindFiles(params(raw)?),
            Method::AgentLocateFiles => Self::AgentLocateFiles(params(raw)?),
            Method::AgentSpeechHints => Self::AgentSpeechHints(params(raw)?),
            Method::AgentGitFile => Self::AgentGitFile(params(raw)?),
            Method::AgentGitBlame => Self::AgentGitBlame(params(raw)?),
            Method::AgentGitLog => Self::AgentGitLog(params(raw)?),
            Method::AgentGitShow => Self::AgentGitShow(params(raw)?),
            Method::AgentGitStatus => Self::AgentGitStatus(params(raw)?),
            Method::AgentTerminalOpen => Self::AgentTerminalOpen(params(raw)?),
            Method::AgentTerminals => Self::AgentTerminals(params(raw)?),
            Method::TerminalAttach => Self::TerminalAttach(params(raw)?),
            Method::TerminalDetach => Self::TerminalDetach(params(raw)?),
            Method::TerminalInput => Self::TerminalInput(params(raw)?),
            Method::TerminalResize => Self::TerminalResize(params(raw)?),
            Method::TerminalClose => Self::TerminalClose(params(raw)?),
            Method::TerminalShare => Self::TerminalShare(params(raw)?),
            Method::TerminalRename => Self::TerminalRename(params(raw)?),
            Method::TerminalListShared => Self::TerminalListShared(params(raw)?),
            Method::TerminalReadText => Self::TerminalReadText(params(raw)?),
            Method::McpRemove => Self::McpRemove(params(raw)?),
            Method::SettingsSet => Self::SettingsSet(params(raw)?),
            Method::DaemonSetClaudeCommand => Self::DaemonSetClaudeCommand(params(raw)?),
            Method::SessionsList => Self::SessionsList,
            Method::SessionsResume => Self::SessionsResume(params(raw)?),
            Method::SessionsSearch => Self::SessionsSearch(params(raw)?),
            Method::SessionsSearchCancel => Self::SessionsSearchCancel,
            Method::SessionsLookup => Self::SessionsLookup(params(raw)?),
            Method::SessionsOlder => Self::SessionsOlder(params(raw)?),
            Method::FoldersList => Self::FoldersList(params(raw)?),
            Method::ClaudeDefaults => Self::ClaudeDefaults(params(raw)?),
            Method::MachineLoad => Self::MachineLoad,
            Method::MachineHarnesses => Self::MachineHarnesses,
            Method::MachineUpdateHarness => Self::MachineUpdateHarness(params(raw)?),
            Method::MachineTerminalOpen => Self::MachineTerminalOpen(params(raw)?),
            Method::MachineTerminals => Self::MachineTerminals,
            Method::ProfilesList => Self::ProfilesList,
            Method::ProfilesAdd => Self::ProfilesAdd(params(raw)?),
            Method::ProfilesChange => Self::ProfilesChange(params(raw)?),
            Method::ProfilesRemove => Self::ProfilesRemove(params(raw)?),
            Method::ProfilesRefreshUsage => Self::ProfilesRefreshUsage(params(raw)?),
            Method::ProfilesResetSpend => Self::ProfilesResetSpend(params(raw)?),
            Method::ProfilesModels => Self::ProfilesModels(params(raw)?),
            Method::ProfilesSignIn => Self::ProfilesSignIn(params(raw)?),
            Method::ProfilesSignInCancel => Self::ProfilesSignInCancel(params(raw)?),
            Method::ModelServersList => Self::ModelServersList,
            Method::ModelServersAdd => Self::ModelServersAdd(params(raw)?),
            Method::ModelServersChange => Self::ModelServersChange(params(raw)?),
            Method::ModelServersRemove => Self::ModelServersRemove(params(raw)?),
            Method::ModelServersStart => Self::ModelServersStart(params(raw)?),
            Method::ModelServersStop => Self::ModelServersStop(params(raw)?),
            Method::TasksList => Self::TasksList,
            Method::TasksSave => Self::TasksSave(params(raw)?),
            Method::TasksRemove => Self::TasksRemove(params(raw)?),
            Method::TasksRunNow => Self::TasksRunNow(params(raw)?),
            Method::TasksSetPaused => Self::TasksSetPaused(params(raw)?),
            Method::TasksImages => Self::TasksImages(params(raw)?),
        };
        Ok(request)
    }
}
