use std::path::PathBuf;
use std::time::SystemTime;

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

/// A page of the answer to `thread/list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadList {
    pub threads: Vec<ListedThread>,
    /// How many others are not as Codex lists them. They hide none of the threads.
    pub unreadable: usize,
    /// Asks for the next page. `None` on the last one.
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListedThread {
    pub id: ThreadId,
    /// `None` for a thread nobody named.
    pub name: Option<String>,
    /// The start of the conversation, most often its first prompt.
    #[serde(default)]
    pub preview: String,
    /// The folder the thread started in, even when it was resumed in another one since.
    pub cwd: PathBuf,
    #[serde(default, deserialize_with = "wire::optional_unix_seconds")]
    pub updated_at: Option<SystemTime>,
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

impl TryFrom<Value> for ThreadList {
    type Error = ParseError;

    fn try_from(answer: Value) -> Result<Self, ParseError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Page {
            data: Vec<Value>,
            next_cursor: Option<String>,
        }

        let Page { data, next_cursor } = wire::read_answer(answer, "thread/list")?;
        let listed = data.len();
        let threads: Vec<ListedThread> = data
            .into_iter()
            .filter_map(|thread| ListedThread::deserialize(thread).ok())
            .collect();
        Ok(Self {
            unreadable: listed - threads.len(),
            threads,
            next_cursor,
        })
    }
}
