use serde::{Deserialize, Deserializer};
use serde_json::Value;
use strum::EnumString;

use crate::wire;

/// A piece of a message or of a tool's output, as far as the daemon shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Content {
    Text(String),
    /// A file or a page the agent names, without its text.
    Link {
        name: String,
        uri: String,
    },
    /// A file or a page with its text.
    Resource {
        uri: String,
        text: String,
    },
    /// An image, a sound, or a kind this crate does not know, by its `type`.
    Other(String),
}

#[derive(EnumString)]
#[strum(serialize_all = "snake_case")]
enum ContentType {
    Text,
    ResourceLink,
    Resource,
}

#[derive(Deserialize)]
struct Text {
    text: String,
}

#[derive(Deserialize)]
struct Link {
    name: String,
    uri: String,
}

#[derive(Deserialize)]
struct Resource {
    resource: ResourceText,
}

#[derive(Deserialize)]
struct ResourceText {
    uri: String,
    text: String,
}

impl Content {
    /// What it says as Markdown, `None` for a kind without words.
    #[must_use]
    pub fn into_text(self) -> Option<String> {
        match self {
            Self::Text(text) | Self::Resource { text, .. } => Some(text),
            Self::Link { name, uri } => Some(format!("[{name}]({uri})")),
            Self::Other(_) => None,
        }
    }

    fn other(value: &Value) -> Self {
        let kind = value.get(wire::TYPE).and_then(Value::as_str);
        Self::Other(kind.unwrap_or_default().to_owned())
    }
}

impl<'de> Deserialize<'de> for Content {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match wire::word::<ContentType>(&value, wire::TYPE) {
            Some(ContentType::Text) => Text::deserialize(value)
                .map(|text| Self::Text(text.text))
                .map_err(serde::de::Error::custom),
            Some(ContentType::ResourceLink) => Ok(Link::deserialize(&value).map_or_else(
                |_| Self::other(&value),
                |Link { name, uri }| Self::Link { name, uri },
            )),
            // A resource of bytes has no text.
            Some(ContentType::Resource) => Ok(Resource::deserialize(&value).map_or_else(
                |_| Self::other(&value),
                |Resource {
                     resource: ResourceText { uri, text },
                 }| Self::Resource { uri, text },
            )),
            None => Ok(Self::other(&value)),
        }
    }
}
