//! Terminals: shells the daemon runs on a PTY in an agent's folder, which a client shows and types
//! into.
//!
//! A terminal of the machine belongs to none of the daemon's agents. It runs in a folder the client
//! names, for an agent of another daemon: its owner, which the daemon keeps and never reads, so
//! that every client shows it in that agent's dock.
//!
//! Their output does not go out as events: events are numbered, logged and replayed, and a shell
//! can write megabytes a second. A [`TerminalUpdate`] goes to every client as it comes. A client
//! may ask to get the output of only the terminals it attached to. One that missed some asks
//! `terminal.attach` for the output the daemon keeps.
//!
//! The user can share a terminal with its agent, whose `claude` then reads its text through the
//! daemon's MCP server (`yetack mcp`): `terminal.list_shared` and `terminal.read_text`.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::ids::AgentId;

/// The most lines `terminal.read_text` answers: about 200 KB of text at 100 columns.
pub const MAX_TEXT_LINES: u32 = 2000;

/// The longest `terminal.read_text` waits for a terminal's output: 10 minutes.
pub const MAX_WAIT_MS: u32 = 600_000;

/// The item of a terminal tab's menu that shares the terminal with its agent, which the refusals
/// of an unshared terminal name.
pub const SHARE_LABEL: &str = "Let the agent read it";

/// The word before a terminal's id in the text a terminal tab's menu copies, "terminal 3", which
/// the agent's `read_terminal` takes as the id.
pub const TERMINAL_WORD: &str = "terminal";

/// A terminal of the daemon, numbered from 1 for the daemon's life.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TerminalId(u32);

impl TerminalId {
    #[must_use]
    pub fn new(raw: u32) -> Self {
        Self(raw)
    }

    #[must_use]
    pub fn get(self) -> u32 {
        self.0
    }

    /// The id after this one, or `None` past `u32::MAX`.
    #[must_use]
    pub fn next(self) -> Option<Self> {
        self.0.checked_add(1).map(Self)
    }
}

/// Tells daemons apart. A daemon makes its id at random once, and keeps it in its state folder.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DaemonId(String);

impl DaemonId {
    #[must_use]
    pub fn new(raw: String) -> Self {
        Self(raw)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The agent a terminal of the machine is shown for: an agent of another daemon, by that daemon's
/// ids.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TerminalOwner {
    pub daemon: DaemonId,
    pub agent: AgentId,
}

/// A terminal's size in character cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalSize {
    pub cols: u16,
    pub rows: u16,
}

/// The size a terminal took once its shell had written `offset` bytes in all. A client that shows
/// the kept output again writes each part at the size the shell wrote it for, so that its cursor
/// moves land where they did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalSizeAt {
    pub offset: u64,
    pub size: TerminalSize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalOpenParams {
    pub agent: AgentId,
    pub size: TerminalSize,
    /// The program of one of the shells `agent.terminals` lists. `None` runs the default one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<PathBuf>,
}

/// Opens a terminal of the machine, for an agent of another daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineTerminalOpenParams {
    pub owner: TerminalOwner,
    /// An absolute path on the daemon's machine. `None` starts in the home folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<PathBuf>,
    pub size: TerminalSize,
    /// The program of one of the shells `machine.terminals` lists. `None` runs the default one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<PathBuf>,
}

/// A terminal of the machine, as `machine.terminals` lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineTerminalInfo {
    #[serde(flatten)]
    pub info: TerminalInfo,
    /// The folder its shell started in.
    pub folder: PathBuf,
    pub owner: TerminalOwner,
}

/// A shell the daemon found on its machine, which a terminal can run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShellChoice {
    /// The program, by its path on the daemon's machine.
    pub program: PathBuf,
    /// What the app shows, such as "PowerShell 7" or "zsh".
    pub name: String,
    /// Whether a terminal opened without a shell runs this one.
    pub default: bool,
}

