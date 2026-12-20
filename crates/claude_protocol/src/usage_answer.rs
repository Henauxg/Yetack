use std::time::{Duration, SystemTime};

use serde::{Deserialize, Deserializer};
use serde_json::Value;

use crate::parse_error::ParseError;
use crate::wire;

/// The answer to `get_usage`. Of it, the daemon reads the plan's windows.
///
/// Claude Code marks the request experimental, so a window that does not read reads as `None`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct UsageAnswer {
    /// False for a login without plan usage, such as an API key's.
    #[serde(default)]
    pub rate_limits_available: bool,
    pub rate_limits: Option<UsageLimits>,
}

/// Each window of the plan. `None` for a window Claude Code gives no state of.
#[derive(Debug, Clone, Copy, PartialEq, Default, Deserialize)]
pub struct UsageLimits {
    #[serde(default, deserialize_with = "wire::default_on_error")]
    pub five_hour: Option<UsageLimit>,
    #[serde(default, deserialize_with = "wire::default_on_error")]
    pub seven_day: Option<UsageLimit>,
    #[serde(default, deserialize_with = "wire::default_on_error")]
    pub seven_day_opus: Option<UsageLimit>,
    #[serde(default, deserialize_with = "wire::default_on_error")]
    pub seven_day_sonnet: Option<UsageLimit>,
}

#[derive(Debug, Clone, Copy, PartialEq, Default, Deserialize)]
pub struct UsageLimit {
    /// From 0 to 100, whole.
    #[serde(default, deserialize_with = "wire::default_on_error")]
    pub utilization: Option<f64>,
    /// From 0 to 100, with its decimals.
    #[serde(default, deserialize_with = "wire::default_on_error")]
    pub utilization_precise: Option<f64>,
    #[serde(default, deserialize_with = "rfc3339_or_none")]
    pub resets_at: Option<SystemTime>,
}

impl UsageLimits {
    /// Whether a window gives a utilization or a reset time.
    #[must_use]
    pub fn has_window(&self) -> bool {
        [
            self.five_hour,
            self.seven_day,
            self.seven_day_opus,
            self.seven_day_sonnet,
        ]
        .iter()
        .flatten()
        .any(|limit| limit.fraction().is_some() || limit.resets_at.is_some())
    }
}

impl UsageLimit {
    /// From 0 to 1, the precise value when Claude Code gives it.
    #[must_use]
    pub fn fraction(&self) -> Option<f64> {
        self.utilization_precise
            .or(self.utilization)
            .map(|percent| percent / 100.0)
    }
}

impl TryFrom<&Value> for UsageAnswer {
    type Error = ParseError;

    fn try_from(body: &Value) -> Result<Self, ParseError> {
        Self::deserialize(body).map_err(|error| ParseError::MalformedResponse {
            body: "usage",
            error,
        })
    }
}

/// Reads an RFC 3339 time, such as `2026-12-22T00:00:00+00:00`, or `None` for any other value.
fn rfc3339_or_none<'de, D>(deserializer: D) -> Result<Option<SystemTime>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    let Some(time) = value
        .as_str()
        .and_then(|text| text.parse::<jiff::Timestamp>().ok())
    else {
        return Ok(None);
    };
    let since_epoch = u64::try_from(time.as_millisecond()).ok();
    Ok(since_epoch
        .and_then(|millis| SystemTime::UNIX_EPOCH.checked_add(Duration::from_millis(millis))))
}
