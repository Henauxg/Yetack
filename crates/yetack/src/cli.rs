//! The command line's words.

use std::convert::Infallible;
use std::num::ParseIntError;
use std::path::PathBuf;
use std::sync::LazyLock;

use clap::{Args, Parser, Subcommand, ValueEnum};
#[cfg(unix)]
use cockpit_client::BRIDGE_SUBCOMMAND;
use cockpit_client::Transport;
#[cfg(unix)]
use cockpit_daemon::MCP_SUBCOMMAND;
use cockpit_daemon::{HOME_ENV, STATE_DIR_FLAG};
use cockpit_protocol::{
    AgentId, ClaudeCommandLine, Effort, FolderVariable, HarnessKind, NotAVariable, PendingId,
    PermissionMode, PlanDecision, ProfileId, RELEASE_VERSION, build_commit, version_text,
};

pub(crate) use cockpit_protocol::PROGRAM;
#[cfg(unix)]
pub(crate) use cockpit_protocol::SERVE_SUBCOMMAND;
pub(crate) const SSH_FLAG: &str = "ssh";
const DEFAULT_REMOTE_COMMAND: &str = PROGRAM;

static VERSION: LazyLock<String> =
    LazyLock::new(|| version_text(RELEASE_VERSION, build_commit().as_ref()));

#[derive(Debug, Parser)]
#[command(
    name = PROGRAM,
    version = VERSION.as_str(),
    about = "Run Claude Code and Codex agents in a daemon, and steer them"
)]
pub(crate) struct Cli {
    #[command(flatten)]
    pub(crate) target: Target,
    #[command(subcommand)]
    pub(crate) command: Command,
}

/// Which daemon a command serves or reaches.
#[derive(Debug, Args)]
pub(crate) struct Target {
    /// The daemon's state folder [default: $XDG_STATE_HOME/yetack]
    #[arg(long = STATE_DIR_FLAG, global = true)]
    pub(crate) state_dir: Option<PathBuf>,
    /// Reach the daemon on this host over SSH, through its bridge
    #[arg(long = SSH_FLAG, global = true, conflicts_with = "state_dir")]
    pub(crate) ssh: Option<String>,
    /// The absolute path of yetack on the SSH host
    #[arg(long, global = true, default_value = DEFAULT_REMOTE_COMMAND)]
    pub(crate) remote_command: String,
}

