use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::parse_error::ParseError;
use crate::wire;

/// How long a model thinks, such as `medium`. Each model advertises its own words.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ReasoningEffort(String);

impl ReasoningEffort {
    #[must_use]
    pub fn new(raw: String) -> Self {
        Self(raw)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A page of the answer to `model/list`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelList {
    #[serde(rename = "data")]
    pub models: Vec<Model>,
    /// Asks for the next page. `None` on the last one.
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Model {
    /// What a thread or a turn takes as its model.
    pub model: String,
    pub display_name: String,
    pub description: String,
    /// Codex does not offer it in its own list.
    #[serde(default)]
    pub hidden: bool,
    /// The model a thread gets when it names none.
    pub is_default: bool,
    pub default_reasoning_effort: ReasoningEffort,
    pub supported_reasoning_efforts: Vec<EffortOption>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EffortOption {
    pub reasoning_effort: ReasoningEffort,
    pub description: String,
}

impl TryFrom<Value> for ModelList {
    type Error = ParseError;

    fn try_from(answer: Value) -> Result<Self, ParseError> {
        wire::read_answer(answer, "model/list")
    }
}
