use std::path::PathBuf;

use serde::Deserialize;
use serde_json::Value;

use crate::ids::ThreadId;
use crate::model::ReasoningEffort;
use crate::parse_error::ParseError;
use crate::wire;

/// The answer to `initialize`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeAnswer {
    /// Holds Codex's version, which nothing else gives.
    pub user_agent: String,
    /// The config folder Codex uses.
    pub codex_home: PathBuf,
}

/// The answer to `thread/start`, `thread/resume` and `thread/fork`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadAnswer {
    pub thread: Thread,
    pub model: String,
    pub reasoning_effort: Option<ReasoningEffort>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Thread {
    pub id: ThreadId,
    /// `None` for a thread nobody named.
    pub name: Option<String>,
    /// Set for a subagent's thread.
    pub parent_thread_id: Option<ThreadId>,
    /// The name Codex gives a subagent.
    pub agent_nickname: Option<String>,
    pub agent_role: Option<String>,
}

impl TryFrom<Value> for InitializeAnswer {
    type Error = ParseError;

    fn try_from(answer: Value) -> Result<Self, ParseError> {
        wire::read_answer(answer, "initialize")
    }
}

impl TryFrom<Value> for ThreadAnswer {
    type Error = ParseError;

    fn try_from(answer: Value) -> Result<Self, ParseError> {
        wire::read_answer(answer, "thread/start")
    }
}
