use serde::Serialize;

use crate::answer::RpcError;
use crate::client_request::ClientRequest;
use crate::form::FormAnswer;
use crate::ids::{OptionId, RequestId, SessionId};

/// A line for the agent's stdin. [`Self::to_line`] gives the text to write.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ClientMessage {
    jsonrpc: &'static str,
    #[serde(flatten)]
    body: Body,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
enum Body {
    Request {
        id: RequestId,
        #[serde(flatten)]
        request: Box<ClientRequest>,
    },
    Cancel {
        method: &'static str,
        params: CancelledSession,
    },
    Permission {
        id: RequestId,
        result: PermissionAnswer,
    },
    Form {
        id: RequestId,
        result: FormAnswer,
    },
    Refusal {
        id: RequestId,
        error: RpcError,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct CancelledSession {
    session_id: SessionId,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
struct PermissionAnswer {
    outcome: Outcome,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(
    tag = "outcome",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
enum Outcome {
    Selected { option_id: OptionId },
    Cancelled,
}

impl ClientMessage {
    fn new(body: Body) -> Self {
        Self {
            jsonrpc: "2.0",
            body,
        }
    }

    /// A request, which the agent answers under `id`.
    #[must_use]
    pub fn request(id: RequestId, request: ClientRequest) -> Self {
        Self::new(Body::Request {
            id,
            request: Box::new(request),
        })
    }

    /// Stops the session's turn. The answer to its prompt then says so. The agent needs an answer
    /// to each of its open requests too.
    #[must_use]
    pub fn cancel(session_id: SessionId) -> Self {
        Self::new(Body::Cancel {
            method: "session/cancel",
            params: CancelledSession { session_id },
        })
    }

    /// Answers a [`PermissionRequest`](crate::PermissionRequest) with one of its options. `None`
    /// is for a request the user did not answer, as when the turn was stopped.
    #[must_use]
    pub fn permission(id: RequestId, option: Option<OptionId>) -> Self {
        let outcome = option.map_or(Outcome::Cancelled, |option_id| Outcome::Selected {
            option_id,
        });
        Self::new(Body::Permission {
            id,
            result: PermissionAnswer { outcome },
        })
    }

    /// Answers a [`FormRequest`](crate::FormRequest).
    #[must_use]
    pub fn form(id: RequestId, result: FormAnswer) -> Self {
        Self::new(Body::Form { id, result })
    }

    /// Refuses a request, so that the agent stops waiting for it.
    #[must_use]
    pub fn refusal(id: RequestId, error: RpcError) -> Self {
        Self::new(Body::Refusal { id, error })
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
