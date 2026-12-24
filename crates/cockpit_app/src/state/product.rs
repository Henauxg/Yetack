//! The programs agents run in, as the interface names them. The daemon has one kind for every
//! program of the Agent Client Protocol (ACP), whose profile holds its command. The app knows some
//! of them by that command: it fills in the form of a new profile, and gives their agents a name
//! and a logo.

use cockpit_protocol::{AgentId, AgentSummary, ClaudeCommandLine, HarnessKind, Profile};
use strum::VariantArray;

use super::app_state::AppState;
use super::profiles;
use crate::machine::MachineId;

const CLAUDE_LOGO: &str = include_str!("product_claude_code_logo.svgpath");
const CODEX_LOGO: &str = include_str!("product_codex_logo.svgpath");
const OPENCODE_LOGO: &str = include_str!("product_opencode_logo.svgpath");
const QWEN_CODE_LOGO: &str = include_str!("product_qwen_code_logo.svgpath");
const ANTIGRAVITY_LOGO: &str = include_str!("product_antigravity_logo.svgpath");
const GEMINI_CLI_LOGO: &str = include_str!("product_gemini_cli_logo.svgpath");
const GOOSE_LOGO: &str = include_str!("product_goose_logo.svgpath");
const MISTRAL_VIBE_LOGO: &str = include_str!("product_mistral_vibe_logo.svgpath");
const COPILOT_CLI_LOGO: &str = include_str!("product_copilot_cli_logo.svgpath");

/// A program, in the order the lists show them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, VariantArray)]
pub enum Product {
    ClaudeCode,
    Codex,
    Opencode,
    QwenCode,
    Antigravity,
    GeminiCli,
    Goose,
    MistralVibe,
    CopilotCli,
    /// A program of the ACP the app does not know.
    OtherAcp,
}

/// How a new profile runs a program of the ACP.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AcpSetup {
    /// The command that starts the program for a client. Its first word names the program.
    pub command: &'static str,
    /// The variables that give the program the profile's folder. Without one, it uses its own.
    pub folder_variables: &'static [&'static str],
    /// Whether the program's own settings let it run nearly every command without asking.
    pub asks_little: bool,
}

impl From<HarnessKind> for Product {
    fn from(harness: HarnessKind) -> Self {
        match harness {
            HarnessKind::ClaudeCode => Self::ClaudeCode,
            HarnessKind::Codex => Self::Codex,
            HarnessKind::Acp => Self::OtherAcp,
        }
    }
}

impl Product {
    pub fn of_profile(profile: &Profile) -> Self {
        match (profile.harness, &profile.program) {
            (HarnessKind::Acp, Some(own)) => Self::of_command(&own.command),
            (harness, _) => harness.into(),
        }
    }

    /// The program of the ACP that a profile's command starts.
    pub fn of_command(command: &ClaudeCommandLine) -> Self {
        let mut words = command.words().iter();
        words
            .find_map(|word| Self::of_command_word(word))
            .unwrap_or(Self::OtherAcp)
    }

    /// The program an agent runs in: the one of its profile, unless that profile has another kind
    /// or is gone.
    pub fn of_summary(state: &AppState, summary: &AgentSummary) -> Self {
        let machine = MachineId::of(summary.id);
        profiles::profile(state, machine, summary.profile)
            .filter(|profile| profile.harness == summary.harness)
            .map_or_else(|| summary.harness.into(), Self::of_profile)
    }

    /// Claude Code for an agent the app does not know.
    pub fn of_agent(state: &AppState, agent: AgentId) -> Self {
        let entry = state.agents.get(&agent);
        entry.map_or(Self::ClaudeCode, |entry| {
            Self::of_summary(state, &entry.summary)
        })
    }

    /// The program a word of a command starts: `/opt/bin/opencode`, or `opencode.cmd` on Windows.
    fn of_command_word(word: &str) -> Option<Self> {
        let file = word.rsplit(['/', '\\']).next()?;
        let stem = file.split('.').next()?;
        let mut products = Self::VARIANTS.iter().copied();
        products.find(|product| {
            let setup = product.acp_setup();
            setup.is_some_and(|setup| setup.command.split(' ').next() == Some(stem))
        })
    }

    pub fn harness(self) -> HarnessKind {
        match self {
            Self::ClaudeCode => HarnessKind::ClaudeCode,
            Self::Codex => HarnessKind::Codex,
            Self::Opencode
            | Self::QwenCode
            | Self::Antigravity
            | Self::GeminiCli
            | Self::Goose
            | Self::MistralVibe
            | Self::CopilotCli
            | Self::OtherAcp => HarnessKind::Acp,
        }
    }

