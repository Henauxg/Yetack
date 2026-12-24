//! What the hub, the reader and the protocol's state pass each other about one process.

use cockpit_protocol::{Effort, PermissionMode};
use codex_protocol::{
    ClientMessage, Notification, RequestId, ServerRequest, SkillList, ThreadId, ThreadOptions,
    Turn, TurnId, UserInput,
};
use serde::{Deserialize, Serialize};

use crate::harness::codex::PastTurns;

/// A line for Codex, before the protocol's state gives it its thread and turn.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum CodexLine {
    Prompt(Vec<UserInput>),
    /// Text for the turn of a subagent, which has a thread of its own.
    ToSubagent {
        thread: ThreadId,
        turn: TurnId,
        text: String,
    },
    /// Compacts the thread, in a turn of its own.
    Compact,
    /// Goes on in a new thread.
    Clear,
    Rename(String),
    Effort(Effort),
    /// The answer to one of Codex's requests.
    Answer(ClientMessage),
}

/// What the reader gets from Codex.
#[derive(Debug)]
pub(crate) enum CodexMessage {
    Notification(Notification),
    Request {
        id: RequestId,
        request: ServerRequest,
    },
    /// Codex refused to start a turn, or the new thread of a `/clear`.
    TurnRefused {
        error: String,
        /// The text of the turn's prompt, `None` for a compaction or a `/clear`.
        prompt: Option<String>,
    },
    /// The agent's turn stopped or failed before it read `prompt`, which started it.
    TurnEndedUnread {
        turn: Turn,
        prompt: String,
    },
    /// The turn of a subagent did not take a text for it.
    SubagentMissed {
        text: String,
    },
    /// The agent goes on in the new thread, after a `/clear`.
    Cleared {
        thread: ThreadId,
        model: String,
    },
    /// The skills of the agent's folder.
    Skills(SkillList),
    /// An MCP server of the agent started, or failed to.
    McpServersChanged,
    /// Codex asked the user for a secret in the thread, which the daemon refused.
    SecretRefused {
        thread: ThreadId,
    },
}

/// The thread a process opens.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Opening {
    /// The thread to resume, `None` for a new one.
    pub(crate) thread: Option<ThreadId>,
    pub(crate) options: ThreadOptions,
    /// The mode `options` come from.
    pub(crate) mode: PermissionMode,
    /// `None` leaves it to Codex.
    pub(crate) effort: Option<Effort>,
    /// The name the user gave the agent.
    pub(crate) name: Option<String>,
    /// The thread began before the agent, whose transcript shows its turns.
    pub(crate) shows_past: bool,
}

/// The body of the answer to [`HarnessRequest::Open`](crate::harness::HarnessRequest::Open).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Opened {
    pub(crate) thread: ThreadId,
    pub(crate) model: String,
    pub(crate) mode: PermissionMode,
    /// Codex's word for the effort.
    pub(crate) effort: Option<String>,
    pub(crate) version: Option<String>,
    /// The turns from before the agent, for [`Opening::shows_past`].
    #[serde(default)]
    pub(crate) past: Option<PastTurns>,
    /// What the transcript says of the opening.
    #[serde(default)]
    pub(crate) notice: Option<String>,
}
