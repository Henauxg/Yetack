use serde::Deserialize;
use serde_json::Value;

use crate::model::ReasoningEffort;
use crate::parse_error::ParseError;
use crate::wire;

/// The answer to `config/read`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ConfigAnswer {
    pub config: Config,
}

/// The user's settings, under their names in `config.toml`. `None` for one that is not set.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct Config {
    pub model: Option<String>,
    pub model_reasoning_effort: Option<ReasoningEffort>,
}

impl TryFrom<Value> for ConfigAnswer {
    type Error = ParseError;

    fn try_from(answer: Value) -> Result<Self, ParseError> {
        wire::read_answer(answer, "config/read")
    }
}
