//! The daemon's answers to requests.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use strum::VariantArray;

use crate::agent::Effort;
use crate::base64_bytes::Base64;
use crate::details::{AgentDetails, ContextUsage, McpServer, SlashCommand};
use crate::git::{GitBlame, GitCommitFile, GitFile, GitStatus, LogEntry};
use crate::harness::{HarnessModels, MachineHarness};
use crate::ids::{AgentId, ProfileId, Seq, SessionId};
use crate::machine_load::MachineLoad;
use crate::model_server::ModelServerStatus;
use crate::profile::{EnvironmentCredentials, ProfileState};
use crate::request::Prompt;
use crate::session_search::{SessionCount, SessionSearchEnd};
use crate::speech_hints::SpeechHintsFile;
use crate::task::Task;
use crate::terminal::{
    MachineTerminalInfo, ShellChoice, TerminalCursor, TerminalExit, TerminalId, TerminalInfo,
    TerminalSizeAt, TextRead,
};
use crate::time::Timestamp;
use crate::transcript::{FileEdit, Image, TranscriptItem};
use crate::transfer::{Conversation, ConversationSize, TransferId};

/// The result of one request: a body, or an error. The connection stays open either way.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResponseResult {
    Ok(ResponseBody),
    Error(ErrorBody),
}

impl ResponseResult {
    pub fn into_result(self) -> Result<ResponseBody, ErrorBody> {
        match self {
            Self::Ok(body) => Ok(body),
            Self::Error(error) => Err(error),
        }
    }
}

impl From<Result<ResponseBody, ErrorBody>> for ResponseResult {
    fn from(result: Result<ResponseBody, ErrorBody>) -> Self {
        match result {
            Ok(body) => Self::Ok(body),
            Err(error) => Self::Error(error),
        }
    }
}

