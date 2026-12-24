//! The settings an agent's program lets the user choose by itself, such as its mode.

use serde::{Deserialize, Serialize};
use strum::VariantArray;

use crate::ids::AgentOptionId;

/// One setting of the program, with its value and those it can take.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentOption {
    /// What `agent.set_option` takes.
    pub id: AgentOptionId,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub category: AgentOptionCategory,
    pub current: AgentOptionValue,
    /// In the program's order. Empty for an option that is on or off.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<AgentOptionChoice>,
}

/// What an option is about, for its place and its icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, VariantArray)]
#[serde(rename_all = "snake_case")]
pub enum AgentOptionCategory {
    Mode,
    Model,
    /// A setting that goes with the model, such as the size of its context.
    ModelConfig,
    Speed,
    ThoughtLevel,
    /// The program named no category, or one the daemon does not know.
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AgentOptionValue {
    /// On or off.
    Switch(bool),
    /// The value of one of the option's choices.
    Choice(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentOptionChoice {
    pub value: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The heading it goes under, for a program that groups its choices.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

impl AgentOption {
    /// Whether the option chooses the agent's model. The first such option of an agent counts.
    #[must_use]
    pub fn chooses_model(&self) -> bool {
        self.category == AgentOptionCategory::Model
            && matches!(self.current, AgentOptionValue::Choice(_))
    }

    /// Whether the option can have `value`.
    #[must_use]
    pub fn takes(&self, value: &AgentOptionValue) -> bool {
        match (&self.current, value) {
            (AgentOptionValue::Switch(_), AgentOptionValue::Switch(_)) => true,
            (AgentOptionValue::Choice(_), AgentOptionValue::Choice(value)) => {
                self.choices.iter().any(|choice| choice.value == *value)
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn option(current: AgentOptionValue, choices: &[&str]) -> AgentOption {
        let choice = |value: &&str| AgentOptionChoice {
            value: (*value).to_owned(),
            name: (*value).to_owned(),
            description: None,
            group: None,
        };
        AgentOption {
            id: AgentOptionId::new("tone".to_owned()),
            name: "Tone".to_owned(),
            description: None,
            category: AgentOptionCategory::Other,
            current,
            choices: choices.iter().map(choice).collect(),
        }
    }

    #[test]
    fn an_option_takes_its_own_kind_of_value() {
        let choice = |value: &str| AgentOptionValue::Choice(value.to_owned());
        let tone = option(choice("dry"), &["dry", "warm"]);
        let switch = option(AgentOptionValue::Switch(false), &[]);

        assert!(tone.takes(&choice("warm")));
        assert!(!tone.takes(&choice("loud")));
        assert!(!tone.takes(&AgentOptionValue::Switch(true)));
        assert!(switch.takes(&AgentOptionValue::Switch(true)));
        assert!(!switch.takes(&choice("true")));
    }

    #[test]
    fn a_category_of_a_newer_daemon_reads_as_other() {
        let read: AgentOptionCategory = serde_json::from_str("\"budget\"").unwrap();

        assert_eq!(read, AgentOptionCategory::Other);
    }
}
