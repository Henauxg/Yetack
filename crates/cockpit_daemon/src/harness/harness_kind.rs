use claude_protocol::InputLine;
use cockpit_protocol::{Capability, Effort, HarnessInfo, PermissionMode, Prompt};
use serde_json::Value;
use strum::VariantArray;

use crate::daemon_config::{DEFAULT_CLAUDE_PROGRAM, DEFAULT_CODEX_PROGRAM};
use crate::harness::acp::AcpLine;
use crate::harness::claude::prompts::TypedSetting;
use crate::harness::codex::CodexLine;
use crate::harness::{AppliedSettings, HiddenPrompt, Line, PlanUsageRead, acp, claude, codex};

/// The kind of harness an agent runs in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, VariantArray)]
pub(crate) enum HarnessKind {
    #[default]
    Claude,
    Codex,
    /// Any program that speaks the Agent Client Protocol.
    Acp,
}

impl From<cockpit_protocol::HarnessKind> for HarnessKind {
    fn from(kind: cockpit_protocol::HarnessKind) -> Self {
        match kind {
            cockpit_protocol::HarnessKind::ClaudeCode => Self::Claude,
            cockpit_protocol::HarnessKind::Codex => Self::Codex,
            cockpit_protocol::HarnessKind::Acp => Self::Acp,
        }
    }
}

impl HarnessKind {
    /// The harness as the clients know it.
    pub(crate) fn protocol_kind(self) -> cockpit_protocol::HarnessKind {
        match self {
            Self::Claude => cockpit_protocol::HarnessKind::ClaudeCode,
            Self::Codex => cockpit_protocol::HarnessKind::Codex,
            Self::Acp => cockpit_protocol::HarnessKind::Acp,
        }
    }

