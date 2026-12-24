use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ids::RequestId;

/// Codex's answer to one of the caller's requests.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    pub id: RequestId,
    pub result: Result<Value, RpcError>,
}

/// Why a request failed, in JSON-RPC's shape.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, thiserror::Error)]
#[error("{message} (code {code})")]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

impl RpcError {
    /// JSON-RPC's code for an invalid request, which Codex gives for any it refuses.
    pub const INVALID_REQUEST: i64 = -32600;
    /// JSON-RPC's code for a method the receiver does not serve.
    pub const METHOD_NOT_FOUND: i64 = -32601;
    /// JSON-RPC's code for parameters the receiver cannot read.
    pub const INVALID_PARAMS: i64 = -32602;
}
