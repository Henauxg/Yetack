use serde::Serialize;
use serde_json::{Map, Value};

use crate::answer::RpcError;
use crate::approval::ApprovalDecision;
use crate::client_request::ClientRequest;
use crate::ids::RequestId;
use crate::question::QuestionAnswer;

/// A line for the stdin of `codex app-server`. [`Self::to_line`] gives the text to write.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(transparent)]
pub struct ClientMessage(Body);

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
enum Body {
    Request {
        id: RequestId,
        #[serde(flatten)]
        request: Box<ClientRequest>,
    },
    Notification {
        method: &'static str,
    },
    Approval {
        id: RequestId,
        result: ApprovalAnswer,
    },
    Elicitation {
        id: RequestId,
        result: ElicitationAnswer,
    },
    Questions {
        id: RequestId,
        result: QuestionAnswer,
    },
    Refusal {
        id: RequestId,
        error: RpcError,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
struct ApprovalAnswer {
    decision: ApprovalDecision,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
struct ElicitationAnswer {
    action: ApprovalDecision,
    /// The fields of the form, none for a tool's approval. Only an accepted one has them.
    #[serde(skip_serializing_if = "Option::is_none")]
    content: Option<Map<String, Value>>,
}

impl ClientMessage {
    /// A request, which Codex answers under `id`.
    #[must_use]
    pub fn request(id: RequestId, request: ClientRequest) -> Self {
        Self(Body::Request {
            id,
            request: Box::new(request),
        })
    }

    /// Ends the handshake, once Codex answered `initialize`. It refuses any request before.
    #[must_use]
    pub fn initialized() -> Self {
        Self(Body::Notification {
            method: "initialized",
        })
    }

    /// Answers a [`CommandApproval`](crate::CommandApproval) or a
    /// [`FileChangeApproval`](crate::FileChangeApproval).
    #[must_use]
    pub fn approval(id: RequestId, decision: ApprovalDecision) -> Self {
        Self(Body::Approval {
            id,
            result: ApprovalAnswer { decision },
        })
    }

    /// Answers an [`Elicitation`](crate::Elicitation) that asks whether a tool may run.
    #[must_use]
    pub fn tool_approval(id: RequestId, decision: ApprovalDecision) -> Self {
        let content = (decision == ApprovalDecision::Accept).then(Map::new);
        Self(Body::Elicitation {
            id,
            result: ElicitationAnswer {
                action: decision,
                content,
            },
        })
    }

    /// Answers a [`QuestionRequest`](crate::QuestionRequest).
    #[must_use]
    pub fn questions(id: RequestId, answers: QuestionAnswer) -> Self {
        Self(Body::Questions {
            id,
            result: answers,
        })
    }

    /// Refuses a request, so that Codex stops waiting for it.
    #[must_use]
    pub fn refusal(id: RequestId, error: RpcError) -> Self {
        Self(Body::Refusal { id, error })
    }

    /// The message as one line of JSON, its line break included.
    ///
    /// # Errors
    ///
    /// A path that is not Unicode has no JSON.
    pub fn to_line(&self) -> Result<String, serde_json::Error> {
        let mut line = serde_json::to_string(self)?;
        line.push('\n');
        Ok(line)
    }
}
