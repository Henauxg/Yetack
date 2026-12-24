//! How opencode tells of its subagents: in notifications of its own, which a client asks for, and
//! in the `_meta` of what it asks for a subagent.

use serde::{Deserialize, Deserializer};
use serde_json::Value;
use strum::{Display, EnumString, IntoStaticStr, VariantArray};

use crate::ids::SessionId;
use crate::open_word::OpenWord;
use crate::session_update::SessionUpdate;
use crate::wire;

/// The key of `_meta` that names the subagent a call belongs to.
const CHILD: &str = "opencode/child-session";

/// Something happened in a subagent's session, or to it.
#[derive(Debug, Clone, PartialEq)]
pub struct ChildUpdate {
    pub child: ChildSession,
    pub event: ChildEvent,
}

/// A subagent's session.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ChildSession {
    pub id: SessionId,
    /// The session that started it.
    #[serde(rename = "parentID")]
    pub parent: SessionId,
    /// opencode puts it before the titles of the subagent's calls, as `<title>: `.
    #[serde(default, deserialize_with = "wire::default_on_error")]
    pub title: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ChildEvent {
    Status {
        status: OpenWord<ChildStatus>,
        /// Why it failed.
        error: Option<String>,
    },
    Update(SessionUpdate),
    /// An event of a type this crate does not know.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, EnumString, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "snake_case")]
pub enum ChildStatus {
    Created,
    /// It works, for the first time or again.
    Running,
    Completed,
    Failed,
    Interrupted,
}

#[derive(EnumString)]
#[strum(serialize_all = "snake_case")]
enum EventType {
    Status,
    Update,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Told {
    child_session_id: SessionId,
    parent_session_id: SessionId,
    #[serde(default, deserialize_with = "wire::default_on_error")]
    title: Option<String>,
}

#[derive(Deserialize)]
struct ToldStatus {
    status: OpenWord<ChildStatus>,
    #[serde(default, deserialize_with = "wire::default_on_error")]
    error: Option<ToldError>,
}

#[derive(Deserialize)]
struct ToldError {
    message: String,
}

#[derive(Deserialize)]
struct ToldUpdate {
    update: SessionUpdate,
}

impl<'de> Deserialize<'de> for ChildUpdate {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error;

        let value = Value::deserialize(deserializer)?;
        let told = Told::deserialize(&value).map_err(D::Error::custom)?;
        let event = match wire::word::<EventType>(&value, wire::TYPE) {
            Some(EventType::Status) => {
                let told = ToldStatus::deserialize(value).map_err(D::Error::custom)?;
                ChildEvent::Status {
                    status: told.status,
                    error: told.error.map(|error| error.message),
                }
            }
            Some(EventType::Update) => {
                let told = ToldUpdate::deserialize(value).map_err(D::Error::custom)?;
                ChildEvent::Update(told.update)
            }
            None => ChildEvent::Unknown,
        };
        Ok(Self {
            child: ChildSession {
                id: told.child_session_id,
                parent: told.parent_session_id,
                title: told.title,
            },
            event,
        })
    }
}

/// Reads the subagent out of the `_meta` of a call. Any other `_meta` names none.
pub(crate) fn child_of_meta<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Box<ChildSession>>, D::Error> {
    let meta = Value::deserialize(deserializer)?;
    let child = meta.get(CHILD);
    Ok(child.and_then(|child| Box::deserialize(child).ok()))
}