/// `Request` says which body answers each method.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ResponseBody {
    /// The request was carried out and returns nothing.
    Done,
    /// For `agent.cancel_scheduled`: the prompt it removed, whole, so that the app can put it back
    /// in the composer.
    CancelledPrompt {
        prompt: Prompt,
    },
    AgentStarted {
        agent: AgentId,
    },
    Conversation(ConversationSize),
    ExportStarted {
        transfer: TransferId,
        conversation: Conversation,
    },
    TransferChunk {
        data: Base64,
    },
    ImportStarted {
        transfer: TransferId,
    },
    History(HistoryPage),
    /// The details as the agent's last details event left them.
    Details {
        details: Box<AgentDetails>,
        /// The daemon's last event when it answered: a details event after it changes these
        /// details, and one up to it is in them. `None` before the daemon's first event.
        last_seq: Option<Seq>,
    },
    ContextUsage(ContextUsage),
    McpServers {
        servers: Vec<McpServer>,
    },
    McpSignIn(McpSignIn),
    /// Open `url` in a browser on any device, and type `code` there.
    CodeSignIn {
        url: String,
        code: String,
    },
    /// For `profiles.models`.
    Models(HarnessModels),
    Commands {
        commands: Vec<SlashCommand>,
    },
    /// For `agent.reload_skills`.
    SkillsReloaded {
        /// How many skills the agent has now.
        skills: u32,
        changes: CommandChanges,
    },
    /// For `agent.reload_plugins`.
    PluginsReloaded {
        /// How many plugins Claude Code loaded.
        plugins: u32,
        /// How many errors loading the plugins gave.
        errors: u32,
        changes: CommandChanges,
    },
    TerminalOpened {
        terminal: TerminalId,
    },
    Terminals {
        terminals: Vec<TerminalInfo>,
        /// The shells a terminal can run, the default one among them. Empty from a daemon that
        /// predates the field.
        #[serde(default)]
        shells: Vec<ShellChoice>,
    },
    /// The output the daemon keeps of a terminal, base64: the bytes from `offset` to the end of
    /// what the shell wrote so far.
    TerminalScreen {
        offset: u64,
        data: String,
        /// The sizes the terminal took over that output, oldest first. The first is the size at
        /// `offset`, unless the daemon dropped it among too many. Empty from a daemon that
        /// predates the field.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        sizes: Vec<TerminalSizeAt>,
        /// Whether the daemon sends a `TerminalChange::Resized` when the size changes later. An
        /// older daemon leaves it out, which reads as no.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        tells_sizes: bool,
    },
    /// For `machine.terminals`: the machine's terminals, oldest first, and the shells a terminal
    /// can run, the default one among them.
    MachineTerminals {
        terminals: Vec<MachineTerminalInfo>,
        shells: Vec<ShellChoice>,
        /// The folder a terminal opened without one starts in. `None` when the daemon's user has
        /// none.
        home: Option<PathBuf>,
    },
    /// For `terminal.list_shared`, oldest first.
    SharedTerminals {
        terminals: Vec<TerminalInfo>,
    },
    /// For `terminal.read_text`: the last of the lines `read` names, from the terminal's
    /// scrollback and screen, oldest first, as plain text without trailing blanks. A line the
    /// terminal wrapped comes whole.
    TerminalText {
        lines: Vec<String>,
        /// How many lines `read` names, the answered ones included. The text has the screen and at
        /// most [`MAX_TEXT_LINES`](crate::MAX_TEXT_LINES) rows above it.
        total_lines: u32,
        read: TextRead,
        /// Where the text ends, for the next request's `since`.
        cursor: TerminalCursor,
        /// `Some` once the shell ended.
        exited: Option<TerminalExit>,
    },
    /// `path` is where the file was read, absolute: the path asked for, or the file the daemon
    /// found for it. `None` from a daemon that predates it, which reads only the path asked for.
    ///
    /// `edits` are the agent's finished edits of the file, its subagents' included, oldest first,
    /// over the whole session. When they would not fit in the answer, the oldest are left out.
    /// `None` from a daemon that predates them.
    ///
    /// `ignored`: the lookup found the file among the files git ignores.
    File {
        #[serde(default)]
        path: Option<PathBuf>,
        text: String,
        #[serde(default)]
        edits: Option<Vec<FileEdit>>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        ignored: bool,
    },
    /// For `agent.read_file`, an image file, which the daemon reads by its extension. `path` and
    /// `ignored` are as for `File`.
    Image {
        path: PathBuf,
        image: Image,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        ignored: bool,
    },
    /// For `agent.read_file`, a PDF file, which the daemon reads by its extension
    /// ([`is_pdf_name`]). `path` and `ignored` are as for `File`. The app opens it outside its
    /// window.
    Pdf {
        path: PathBuf,
        /// The file's bytes.
        data: Base64,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        ignored: bool,
    },
    /// For `agent.read_file`, several files match the relative path asked for, and none was
    /// read. For `agent.find_files`, the files found. Absolute paths.
    FileMatches {
        matches: Vec<PathBuf>,
    },
    /// For `agent.read_file`, files git ignores match the relative path asked for, and none was
    /// read: several, or one that a search cut short found.
    IgnoredFileMatches {
        matches: Vec<FoundFile>,
        /// The search stopped before its end, at its time limit or at its most matches: other
        /// files may have the name too.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        cut_short: bool,
    },
    /// For `agent.locate_files`, where each file asked for is now, in the order asked.
    FileLocations {
        locations: Vec<FileLocation>,
    },
    /// For `agent.read_file`, no file matches the relative path asked for, after a search that
    /// went as far as `ignored` says.
    FileNotFound {
        ignored: IgnoredSearched,
    },
    /// For `agent.speech_hints`.
    SpeechHints {
        /// The nearest hints file, `None` when there is none.
        file: Option<SpeechHintsFile>,
        /// Where the search stops, absolute: the top folder of the agent's git checkout, or the
        /// agent's folder without one. A new hints file goes in its `.yetack` folder.
        folder: PathBuf,
    },
    Directory(DirListing),
    GitFile(GitFile),
    GitBlame(GitBlame),
    GitLog {
        entries: Vec<LogEntry>,
    },
    GitCommitFile(GitCommitFile),
    GitStatus(GitStatus),
    /// For `sessions.list`, `sessions.lookup` and `sessions.older`.
    Sessions {
        sessions: Vec<PastSession>,
        /// For `sessions.list`, each profile's count; for `sessions.older`, the profile's. A
        /// daemon that sends the counts to `sessions.list` also answers `sessions.search`,
        /// `sessions.search_cancel`, `sessions.lookup` and `sessions.older`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        totals: Option<Vec<SessionCount>>,
    },
    SessionSearchEnded(SessionSearchEnd),
    MachineLoad(MachineLoad),
    /// For `machine.harnesses`.
    Harnesses {
        harnesses: Vec<MachineHarness>,
    },
    ClaudeDefaults(ClaudeDefaults),
    /// Every profile, the default one first.
    Profiles {
        profiles: Vec<ProfileState>,
        /// Whether the daemon's environment has `ANTHROPIC_API_KEY` or `ANTHROPIC_AUTH_TOKEN`,
        /// which a profile that takes its credentials from it passes to its agents. Older
        /// daemons write `environment_api_key`, about the key alone.
        #[serde(alias = "environment_api_key")]
        environment_credentials: EnvironmentCredentials,
    },
    /// The profile added or changed.
    Profile(ProfileState),
    /// For `model_servers.list`, oldest first.
    ModelServers {
        servers: Vec<ModelServerStatus>,
    },
    /// The model server added or changed.
    ModelServer(Box<ModelServerStatus>),
    /// For `tasks.list`: every task, oldest first.
    Tasks {
        tasks: Vec<Task>,
    },
    /// For `tasks.save`: the task as the daemon keeps it, with its id and its next run.
    Task(Box<Task>),
    /// For `tasks.images`: the images of the task's prompt, in their order.
    TaskImages {
        images: Vec<Image>,
    },
}

