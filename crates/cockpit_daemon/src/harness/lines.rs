//! The lines between the daemon and an agent's process, and the daemon's requests to it.

use claude_protocol::{InputLine, OutputLine, ToolUseId};
use cockpit_protocol::{AgentOptionId, AgentOptionValue, BackgroundTaskId, ItemId, PermissionMode};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::harness::acp::{AcpLine, AcpMessage};
use crate::harness::codex::{CodexLine, CodexMessage};

/// What the agent's process gets for a request the daemon does not handle.
pub(crate) const UNHANDLED_REQUEST: &str = "Yetack does not handle this request";
/// The prompt that starts a new conversation, which the harness of a program without the command
/// does itself.
pub(crate) const CLEAR_COMMAND: &str = "/clear";

/// The answer to a pending item, ready to send.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Answered {
    pub(crate) lines: Vec<Line>,
    /// The mode to switch to once the harness has the answer, after an approved plan.
    pub(crate) then_mode: Option<PermissionMode>,
}

/// What the hub asks of an agent's process beyond its prompts and answers. The answer comes back
/// to the hub as a JSON body, which the harness reads with the `read_` method of the request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HarnessRequest {
    /// The first request to a new process: its answer lists the agent's commands, or names the
    /// session.
    Open,
    Interrupt,
    SetMode(PermissionMode),
    SetModel(String),
    /// Changes a setting of the program that the agent's details list.
    SetOption(ChosenOption),
    ContextUsage,
    /// The model and the effort the harness applies.
    AppliedSettings,
    /// The plan usage of the process's profile, read without spending tokens.
    PlanUsage,
    McpStatus,
    McpReconnect {
        server: String,
    },
    McpToggle {
        server: String,
        enabled: bool,
    },
    McpSignIn {
        server: String,
    },
    /// The address the browser went back to after a sign-in.
    McpSignInCallback {
        server: String,
        url: String,
    },
    StopTask(BackgroundTaskId),
    ReloadSkills,
    ReloadPlugins,
}

/// A value the user gave one of the program's settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ChosenOption {
    pub(crate) option: AgentOptionId,
    pub(crate) value: AgentOptionValue,
}

/// The call that started a subagent, by the id Claude Code gave it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SubagentCall {
    pub(crate) call: ToolUseId,
    pub(crate) item: ItemId,
    /// The subagent handed back a report, which only its next report replaces.
    #[serde(default)]
    pub(crate) reported: bool,
}

/// A line for an agent's process, in its harness's format.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Line {
    Claude(InputLine),
    Codex(CodexLine),
    Acp(AcpLine),
}

/// A line that changes a setting, which the transcript shows only when the harness answers it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct HiddenPrompt {
    pub(crate) line: Line,
    /// What the harness repeats once it read the line, empty for one that repeats nothing.
    pub(crate) text: String,
}

/// The text of a line, ready for the process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Outgoing {
    /// Why it cannot be written, for one the harness cannot encode.
    pub(crate) text: Result<String, String>,
    /// The line as the raw log keeps it, `None` when it keeps the line itself.
    pub(crate) redacted: Option<Result<String, String>>,
}

impl Outgoing {
    /// A line the raw log keeps as it is.
    pub(crate) fn whole(text: Result<String, String>) -> Self {
        Self {
            text,
            redacted: None,
        }
    }
}

/// What becomes of a request to the process.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Requested {
    /// The answer comes back under this id.
    Waits(RequestId),
    /// The harness has the answer already, or why there is none.
    Answered(Result<Value, String>),
}

/// The id of a request between the daemon and an agent's process, whichever of them asks.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct RequestId(String);

impl RequestId {
    pub(crate) fn new(id: String) -> Self {
        Self(id)
    }
}

/// A line from an agent's process that answers none of the daemon's requests.
#[derive(Debug)]
pub(crate) enum Message {
    Claude(Box<OutputLine>),
    Codex(Box<CodexMessage>),
    Acp(Box<AcpMessage>),
}

impl From<CodexMessage> for Message {
    fn from(message: CodexMessage) -> Self {
        Self::Codex(Box::new(message))
    }
}

impl From<AcpMessage> for Message {
    fn from(message: AcpMessage) -> Self {
        Self::Acp(Box::new(message))
    }
}

/// What a line from an agent's process is, as its harness reads it.
#[derive(Debug)]
pub(crate) enum Received {
    /// The answer to the daemon's request `id`: its body, or why the process refused it.
    Answer {
        id: RequestId,
        result: Result<Value, String>,
    },
    Message(Message),
    /// A request the daemon does not handle, which it refused so that the process does not wait.
    Refused {
        what: String,
    },
    /// A line the daemon cannot read. A request among them still got its refusal.
    Unreadable {
        error: String,
    },
    /// A line the daemon has no use for.
    Ignored,
}

#[cfg(test)]
impl Message {
    /// A line of Claude Code's.
    pub(crate) fn claude(line: &str) -> Self {
        Self::Claude(Box::new(line.parse().expect("a line of Claude Code's")))
    }
}