    /// `None` for a program that needs none, and for one the app does not know.
    pub fn acp_setup(self) -> Option<AcpSetup> {
        let setup = match self {
            Self::ClaudeCode | Self::Codex | Self::OtherAcp => return None,
            Self::Opencode => AcpSetup {
                command: "opencode acp",
                folder_variables: &["XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME"],
                asks_little: true,
            },
            Self::QwenCode => AcpSetup {
                command: "qwen --acp",
                folder_variables: &["QWEN_HOME"],
                asks_little: false,
            },
            Self::Antigravity => AcpSetup {
                command: "agy acp",
                folder_variables: &[],
                asks_little: false,
            },
            Self::GeminiCli => AcpSetup {
                command: "gemini --acp",
                folder_variables: &["GEMINI_CLI_HOME"],
                asks_little: false,
            },
            Self::Goose => AcpSetup {
                command: "goose acp",
                folder_variables: &["GOOSE_PATH_ROOT"],
                asks_little: true,
            },
            Self::MistralVibe => AcpSetup {
                command: "vibe-acp",
                folder_variables: &["VIBE_HOME"],
                asks_little: false,
            },
            Self::CopilotCli => AcpSetup {
                command: "copilot --acp",
                folder_variables: &["COPILOT_HOME"],
                asks_little: false,
            },
        };
        Some(setup)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Codex => "Codex",
            Self::Opencode => "opencode",
            Self::QwenCode => "Qwen Code",
            Self::Antigravity => "Antigravity",
            Self::GeminiCli => "Gemini CLI",
            Self::Goose => "goose",
            Self::MistralVibe => "Mistral Vibe",
            Self::CopilotCli => "Copilot CLI",
            Self::OtherAcp => "ACP agent",
        }
    }

    /// Who speaks in the chat of its agents: "Claude asks to run a command".
    pub fn speaker(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude",
            Self::OtherAcp => "The agent",
            known => known.name(),
        }
    }

    /// The same inside a sentence: "Messages Claude has not read yet".
    pub fn named(self) -> &'static str {
        match self {
            Self::OtherAcp => "the agent",
            known => known.speaker(),
        }
    }

    /// Its process, as the interface names it after an article: "The claude process ended".
    pub fn process(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude",
            Self::Codex => "codex",
            Self::OtherAcp => "program",
            known => known.name(),
        }
    }

    /// Its logo, as the path of a drawing 24 by 24, from Lobe Icons (MIT license, copyright 2023
    /// LobeHub). `None` for a program the app does not know.
    pub fn logo_path(self) -> Option<&'static str> {
        match self {
            Self::ClaudeCode => Some(CLAUDE_LOGO),
            Self::Codex => Some(CODEX_LOGO),
            Self::Opencode => Some(OPENCODE_LOGO),
            Self::QwenCode => Some(QWEN_CODE_LOGO),
            Self::Antigravity => Some(ANTIGRAVITY_LOGO),
            Self::GeminiCli => Some(GEMINI_CLI_LOGO),
            Self::Goose => Some(GOOSE_LOGO),
            Self::MistralVibe => Some(MISTRAL_VIBE_LOGO),
            Self::CopilotCli => Some(COPILOT_CLI_LOGO),
            Self::OtherAcp => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::{AgentStatus, FolderVariable, ProfileId};

    use super::*;
    use crate::state::fixtures::{profile_of, state_with, summary, the_machine_mut};

    fn acp(command: &str) -> Profile {
        let mut profile = profile_of(HarnessKind::Acp, 1, "Local");
        let program = serde_json::json!({ "command": command });
        profile.program = serde_json::from_value(program).unwrap();
        profile
    }

    #[test]
    fn a_profile_is_named_after_the_program_its_command_starts() {
        for (command, product) in [
            ("opencode acp", Product::Opencode),
            ("/opt/tools/qwen --acp", Product::QwenCode),
            ("'C:\\tools\\gemini.cmd' --acp", Product::GeminiCli),
            ("direnv exec . goose acp", Product::Goose),
            ("vibe-acp", Product::MistralVibe),
            ("my-agent acp", Product::OtherAcp),
        ] {
            assert_eq!(Product::of_profile(&acp(command)), product, "{command}");
        }
        let codex = profile_of(HarnessKind::Codex, 1, "Side");
        assert_eq!(Product::of_profile(&codex), Product::Codex);
    }

    #[test]
    fn an_agent_is_named_after_its_profiles_program() {
        let mut agent = summary(1, AgentStatus::Idle);
        agent.harness = HarnessKind::Acp;
        agent.profile = ProfileId::new(1);
        let id = agent.id;
        let mut state = state_with(vec![agent]);
        assert_eq!(Product::of_agent(&state, id), Product::OtherAcp);

        the_machine_mut(&mut state).profiles = vec![acp("opencode acp")];
        assert_eq!(Product::of_agent(&state, id), Product::Opencode);

        // The profile's id now names another one.
        the_machine_mut(&mut state).profiles = vec![profile_of(HarnessKind::Codex, 1, "Side")];
        assert_eq!(Product::of_agent(&state, id), Product::OtherAcp);
    }

    /// The form sends what the list holds as it is.
    #[test]
    fn each_setup_is_one_the_daemon_takes() {
        for product in Product::VARIANTS {
            let Some(setup) = product.acp_setup() else {
                continue;
            };
            assert_eq!(Product::of_profile(&acp(setup.command)), *product);
            assert_eq!(product.harness(), HarnessKind::Acp);
            assert!(product.logo_path().is_some());
            for name in setup.folder_variables {
                assert!(FolderVariable::try_from((*name).to_owned()).is_ok());
            }
        }
    }

    /// "The {process} process ended", "Its {process} ends".
    #[test]
    fn a_process_reads_after_an_article() {
        for product in Product::VARIANTS {
            let process = product.process();
            assert!(!process.starts_with("the "), "{process}");
        }
    }
}
