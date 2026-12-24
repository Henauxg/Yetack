use std::time::{Duration, SystemTime};

use serde::{Deserialize, Deserializer};
use serde_json::Value;
use strum::{Display, EnumString, IntoStaticStr, VariantArray};

use crate::ids::TurnId;
use crate::open_word::OpenWord;
use crate::parse_error::ParseError;
use crate::thread_item::ThreadItem;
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

/// A page of the answer to `thread/turns/list`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnList {
    #[serde(rename = "data")]
    pub turns: Vec<PastTurn>,
    /// Asks for the next page. `None` on the last one.
    pub next_cursor: Option<String>,
}

/// A turn read back, with its items.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PastTurn {
    #[serde(flatten)]
    pub turn: Turn,
    pub items: Vec<PastItem>,
    /// To the second, as is its end.
    #[serde(default, deserialize_with = "wire::optional_unix_seconds")]
    pub started_at: Option<SystemTime>,
    #[serde(default, deserialize_with = "wire::optional_unix_seconds")]
    pub completed_at: Option<SystemTime>,
}

/// An item read back. One that does not read as its type is a [`ThreadItem::Unknown`]: an older
/// Codex may have written it.
#[derive(Debug, Clone, PartialEq)]
pub struct PastItem {
    /// When it ended, `None` when Codex does not know.
    pub completed_at: Option<SystemTime>,
    pub item: ThreadItem,
}

impl<'de> Deserialize<'de> for PastItem {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Times {
            #[serde(rename = "completedAtMs", deserialize_with = "wire::unix_milliseconds")]
            completed_at: SystemTime,
        }

        let value = Value::deserialize(deserializer)?;
        let completed_at = Times::deserialize(&value)
            .ok()
            .map(|times| times.completed_at);
        let item = ThreadItem::deserialize(&value).unwrap_or(ThreadItem::Unknown(value));
        Ok(Self { completed_at, item })
    }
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

impl TryFrom<Value> for TurnList {
    type Error = ParseError;

    fn try_from(answer: Value) -> Result<Self, ParseError> {
        wire::read_answer(answer, "thread/turns/list")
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
