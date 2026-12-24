use std::collections::BTreeMap;
use std::fmt;

use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Number, Value};

use crate::ids::{FieldId, SessionId, ToolCallId};
use crate::wire;

/// The agent asks the user to fill in a form.
///
/// The protocol has another kind of question, an address to open. A client that does not say it
/// opens one gets none, and such a request does not read.
#[derive(Debug, Clone, PartialEq)]
pub struct FormRequest {
    pub session_id: SessionId,
    pub tool_call: Option<ToolCallId>,
    /// What the agent needs, for people. Some agents give only a generic word.
    pub message: String,
    /// In the agent's order. None for a form that only asks for a yes.
    pub fields: Vec<FormField>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FormField {
    /// The answer names the field by it.
    pub id: FieldId,
    pub title: Option<String>,
    pub description: Option<String>,
    pub kind: FieldKind,
    /// The agent takes no answer that leaves it empty.
    pub required: bool,
    /// The answer the agent proposes, of the field's kind. It may not fit the field.
    pub default: Option<FieldValue>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum FieldKind {
    /// With its number of characters.
    Text(Limits<u64>),
    Integer(Limits<i64>),
    Number(Limits<f64>),
    Switch,
    /// One of the options.
    Choice(Vec<FieldOption>),
    /// Several of the options.
    Choices {
        options: Vec<FieldOption>,
        /// How many of them.
        count: Limits<u64>,
    },
}

/// The least and the most the agent takes, both included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits<T> {
    pub least: Option<T>,
    pub most: Option<T>,
}

impl<T: PartialOrd> Limits<T> {
    pub const NONE: Self = Self {
        least: None,
        most: None,
    };

    /// Limits that no value meets count as none.
    fn new(least: Option<T>, most: Option<T>) -> Self {
        match (&least, &most) {
            (Some(low), Some(high)) if low > high => Self::NONE,
            _ => Self { least, most },
        }
    }

    #[must_use]
    pub fn allows(&self, value: &T) -> bool {
        self.least.as_ref().is_none_or(|least| value >= least)
            && self.most.as_ref().is_none_or(|most| value <= most)
    }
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
/// [`Value`] would sort the fields by their ids.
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
#[serde(rename_all = "camelCase")]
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
    #[serde(default, deserialize_with = "wire::default_on_error")]
    min_length: Option<u64>,
    #[serde(default, deserialize_with = "wire::default_on_error")]
    max_length: Option<u64>,
    #[serde(default, deserialize_with = "wire::default_on_error")]
    minimum: Option<Number>,
    #[serde(default, deserialize_with = "wire::default_on_error")]
    maximum: Option<Number>,
    #[serde(default, deserialize_with = "wire::default_on_error")]
    min_items: Option<u64>,
    #[serde(default, deserialize_with = "wire::default_on_error")]
    max_items: Option<u64>,
    #[serde(default)]
    default: Value,
}

impl Property {
    /// `None` for a list that names no options.
    fn into_kind(self) -> Option<FieldKind> {
        Some(match self.kind {
            PropertyType::String => match choice(self.options, self.values) {
                Some(options) => FieldKind::Choice(options),
                None => FieldKind::Text(Limits::new(self.min_length, self.max_length)),
            },
            PropertyType::Integer => {
                let whole = |limit: Option<Number>| limit?.as_i64();
                FieldKind::Integer(Limits::new(whole(self.minimum), whole(self.maximum)))
            }
            PropertyType::Number => {
                let number = |limit: Option<Number>| limit?.as_f64();
                FieldKind::Number(Limits::new(number(self.minimum), number(self.maximum)))
            }
            PropertyType::Boolean => FieldKind::Switch,
            PropertyType::Array => {
                let items = self.items?;
                FieldKind::Choices {
                    options: choice(items.options, items.values)?,
                    count: Limits::new(self.min_items, self.max_items),
                }
            }
        })
    }

    /// The default, when it is of the field's kind. The entries of a list that are no text are
    /// left out.
    fn default_value(&self) -> Option<FieldValue> {
        let default = &self.default;
        match self.kind {
            PropertyType::String => default
                .as_str()
                .map(|text| FieldValue::Text(text.to_owned())),
            PropertyType::Integer => default.as_i64().map(FieldValue::Integer),
            PropertyType::Number => default.as_f64().map(FieldValue::Number),
            PropertyType::Boolean => default.as_bool().map(FieldValue::Switch),
            PropertyType::Array => {
                let values = default.as_array()?.iter().filter_map(Value::as_str);
                Some(FieldValue::Choices(values.map(str::to_owned).collect()))
            }
        }
    }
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
            let title = property.title.clone();
            let description = property.description.clone();
            let default = property.default_value();
            let kind = property.into_kind();
            fields.push(FormField {
                required: params.schema.required.contains(&id),
                id,
                title,
                description,
                kind: kind.ok_or_else(|| D::Error::missing_field("items"))?,
                default,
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
