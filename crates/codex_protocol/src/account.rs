use serde::Deserialize;
use serde_json::Value;

use crate::ids::LoginId;
use crate::parse_error::ParseError;
use crate::wire;

/// The answer to `account/read`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountAnswer {
    /// `None` when signed out.
    pub account: Option<Account>,
    /// Whether the model provider needs a login of OpenAI's. A local server does not.
    pub requires_openai_auth: bool,
}

/// What Codex is signed in with.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Account {
    ApiKey,
    Chatgpt(ChatgptAccount),
    /// A cloud provider's login, or one this crate does not know.
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatgptAccount {
    pub email: Option<String>,
    /// Such as `plus` or `pro`.
    pub plan_type: String,
}

/// The answer to `account/login/start` for a device code: the user opens the address and types
/// the code there, on any device. A [`LoginCompleted`] then tells how it went.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceCodeLogin {
    pub login_id: LoginId,
    pub verification_url: String,
    pub user_code: String,
}

/// `account/login/completed`: a sign-in ended.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginCompleted {
    pub login_id: Option<LoginId>,
    pub success: bool,
    pub error: Option<String>,
}

impl TryFrom<Value> for AccountAnswer {
    type Error = ParseError;

    fn try_from(answer: Value) -> Result<Self, ParseError> {
        wire::read_answer(answer, "account/read")
    }
}

impl TryFrom<Value> for DeviceCodeLogin {
    type Error = ParseError;

    fn try_from(answer: Value) -> Result<Self, ParseError> {
        wire::read_answer(answer, "account/login/start")
    }
}
