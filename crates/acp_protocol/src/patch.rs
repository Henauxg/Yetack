use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use serde_json::Value;

/// A field an update changes, clears with `null`, or leaves as it was by leaving it out. A value
/// of another shape changes nothing either.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Patch<T> {
    #[default]
    Unchanged,
    Cleared,
    Set(T),
}

impl<T> Patch<T> {
    /// Changes `field` as the update says.
    pub fn apply(self, field: &mut Option<T>) {
        match self {
            Self::Unchanged => {}
            Self::Cleared => *field = None,
            Self::Set(value) => *field = Some(value),
        }
    }
}

impl<'de, T: DeserializeOwned> Deserialize<'de> for Patch<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value.is_null() {
            return Ok(Self::Cleared);
        }
        Ok(T::deserialize(value).map_or(Self::Unchanged, Self::Set))
    }
}

/// Reads a list, without the entries that do not read as a `T`.
pub(crate) fn entries<'de, D, T>(deserializer: D) -> Result<Patch<Vec<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    let entries: Patch<Vec<Value>> = Patch::deserialize(deserializer)?;
    let read = |entry| T::deserialize(entry).ok();
    Ok(match entries {
        Patch::Unchanged => Patch::Unchanged,
        Patch::Cleared => Patch::Cleared,
        Patch::Set(entries) => Patch::Set(entries.into_iter().filter_map(read).collect()),
    })
}
