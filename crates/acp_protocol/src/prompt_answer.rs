use serde::Deserialize;
use serde_json::Value;
use strum::{Display, EnumString, IntoStaticStr, VariantArray};

use crate::open_word::OpenWord;
use crate::parse_error::ParseError;
use crate::wire;

/// The answer to `session/prompt`, which ends the turn.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PromptAnswer {
    /// `None` when the agent does not say, against the protocol.
    #[serde(deserialize_with = "wire::default_on_error")]
    pub stop_reason: Option<OpenWord<StopReason>>,
    /// What the turn used. The protocol's schema no longer has it, and several agents tell it.
    #[serde(deserialize_with = "wire::default_on_error")]
    pub usage: Option<TokenCounts>,
}

/// Why a turn ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, EnumString, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "snake_case")]
pub enum StopReason {
    EndTurn,
    /// The model reached the most tokens it may write.
    MaxTokens,
    /// The turn reached the most requests to the model.
    MaxTurnRequests,
    /// The agent refuses to go on.
    Refusal,
    /// The client stopped it.
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TokenCounts {
    #[serde(deserialize_with = "wire::default_on_error")]
    pub input_tokens: u64,
    #[serde(deserialize_with = "wire::default_on_error")]
    pub output_tokens: u64,
    #[serde(deserialize_with = "wire::default_on_error")]
    pub cached_read_tokens: u64,
    #[serde(deserialize_with = "wire::default_on_error")]
    pub cached_write_tokens: u64,
}

impl TryFrom<Value> for PromptAnswer {
    type Error = ParseError;

    fn try_from(answer: Value) -> Result<Self, ParseError> {
        if answer.is_null() {
            return Ok(Self::default());
        }
        wire::read_answer(answer, "session/prompt")
    }
}
