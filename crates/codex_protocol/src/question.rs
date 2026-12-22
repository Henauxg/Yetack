use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::ids::{ItemId, ThreadId, TurnId};
use crate::wire;

/// The agent asks the user questions. Codex marks this request experimental, and sends it without
/// the experimental API all the same.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionRequest {
    pub thread_id: ThreadId,
    pub turn_id: TurnId,
    pub item_id: ItemId,
    pub questions: Vec<Question>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Question {
    /// The answer names the question by it.
    pub id: String,
    pub header: String,
    pub question: String,
    /// The answer is a secret, such as a password, which must not be shown as it is typed.
    #[serde(default)]
    pub is_secret: bool,
    /// Empty for a question answered in free text.
    #[serde(default, deserialize_with = "wire::null_as_default")]
    pub options: Vec<QuestionOption>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct QuestionOption {
    pub label: String,
    pub description: String,
}

/// The answers to a [`QuestionRequest`], by question id.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct QuestionAnswer {
    pub(crate) answers: BTreeMap<String, Answers>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Answers {
    answers: Vec<String>,
}

impl QuestionAnswer {
    /// Answers `question` with the labels picked, or with the text typed.
    #[must_use]
    pub fn with(mut self, question: &Question, answers: Vec<String>) -> Self {
        self.answers
            .insert(question.id.clone(), Answers { answers });
        self
    }
}