    /// The product's name, for the transcript.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
            Self::Acp => "The agent",
        }
    }

    /// The program's name, for the transcript.
    pub(crate) fn program(self) -> &'static str {
        match self {
            Self::Claude => DEFAULT_CLAUDE_PROGRAM,
            Self::Codex => DEFAULT_CODEX_PROGRAM,
            // The profile names it.
            Self::Acp => "the agent's program",
        }
    }

    pub(crate) fn has_mode(self, mode: PermissionMode) -> bool {
        match self {
            Self::Claude => true,
            Self::Codex => codex::Permissions::of(mode).is_some(),
            Self::Acp => mode == acp::DEFAULT_MODE,
        }
    }

    /// Whether an agent reads a prompt during its turn. One that does not gets it once the turn
    /// ended.
    pub(crate) fn steers(self) -> bool {
        match self {
            Self::Claude | Self::Codex => true,
            Self::Acp => false,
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
                Capability::McpToggle,
                Capability::McpSignIn,
                Capability::McpRemove,
                Capability::ReloadSkills,
                Capability::ReloadPlugins,
                Capability::Defaults,
                Capability::SlashCommands,
                Capability::StopTask,
                Capability::Cost,
            ],
            Self::Codex => vec![
                Capability::Fork,
                Capability::ChangeFolder,
                Capability::Transfer,
                Capability::PastSessions,
                Capability::PlanUsage,
                Capability::McpServers,
                Capability::ReloadSkills,
                Capability::SlashCommands,
                Capability::StopTask,
                Capability::CodeSignIn,
                Capability::ModelList,
            ],
            // What every program does. Its own capabilities come once it runs, and one that
            // cannot fork a conversation or list its past sessions says so when asked.
            Self::Acp => vec![
                Capability::Fork,
                Capability::PastSessions,
                Capability::SlashCommands,
                Capability::StopTask,
            ],
        };
        HarnessInfo {
            kind: self.protocol_kind(),
            capabilities,
        }
    }

    /// Every harness the daemon runs agents in, for the welcome.
    pub(crate) fn infos() -> Vec<HarnessInfo> {
        Self::VARIANTS.iter().map(|kind| kind.info()).collect()
    }

    /// The line that sends `prompt`, or `None` when it cannot be encoded.
    pub(crate) fn prompt_line(self, prompt: &Prompt) -> Option<Line> {
        match self {
            Self::Claude => claude::prompts::prompt_line(prompt).map(Line::Claude),
            Self::Codex => codex::prompt_line(prompt).map(Line::Codex),
            Self::Acp => acp::prompt_line(prompt).map(Line::Acp),
        }
    }

    /// Gives the session `title` as its name.
    pub(crate) fn rename_prompt(self, title: &str) -> HiddenPrompt {
        match self {
            Self::Claude => claude_command(claude::prompts::rename_command(title)),
            Self::Codex => HiddenPrompt {
                line: Line::Codex(CodexLine::Rename(title.to_owned())),
                text: String::new(),
            },
            Self::Acp => HiddenPrompt {
                line: Line::Acp(AcpLine::Rename(title.to_owned())),
                text: String::new(),
            },
        }
    }

    /// Sets the agent's effort. `None` when the harness has no word for it.
    pub(crate) fn effort_prompt(self, effort: Effort) -> Option<HiddenPrompt> {
        match self {
            Self::Claude => claude::prompts::effort_command(effort).map(claude_command),
            Self::Codex => Some(HiddenPrompt {
                line: Line::Codex(CodexLine::Effort(effort)),
                text: String::new(),
            }),
            Self::Acp => None,
        }
    }

    /// The setting a prompt typed in the composer changes, for a harness that has such commands.
    pub(crate) fn typed_setting(self, text: &str) -> Option<TypedSetting> {
        match self {
            Self::Claude => TypedSetting::parse(text),
            Self::Codex | Self::Acp => None,
        }
    }

    pub(crate) fn read_applied_settings(self, body: &Value) -> Result<AppliedSettings, String> {
        match self {
            Self::Claude => claude::read_applied_settings(body),
            Self::Codex => Ok(codex::read_applied_settings(body)),
            Self::Acp => Ok(AppliedSettings {
                model: None,
                effort: None,
            }),
        }
    }

    /// Reads the answer to [`HarnessRequest::PlanUsage`]: `None` when the profile's login has no
    /// plan usage.
    pub(crate) fn read_plan_usage(self, body: &Value) -> Result<Option<PlanUsageRead>, String> {
        match self {
            Self::Claude => claude::read_plan_usage(body),
            // The protocol's state refuses the request.
            Self::Codex | Self::Acp => Ok(None),
        }
    }
}

/// A slash command, which Claude Code takes as a prompt.
fn claude_command(text: String) -> HiddenPrompt {
    HiddenPrompt {
        line: Line::Claude(InputLine::prompt(text.clone())),
        text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_welcome_offers_what_each_harness_has() {
        let infos = HarnessKind::infos();

        assert_eq!(
            infos,
            [
                HarnessInfo {
                    kind: cockpit_protocol::HarnessKind::ClaudeCode,
                    capabilities: Capability::VARIANTS
                        .iter()
                        .copied()
                        .filter(|capability| {
                            !matches!(capability, Capability::CodeSignIn | Capability::ModelList)
                        })
                        .collect(),
                },
                HarnessInfo {
                    kind: cockpit_protocol::HarnessKind::Codex,
                    capabilities: vec![
                        Capability::Fork,
                        Capability::ChangeFolder,
                        Capability::Transfer,
                        Capability::PastSessions,
                        Capability::PlanUsage,
                        Capability::McpServers,
                        Capability::ReloadSkills,
                        Capability::SlashCommands,
                        Capability::StopTask,
                        Capability::CodeSignIn,
                        Capability::ModelList,
                    ],
                },
                HarnessInfo {
                    kind: cockpit_protocol::HarnessKind::Acp,
                    capabilities: vec![
                        Capability::Fork,
                        Capability::PastSessions,
                        Capability::SlashCommands,
                        Capability::StopTask,
                    ],
                }
            ]
        );
    }

    #[test]
    fn a_harness_keeps_its_kind_across_the_wire() {
        for &kind in HarnessKind::VARIANTS {
            assert_eq!(HarnessKind::from(kind.protocol_kind()), kind);
        }
    }
}
