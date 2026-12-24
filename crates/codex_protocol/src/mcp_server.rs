use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;
use strum::{Display, EnumString, IntoStaticStr, VariantArray};

use crate::ids::ThreadId;
use crate::open_word::OpenWord;
use crate::parse_error::ParseError;
use crate::wire;

/// A page of the answer to `mcpServerStatus/list`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerList {
    #[serde(rename = "data")]
    pub servers: Vec<McpServerStatus>,
    /// Asks for the next page. `None` on the last one.
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerStatus {
    pub name: String,
    /// `None` for a server the thread has not looked at yet.
    pub runtime_status: Option<OpenWord<McpRuntimeStatus>>,
    pub auth_status: Option<OpenWord<McpAuthStatus>>,
    /// The address of a server reached over HTTP. An older Codex gives its origin alone.
    pub http_url: Option<String>,
    pub http_origin: Option<String>,
    /// What a connected server says of itself.
    pub server_info: Option<McpServerInfo>,
    /// The tools by their name.
    #[serde(default, deserialize_with = "wire::null_as_default")]
    pub tools: BTreeMap<String, McpTool>,
    /// Why Codex could not read the tools, which can hold a whole web page.
    pub tools_error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, EnumString, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "camelCase")]
pub enum McpRuntimeStatus {
    NotStarted,
    Starting,
    Connected,
    AuthenticationRequired,
    Failed,
    Cancelled,
    /// Turned off in Codex's settings.
    Disabled,
}

/// How Codex signs in to a server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, EnumString, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "camelCase")]
pub enum McpAuthStatus {
    Unknown,
    /// The server takes no sign-in, as a program on the same machine.
    Unsupported,
    NotLoggedIn,
    BearerToken,
    OAuth,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct McpServerInfo {
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct McpTool {
    pub description: Option<String>,
    #[serde(default, deserialize_with = "wire::default_on_error")]
    pub annotations: McpToolHints,
}

/// What a server says a tool does. `None` for what it does not say.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpToolHints {
    pub read_only_hint: Option<bool>,
    pub destructive_hint: Option<bool>,
    pub open_world_hint: Option<bool>,
}

/// A server starts, or its start ends.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpStartup {
    /// `None` for a server no thread started.
    pub thread_id: Option<ThreadId>,
    pub name: String,
    pub status: OpenWord<McpStartupStatus>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, EnumString, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "camelCase")]
pub enum McpStartupStatus {
    Starting,
    Ready,
    Failed,
    Cancelled,
}

impl TryFrom<Value> for McpServerList {
    type Error = ParseError;

    fn try_from(answer: Value) -> Result<Self, ParseError> {
        wire::read_answer(answer, "mcpServerStatus/list")
    }
}
