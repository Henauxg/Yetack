use claude_protocol::InputLine;
use cockpit_protocol::Prompt;
use serde_json::Value;

use crate::harness::{
    AppliedSettings, HarnessRequest, Line, PlanUsageRead, Received, RequestLine, claude,
};

/// The kind of harness an agent runs in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum HarnessKind {
    #[default]
    Claude,
}

impl HarnessKind {
    /// What a line the process wrote is.
    pub(crate) fn read_line(self, line: &str) -> Received {
        match self {
            Self::Claude => claude::wire::read_line(line),
        }
    }

    /// The daemon's request number `number`, with the id its answer comes back under.
    pub(crate) fn request_line(self, number: u64, request: HarnessRequest) -> RequestLine {
        match self {
            Self::Claude => claude::wire::request_line(number, request),
        }
    }

    /// The text of a line for the process.
    pub(crate) fn encode(self, line: &Line) -> Result<String, String> {
        match (self, line) {
            (Self::Claude, Line::Claude(line)) => claude::wire::encode(line),
        }
    }

    /// A line for the process as the raw log keeps it, `None` when it keeps the line itself.
    pub(crate) fn redacted(self, line: &Line) -> Option<Result<String, String>> {
        match (self, line) {
            (Self::Claude, Line::Claude(line)) => claude::wire::redacted(line),
        }
    }

    /// The line that sends `prompt`, or `None` when it cannot be encoded.
    pub(crate) fn prompt_line(self, prompt: &Prompt) -> Option<Line> {
        match self {
            Self::Claude => claude::prompts::prompt_line(prompt).map(Line::Claude),
        }
    }

    /// The line that sends a prompt of text alone.
    pub(crate) fn text_line(self, text: String) -> Line {
        match self {
            Self::Claude => Line::Claude(InputLine::prompt(text)),
        }
    }

    pub(crate) fn read_applied_settings(self, body: &Value) -> Result<AppliedSettings, String> {
        match self {
            Self::Claude => claude::read_applied_settings(body),
        }
    }

    /// Reads the answer to [`HarnessRequest::PlanUsage`]: `None` when the account's login has no
    /// plan usage.
    pub(crate) fn read_plan_usage(self, body: &Value) -> Result<Option<PlanUsageRead>, String> {
        match self {
            Self::Claude => claude::read_plan_usage(body),
        }
    }
}
