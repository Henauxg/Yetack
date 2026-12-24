use serde::{Deserialize, Deserializer};
use serde_json::Value;
use strum::{Display, EnumString, IntoStaticStr, VariantArray};

use crate::ids::ConfigId;
use crate::open_word::OpenWord;
use crate::parse_error::ParseError;
use crate::wire;

/// A setting of the session that the agent lets its client choose, such as the model.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ConfigOption {
    pub id: ConfigId,
    pub name: String,
    #[serde(default, deserialize_with = "wire::default_on_error")]
    pub category: Option<OpenWord<OptionCategory>>,
    #[serde(default, deserialize_with = "wire::default_on_error")]
    pub description: Option<String>,
    #[serde(flatten)]
    pub value: OptionValue,
}

/// What an option is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, EnumString, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "snake_case")]
pub enum OptionCategory {
    Mode,
    Model,
    ModelConfig,
    Speed,
    ThoughtLevel,
}

/// The value of an option, and those it can take.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OptionValue {
    Select {
        current: String,
        /// In the agent's order.
        values: Vec<ConfigValue>,
    },
    /// On or off.
    Switch(bool),
    /// An option of another type.
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ConfigValue {
    pub value: String,
    pub name: String,
    #[serde(default, deserialize_with = "wire::default_on_error")]
    pub description: Option<String>,
    /// The heading it goes under, for an agent that groups its values.
    #[serde(skip)]
    pub group: Option<String>,
}

#[derive(EnumString)]
#[strum(serialize_all = "snake_case")]
enum OptionType {
    Select,
    Boolean,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Select {
    current_value: String,
    #[serde(default, deserialize_with = "wire::readable_entries")]
    options: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Switch {
    current_value: bool,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Entry {
    Value(ConfigValue),
    Group {
        #[serde(default)]
        name: String,
        #[serde(default, deserialize_with = "wire::readable_entries")]
        options: Vec<ConfigValue>,
    },
}

impl<'de> Deserialize<'de> for OptionValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match wire::word::<OptionType>(&value, wire::TYPE) {
            Some(OptionType::Select) => {}
            Some(OptionType::Boolean) => {
                let switch = Switch::deserialize(value).map_err(serde::de::Error::custom)?;
                return Ok(Self::Switch(switch.current_value));
            }
            None => return Ok(Self::Other),
        }
        let select = Select::deserialize(value).map_err(serde::de::Error::custom)?;
        let values = select.options.into_iter().flat_map(|entry| match entry {
            Entry::Value(value) => vec![value],
            Entry::Group { name, options } => {
                let in_group = options.into_iter().map(|value| ConfigValue {
                    group: Some(name.clone()),
                    ..value
                });
                in_group.collect()
            }
        });
        Ok(Self::Select {
            current: select.current_value,
            values: values.collect(),
        })
    }
}

/// Every option of the session with its value: the answer to `session/set_config_option`, and
/// what an update of the options carries.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigOptions {
    #[serde(default, deserialize_with = "wire::readable_entries")]
    pub config_options: Vec<ConfigOption>,
}

impl TryFrom<Value> for ConfigOptions {
    type Error = ParseError;

    fn try_from(answer: Value) -> Result<Self, ParseError> {
        wire::read_answer(answer, "session/set_config_option")
    }
}

/// The session's model and those it can take, as agents told them before options did. The
/// protocol's schema no longer has it, and `session/set_model` changes it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelState {
    #[serde(rename = "currentModelId")]
    pub current: String,
    #[serde(
        default,
        rename = "availableModels",
        deserialize_with = "wire::readable_entries"
    )]
    pub models: Vec<ToldModel>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ToldModel {
    #[serde(rename = "modelId")]
    pub id: String,
    pub name: String,
    #[serde(default, deserialize_with = "wire::default_on_error")]
    pub description: Option<String>,
}

/// The session's mode and those it can take, as agents tell them that have no options.
/// `session/set_mode` changes it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModeState {
    #[serde(rename = "currentModeId")]
    pub current: String,
    #[serde(
        default,
        rename = "availableModes",
        deserialize_with = "wire::readable_entries"
    )]
    pub modes: Vec<ToldMode>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ToldMode {
    pub id: String,
    pub name: String,
    #[serde(default, deserialize_with = "wire::default_on_error")]
    pub description: Option<String>,
}
