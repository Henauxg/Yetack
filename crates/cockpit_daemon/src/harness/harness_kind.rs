use claude_protocol::InputLine;
use cockpit_protocol::{Capability, HarnessInfo, Prompt};
use serde_json::Value;
use strum::VariantArray;

use crate::harness::{
    AppliedSettings, HarnessRequest, Line, PlanUsageRead, Received, RequestLine, claude,
};

/// The kind of harness an agent runs in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, VariantArray)]
pub(crate) enum HarnessKind {
    #[default]
    Claude,
}

impl From<cockpit_protocol::HarnessKind> for HarnessKind {
    fn from(kind: cockpit_protocol::HarnessKind) -> Self {
        match kind {
            cockpit_protocol::HarnessKind::ClaudeCode => Self::Claude,
        }
    }
}

impl HarnessKind {
    /// The harness as the clients know it.
    pub(crate) fn wire(self) -> cockpit_protocol::HarnessKind {
        match self {
            Self::Claude => cockpit_protocol::HarnessKind::ClaudeCode,
        }
    }

    /// The harness and what the app may offer for it, for the welcome.
    pub(crate) fn info(self) -> HarnessInfo {
        let capabilities = match self {
            Self::Claude => vec![
                Capability::Fork,
                Capability::ChangeFolder,
                Capability::Transfer,
                Capability::PastSessions,
                Capability::SessionSearch,
                Capability::PlanMode,
                Capability::PlanUsage,
                Capability::McpServers,
                Capability::McpSignIn,
                Capability::McpRemove,
                Capability::ReloadSkills,
                Capability::ReloadPlugins,
                Capability::Defaults,
                Capability::SlashCommands,
                Capability::StopTask,
                Capability::Cost,
            ],
        };
        HarnessInfo {
            kind: self.wire(),
            capabilities,
        }
    }

    /// Every harness the daemon runs agents in, for the welcome.
    pub(crate) fn infos() -> Vec<HarnessInfo> {
        Self::VARIANTS.iter().map(|kind| kind.info()).collect()
    }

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

    /// Reads the answer to [`HarnessRequest::PlanUsage`]: `None` when the profile's login has no
    /// plan usage.
    pub(crate) fn read_plan_usage(self, body: &Value) -> Result<Option<PlanUsageRead>, String> {
        match self {
            Self::Claude => claude::read_plan_usage(body),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_welcome_offers_everything_for_claude_code() {
        let infos = HarnessKind::infos();

        assert_eq!(
            infos,
            [HarnessInfo {
                kind: cockpit_protocol::HarnessKind::ClaudeCode,
                capabilities: Capability::VARIANTS.to_vec(),
            }]
        );
    }

    #[test]
    fn a_harness_keeps_its_kind_across_the_wire() {
        for &kind in HarnessKind::VARIANTS {
            assert_eq!(HarnessKind::from(kind.wire()), kind);
        }
    }
}
