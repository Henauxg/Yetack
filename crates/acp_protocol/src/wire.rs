//! Helpers to read the agent's JSON.

use std::str::FromStr;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use serde_json::Value;

use crate::parse_error::ParseError;

/// The key whose word tells the kinds of content and of options apart.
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

/// The protocol turns a capability on with an object, empty for now.
pub(crate) fn is_object<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    Ok(Value::deserialize(deserializer)?.is_object())
}

/// Reads the entries of a list that read as a `T`. A value that is no list has none.
pub(crate) fn readable_entries<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    let value = Value::deserialize(deserializer)?;
    Ok(entries(value).unwrap_or_default())
}

/// Reads a list as [`readable_entries`] does, and a value that is no list as `None`.
pub(crate) fn optional_entries<'de, D, T>(deserializer: D) -> Result<Option<Vec<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    Ok(entries(Value::deserialize(deserializer)?))
}

fn entries<T: DeserializeOwned>(value: Value) -> Option<Vec<T>> {
    let Value::Array(entries) = value else {
        return None;
    };
    let read = |entry| T::deserialize(entry).ok();
    Some(entries.into_iter().filter_map(read).collect())
}
