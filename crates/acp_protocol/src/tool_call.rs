use std::path::PathBuf;

use serde::{Deserialize, Deserializer};
use serde_json::Value;
use strum::{Display, EnumString, IntoStaticStr, VariantArray};

use crate::content::Content;
use crate::ids::ToolCallId;
use crate::open_word::OpenWord;
use crate::opencode::{self, ChildSession};
use crate::wire;

/// What a message says of a tool call: a whole call as it starts, or the fields that changed.
/// A field left out keeps its value, and a list replaces the last one as a whole.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCall {
    #[serde(rename = "toolCallId")]
    pub id: ToolCallId,
    /// What the call does, in the agent's words.
    #[serde(default, deserialize_with = "wire::default_on_error")]
    pub title: Option<String>,
    /// The tool's own name, such as `read_file`. Few agents tell it.
    #[serde(default, deserialize_with = "wire::default_on_error")]
    pub name: Option<String>,
    #[serde(default, deserialize_with = "wire::default_on_error")]
    pub kind: Option<OpenWord<ToolKind>>,
    #[serde(default, deserialize_with = "wire::default_on_error")]
    pub status: Option<OpenWord<ToolCallStatus>>,
    #[serde(default, deserialize_with = "wire::optional_entries")]
    pub content: Option<Vec<ToolCallContent>>,
    /// The files the call reads or changes.
    #[serde(default, deserialize_with = "wire::optional_entries")]
    pub locations: Option<Vec<Location>>,
    /// The tool's own parameters. `null` when the agent tells none.
    #[serde(default)]
    pub raw_input: Value,
    /// The subagent that makes the call, where opencode asks for one in the session of its parent.
    #[serde(
        default,
        rename = "_meta",
        deserialize_with = "opencode::child_of_meta"
    )]
    pub child: Option<Box<ChildSession>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, EnumString, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "snake_case")]
pub enum ToolKind {
    Read,
    Edit,
    Delete,
    Move,
    Search,
    Execute,
    Think,
    Fetch,
    SwitchMode,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, EnumString, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "snake_case")]
pub enum ToolCallStatus {
    /// It waits for its input or for an approval.
    Pending,
    InProgress,
    Completed,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Location {
    pub path: PathBuf,
}

/// What a tool call produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolCallContent {
    Content(Content),
    /// A change of a file, with its whole text before and after.
    Diff {
        path: PathBuf,
        /// `None` for a new file.
        old_text: Option<String>,
        new_text: String,
    },
    /// A terminal of the client's, another session, or a kind this crate does not know, by its
    /// `type`.
    Other(String),
}

#[derive(EnumString)]
#[strum(serialize_all = "snake_case")]
enum ContentType {
    Content,
    Diff,
}

#[derive(Deserialize)]
struct Wrapped {
    content: Content,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Diff {
    path: PathBuf,
    old_text: Option<String>,
    new_text: String,
}

impl<'de> Deserialize<'de> for ToolCallContent {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match wire::word::<ContentType>(&value, wire::TYPE) {
            Some(ContentType::Content) => Wrapped::deserialize(value)
                .map(|wrapped| Self::Content(wrapped.content))
                .map_err(serde::de::Error::custom),
            Some(ContentType::Diff) => Diff::deserialize(value)
                .map(|diff| Self::Diff {
                    path: diff.path,
                    old_text: diff.old_text,
                    new_text: diff.new_text,
                })
                .map_err(serde::de::Error::custom),
            None => {
                let kind = value.get(wire::TYPE).and_then(Value::as_str);
                Ok(Self::Other(kind.unwrap_or_default().to_owned()))
            }
        }
    }
}
