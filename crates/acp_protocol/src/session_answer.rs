use serde::Deserialize;
use serde_json::Value;

use crate::config_option::{ConfigOption, ModeState, ModelState};
use crate::ids::SessionId;
use crate::parse_error::ParseError;
use crate::wire;

/// The answer to `session/new`, `session/resume`, `session/load` and `session/fork`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SessionAnswer {
    /// Set for a new session and a fork alone.
    pub session_id: Option<SessionId>,
    #[serde(deserialize_with = "wire::readable_entries")]
    pub config_options: Vec<ConfigOption>,
    #[serde(deserialize_with = "wire::default_on_error")]
    pub models: Option<ModelState>,
    #[serde(deserialize_with = "wire::default_on_error")]
    pub modes: Option<ModeState>,
}

impl TryFrom<Value> for SessionAnswer {
    type Error = ParseError;

    /// `null` is an empty answer, which some agents give to `session/load`.
    fn try_from(answer: Value) -> Result<Self, ParseError> {
        if answer.is_null() {
            return Ok(Self::default());
        }
        wire::read_answer(answer, "session/new")
    }
}
