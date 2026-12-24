use serde::{Deserialize, Deserializer};
use serde_json::Value;
use strum::{Display, EnumString, IntoStaticStr, VariantArray};

use crate::compaction::{Compaction, SummaryChunk};
use crate::config_option::ConfigOptions;
use crate::content::Content;
use crate::ids::{MessageId, SessionId};
use crate::open_word::OpenWord;
use crate::subagent::{SessionMessage, SessionMessageChunk, SubagentUpdate};
use crate::tool_call::ToolCall;
use crate::wire;

/// The key that tells the kinds of updates apart.
const UPDATE: &str = "sessionUpdate";

/// Something happened in a session.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionUpdated {
    pub session_id: SessionId,
    pub update: SessionUpdate,
}

/// An update, by its `sessionUpdate`.
#[derive(Debug, Clone, PartialEq)]
pub enum SessionUpdate {
    /// A piece of a user's message, as a session is loaded.
    UserMessage(Chunk),
    /// A piece of the agent's answer.
    AgentMessage(Chunk),
    /// A piece of the agent's reasoning.
    AgentThought(Chunk),
    /// A call starts.
    ToolCall(ToolCall),
    /// Some fields of a call changed.
    ToolCallUpdate(ToolCall),
    /// The agent's task list, as a whole.
    Plan(Vec<PlanEntry>),
    /// Every slash command, as a whole.
    Commands(Vec<Command>),
    ConfigOptions(ConfigOptions),
    /// The mode in force, by its id, for an agent that tells modes without options.
    CurrentMode(String),
    Usage(UsageUpdate),
    Compaction(Compaction),
    /// A piece of a compaction's summary.
    CompactionSummary(SummaryChunk),
    Subagent(SubagentUpdate),
    SessionMessage(SessionMessage),
    /// A piece of a message between two sessions.
    SessionMessageChunk(SessionMessageChunk),
    /// JSON of a kind this crate does not know, or without a kind, as the agent wrote it.
    Unknown(Value),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, EnumString, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "snake_case")]
enum UpdateKind {
    UserMessageChunk,
    AgentMessageChunk,
    AgentThoughtChunk,
    ToolCall,
    ToolCallUpdate,
    Plan,
    AvailableCommandsUpdate,
    ConfigOptionUpdate,
    CurrentModeUpdate,
    UsageUpdate,
    CompactionUpdate,
    CompactionSummaryChunk,
    SubagentUpdate,
    SessionMessage,
    SessionMessageChunk,
}

/// A piece of a message. Nothing marks the last one.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Chunk {
    pub content: Content,
    /// The message it belongs to, for an agent that tells.
    #[serde(default, deserialize_with = "wire::default_on_error")]
    pub message_id: Option<MessageId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PlanEntry {
    pub content: String,
    #[serde(default, deserialize_with = "wire::default_on_error")]
    pub status: Option<OpenWord<PlanStatus>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, EnumString, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "snake_case")]
pub enum PlanStatus {
    Pending,
    InProgress,
    Completed,
}

/// A slash command, sent as the text of a prompt.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Command {
    /// Without the leading `/`.
    pub name: String,
    #[serde(default, deserialize_with = "wire::default_on_error")]
    pub description: String,
}

/// How full the session's context is, and what the session cost so far.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct UsageUpdate {
    /// Tokens.
    pub used: u64,
    /// The most tokens the context takes.
    pub size: u64,
    #[serde(default, deserialize_with = "wire::default_on_error")]
    pub cost: Option<Cost>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Cost {
    /// Since the session's start.
    pub amount: f64,
    /// An ISO 4217 code such as `USD`, or another unit such as `credits`.
    pub currency: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CurrentMode {
    current_mode_id: String,
}

#[derive(Deserialize)]
struct Plan {
    #[serde(default, deserialize_with = "wire::readable_entries")]
    entries: Vec<PlanEntry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Commands {
    #[serde(default, deserialize_with = "wire::readable_entries")]
    available_commands: Vec<Command>,
}

impl<'de> Deserialize<'de> for SessionUpdate {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        let Some(kind) = wire::word::<UpdateKind>(&value, UPDATE) else {
            return Ok(Self::Unknown(value));
        };
        let read = match kind {
            UpdateKind::UserMessageChunk => Chunk::deserialize(value).map(Self::UserMessage),
            UpdateKind::AgentMessageChunk => Chunk::deserialize(value).map(Self::AgentMessage),
            UpdateKind::AgentThoughtChunk => Chunk::deserialize(value).map(Self::AgentThought),
            UpdateKind::ToolCall => ToolCall::deserialize(value).map(Self::ToolCall),
            UpdateKind::ToolCallUpdate => ToolCall::deserialize(value).map(Self::ToolCallUpdate),
            UpdateKind::Plan => Plan::deserialize(value).map(|plan| Self::Plan(plan.entries)),
            UpdateKind::AvailableCommandsUpdate => {
                Commands::deserialize(value).map(|update| Self::Commands(update.available_commands))
            }
            UpdateKind::ConfigOptionUpdate => {
                ConfigOptions::deserialize(value).map(Self::ConfigOptions)
            }
            UpdateKind::CurrentModeUpdate => {
                CurrentMode::deserialize(value).map(|mode| Self::CurrentMode(mode.current_mode_id))
            }
            UpdateKind::UsageUpdate => UsageUpdate::deserialize(value).map(Self::Usage),
            UpdateKind::CompactionUpdate => Compaction::deserialize(value).map(Self::Compaction),
            UpdateKind::CompactionSummaryChunk => {
                SummaryChunk::deserialize(value).map(Self::CompactionSummary)
            }
            UpdateKind::SubagentUpdate => SubagentUpdate::deserialize(value).map(Self::Subagent),
            UpdateKind::SessionMessage => {
                SessionMessage::deserialize(value).map(Self::SessionMessage)
            }
            UpdateKind::SessionMessageChunk => {
                SessionMessageChunk::deserialize(value).map(Self::SessionMessageChunk)
            }
        };
        read.map_err(|error| serde::de::Error::custom(format!("`{kind}` update: {error}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_kinds_of_updates_are_pinned() {
        let kinds: Vec<&str> = UpdateKind::VARIANTS
            .iter()
            .map(|&kind| kind.into())
            .collect();

        assert_eq!(
            kinds,
            [
                "user_message_chunk",
                "agent_message_chunk",
                "agent_thought_chunk",
                "tool_call",
                "tool_call_update",
                "plan",
                "available_commands_update",
                "config_option_update",
                "current_mode_update",
                "usage_update",
                "compaction_update",
                "compaction_summary_chunk",
                "subagent_update",
                "session_message",
                "session_message_chunk",
            ]
        );
    }
}
