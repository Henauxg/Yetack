use serde::{Deserialize, Deserializer};
use serde_json::Value;

use crate::parse_error::ParseError;
use crate::wire;

/// The version of the protocol this crate speaks.
pub const PROTOCOL_VERSION: u16 = 1;

/// The answer to `initialize`: who the agent is, and what it does beyond the protocol's core.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeAnswer {
    /// Another version than [`PROTOCOL_VERSION`] is one this crate does not read.
    pub protocol_version: u16,
    #[serde(
        default,
        rename = "agentInfo",
        deserialize_with = "wire::default_on_error"
    )]
    pub agent: Option<AgentInfo>,
    #[serde(
        default,
        rename = "agentCapabilities",
        deserialize_with = "wire::default_on_error"
    )]
    pub capabilities: AgentCapabilities,
    #[serde(default, deserialize_with = "wire::readable_entries")]
    pub auth_methods: Vec<AuthMethod>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AgentInfo {
    pub name: String,
    /// The name for people.
    #[serde(default, deserialize_with = "wire::default_on_error")]
    pub title: Option<String>,
    #[serde(default, deserialize_with = "wire::default_on_error")]
    pub version: Option<String>,
}

/// Each reads as off when the agent does not say.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AgentCapabilities {
    /// `session/load`, which repeats the conversation.
    #[serde(deserialize_with = "wire::default_on_error")]
    pub load_session: bool,
    #[serde(
        rename = "sessionCapabilities",
        deserialize_with = "wire::default_on_error"
    )]
    pub session: SessionCapabilities,
    #[serde(
        rename = "promptCapabilities",
        deserialize_with = "wire::default_on_error"
    )]
    pub prompt: PromptCapabilities,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SessionCapabilities {
    /// `session/resume`, which does not repeat the conversation.
    #[serde(deserialize_with = "is_object")]
    pub resume: bool,
    /// `session/list`.
    #[serde(deserialize_with = "is_object")]
    pub list: bool,
    /// `session/fork`.
    #[serde(deserialize_with = "is_object")]
    pub fork: bool,
    /// `session/set_title`.
    #[serde(deserialize_with = "is_object")]
    pub title: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PromptCapabilities {
    #[serde(deserialize_with = "wire::default_on_error")]
    pub image: bool,
}

/// A way to sign in, by its name for people.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AuthMethod {
    pub id: String,
    pub name: String,
}

/// The protocol turns such a capability on with an object, empty for now.
fn is_object<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    Ok(Value::deserialize(deserializer)?.is_object())
}

impl TryFrom<Value> for InitializeAnswer {
    type Error = ParseError;

    fn try_from(answer: Value) -> Result<Self, ParseError> {
        wire::read_answer(answer, "initialize")
    }
}
