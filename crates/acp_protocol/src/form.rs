use std::collections::BTreeMap;
use std::fmt;

use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};

use crate::ids::{FieldId, SessionId, ToolCallId};
use crate::wire;

/// The agent asks the user to fill in a form.
///
/// The protocol has another kind of question, an address to open. A client that does not say it
/// opens one gets none, and such a request does not read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormRequest {
    pub session_id: SessionId,
    pub tool_call: Option<ToolCallId>,
    /// What the agent needs, for people. Some agents give only a generic word.
    pub message: String,
    /// In the agent's order. None for a form that only asks for a yes.
    pub fields: Vec<FormField>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormField {
    /// The answer names the field by it.
    pub id: FieldId,
    pub title: Option<String>,
    pub description: Option<String>,
    pub kind: FieldKind,
    /// The agent takes no answer that leaves it empty.
    pub required: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldKind {
    Text,
    Integer,
    Number,
    Switch,
    /// One of the options.
    Choice(Vec<FieldOption>),
    /// Any number of the options.
    Choices(Vec<FieldOption>),
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FieldOption {
    /// What the answer holds.
    #[serde(rename = "const")]
    pub value: String,
    /// The option for people.
    pub title: String,
    #[serde(default, deserialize_with = "wire::default_on_error")]
    pub description: Option<String>,
}

/// What the user did with a form.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum FormAnswer {
    /// The values by field. A field without one was left empty.
    Accept {
        content: BTreeMap<FieldId, FieldValue>,
    },
    /// The user said no.
    Decline,
    /// The user did not answer, as when the turn was stopped.
    Cancel,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum FieldValue {
    Text(String),
    Integer(i64),
    Number(f64),
    Switch(bool),
    Choices(Vec<String>),
}

/// A line that holds a form. The JSON of a [`FormRequest`] is read from the line itself: a
/// [`Value`](serde_json::Value) would sort the fields by their ids.
#[derive(Deserialize)]
pub(crate) struct FormLine {
    pub(crate) params: FormRequest,
}

#[derive(Deserialize)]
enum FormMode {
    #[serde(rename = "form")]
    Form,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FormParams {
    #[serde(rename = "mode")]
    _mode: FormMode,
    session_id: SessionId,
    #[serde(
        default,
        rename = "toolCallId",
        deserialize_with = "wire::default_on_error"
    )]
    tool_call: Option<ToolCallId>,
    #[serde(default, deserialize_with = "wire::default_on_error")]
    message: String,
    #[serde(rename = "requestedSchema")]
    schema: FormSchema,
}

#[derive(Deserialize)]
struct FormSchema {
    #[serde(default)]
    properties: Properties,
    #[serde(default, deserialize_with = "wire::readable_entries")]
    required: Vec<FieldId>,
}

#[derive(Default)]
struct Properties(Vec<(FieldId, Property)>);

#[derive(Deserialize)]
struct Property {
    #[serde(rename = "type")]
    kind: PropertyType,
    #[serde(default, deserialize_with = "wire::default_on_error")]
    title: Option<String>,
    #[serde(default, deserialize_with = "wire::default_on_error")]
    description: Option<String>,
    #[serde(rename = "enum")]
    values: Option<Vec<String>>,
    #[serde(rename = "oneOf")]
    options: Option<Vec<FieldOption>>,
    items: Option<Items>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum PropertyType {
    String,
    Integer,
    Number,
    Boolean,
    Array,
}

#[derive(Deserialize)]
struct Items {
    #[serde(rename = "enum")]
    values: Option<Vec<String>>,
    #[serde(rename = "anyOf")]
    options: Option<Vec<FieldOption>>,
}

/// The options of a choice: with titles, or as bare values.
fn choice(
    options: Option<Vec<FieldOption>>,
    values: Option<Vec<String>>,
) -> Option<Vec<FieldOption>> {
    let bare = |value: String| FieldOption {
        title: value.clone(),
        value,
        description: None,
    };
    options.or_else(|| Some(values?.into_iter().map(bare).collect()))
}

impl<'de> Deserialize<'de> for FormRequest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error;

        let params = FormParams::deserialize(deserializer)?;
        let mut fields = Vec::new();
        for (id, property) in params.schema.properties.0 {
            let kind = match property.kind {
                PropertyType::String => match choice(property.options, property.values) {
                    Some(options) => FieldKind::Choice(options),
                    None => FieldKind::Text,
                },
                PropertyType::Integer => FieldKind::Integer,
                PropertyType::Number => FieldKind::Number,
                PropertyType::Boolean => FieldKind::Switch,
                PropertyType::Array => {
                    let items = property.items;
                    let options = items.and_then(|items| choice(items.options, items.values));
                    FieldKind::Choices(options.ok_or_else(|| D::Error::missing_field("items"))?)
                }
            };
            fields.push(FormField {
                required: params.schema.required.contains(&id),
                id,
                title: property.title,
                description: property.description,
                kind,
            });
        }
        Ok(Self {
            session_id: params.session_id,
            tool_call: params.tool_call,
            message: params.message,
            fields,
        })
    }
}

impl<'de> Deserialize<'de> for Properties {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct InOrder;

        impl<'de> Visitor<'de> for InOrder {
            type Value = Properties;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("the fields of a form")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Properties, A::Error> {
                let mut fields = Vec::new();
                while let Some(field) = map.next_entry()? {
                    fields.push(field);
                }
                Ok(Properties(fields))
            }
        }

        deserializer.deserialize_map(InOrder)
    }
}
