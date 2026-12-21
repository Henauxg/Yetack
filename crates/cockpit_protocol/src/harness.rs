//! The programs the daemon runs agents in, and what the app may offer for each.

use serde::{Deserialize, Serialize};
use strum::VariantArray;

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
    /// The past sessions of a folder: `sessions.list`, `sessions.older`, `sessions.lookup` and
    /// `sessions.resume`.
    PastSessions,
    /// `sessions.search`.
    SessionSearch,
    /// A plan mode, whose plan waits for an approval.
    PlanMode,
    /// The plan's usage windows of a profile.
    PlanUsage,
    /// An agent's MCP servers: `agent.mcp_status`, `agent.mcp_toggle` and `agent.mcp_reconnect`.
    McpServers,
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
