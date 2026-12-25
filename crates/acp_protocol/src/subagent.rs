use serde::Deserialize;
use strum::{Display, EnumString, IntoStaticStr, VariantArray};

use crate::content::Content;
use crate::ids::{MessageId, SessionId};
use crate::open_word::OpenWord;
use crate::patch::{self, Patch};
use crate::wire;

/// A session started another one for a part of its work: a subagent, whose updates and requests
/// name their own session. The first update of an id tells that the subagent exists, and the next
/// ones change it. The session that tells the update is the one that started it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentUpdate {
    /// The subagent's own.
    pub session_id: SessionId,
    #[serde(default)]
    pub title: Patch<String>,
    /// What it is for.
    #[serde(default)]
    pub description: Patch<String>,
    #[serde(default)]
    pub capabilities: Patch<SubagentCapabilities>,
    #[serde(default)]
    pub state: Patch<SubagentState>,
}

/// What the client may do to a subagent. Each update of it replaces the last one as a whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(default)]
pub struct SubagentCapabilities {
    /// [`ClientMessage::cancel`](crate::ClientMessage::cancel) with the subagent's session stops
    /// its work, and that of no other.
    #[serde(deserialize_with = "wire::is_object")]
    pub cancel: bool,
}

/// What a subagent does now. One that is idle can work again.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentState {
    pub state: OpenWord<SubagentActivity>,
    /// Why an idle one stopped.
    #[serde(default, deserialize_with = "wire::default_on_error")]
    pub stop_reason: Option<OpenWord<SubagentStop>>,
    #[serde(default, deserialize_with = "wire::default_on_error")]
    pub error: Option<SubagentError>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, EnumString, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "snake_case")]
pub enum SubagentActivity {
    Running,
    /// It waits for the user.
    RequiresAction,
    Idle,
    /// The agent cannot tell.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, EnumString, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "snake_case")]
pub enum SubagentStop {
    EndTurn,
    MaxTokens,
    MaxTurnRequests,
    Refusal,
    Cancelled,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SubagentError {
    pub message: String,
}

/// A message from one session to another, such as the work a subagent is given. Both sessions can
/// tell it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionMessage {
    #[serde(rename = "messageId")]
    pub id: MessageId,
    #[serde(default, rename = "recipientSessionId")]
    pub to: Patch<SessionId>,
    /// The whole message, in place of the pieces told so far.
    #[serde(default, deserialize_with = "patch::entries")]
    pub content: Patch<Vec<Content>>,
}

/// A piece of a [`SessionMessage`], which can come before the message says who it is for.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionMessageChunk {
    pub message_id: MessageId,
    pub content: Content,
}
