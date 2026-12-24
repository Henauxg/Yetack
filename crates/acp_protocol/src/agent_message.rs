use std::str::FromStr;

use serde::Deserialize;
use serde_json::Value;
use strum::{Display, EnumString, IntoStaticStr, VariantArray};

use crate::agent_request::{AgentRequest, AgentRequestMethod};
use crate::answer::{Answer, RpcError};
use crate::ids::RequestId;
use crate::opencode::ChildUpdate;
use crate::parse_error::ParseError;
use crate::session_update::SessionUpdated;

/// A line the agent writes on stdout. Read one with [`str::parse`].
#[derive(Debug, Clone, PartialEq)]
pub enum AgentMessage {
    Notification(AgentNotification),
    Request {
        id: RequestId,
        request: AgentRequest,
    },
    Answer(Answer),
    /// A notification of a method this crate does not know, or JSON that is no message, as the
    /// agent wrote it.
    Unknown(Value),
}

/// Something the agent tells without waiting for an answer.
#[derive(Debug, Clone, PartialEq)]
pub enum AgentNotification {
    SessionUpdated(Box<SessionUpdated>),
    /// The agent no longer needs the answer to one of its requests.
    RequestCancelled(RequestId),
    /// opencode's own word on a subagent, for a client that asked for it.
    OpencodeChild(Box<ChildUpdate>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, EnumString, IntoStaticStr, VariantArray)]
enum NotificationMethod {
    #[strum(serialize = "session/update")]
    SessionUpdate,
    #[strum(serialize = "$/cancel_request")]
    CancelRequest,
    #[strum(serialize = "opencode/session/child_update")]
    OpencodeChildUpdate,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CancelRequest {
    request_id: RequestId,
}

impl AgentNotification {
    fn read(method: NotificationMethod, params: Value) -> Result<Self, serde_json::Error> {
        match method {
            NotificationMethod::SessionUpdate => Box::deserialize(params).map(Self::SessionUpdated),
            NotificationMethod::CancelRequest => CancelRequest::deserialize(params)
                .map(|cancelled| Self::RequestCancelled(cancelled.request_id)),
            NotificationMethod::OpencodeChildUpdate => {
                Box::deserialize(params).map(Self::OpencodeChild)
            }
        }
    }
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
    error: Option<Value>,
}

impl FromStr for AgentMessage {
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
            } => read_request(id, method, params, line),
            Envelope {
                id: None,
                method: Some(method),
                params,
                ..
            } => match method.parse::<NotificationMethod>() {
                Ok(method) => AgentNotification::read(method, params)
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
                result: Err(RpcError::read(error)),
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

fn read_request(
    id: RequestId,
    method: String,
    params: Value,
    line: &str,
) -> Result<AgentMessage, ParseError> {
    let Ok(known) = method.parse::<AgentRequestMethod>() else {
        let request = AgentRequest::Unknown { method, params };
        return Ok(AgentMessage::Request { id, request });
    };
    match AgentRequest::read(known, params, line) {
        Ok(request) => Ok(AgentMessage::Request { id, request }),
        Err(error) => Err(ParseError::MalformedMessage {
            method: known.into(),
            request_id: Some(id),
            error,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn methods_are_pinned() {
        let notifications: Vec<&str> = NotificationMethod::VARIANTS
            .iter()
            .map(|&method| method.into())
            .collect();
        let requests: Vec<&str> = AgentRequestMethod::VARIANTS
            .iter()
            .map(|&method| method.into())
            .collect();

        assert_eq!(
            notifications,
            [
                "session/update",
                "$/cancel_request",
                "opencode/session/child_update"
            ]
        );
        assert_eq!(
            requests,
            ["session/request_permission", "elicitation/create"]
        );
    }
}
