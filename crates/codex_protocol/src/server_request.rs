use serde::Deserialize;
use serde_json::Value;
use strum::{Display, EnumString, IntoStaticStr, VariantArray};

use crate::approval::{CommandApproval, FileChangeApproval};
use crate::elicitation::Elicitation;
use crate::ids::ThreadId;
use crate::question::QuestionRequest;

/// What Codex asks, and waits for.
#[derive(Debug, Clone, PartialEq)]
pub enum ServerRequest {
    CommandApproval(CommandApproval),
    FileChangeApproval(FileChangeApproval),
    Questions(QuestionRequest),
    Elicitation(Elicitation),
    /// A request this crate does not know. Codex waits for an answer all the same: refuse it with
    /// [`ClientMessage::refusal`](crate::ClientMessage::refusal).
    Unknown {
        method: String,
        params: Value,
    },
}

/// The requests the daemon answers, by their method.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, EnumString, IntoStaticStr, VariantArray)]
pub(crate) enum ServerRequestMethod {
    #[strum(serialize = "item/commandExecution/requestApproval")]
    CommandApproval,
    #[strum(serialize = "item/fileChange/requestApproval")]
    FileChangeApproval,
    #[strum(serialize = "item/tool/requestUserInput")]
    Questions,
    #[strum(serialize = "mcpServer/elicitation/request")]
    Elicitation,
}

impl ServerRequest {
    /// The thread that asks, `None` for a request this crate does not know.
    #[must_use]
    pub fn thread(&self) -> Option<&ThreadId> {
        match self {
            Self::CommandApproval(asked) => Some(&asked.thread_id),
            Self::FileChangeApproval(asked) => Some(&asked.thread_id),
            Self::Questions(asked) => Some(&asked.thread_id),
            Self::Elicitation(asked) => Some(&asked.thread_id),
            Self::Unknown { .. } => None,
        }
    }

    pub(crate) fn read(
        method: ServerRequestMethod,
        params: Value,
    ) -> Result<Self, serde_json::Error> {
        match method {
            ServerRequestMethod::CommandApproval => {
                CommandApproval::deserialize(params).map(Self::CommandApproval)
            }
            ServerRequestMethod::FileChangeApproval => {
                FileChangeApproval::deserialize(params).map(Self::FileChangeApproval)
            }
            ServerRequestMethod::Questions => {
                QuestionRequest::deserialize(params).map(Self::Questions)
            }
            ServerRequestMethod::Elicitation => {
                Elicitation::deserialize(params).map(Self::Elicitation)
            }
        }
    }
}
