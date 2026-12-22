use crate::ids::RequestId;

/// A line or an answer that cannot be read.
///
/// The [crate documentation](crate) says which lines give one. The message carries serde's
/// detail, so logging it is enough.
#[derive(Debug, thiserror::Error)]
pub enum ParseError {
    #[error("the line is not JSON: {0}")]
    NotJson(serde_json::Error),
    #[error("malformed `{method}` message: {error}")]
    MalformedMessage {
        method: &'static str,
        /// Set for a request. The agent still waits for an answer, so answer it with
        /// [`ClientMessage::refusal`](crate::ClientMessage::refusal).
        request_id: Option<RequestId>,
        error: serde_json::Error,
    },
    #[error("malformed answer to `{method}`: {error}")]
    MalformedAnswer {
        method: &'static str,
        error: serde_json::Error,
    },
}
