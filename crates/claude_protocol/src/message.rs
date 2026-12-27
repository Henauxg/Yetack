use serde::Deserialize;
use serde_json::Value;
use strum::{Display, EnumString, IntoStaticStr, VariantArray};

use crate::content_block::ContentBlock;
use crate::ids::{MessageUuid, SessionId, TaskId, ToolUseId};
use crate::open_word::OpenWord;
use crate::{content_block, wire};

const ATTACHMENT: &str = "attachment";
const QUEUED_COMMAND: &str = "queued_command";
const ORIGIN: &str = "origin";

/// An `assistant` line: one step of Claude's answer, often one content block.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct AssistantMessage {
    pub message: AssistantBody,
    /// Set on the lines of a subagent: the tool call that started it.
    pub parent_tool_use_id: Option<ToolUseId>,
    /// Why the API call failed, such as `rate_limit` or `authentication_failed`.
    pub error: Option<String>,
    pub session_id: Option<SessionId>,
    pub uuid: Option<MessageUuid>,
    /// When Claude Code wrote the line, as [`crate::line_time_millis`] reads it. `None` when it
    /// is no string, so the line's text still shows.
    #[serde(default, deserialize_with = "wire::default_on_error")]
    pub timestamp: Option<String>,
}

/// The API message inside an `assistant` line.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct AssistantBody {
    pub model: Option<String>,
    pub content: Vec<ContentBlock>,
    pub stop_reason: Option<String>,
    /// The usage of this API call, so the context size Claude saw.
    pub usage: Option<Usage>,
}

/// A `user` line: a prompt Claude Code replays, tool results, or a message Claude Code writes
/// itself.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct UserMessage {
    pub message: UserBody,
    /// Set on the lines of a subagent: the tool call that started it.
    pub parent_tool_use_id: Option<ToolUseId>,
    /// A prompt echoed by `--replay-user-messages`, which shows Claude Code took it.
    #[serde(default, rename = "isReplay")]
    pub is_replay: bool,
    /// Who wrote the message. A prompt the user typed has none, or the kind `human`. An origin
    /// that does not read, such as one without a `kind`, reads as `None`.
    #[serde(default, deserialize_with = "wire::default_on_error")]
    pub origin: Option<MessageOrigin>,
    /// Context Claude Code adds for Claude, such as a skill's instructions or the summary after a
    /// compaction. A session file marks the same lines `isMeta`, or the summary
    /// `isCompactSummary`. `false` when it does not read.
    #[serde(
        default,
        rename = "isSynthetic",
        deserialize_with = "wire::default_on_error"
    )]
    pub is_synthetic: bool,
    /// Claude Code's own record of the tool's result, richer than the content block: a string,
    /// or an object whose shape depends on the tool. Session files name it `toolUseResult`.
    #[serde(alias = "toolUseResult")]
    pub tool_use_result: Option<Value>,
    pub session_id: Option<SessionId>,
    pub uuid: Option<MessageUuid>,
    /// When Claude Code wrote the line, as [`crate::line_time_millis`] reads it. `None` when it
    /// is no string, so the line still reads.
    #[serde(default, deserialize_with = "wire::default_on_error")]
    pub timestamp: Option<String>,
}

/// The `origin` of a `user` line.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageOrigin {
    pub kind: OpenWord<OriginKind>,
    /// The task of the subagent that sent the message.
    #[serde(default, deserialize_with = "wire::default_on_error")]
    pub sender_task_id: Option<TaskId>,
    /// The report a subagent handed back, without what Claude Code wraps it in for Claude.
    #[serde(default, deserialize_with = "wire::default_on_error")]
    pub handback_report_text: Option<String>,
}

impl MessageOrigin {
    /// Whether the user typed the message, rather than Claude Code writing it.
    #[must_use]
    pub fn is_human(&self) -> bool {
        self.kind == OpenWord::Known(OriginKind::Human)
    }

    /// The origin of a message that Claude got in the middle of a turn. A session file holds such
    /// a message as an `attachment` line instead of a `user` line.
    #[must_use]
    pub fn from_queued_message(line: &Value) -> Option<Self> {
        let attachment = line.get(ATTACHMENT)?;
        if attachment.get(wire::TYPE)?.as_str()? != QUEUED_COMMAND {
            return None;
        }
        Self::deserialize(attachment.get(ORIGIN)?).ok()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, EnumString, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum OriginKind {
    Human,
    /// A background task ended: the text holds a `<task-notification>`.
    TaskNotification,
    /// Another Claude session sent the message, such as a subagent's report.
    Peer,
}

/// The text of the `user` line Claude Code writes when the user interrupts a turn. The line has
/// no origin, and the `result` line that follows ends the turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, EnumString, IntoStaticStr, VariantArray)]
pub enum InterruptNotice {
    #[strum(serialize = "[Request interrupted by user]")]
    Interrupted,
    /// The interrupt stopped a tool call.
    #[strum(serialize = "[Request interrupted by user for tool use]")]
    InterruptedForToolUse,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct UserBody {
    /// Text content is read as one text block.
    #[serde(deserialize_with = "content_block::text_or_blocks")]
    pub content: Vec<ContentBlock>,
}

/// Tokens of an API call, or of a whole turn in a `result` line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(default)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_creation_input_tokens: u64,
    pub cache_read_input_tokens: u64,
}

/// A `stream_event` line, sent with `--include-partial-messages`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct StreamEvent {
    /// The raw event of the Anthropic API's stream, such as a `content_block_delta`.
    pub event: Value,
    /// Set on the lines of a subagent: the tool call that started it.
    pub parent_tool_use_id: Option<ToolUseId>,
    pub session_id: Option<SessionId>,
    pub uuid: Option<MessageUuid>,
}
