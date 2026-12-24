//! Helpers to read Codex's JSON.

use std::str::FromStr;
use std::time::{Duration, SystemTime};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use serde_json::Value;

use crate::parse_error::ParseError;

/// The key whose word tells the kinds of an item apart.
pub(crate) const TYPE: &str = "type";

/// Reads the word under `key`, or `None` when it is missing or not a word of `W`.
pub(crate) fn word<W: FromStr>(value: &Value, key: &str) -> Option<W> {
    value.get(key)?.as_str()?.parse().ok()
}

/// Reads the answer to `method`.
pub(crate) fn read_answer<T: DeserializeOwned>(
    answer: Value,
    method: &'static str,
) -> Result<T, ParseError> {
    T::deserialize(answer).map_err(|error| ParseError::MalformedAnswer { method, error })
}

/// Reads a value that is `null` or does not read as a `T`, even deep inside it, as the default.
pub(crate) fn default_on_error<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    let value = Value::deserialize(deserializer)?;
    Ok(T::deserialize(value).unwrap_or_default())
}

/// Reads `null` as the default value, for lists Codex may send as `null`.
pub(crate) fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    let value: Option<T> = Option::deserialize(deserializer)?;
    Ok(value.unwrap_or_default())
}

/// Reads a whole number of milliseconds. Codex's integers are signed, so a negative one is an
/// error.
pub(crate) fn optional_milliseconds<'de, D>(deserializer: D) -> Result<Option<Duration>, D::Error>
where
    D: Deserializer<'de>,
{
    let milliseconds: Option<u64> = Option::deserialize(deserializer)?;
    Ok(milliseconds.map(Duration::from_millis))
}

/// Reads a Unix time in milliseconds.
pub(crate) fn unix_milliseconds<'de, D>(deserializer: D) -> Result<SystemTime, D::Error>
where
    D: Deserializer<'de>,
{
    let since_epoch = Duration::from_millis(u64::deserialize(deserializer)?);
    time_at(since_epoch)
}

/// Reads a Unix time in seconds.
pub(crate) fn optional_unix_seconds<'de, D>(deserializer: D) -> Result<Option<SystemTime>, D::Error>
where
    D: Deserializer<'de>,
{
    let seconds: Option<u64> = Option::deserialize(deserializer)?;
    seconds
        .map(|seconds| time_at(Duration::from_secs(seconds)))
        .transpose()
}

fn time_at<E: serde::de::Error>(since_epoch: Duration) -> Result<SystemTime, E> {
    SystemTime::UNIX_EPOCH
        .checked_add(since_epoch)
        .ok_or_else(|| E::custom(format!("{since_epoch:?} after 1970 is not a time")))
}