/// What Claude Code applies to an agent started without an effort, and without a model when none
/// was asked for, once it has read its settings files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaudeDefaults {
    /// The full id, such as `claude-opus-5-5`. `None` when Claude Code did not say.
    pub model: Option<String>,
    /// `None` for a model without effort levels, and for a level this protocol does not know.
    pub effort: Option<Effort>,
}

/// How an MCP server's OAuth sign-in goes on, once Claude Code started it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "step", rename_all = "snake_case")]
pub enum McpSignIn {
    /// Claude Code needs no sign-in from the user, as it already holds a token.
    NotNeeded,
    /// Open `url` in a browser. The sign-in ends there, as for a claude.ai connector: no address
    /// comes back.
    InBrowser { url: String },
    /// Open `url` in a browser. Once the user approves, the browser goes to
    /// `http://localhost:<port>/callback?code=…`, where Claude Code listens on the agent's machine.
    /// On another machine, pass that address with `agent.mcp_sign_in_callback`. `port` is `None`
    /// when Claude Code did not say it.
    Callback { url: String, port: Option<u16> },
}

const PDF_EXTENSION: &str = "pdf";

/// Whether `name`, a file's name or path, names a PDF file: its extension is `.pdf`, whatever its
/// case.
#[must_use]
pub fn is_pdf_name(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case(PDF_EXTENSION))
}

/// The slash commands and skills a reload added or removed, by name, without the `/`, each list
/// sorted.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CommandChanges {
    pub added: Vec<String>,
    pub removed: Vec<String>,
}

/// Where a file the agent changed is now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileLocation {
    /// As asked for.
    pub path: PathBuf,
    pub now: FileNow,
}

/// What `agent.locate_files` found at a path the agent changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum FileNow {
    /// The file is still there, or the daemon could not tell: it was refused, or the lookup of
    /// the files of its name stopped before the end of the checkout.
    Here,
    /// Gone, and `to`, absolute, is the only file of its name in the git checkout that held it:
    /// the agent may have moved it there.
    Moved { to: PathBuf },
    /// Gone, and several files of its name are in that checkout.
    Several,
    /// Gone, and no file of its name is in that checkout, or no checkout held it.
    Gone,
}

/// A file a search found, absolute, with what tells it apart from another of the same name.
/// `modified` and `bytes` are `None` when the daemon cannot read the file's metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundFile {
    pub path: PathBuf,
    pub modified: Option<Timestamp>,
    pub bytes: Option<u64>,
}

/// How far `agent.read_file` searched the files git ignores, for a path it did not find.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "searched")]
pub enum IgnoredSearched {
    /// In each ignored folder and its folders one level down.
    Quick,
    /// All the ignored files: `files` of them.
    All { files: u32 },
    /// The search ran out of `seconds` after `files` ignored files.
    CutShort { files: u32, seconds: u32 },
}

/// A folder's entries: its folders first, then its other entries, each group by name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirListing {
    /// The folder listed, absolute: the path asked for, joined to the agent's folder when relative
    /// for `agent.list_dir`.
    pub path: PathBuf,
    pub entries: Vec<DirEntry>,
    pub completeness: Completeness,
}

