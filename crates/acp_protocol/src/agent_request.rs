use serde::Deserialize;
use serde_json::Value;
use strum::{Display, EnumString, IntoStaticStr, VariantArray};

use crate::form::{FormLine, FormRequest};
use crate::ids::{OptionId, SessionId};
use crate::open_word::OpenWord;
use crate::tool_call::ToolCall;
use crate::wire;

/// What the agent asks, and waits for.
#[derive(Debug, Clone, PartialEq)]
pub enum AgentRequest {
    Permission(PermissionRequest),
    Form(FormRequest),
    /// A request this crate does not know. The agent waits for an answer all the same: refuse it
    /// with [`ClientMessage::refusal`](crate::ClientMessage::refusal).
    Unknown {
        method: String,
        params: Value,
    },
}

/// The requests the daemon answers, by their method.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, EnumString, IntoStaticStr, VariantArray)]
pub(crate) enum AgentRequestMethod {
    #[strum(serialize = "session/request_permission")]
    Permission,
    #[strum(serialize = "elicitation/create")]
    Form,
}

/// The agent asks whether a tool call may run.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionRequest {
    pub session_id: SessionId,
    /// The call, which an update may not have told yet.
    pub tool_call: ToolCall,
    #[serde(deserialize_with = "wire::readable_entries")]
    pub options: Vec<PermissionOption>,
}

/// An answer the agent takes.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PermissionOption {
    #[serde(rename = "optionId")]
    pub id: OptionId,
    /// For people. It alone says what an "always" covers.
    #[serde(default, deserialize_with = "wire::default_on_error")]
    pub name: String,
    #[serde(default, deserialize_with = "wire::default_on_error")]
    pub kind: Option<OpenWord<OptionKind>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, EnumString, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "snake_case")]
pub enum OptionKind {
    AllowOnce,
    /// The agent then does not ask again, for as long and as much as it decides.
    AllowAlways,
    RejectOnce,
    RejectAlways,
}

impl PermissionRequest {
    /// The first option of `kind`.
    #[must_use]
    pub fn option(&self, kind: OptionKind) -> Option<&PermissionOption> {
        self.options_of(kind).next()
    }

    /// The options of `kind`, in the agent's order.
    pub fn options_of(&self, kind: OptionKind) -> impl Iterator<Item = &PermissionOption> {
        let options = self.options.iter();
        options.filter(move |option| option.kind == Some(OpenWord::Known(kind)))
    }
}

impl AgentRequest {
    /// Reads the request of `line`, whose `params` are read already.
    pub(crate) fn read(
        method: AgentRequestMethod,
        params: Value,
        line: &str,
    ) -> Result<Self, serde_json::Error> {
        match method {
            AgentRequestMethod::Permission => {
                PermissionRequest::deserialize(params).map(Self::Permission)
            }
            AgentRequestMethod::Form => {
                let read: FormLine = serde_json::from_str(line)?;
                Ok(Self::Form(read.params))
            }
        }
    }
}
