use std::path::PathBuf;

use serde::Deserialize;
use serde_json::Value;

use crate::ids::SessionId;
use crate::parse_error::ParseError;
use crate::wire;

/// A page of the answer to `session/list`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SessionList {
    #[serde(deserialize_with = "wire::readable_entries")]
    pub sessions: Vec<ListedSession>,
    /// Asks for the next page. Some agents give one with the last page too, and then an empty
    /// page.
    #[serde(deserialize_with = "wire::default_on_error")]
    pub next_cursor: Option<String>,
}

/// A session the agent keeps, whichever program opened it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListedSession {
    pub session_id: SessionId,
    pub cwd: PathBuf,
    #[serde(default, deserialize_with = "wire::default_on_error")]
    pub title: Option<String>,
    /// In ISO 8601.
    #[serde(default, deserialize_with = "wire::default_on_error")]
    pub updated_at: Option<String>,
}

impl TryFrom<Value> for SessionList {
    type Error = ParseError;

    fn try_from(answer: Value) -> Result<Self, ParseError> {
        wire::read_answer(answer, "session/list")
    }
}
