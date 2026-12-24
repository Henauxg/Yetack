//! The programs the daemon runs agents in: what the app may offer for each, their versions on its
//! machine, and their updates.

use serde::{Deserialize, Serialize};
use strum::VariantArray;

use crate::agent::{Effort, HarnessVersion};

/// The program an agent runs in, which the daemon drives: one process per running agent. A
/// profile belongs to one harness, and its agents run in it.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    Default,
    Serialize,
    Deserialize,
    VariantArray,
)]
#[serde(rename_all = "snake_case")]
pub enum HarnessKind {
    /// Claude Code. Agents, profiles and event logs saved before harnesses existed read as it.
    #[default]
    ClaudeCode,
    Codex,
    /// Any program that speaks the Agent Client Protocol. The profile names it (`AcpProgram`).
    Acp,
}

/// Something the app may offer for an agent of one harness, and not of another.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, VariantArray,
)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    /// `agent.fork`.
    Fork,
    /// `agent.change_folder`.
    ChangeFolder,
    /// A conversation copied to another machine: `agent.conversation`, `agent.export_start` and
    /// the `sessions.export_*` and `sessions.import_*` requests.
    Transfer,
    /// The past sessions of a profile: `sessions.older` and `sessions.resume`, and `sessions.list`
    /// for those the daemon reads itself.
    PastSessions,
    /// `sessions.search` and `sessions.lookup`.
    SessionSearch,
    /// A plan mode, whose plan waits for an approval.
    PlanMode,
    /// The plan's usage windows of a profile.
    PlanUsage,
    /// An agent's MCP servers: `agent.mcp_status` and `agent.mcp_reconnect`.
    McpServers,
    /// `agent.mcp_toggle`.
    McpToggle,
    /// `agent.mcp_sign_in` and `agent.mcp_sign_in_callback`.
    McpSignIn,
    /// `mcp.remove`.
    McpRemove,
    /// `agent.reload_skills`.
    ReloadSkills,
    /// `agent.reload_plugins`.
    ReloadPlugins,
    /// `claude.defaults`: the model and the effort a new agent would get.
    Defaults,
    /// Slash commands and skills: `agent.commands` and their changes.
    SlashCommands,
    /// `agent.stop_task`.
    StopTask,
    /// A cost at API prices, per turn and per agent.
    Cost,
    /// `profiles.sign_in`: a sign-in from the app, by a code typed in a browser.
    CodeSignIn,
    /// `profiles.models`: the harness lists its models. The app knows those of a harness without.
    ModelList,
}

/// The models a profile's agents can run on.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct HarnessModels {
    /// In the order the harness lists them.
    pub models: Vec<HarnessModel>,
    /// The model of an agent started without one. `None` when the harness does not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    /// The effort the profile's own settings give every model, over the model's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<Effort>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessModel {
    /// What `agent.start` and `agent.set_model` take.
    pub model: String,
    pub name: String,
    /// Empty for a model without effort levels.
    pub efforts: Vec<Effort>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<Effort>,
}

/// A harness the daemon runs agents in, as its welcome lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessInfo {
    pub kind: HarnessKind,
    pub capabilities: Vec<Capability>,
}

impl HarnessInfo {
    #[must_use]
    pub fn offers(&self, capability: Capability) -> bool {
        self.capabilities.contains(&capability)
    }
}

/// A harness on the daemon's machine, for `machine.harnesses`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineHarness {
    pub kind: HarnessKind,
    pub install: HarnessInstall,
    pub update: HarnessUpdate,
}

/// What the harness's program says of its version, run as the daemon runs it for an agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum HarnessInstall {
    Installed {
        version: HarnessVersion,
    },
    /// It is missing, or gives no version.
    Unknown {
        error: String,
    },
}

impl HarnessInstall {
    #[must_use]
    pub fn version(&self) -> Option<&HarnessVersion> {
        match self {
            Self::Installed { version } => Some(version),
            Self::Unknown { .. } => None,
        }
    }
}

/// Where the update of a harness stands.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum HarnessUpdate {
    /// None ran since the program took its version.
    #[default]
    NotRun,
    Running,
    /// The last one installed the version the program has.
    Updated,
    /// The last one ended well and left the version as it was: the program follows a channel
    /// that has nothing newer, or something else installs it.
    Unchanged {
        /// What the update wrote. Empty once the daemon restarted.
        output: String,
    },
    Failed {
        error: String,
    },
}

/// For `machine.update_harness`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessParams {
    pub harness: HarnessKind,
}
