use std::path::PathBuf;
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use serde_json::Value;
use strum::{Display, EnumString, IntoStaticStr, VariantArray};

use crate::ids::{ItemId, PromptTag, ThreadId};
use crate::open_word::OpenWord;
use crate::wire;

/// An element of a thread, by its `type`. A finished item replaces the one that started.
#[derive(Debug, Clone, PartialEq)]
pub enum ThreadItem {
    UserMessage(UserMessage),
    AgentMessage(AgentMessage),
    Reasoning(Reasoning),
    CommandExecution(CommandRun),
    FileChange(FileChanges),
    McpToolCall(McpCall),
    WebSearch(WebSearch),
    CollabAgentToolCall(CollabCall),
    SubAgentActivity(SubagentActivity),
    /// Codex compacted the thread.
    ContextCompaction,
    /// JSON of a type this crate does not know, or without a type, as Codex wrote it.
    Unknown(Value),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, EnumString, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "camelCase")]
enum ItemType {
    UserMessage,
    AgentMessage,
    Reasoning,
    CommandExecution,
    FileChange,
    McpToolCall,
    WebSearch,
    CollabAgentToolCall,
    SubAgentActivity,
    ContextCompaction,
}

impl<'de> Deserialize<'de> for ThreadItem {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        fn read<T: DeserializeOwned, E: serde::de::Error>(
            value: Value,
            item_type: ItemType,
        ) -> Result<T, E> {
            T::deserialize(value).map_err(|error| E::custom(format!("`{item_type}` item: {error}")))
        }

        let value = Value::deserialize(deserializer)?;
        let Some(item_type) = wire::word::<ItemType>(&value, wire::TYPE) else {
            return Ok(Self::Unknown(value));
        };
        match item_type {
            ItemType::UserMessage => read(value, item_type).map(Self::UserMessage),
            ItemType::AgentMessage => read(value, item_type).map(Self::AgentMessage),
            ItemType::Reasoning => read(value, item_type).map(Self::Reasoning),
            ItemType::CommandExecution => read(value, item_type).map(Self::CommandExecution),
            ItemType::FileChange => read(value, item_type).map(Self::FileChange),
            ItemType::McpToolCall => read(value, item_type).map(Self::McpToolCall),
            ItemType::WebSearch => read(value, item_type).map(Self::WebSearch),
            ItemType::CollabAgentToolCall => read(value, item_type).map(Self::CollabAgentToolCall),
            ItemType::SubAgentActivity => read(value, item_type).map(Self::SubAgentActivity),
            ItemType::ContextCompaction => Ok(Self::ContextCompaction),
        }
    }
}

/// A prompt, once the agent reads it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserMessage {
    pub id: ItemId,
    /// The tag the caller gave the prompt.
    #[serde(rename = "clientId")]
    pub tag: Option<PromptTag>,
    pub content: Vec<UserContent>,
}

/// A part of a prompt, as Codex repeats it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum UserContent {
    Text {
        text: String,
    },
    Image {
        /// A `data:` address holds the image. `None` for one Codex keeps as a file.
        url: Option<String>,
    },
    /// Another kind of part, such as an image file or a skill.
    #[serde(other)]
    Other,
}

/// What the agent says, in Markdown.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AgentMessage {
    pub id: ItemId,
    pub text: String,
}

/// What the agent thinks.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Reasoning {
    pub id: ItemId,
    #[serde(default)]
    pub summary: Vec<String>,
    /// The reasoning itself, which most providers keep to themselves.
    #[serde(default)]
    pub content: Vec<String>,
}

/// How a command, a change of files or an MCP call stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, EnumString, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "camelCase")]
pub enum ItemStatus {
    InProgress,
    Completed,
    Failed,
    /// An approval was denied.
    Declined,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandRun {
    pub id: ItemId,
    pub command: String,
    pub cwd: PathBuf,
    /// What Codex reads from the command's text: one action per command of a pipeline.
    pub command_actions: Vec<CommandAction>,
    pub status: OpenWord<ItemStatus>,
    pub exit_code: Option<i32>,
    /// Its standard output and error together.
    pub aggregated_output: Option<String>,
    #[serde(
        default,
        rename = "durationMs",
        deserialize_with = "wire::optional_milliseconds"
    )]
    pub duration: Option<Duration>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum CommandAction {
    Read {
        path: PathBuf,
    },
    ListFiles,
    Search,
    /// Any other command, or a kind of action this crate does not know.
    #[serde(other)]
    Other,
}

/// A change of one or more files.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FileChanges {
    pub id: ItemId,
    pub changes: Vec<FileChange>,
    pub status: OpenWord<ItemStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FileChange {
    pub path: PathBuf,
    pub kind: ChangeKind,
    pub diff: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ChangeKind {
    Add,
    Delete,
    Update {
        /// The file's new path, when the change moves it.
        move_path: Option<PathBuf>,
    },
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpCall {
    pub id: ItemId,
    pub server: String,
    pub tool: String,
    pub arguments: Value,
    pub status: OpenWord<ItemStatus>,
    pub result: Option<McpCallResult>,
    pub error: Option<McpCallError>,
    #[serde(
        default,
        rename = "durationMs",
        deserialize_with = "wire::optional_milliseconds"
    )]
    pub duration: Option<Duration>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct McpCallResult {
    /// Content blocks as the MCP server wrote them.
    pub content: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct McpCallError {
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct WebSearch {
    pub id: ItemId,
    /// Empty until the search ends.
    pub query: String,
    pub action: Option<WebSearchAction>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum WebSearchAction {
    Search {
        query: Option<String>,
        #[serde(default, deserialize_with = "wire::null_as_default")]
        queries: Vec<String>,
    },
    OpenPage {
        url: Option<String>,
    },
    FindInPage {
        url: Option<String>,
        pattern: Option<String>,
    },
    #[serde(other)]
    Other,
}

/// The agent starts a subagent, or acts on one.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CollabCall {
    pub id: ItemId,
    pub tool: OpenWord<CollabTool>,
    /// The subagents' threads. For a start, the new one, once it exists.
    pub receiver_thread_ids: Vec<ThreadId>,
    pub prompt: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, EnumString, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "camelCase")]
pub enum CollabTool {
    SpawnAgent,
    SendInput,
    ResumeAgent,
    Wait,
    CloseAgent,
    SendMessage,
    FollowupTask,
    InterruptAgent,
    ListAgents,
}

/// A subagent starts or ends.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentActivity {
    pub id: ItemId,
    pub agent_thread_id: ThreadId,
    pub kind: OpenWord<SubagentActivityKind>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, EnumString, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "camelCase")]
pub enum SubagentActivityKind {
    Started,
    Interacted,
    Interrupted,
    Completed,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn item_types_are_pinned() {
        let words: Vec<&str> = ItemType::VARIANTS.iter().map(|&word| word.into()).collect();
        assert_eq!(
            words,
            [
                "userMessage",
                "agentMessage",
                "reasoning",
                "commandExecution",
                "fileChange",
                "mcpToolCall",
                "webSearch",
                "collabAgentToolCall",
                "subAgentActivity",
                "contextCompaction",
            ]
        );
    }
}