#[derive(Debug, Subcommand)]
pub(crate) enum Command {
    /// Run the daemon in the foreground
    #[cfg(unix)]
    #[command(name = SERVE_SUBCOMMAND)]
    Serve,
    /// Copy bytes between stdin and stdout and the daemon's socket, for
    /// `ssh <host> yetack bridge`
    #[cfg(unix)]
    #[command(name = BRIDGE_SUBCOMMAND)]
    Bridge,
    /// Serve an agent's MCP server over stdin and stdout, which lets it read the terminals the user
    /// shares with it. The daemon starts it for each agent, with YETACK_AGENT set
    #[cfg(unix)]
    #[command(name = MCP_SUBCOMMAND)]
    Mcp,
    /// List the agents
    List,
    /// Start an agent in a folder, and print its id
    Start {
        folder: PathBuf,
        /// The first prompt; `-` reads it from stdin
        prompt: Option<String>,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long, value_enum)]
        mode: Option<ModeArg>,
        #[arg(long, value_enum)]
        effort: Option<EffortArg>,
        /// The id of the profile to run with [default: the default profile, 0]
        #[arg(long, alias = "account", value_parser = profile_id)]
        profile: Option<ProfileId>,
    },
    /// Send a prompt; `-` reads it from stdin. A working agent reads it at its next step, or at
    /// once in Codex
    Prompt {
        #[arg(value_parser = agent_id)]
        agent: AgentId,
        text: String,
        /// Wait until the current turn ends instead
        #[arg(long)]
        queue: bool,
    },
    /// Answer an approval, a question or a plan
    Answer {
        #[arg(value_parser = agent_id)]
        agent: AgentId,
        /// The pending id the approval, question or plan carries
        #[arg(value_parser = pending_id)]
        pending: PendingId,
        #[command(subcommand)]
        answer: AnswerCommand,
    },
    /// Stop the current turn
    Interrupt {
        #[arg(value_parser = agent_id)]
        agent: AgentId,
    },
    /// Have an agent's claude read its skill folders again, and print what changed as JSON
    ReloadSkills {
        #[arg(value_parser = agent_id)]
        agent: AgentId,
    },
    /// Have an agent's claude read its plugins again, and print what changed as JSON
    ReloadPlugins {
        #[arg(value_parser = agent_id)]
        agent: AgentId,
    },
    /// End an agent's process
    Stop {
        #[arg(value_parser = agent_id)]
        agent: AgentId,
    },
    /// End an agent's process and take the agent off the list; its session stays for a later resume
    Close {
        #[arg(value_parser = agent_id)]
        agent: AgentId,
    },
    /// Rename an agent, and its session while it runs
    Rename {
        #[arg(value_parser = agent_id)]
        agent: AgentId,
        title: String,
    },
    /// Move an agent in the list, just above another one, or to the bottom
    Move {
        #[arg(value_parser = agent_id)]
        agent: AgentId,
        /// The agent to go just above; without it, the agent goes to the bottom
        #[arg(long, value_parser = agent_id)]
        before: Option<AgentId>,
    },
    /// Print events as JSON lines, of one agent or of all
    Tail {
        #[arg(value_parser = agent_id)]
        agent: Option<AgentId>,
    },
    /// List, add, change or remove the profiles agents run with
    #[command(alias = "account")]
    Profile {
        #[command(subcommand)]
        command: ProfileCommand,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum ProfileCommand {
    /// List the profiles, the program each runs, whether each is signed in, and the command that
    /// signs in to it
    List,
    /// Add a profile, and print the command that signs in to it, to run on the daemon's machine
    Add {
        name: String,
        /// The program its agents run in
        #[arg(long, value_enum, default_value_t)]
        harness: HarnessArg,
        /// Its config folder, absolute. Without it, `.claude-<name>`, `.codex-<name>` or
        /// `.acp-<name>` in the home folder
        #[arg(long)]
        folder: Option<PathBuf>,
        /// With `--harness acp`, the command that runs its program, such as 'opencode acp'
        #[arg(long, value_parser = command_line, required_if_eq("harness", "acp"))]
        command: Option<ClaudeCommandLine>,
        /// With `--harness acp`, a variable that gives the program the folder, such as QWEN_HOME.
        /// May be repeated
        #[arg(long, value_parser = folder_variable, requires = "command")]
        folder_variable: Vec<FolderVariable>,
        /// Give its agents the credentials in the daemon's own environment: for Claude Code,
        /// ANTHROPIC_API_KEY and ANTHROPIC_AUTH_TOKEN; for Codex, OPENAI_API_KEY, CODEX_API_KEY and
        /// CODEX_ACCESS_TOKEN; for an ACP program, every provider's key
        #[arg(long, alias = "use-environment-api-key")]
        use_environment_credentials: bool,
    },
    /// Rename a profile, or change where its agents get their credentials
    Change {
        #[arg(value_parser = profile_id)]
        profile: ProfileId,
        #[arg(long)]
        name: Option<String>,
        /// Whether its agents get the credentials in the daemon's own environment: for Claude Code,
        /// ANTHROPIC_API_KEY and ANTHROPIC_AUTH_TOKEN; for Codex, OPENAI_API_KEY, CODEX_API_KEY and
        /// CODEX_ACCESS_TOKEN
        #[arg(long, alias = "use-environment-api-key")]
        use_environment_credentials: Option<bool>,
    },
    /// Remove a profile no agent uses; its folder stays
    Remove {
        #[arg(value_parser = profile_id)]
        profile: ProfileId,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum AnswerCommand {
    /// Let the tool call run
    Allow,
    /// Refuse the tool call
    Deny {
        /// What the agent should do instead
        #[arg(long)]
        message: Option<String>,
    },
    /// Answer the questions, one answer each, in order: an option's label or your own text, or ""
    /// to leave an optional question empty
    Question {
        #[arg(required = true)]
        answers: Vec<String>,
    },
    /// Refuse to answer the questions, which only an ACP program takes
    Decline,
    /// Answer a plan
    Plan {
        #[arg(value_enum)]
        decision: PlanArg,
        /// With keep-planning, what to change in the plan
        #[arg(long)]
        message: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum ModeArg {
    Default,
    AcceptEdits,
    Plan,
    Auto,
    DontAsk,
    BypassPermissions,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum EffortArg {
    Low,
    Medium,
    High,
    Xhigh,
    Max,
    /// Codex only
    Ultra,
    /// Codex only
    Persistent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum)]
pub(crate) enum HarnessArg {
    #[default]
    ClaudeCode,
    Codex,
    /// Any program that speaks the Agent Client Protocol
    Acp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum PlanArg {
    AcceptEdits,
    AskBeforeEdits,
    KeepPlanning,
}

impl Target {
    pub(crate) fn is_remote(&self) -> bool {
        self.ssh.is_some()
    }

    /// The socket of the daemon on this machine.
    pub(crate) fn local_socket(&self) -> anyhow::Result<PathBuf> {
        use anyhow::Context;

        let state_dir = match &self.state_dir {
            Some(state_dir) => state_dir.clone(),
            None => cockpit_daemon::default_state_dir()
                .with_context(|| format!("{HOME_ENV} is not set"))?,
        };
        Ok(cockpit_daemon::socket_path(&state_dir))
    }

    pub(crate) fn transport(&self) -> anyhow::Result<Transport> {
        match &self.ssh {
            Some(host) => Ok(Transport::Ssh {
                host: host.clone(),
                remote_command: self.remote_command.clone(),
            }),
            None => Ok(Transport::Local {
                socket: self.local_socket()?,
            }),
        }
    }
}

impl From<ModeArg> for PermissionMode {
    fn from(mode: ModeArg) -> Self {
        match mode {
            ModeArg::Default => Self::Default,
            ModeArg::AcceptEdits => Self::AcceptEdits,
            ModeArg::Plan => Self::Plan,
            ModeArg::Auto => Self::Auto,
            ModeArg::DontAsk => Self::DontAsk,
            ModeArg::BypassPermissions => Self::BypassPermissions,
        }
    }
}

impl From<HarnessArg> for HarnessKind {
    fn from(harness: HarnessArg) -> Self {
        match harness {
            HarnessArg::ClaudeCode => Self::ClaudeCode,
            HarnessArg::Codex => Self::Codex,
            HarnessArg::Acp => Self::Acp,
        }
    }
}

impl From<HarnessKind> for HarnessArg {
    fn from(harness: HarnessKind) -> Self {
        match harness {
            HarnessKind::ClaudeCode => Self::ClaudeCode,
            HarnessKind::Codex => Self::Codex,
            HarnessKind::Acp => Self::Acp,
        }
    }
}

impl From<EffortArg> for Effort {
    fn from(effort: EffortArg) -> Self {
        match effort {
            EffortArg::Low => Self::Low,
            EffortArg::Medium => Self::Medium,
            EffortArg::High => Self::High,
            EffortArg::Xhigh => Self::Xhigh,
            EffortArg::Max => Self::Max,
            EffortArg::Ultra => Self::Ultra,
            EffortArg::Persistent => Self::Persistent,
        }
    }
}

impl From<PlanArg> for PlanDecision {
    fn from(decision: PlanArg) -> Self {
        match decision {
            PlanArg::AcceptEdits => Self::AcceptEdits,
            PlanArg::AskBeforeEdits => Self::AskBeforeEdits,
            PlanArg::KeepPlanning => Self::KeepPlanning,
        }
    }
}

fn agent_id(text: &str) -> Result<AgentId, ParseIntError> {
    text.parse().map(AgentId::new)
}

fn profile_id(text: &str) -> Result<ProfileId, ParseIntError> {
    text.parse().map(ProfileId::new)
}

/// A command split as the daemon splits it.
fn command_line(text: &str) -> Result<ClaudeCommandLine, String> {
    ClaudeCommandLine::parse(text)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "the command names no program".to_owned())
}

fn folder_variable(name: &str) -> Result<FolderVariable, NotAVariable> {
    name.to_owned().try_into()
}

fn pending_id(text: &str) -> Result<PendingId, Infallible> {
    Ok(PendingId::new(text.to_owned()))
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    #[test]
    fn the_command_line_is_consistent() {
        Cli::command().debug_assert();
    }

    #[cfg(unix)]
    #[test]
    fn the_mcp_subcommand_takes_the_state_folder_before_it() {
        let cli =
            Cli::try_parse_from(["yetack", "--state-dir", "/srv/state", MCP_SUBCOMMAND]).unwrap();

        assert!(matches!(cli.command, Command::Mcp));
        assert_eq!(cli.target.state_dir, Some(PathBuf::from("/srv/state")));
        assert_eq!(MCP_SUBCOMMAND, "mcp");
    }

    #[cfg(unix)]
    #[test]
    fn the_bridge_subcommand_is_the_one_clients_run() {
        let cli = Cli::try_parse_from(["yetack", BRIDGE_SUBCOMMAND]).unwrap();

        assert!(matches!(cli.command, Command::Bridge));
        assert_eq!(BRIDGE_SUBCOMMAND, "bridge");
    }

    #[test]
    fn answers_parse() {
        let cli = Cli::try_parse_from([
            "yetack",
            "answer",
            "3",
            "perm-1",
            "plan",
            "keep-planning",
            "--message",
            "Add tests",
            "--ssh",
            "build-box",
        ])
        .unwrap();

        let Command::Answer {
            agent,
            pending,
            answer: AnswerCommand::Plan { decision, message },
        } = cli.command
        else {
            panic!("expected a plan answer, got {:?}", cli.command);
        };
        assert_eq!((agent, pending.as_str()), (AgentId::new(3), "perm-1"));
        assert_eq!(decision, PlanArg::KeepPlanning);
        assert_eq!(message.as_deref(), Some("Add tests"));
        assert_eq!(cli.target.ssh.as_deref(), Some("build-box"));
    }

    /// Scripts written before profiles say `account`.
    #[test]
    fn a_profile_parses_under_its_older_word() {
        let list = Cli::try_parse_from(["yetack", "account", "list"]).unwrap();
        let start =
            Cli::try_parse_from(["yetack", "start", "/work/app", "--account", "2"]).unwrap();

        assert!(matches!(
            list.command,
            Command::Profile {
                command: ProfileCommand::List
            }
        ));
        assert!(matches!(
            start.command,
            Command::Start { profile: Some(profile), .. } if profile == ProfileId::new(2)
        ));
    }

    #[test]
    fn an_acp_profile_needs_a_command() {
        let parse = |words: &[&str]| {
            let start = ["yetack", "profile", "add", "Local"];
            Cli::try_parse_from(start.iter().chain(words))
        };

        let added = parse(&[
            "--harness=acp",
            "--command=opencode acp",
            "--folder-variable=XDG_CONFIG_HOME",
            "--folder-variable=XDG_DATA_HOME",
        ]);

        let Command::Profile {
            command:
                ProfileCommand::Add {
                    command: Some(command),
                    folder_variable,
                    ..
                },
        } = added.unwrap().command
        else {
            panic!("expected a profile to add");
        };
        assert_eq!(command.words(), ["opencode", "acp"]);
        assert_eq!(folder_variable.len(), 2);
        assert!(parse(&["--harness=acp"]).is_err());
        assert!(parse(&["--harness=acp", "--command='open"]).is_err());
        assert!(parse(&["--folder-variable=XDG_DATA_HOME"]).is_err());
    }

    #[test]
    fn the_credentials_flags_help_names_each_programs_variables() {
        for command in ["add", "change"] {
            let help = Cli::try_parse_from(["yetack", "profile", command, "--help"])
                .unwrap_err()
                .to_string();

            for variable in [
                "ANTHROPIC_API_KEY",
                "ANTHROPIC_AUTH_TOKEN",
                "OPENAI_API_KEY",
                "CODEX_API_KEY",
                "CODEX_ACCESS_TOKEN",
            ] {
                assert!(help.contains(variable), "{command}: {help}");
            }
        }
    }

    #[test]
    fn the_credentials_flag_parses_under_its_name_and_its_older_one() {
        let added = |flag: &str| {
            let cli = Cli::try_parse_from(["yetack", "profile", "add", "Work", flag]);
            match cli.unwrap().command {
                Command::Profile {
                    command:
                        ProfileCommand::Add {
                            use_environment_credentials,
                            ..
                        },
                } => use_environment_credentials,
                other => panic!("expected a profile to add, got {other:?}"),
            }
        };
        let changed = |flag: &str, value: &str| {
            let cli = Cli::try_parse_from(["yetack", "profile", "change", "2", flag, value]);
            match cli.unwrap().command {
                Command::Profile {
                    command:
                        ProfileCommand::Change {
                            use_environment_credentials,
                            ..
                        },
                } => use_environment_credentials,
                other => panic!("expected a profile to change, got {other:?}"),
            }
        };

        assert!(added("--use-environment-credentials"));
        assert!(added("--use-environment-api-key"));
        assert_eq!(
            changed("--use-environment-credentials", "false"),
            Some(false)
        );
        assert_eq!(changed("--use-environment-api-key", "true"), Some(true));
    }
}
