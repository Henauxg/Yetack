use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ids::RequestId;
use crate::wire;

/// The agent's answer to one of the caller's requests.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    pub id: RequestId,
    pub result: Result<Value, RpcError>,
}

/// Why a request failed, in JSON-RPC's shape. One without a code or a message still ends its
/// request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, thiserror::Error)]
#[error("{message} (code {code})")]
pub struct RpcError {
    #[serde(default, deserialize_with = "wire::default_on_error")]
    pub code: i64,
    #[serde(default, deserialize_with = "wire::default_on_error")]
    pub message: String,
    /// What the agent adds, of any shape. Some say there what went wrong.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub data: Value,
}

impl RpcError {
    /// JSON-RPC's code for a method the receiver does not serve.
    pub const METHOD_NOT_FOUND: i64 = -32601;
    /// JSON-RPC's code for parameters the receiver cannot read.
    pub const INVALID_PARAMS: i64 = -32602;
    /// The protocol's code for a request that needs a sign-in first.
    pub const AUTH_REQUIRED: i64 = -32000;

    #[must_use]
    pub fn new(code: i64, message: String) -> Self {
        Self {
            code,
            message,
            data: Value::Null,
        }
    }

    /// An error that is no object still ends its request.
    pub(crate) fn read(error: Value) -> Self {
        let other = |data| Self {
            data,
            ..Self::new(0, String::new())
        };
        match error {
            Value::String(message) => Self::new(0, message),
            Value::Object(_) => Self::deserialize(&error).unwrap_or_else(|_| other(error)),
            data => other(data),
        }
    }
}