/// Names a terminal: one of `agent`'s, or one of the machine's when `agent` is `None`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentId>,
    pub terminal: TerminalId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalInputParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentId>,
    pub terminal: TerminalId,
    /// What the user typed, as the terminal encodes it: text and escape sequences. Empty, it
    /// writes nothing, and the client leads the terminal all the same.
    pub data: String,
    /// Whether the client's terminal wrote `data` by itself, to answer a query of the shell's
    /// such as where the cursor is. Every client that shows the terminal answers, and the shell
    /// gets the answers of the one that leads it. An older client does not tell them from what
    /// the user typed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub answer: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalResizeParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentId>,
    pub terminal: TerminalId,
    pub size: TerminalSize,
}

/// Lets the agent read a terminal, or stops it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalShareParams {
    pub agent: AgentId,
    pub terminal: TerminalId,
    pub shared: bool,
}

/// Names a terminal's tab, or gives it back the shell's own title.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalRenameParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentId>,
    pub terminal: TerminalId,
    /// At most [`MAX_TITLE_CHARS`](crate::MAX_TITLE_CHARS) characters. `None` drops the name.
    pub name: Option<String>,
}

/// What `terminal.read_text` reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalReadParams {
    pub agent: AgentId,
    pub terminal: TerminalId,
    /// How many of the last lines to answer. The daemon answers at most [`MAX_TEXT_LINES`].
    pub lines: u32,
    /// Answers only the lines that changed after this cursor: from the first one that changed to
    /// the last one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<TerminalCursor>,
    /// Waits for the shell's output after `since`, or after the request without it, for at most
    /// this many milliseconds, then answers the changes. Output that comes during the wait is
    /// gathered for one more second. The daemon waits at most [`MAX_WAIT_MS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_ms: Option<u32>,
}

/// A place in a terminal's output, which `terminal.read_text` answers and takes back as `since`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalCursor {
    /// Drawn at random when the terminal opens, so that a cursor of another terminal, or of a
    /// terminal with the same id in the daemon's last run, is told apart.
    pub instance: u32,
    /// How many bytes the shell had written.
    pub offset: u64,
}

/// Which lines a `terminal.read_text` answer holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TextRead {
    /// The last lines, for a request without `since` or `wait_ms`.
    Last,
    /// The lines from the first one that changed after `since` to the last one. `changed` is
    /// false when the text is the same, and true with no lines when the terminal shows no text
    /// any more.
    Since {
        since: TerminalCursor,
        changed: bool,
    },
    /// The request's `since` is no place in the terminal's kept output: it is another
    /// terminal's, or older than the oldest byte kept. The lines are the last ones.
    SinceLost,
}

/// A terminal as `agent.terminals` and `terminal.list_shared` list it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalInfo {
    pub terminal: TerminalId,
    /// The shell's name, such as "zsh".
    pub title: String,
    /// `Some` once the shell ended.
    pub exited: Option<TerminalExit>,
    /// Whether the agent may read it. Every terminal starts unshared.
    #[serde(default)]
    pub shared: bool,
    /// The name the user gave its tab, which the tab shows in place of the shell's title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// How a terminal's shell ended. It is a struct, not an `Option`, since JSON writes `Some(None)`
/// and `None` both as `null`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalExit {
    /// `None` when it ended without one, as on a signal.
    pub code: Option<i32>,
}

/// What happened in a terminal: one of `agent`'s, or one of the machine's when `agent` is `None`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalUpdate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentId>,
    pub terminal: TerminalId,
    pub change: TerminalChange,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TerminalChange {
    /// A client opened it.
    Opened { title: String },
    /// The shell wrote `data`, base64, which starts at byte `offset` of everything it wrote.
    Output { offset: u64, data: String },
    /// The size the shell writes for once it wrote `offset` bytes in all. The clients that get the
    /// terminal's output get it each time the size changes, and after each `terminal.resize`,
    /// which may change nothing. An older client skips it.
    Resized { offset: u64, size: TerminalSize },
    /// The shell ended. The terminal stays, with its output, until a client closes it.
    Exited { code: Option<i32> },
    /// A client let the agent read it, or stopped it.
    Shared { shared: bool },
    /// A client named its tab, or dropped the name (`None`).
    Renamed { name: Option<String> },
    /// A client closed it.
    Closed,
}
