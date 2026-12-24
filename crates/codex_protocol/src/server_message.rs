use std::str::FromStr;

use serde::Deserialize;
use serde_json::Value;

use crate::answer::{Answer, RpcError};
use crate::ids::RequestId;
use crate::notification::{Notification, NotificationMethod};
use crate::parse_error::ParseError;
use crate::server_request::{ServerRequest, ServerRequestMethod};

/// A line `codex app-server` writes on stdout. Read one with [`str::parse`].
#[derive(Debug, Clone, PartialEq)]
pub enum ServerMessage {
    Notification(Notification),
    Request {
        id: RequestId,
        request: ServerRequest,
    },
    Answer(Answer),
    /// A notification of a method this crate does not know, or JSON that is no message, as Codex
    /// wrote it.
    Unknown(Value),
}

/// A line's keys, which tell its kind: a request has a method and an id, a notification only a
/// method, and an answer only an id.
#[derive(Deserialize)]
struct Envelope {
    id: Option<RequestId>,
    method: Option<String>,
    #[serde(default)]
    params: Value,
    result: Option<Value>,
    error: Option<RpcError>,
}

impl FromStr for ServerMessage {
    type Err = ParseError;

    fn from_str(line: &str) -> Result<Self, ParseError> {
        let value: Value = serde_json::from_str(line).map_err(ParseError::NotJson)?;
        let Ok(envelope) = Envelope::deserialize(&value) else {
            return Ok(Self::Unknown(value));
        };
        match envelope {
            Envelope {
                id: Some(id),
                method: Some(method),
                params,
                ..
            } => read_request(id, method, params),
            Envelope {
                id: None,
                method: Some(method),
                params,
                ..
            } => match method.parse::<NotificationMethod>() {
                Ok(method) => Notification::read(method, params)
                    .map(Self::Notification)
                    .map_err(|error| ParseError::MalformedMessage {
                        method: method.into(),
                        request_id: None,
                        error,
                    }),
                Err(_) => Ok(Self::Unknown(value)),
            },
            Envelope {
                id: Some(id),
                error: Some(error),
                ..
            } => Ok(Self::Answer(Answer {
                id,
                result: Err(error),
            })),
            // An answer that says nothing may hold a `null` result, which reads as none.
            Envelope {
                id: Some(id),
                result,
                ..
            } => Ok(Self::Answer(Answer {
                id,
                result: Ok(result.unwrap_or_default()),
            })),
            Envelope { id: None, .. } => Ok(Self::Unknown(value)),
        }
    }
}

fn read_request(id: RequestId, method: String, params: Value) -> Result<ServerMessage, ParseError> {
    let Ok(known) = method.parse::<ServerRequestMethod>() else {
        let request = ServerRequest::Unknown { method, params };
        return Ok(ServerMessage::Request { id, request });
    };
    match ServerRequest::read(known, params) {
        Ok(request) => Ok(ServerMessage::Request { id, request }),
        Err(error) => Err(ParseError::MalformedMessage {
            method: known.into(),
            request_id: Some(id),
            error,
        }),
    }
}

#[cfg(test)]
mod tests {
    use strum::VariantArray;

    use super::*;

    #[test]
    fn methods_are_pinned() {
        let notifications: Vec<&str> = NotificationMethod::VARIANTS
            .iter()
            .map(|&method| method.into())
            .collect();
        let requests: Vec<&str> = ServerRequestMethod::VARIANTS
            .iter()
            .map(|&method| method.into())
            .collect();

        assert_eq!(
            notifications,
            [
                "thread/started",
                "thread/name/updated",
                "thread/tokenUsage/updated",
                "turn/started",
                "turn/completed",
                "turn/plan/updated",
                "item/started",
                "item/completed",
                "serverRequest/resolved",
                "error",
                "warning",
                "account/login/completed",
                "account/updated",
                "account/rateLimits/updated",
                "skills/changed",
                "mcpServer/startupStatus/updated",
            ]
        );
        assert_eq!(
            requests,
            [
                "item/commandExecution/requestApproval",
                "item/fileChange/requestApproval",
                "item/tool/requestUserInput",
                "mcpServer/elicitation/request",
            ]
        );
    }
}
