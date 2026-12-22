use std::time::Duration;

use serde::{Deserialize, Deserializer};
use serde_json::Value;
use strum::{Display, EnumString, IntoStaticStr, VariantArray};

use crate::ids::TurnId;
use crate::open_word::OpenWord;
use crate::parse_error::ParseError;
use crate::wire;

/// A turn. Its items come in messages of their own.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Turn {
    pub id: TurnId,
    pub status: OpenWord<TurnStatus>,
    #[serde(default, deserialize_with = "wire::default_on_error")]
    pub error: Option<TurnError>,
    #[serde(
        default,
        rename = "durationMs",
        deserialize_with = "milliseconds_or_none"
    )]
    pub duration: Option<Duration>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, EnumString, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "camelCase")]
pub enum TurnStatus {
    InProgress,
    Completed,
    Interrupted,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnError {
    pub message: String,
    pub additional_details: Option<String>,
    #[serde(
        default,
        rename = "codexErrorInfo",
        deserialize_with = "optional_error_kind"
    )]
    pub kind: Option<OpenWord<ErrorKind>>,
}

/// The failures the daemon tells apart. The others keep Codex's word.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, EnumString, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "camelCase")]
pub enum ErrorKind {
    /// Codex has no valid login.
    Unauthorized,
    /// The plan's limit is reached.
    UsageLimitExceeded,
    RateLimitExceeded,
    ContextWindowExceeded,
    /// The turn takes no steering, as a review or a compaction.
    ActiveTurnNotSteerable,
}

/// The answer to `turn/start`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct TurnAnswer {
    pub turn: Turn,
}

/// The answer to `turn/steer`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SteerAnswer {
    pub turn_id: TurnId,
}

impl TryFrom<Value> for TurnAnswer {
    type Error = ParseError;

    fn try_from(answer: Value) -> Result<Self, ParseError> {
        wire::read_answer(answer, "turn/start")
    }
}

impl TryFrom<Value> for SteerAnswer {
    type Error = ParseError;

    fn try_from(answer: Value) -> Result<Self, ParseError> {
        wire::read_answer(answer, "turn/steer")
    }
}

/// Reads a value that is `null` or not a number of milliseconds as `None`.
fn milliseconds_or_none<'de, D>(deserializer: D) -> Result<Option<Duration>, D::Error>
where
    D: Deserializer<'de>,
{
    let milliseconds: Option<u64> = wire::default_on_error(deserializer)?;
    Ok(milliseconds.map(Duration::from_millis))
}

/// Reads the kind of an error: a word, or an object whose one key is the word and whose value
/// holds details. Anything else reads as `None`.
fn optional_error_kind<'de, D>(deserializer: D) -> Result<Option<OpenWord<ErrorKind>>, D::Error>
where
    D: Deserializer<'de>,
{
    let word = match Value::deserialize(deserializer)? {
        Value::String(word) => Some(word),
        Value::Object(fields) => fields.into_iter().next().map(|(word, _)| word),
        _ => None,
    };
    Ok(word.map(|word| {
        let Ok(kind) = word.parse::<OpenWord<ErrorKind>>();
        kind
    }))
}