/// Whether an answer holds every item, or stops at its cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, VariantArray)]
#[serde(rename_all = "snake_case")]
pub enum Completeness {
    Complete,
    /// More items exist than the answer's cap: some are left out.
    Truncated,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirEntry {
    pub name: String,
    /// What the entry is, or for a symbolic link, what it points to.
    pub kind: EntryKind,
    /// In bytes, for a file.
    pub size: Option<u64>,
    pub link: EntryLink,
    pub ignore: GitIgnore,
}

/// Whether the git checkout that holds a folder entry ignores it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, VariantArray)]
#[serde(rename_all = "snake_case")]
pub enum GitIgnore {
    /// Not ignored, or in no checkout.
    Kept,
    /// Left out by the checkout's ignore rules, as `target/` often is, or the `.git` folder itself.
    Ignored,
}

/// Whether a folder entry is a symbolic link.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, VariantArray)]
#[serde(rename_all = "snake_case")]
pub enum EntryLink {
    /// The entry is the folder, file or other thing its kind names.
    Direct,
    /// The entry is a symbolic link to what its kind names.
    SymbolicLink,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, VariantArray)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    Folder,
    File,
    /// A socket, a device, a FIFO, or a symbolic link that leads nowhere.
    Other,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryPage {
    /// Oldest first.
    pub items: Vec<TranscriptItem>,
    pub older_items: OlderItems,
    /// The subagent calls the items run under that are older than the page, oldest first, so a
    /// subagent's work shows under its call. Older items between them and the page stay out, and
    /// so does a call past the page's byte budget.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ancestors: Vec<TranscriptItem>,
}

/// Whether a transcript holds items older than a history page's first one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, VariantArray)]
#[serde(rename_all = "snake_case")]
pub enum OlderItems {
    Exist,
    None,
}

/// The longest first prompt a [`PastSession`] carries, in characters: the list shows one line of
/// it, and its tooltip the rest.
pub const MAX_FIRST_PROMPT_CHARS: usize = 500;

/// A session of an agent's program on the daemon's machine, which `sessions.resume` can bring back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PastSession {
    pub id: SessionId,
    pub title: String,
    pub folder: PathBuf,
    /// The Unix epoch when the program does not say.
    pub last_activity: Timestamp,
    /// Zero when nothing counts them, as for a program that keeps its own sessions.
    pub turns: u32,
    /// The text of the session's first prompt that is no slash command, on one line, cut at
    /// [`MAX_FIRST_PROMPT_CHARS`]. `None` without one, and from an older daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_prompt: Option<String>,
    /// The profile whose folder holds the session. The default profile when missing, as from a
    /// daemon that predates profiles.
    #[serde(default)]
    pub profile: ProfileId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: ErrorCode,
    /// For a person to read.
    pub message: String,
}

impl ErrorBody {
    #[must_use]
    pub fn new(code: ErrorCode, message: String) -> Self {
        Self { code, message }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, VariantArray)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// The request does not parse, or its parameters do not fit, such as a question answer to a
    /// pending approval.
    InvalidRequest,
    /// The agent, pending answer, queued message, task, MCP server, session or file it names
    /// does not exist, or the process it names is not one of the agent's. For `agent.resume`, the
    /// agent's folder is gone.
    NotFound,
    /// The request needs a running `claude` process: `agent.resume` first.
    AgentExited,
    /// The request needs an exited agent, such as `agent.resume` or `agent.remove`.
    AgentRunning,
    /// The file is too large to send, or is not text.
    FileUnreadable,
    /// The harness answered with an error, or could not start.
    HarnessFailed,
    /// Claude Code, git or the file system did not answer in time.
    Timeout,
    /// The daemon's machine cannot do it, such as measuring its load without `/proc`.
    Unsupported,
    /// The profile cannot go: an agent uses it.
    ProfileInUse,
    /// A fault in the daemon.
    Internal,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pdf_name_ends_with_pdf_whatever_its_case() {
        for name in ["report.pdf", "/srv/docs/Report.PDF", r"C:\mock\scan.Pdf"] {
            assert!(is_pdf_name(name), "{name}");
        }
        for name in ["report.pdf.txt", "pdf", "/srv/pdf/notes.md", "report.pd"] {
            assert!(!is_pdf_name(name), "{name}");
        }
    }
}
