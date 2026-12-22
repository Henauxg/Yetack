use std::time::SystemTime;

use serde::Deserialize;
use serde_json::Value;

use crate::parse_error::ParseError;
use crate::wire;

/// The answer to `account/rateLimits/read`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RateLimitsAnswer {
    pub rate_limits: RateLimits,
}

/// The use of a plan. In `account/rateLimits/updated`, a missing value was not measured again: it
/// does not clear the one known.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RateLimits {
    /// Which limit it is: a model can have one of its own beside the plan's.
    pub limit_id: Option<String>,
    pub primary: Option<RateLimitWindow>,
    pub secondary: Option<RateLimitWindow>,
}

/// The use of one window of a plan. Its length tells which one it is.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RateLimitWindow {
    pub used_percent: u32,
    /// 300 for five hours, 10080 for a week.
    #[serde(rename = "windowDurationMins")]
    pub window_minutes: Option<u32>,
    #[serde(default, deserialize_with = "wire::optional_unix_seconds")]
    pub resets_at: Option<SystemTime>,
}

impl TryFrom<Value> for RateLimitsAnswer {
    type Error = ParseError;

    fn try_from(answer: Value) -> Result<Self, ParseError> {
        wire::read_answer(answer, "account/rateLimits/read")
    }
}
