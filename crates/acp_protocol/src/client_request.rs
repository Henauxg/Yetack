use std::path::PathBuf;

use serde::Serialize;

use crate::ids::{ConfigId, SessionId};
use crate::initialize::PROTOCOL_VERSION;

/// A request to the agent. Each says the type its answer reads as.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "method", content = "params")]
pub enum ClientRequest {
    /// The first request. Answered by [`InitializeAnswer`](crate::InitializeAnswer).
    #[serde(rename = "initialize")]
    Initialize(InitializeParams),
    /// Answered by [`SessionAnswer`](crate::SessionAnswer), as are a resume, a load and a
    /// fork.
    #[serde(rename = "session/new")]
    SessionNew(SessionNew),
    /// Takes a session up again, for an agent whose
    /// [`SessionCapabilities`](crate::SessionCapabilities) say so.
    #[serde(rename = "session/resume")]
    SessionResume(SessionRef),
    /// The same, for an agent whose [`AgentCapabilities`](crate::AgentCapabilities) say so. The
    /// agent repeats the conversation before it answers.
    #[serde(rename = "session/load")]
    SessionLoad(SessionRef),
    /// Copies a session into a new one, for an agent whose
    /// [`SessionCapabilities`](crate::SessionCapabilities) say so. The agent does not repeat the
    /// conversation.
    #[serde(rename = "session/fork")]
    SessionFork(SessionRef),
    /// Ends the work of a session, for an agent whose
    /// [`SessionCapabilities`](crate::SessionCapabilities) say so. opencode ends that of one
    /// subagent when it gets the subagent's session. Answered by an empty object.
    #[serde(rename = "session/close")]
    SessionClose(SessionClose),
    /// The sessions the agent keeps, for one whose
    /// [`SessionCapabilities`](crate::SessionCapabilities) say so. Answered by
    /// [`SessionList`](crate::SessionList).
    #[serde(rename = "session/list")]
    SessionList(SessionListParams),
    /// Answered by [`PromptAnswer`](crate::PromptAnswer), once the turn ends.
    #[serde(rename = "session/prompt")]
    Prompt(PromptParams),
    /// Answered by [`ConfigOptions`](crate::ConfigOptions).
    #[serde(rename = "session/set_config_option")]
    SetOption(OptionChoice),
    /// For an agent whose [`SessionCapabilities`](crate::SessionCapabilities) say so. Answered by
    /// an object the daemon does not read.
    #[serde(rename = "session/set_title")]
    SetTitle(SessionTitle),
    /// Changes a [`ModeState`](crate::ModeState). Answered by an empty object.
    #[serde(rename = "session/set_mode")]
    SetMode(ModeChoice),
    /// Changes a [`ModelState`](crate::ModelState). Answered by an empty object.
    #[serde(rename = "session/set_model")]
    SetModel(ModelChoice),
}

/// The client's name and version. It offers the agent no file system and no terminal, and says
/// that it shows forms, compactions and subagents, and reads options that are on or off.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeParams {
    protocol_version: u16,
    client_capabilities: ClientCapabilities,
    client_info: ClientInfo,
}

/// The program that talks to the agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClientInfo {
    pub name: String,
    pub title: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct ClientCapabilities {
    fs: FileSystem,
    terminal: bool,
    session: SessionFeatures,
    elicitation: QuestionFeatures,
    subagents: Feature,
    #[serde(rename = "_meta")]
    extensions: Extensions,
}

/// What the client reads of a session beyond the protocol's core. An empty object turns a feature
/// on.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionFeatures {
    compaction: Feature,
    config_options: OptionFeatures,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
struct OptionFeatures {
    boolean: Feature,
}

/// The questions the client shows: a form, and no address to open.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
struct QuestionFeatures {
    form: Feature,
}

/// What the client reads beyond the protocol. A program that does not know a key ignores it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Extensions {
    /// opencode tells of its subagents, as a [`ChildUpdate`](crate::ChildUpdate).
    #[serde(rename = "opencode/child-session-updates")]
    opencode_child_updates: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
struct Feature {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct FileSystem {
    read_text_file: bool,
    write_text_file: bool,
}

impl InitializeParams {
    #[must_use]
    pub fn new(client_info: ClientInfo) -> Self {
        Self {
            protocol_version: PROTOCOL_VERSION,
            client_capabilities: ClientCapabilities {
                fs: FileSystem {
                    read_text_file: false,
                    write_text_file: false,
                },
                terminal: false,
                session: SessionFeatures::default(),
                elicitation: QuestionFeatures::default(),
                subagents: Feature::default(),
                extensions: Extensions {
                    opencode_child_updates: true,
                },
            },
            client_info,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionNew {
    /// Absolute.
    pub cwd: PathBuf,
    pub mcp_servers: Vec<McpServer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionRef {
    pub session_id: SessionId,
    /// The session's own, absolute.
    pub cwd: PathBuf,
    pub mcp_servers: Vec<McpServer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionClose {
    pub session_id: SessionId,
}

/// The page after the one that gave `cursor`, or the first.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct SessionListParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

/// An MCP server the agent starts and talks to over its stdin and stdout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct McpServer {
    pub name: String,
    /// An absolute path.
    pub command: String,
    pub args: Vec<String>,
    pub env: Vec<EnvVariable>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EnvVariable {
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptParams {
    pub session_id: SessionId,
    pub prompt: Vec<PromptPart>,
}

/// A part of a prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum PromptPart {
    Text {
        text: String,
    },
    /// Only for an agent whose [`PromptCapabilities`](crate::PromptCapabilities) take images.
    Image {
        /// In base64.
        data: String,
        mime_type: String,
    },
}

/// A new value of an option of the session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OptionChoice {
    pub session_id: SessionId,
    #[serde(rename = "configId")]
    pub option: ConfigId,
    #[serde(flatten)]
    pub value: ChosenValue,
}

/// What an option gets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum ChosenValue {
    /// One of the values the option lists.
    Value { value: String },
    Switch {
        #[serde(rename = "type")]
        kind: SwitchType,
        value: bool,
    },
}

/// Tells the agent that the value is on or off, and no value's id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SwitchType {
    Boolean,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModeChoice {
    pub session_id: SessionId,
    #[serde(rename = "modeId")]
    pub mode: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionTitle {
    pub session_id: SessionId,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelChoice {
    pub session_id: SessionId,
    #[serde(rename = "modelId")]
    pub model: String,
}
