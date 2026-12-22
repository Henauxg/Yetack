use serde::Deserialize;
use serde_json::Value;

use crate::ids::{ThreadId, TurnId};
use crate::wire;

/// An MCP server asks the user something, or Codex asks whether one of its tools may run.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Elicitation {
    pub thread_id: ThreadId,
    pub turn_id: Option<TurnId>,
    pub server_name: String,
    pub message: String,
    /// Set when Codex asks whether a tool of the server may run. It does not name the call's item,
    /// which started just before.
    #[serde(default, rename = "_meta", deserialize_with = "wire::default_on_error")]
    pub tool: Option<McpToolApproval>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct McpToolApproval {
    #[serde(rename = "tool_name")]
    pub name: String,
    #[serde(rename = "tool_params")]
    pub arguments: Value,
}
