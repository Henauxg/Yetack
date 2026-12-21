//! The lines between the daemon and an agent's process, and the daemon's requests to it.

use claude_protocol::{InputLine, OutputLine};
use cockpit_protocol::{BackgroundTaskId, PermissionMode};
use serde_json::Value;

/// The answer to a pending item, ready to send.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Answered {
    pub(crate) line: Line,
    /// The mode to switch to once the harness has the answer, after an approved plan.
    pub(crate) then_mode: Option<PermissionMode>,
}

/// What the hub asks of an agent's process beyond its prompts and answers. The answer comes back
/// to the hub as a JSON body, which the harness reads with the `read_` method of the request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HarnessRequest {
    /// The first request to a new process: its answer lists the agent's commands.
    Open,
    Interrupt,
    SetMode(PermissionMode),
    SetModel(String),
    ContextUsage,
    /// The model and the effort the harness applies.
    AppliedSettings,
    /// The plan usage of the process's account, read without spending tokens.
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

/// A line for an agent's process, in its harness's format.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Line {
    Claude(InputLine),
}

/// The id of a request between the daemon and an agent's process, whichever of them asks.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct RequestId(String);

impl RequestId {
    pub(crate) fn new(id: String) -> Self {
        Self(id)
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

/// A line that makes or refuses a request, with the request's id.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RequestLine {
    pub(crate) id: RequestId,
    pub(crate) line: Line,
}

/// A line from an agent's process that answers none of the daemon's requests.
#[derive(Debug)]
pub(crate) enum Message {
    Claude(Box<OutputLine>),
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
    /// A request the daemon does not handle: `refusal` answers it, so the process does not wait.
    Unhandled {
        refusal: RequestLine,
    },
    /// A line the daemon cannot read. A request among them still gets its refusal, with its id.
    Unreadable {
        error: String,
        refusal: Option<RequestLine>,
    },
    /// A line the daemon has no use for.
    Ignored,
}

#[cfg(test)]
impl Message {
    /// A line of Claude Code's. Only the hub's tests, which run on Unix, build one.
    #[cfg(unix)]
    pub(crate) fn claude(line: &str) -> Self {
        Self::Claude(Box::new(line.parse().expect("a line of Claude Code's")))
    }
}
