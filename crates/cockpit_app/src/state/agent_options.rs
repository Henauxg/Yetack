//! The settings an agent's program lets the user choose, in its own words: a program of the ACP
//! names its models, its modes and whatever else. The model menu shows them all but the mode, which
//! has a menu of its own.

use cockpit_protocol::{
    AgentId, AgentOption, AgentOptionCategory, AgentOptionId, AgentOptionValue, HarnessKind,
    Request, SetOptionParams,
};

use super::app_state::AppState;
use super::composer::DEFAULT_MODEL;
use super::product::Product;
use super::requests::Outgoing;

/// What the button says of a switch that is on, and its two choices.
const ON: &str = "On";
const OFF: &str = "Off";
const DEFAULT: &str = "default";

/// Under the program's modes.
pub const OWN_MODES: &str = "These are the program's own modes, in its words.";

/// The heading of the program's modes.
pub fn mode_title(program: Product) -> String {
    format!("Mode of {}", program.named())
}

/// What the menu says without an option: the program tells them as it starts.
pub fn nothing_to_choose(program: Product) -> String {
    format!(
        "{} tells what it lets you choose once it runs.",
        program.speaker()
    )
}

/// The options of an agent, by the menu that shows them.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AgentOptions {
    /// The model first, then the others in the program's order.
    pub model: Vec<AgentOption>,
    pub mode: Option<AgentOption>,
    /// The model the agent runs with, for the time before its options come, and for a program that
    /// lists no choice of a model.
    told_model: Option<String>,
}

/// What the model button says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelLabel {
    pub model: String,
    /// The other values that say something by themselves, on one line. Empty without any.
    pub others: String,
}

/// One value an option can take.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub value: AgentOptionValue,
    pub name: String,
    pub description: Option<String>,
    /// The heading above it, when it is the first of its group.
    pub heading: Option<String>,
    pub chosen: bool,
}

impl AgentOptions {
    /// `None` for an agent whose program has the app's own menus.
    pub fn of(state: &AppState, agent: AgentId) -> Option<Self> {
        let entry = state.agents.get(&agent)?;
        if entry.summary.harness != HarnessKind::Acp {
            return None;
        }
        let details = entry.details.loaded();
        let options = details.map_or(&[][..], |details| details.options.as_slice());
        let mut menus = Self {
            told_model: entry.summary.model.clone(),
            ..Self::default()
        };
        for option in options {
            if option.category == AgentOptionCategory::Mode && menus.mode.is_none() {
                menus.mode = Some(option.clone());
            } else {
                menus.model.push(option.clone());
            }
        }
        menus.model.sort_by_key(|option| !option.chooses_model());
        Some(menus)
    }

    pub fn model_label(&self) -> ModelLabel {
        let (model, others) = match self.model.split_first() {
            Some((first, others)) if first.chooses_model() => (Some(current_name(first)), others),
            _ => (self.told_model.clone(), self.model.as_slice()),
        };
        let others: Vec<String> = others.iter().filter_map(short_value).collect();
        ModelLabel {
            model: model.unwrap_or_else(|| DEFAULT_MODEL.to_owned()),
            others: others.join(" · "),
        }
    }
}

/// An option's value as the button says it after the model: a switch that is on by its name, a
/// choice by its value. A switch that is off says nothing, nor does a value named "Default".
fn short_value(option: &AgentOption) -> Option<String> {
    match &option.current {
        AgentOptionValue::Switch(on) => on.then(|| option.name.clone()),
        AgentOptionValue::Choice(_) => {
            Some(current_name(option)).filter(|name| !name.eq_ignore_ascii_case(DEFAULT))
        }
    }
}

/// The option's value, by its name: the value itself when the program lists no such choice.
pub fn current_name(option: &AgentOption) -> String {
    match &option.current {
        AgentOptionValue::Switch(true) => ON.to_owned(),
        AgentOptionValue::Switch(false) => OFF.to_owned(),
        AgentOptionValue::Choice(value) => {
            let mut choices = option.choices.iter();
            let chosen = choices.find(|choice| choice.value == *value);
            chosen.map_or_else(|| value.clone(), |choice| choice.name.clone())
        }
    }
}

/// What the menu lists under an option's name.
pub fn choices(option: &AgentOption) -> Vec<Choice> {
    if let AgentOptionValue::Switch(on) = option.current {
        return [(false, OFF), (true, ON)]
            .map(|(value, name)| Choice {
                value: AgentOptionValue::Switch(value),
                name: name.to_owned(),
                description: None,
                heading: None,
                chosen: value == on,
            })
            .to_vec();
    }
    let mut group: Option<&String> = None;
    let listed = option.choices.iter().map(|choice| {
        let value = AgentOptionValue::Choice(choice.value.clone());
        let starts_group = choice.group.is_some() && choice.group.as_ref() != group;
        group = choice.group.as_ref();
        Choice {
            chosen: value == option.current,
            value,
            name: choice.name.clone(),
            description: choice.description.clone(),
            heading: choice.group.clone().filter(|_| starts_group),
        }
    });
    listed.collect()
}

pub fn choose(agent: AgentId, option: AgentOptionId, value: AgentOptionValue) -> Vec<Outgoing> {
    let params = SetOptionParams {
        agent,
        option,
        value,
    };
    vec![Outgoing::action(agent, Request::AgentSetOption(params))]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Loadable;
    use crate::state::fixtures::{state_with, summary};
    use cockpit_protocol::{AgentDetails, AgentOptionChoice, AgentStatus, AgentSummary};

    fn agent() -> AgentId {
        AgentId::new(1)
    }

    fn option(id: &str, category: AgentOptionCategory, current: AgentOptionValue) -> AgentOption {
        let choice = |value: &str, name: &str, group: Option<&str>| AgentOptionChoice {
            value: value.to_owned(),
            name: name.to_owned(),
            description: None,
            group: group.map(str::to_owned),
        };
        let choices = match current {
            AgentOptionValue::Switch(_) => Vec::new(),
            AgentOptionValue::Choice(_) => vec![
                choice("a", "First", Some("Here")),
                choice("b", "Second", Some("Here")),
                choice("c", "Third", Some("There")),
            ],
        };
        AgentOption {
            id: AgentOptionId::new(id.to_owned()),
            name: id.to_owned(),
            description: None,
            category,
            current,
            choices,
        }
    }

    fn label(model: &str, others: &str) -> ModelLabel {
        ModelLabel {
            model: model.to_owned(),
            others: others.to_owned(),
        }
    }

    fn picked(value: &str) -> AgentOptionValue {
        AgentOptionValue::Choice(value.to_owned())
    }

    fn state(harness: HarnessKind, options: Vec<AgentOption>) -> AppState {
        let mut state = state_with(vec![AgentSummary {
            harness,
            ..summary(1, AgentStatus::Idle)
        }]);
        state.agents.get_mut(&agent()).unwrap().details = Loadable::Loaded(AgentDetails {
            options,
            ..AgentDetails::default()
        });
        state
    }

    #[test]
    fn the_model_leads_its_menu_and_the_mode_has_its_own() {
        let listed = vec![
            option("Mode", AgentOptionCategory::Mode, picked("a")),
            option(
                "Fast",
                AgentOptionCategory::Speed,
                AgentOptionValue::Switch(true),
            ),
            option(
                "Web",
                AgentOptionCategory::Other,
                AgentOptionValue::Switch(false),
            ),
            option("Model", AgentOptionCategory::Model, picked("b")),
            option("Effort", AgentOptionCategory::ThoughtLevel, picked("gone")),
        ];
        let options = AgentOptions::of(&state(HarnessKind::Acp, listed), agent()).unwrap();

        let names: Vec<&str> = options.model.iter().map(|one| one.name.as_str()).collect();
        assert_eq!(names, ["Model", "Fast", "Web", "Effort"]);
        assert_eq!(options.mode.as_ref().unwrap().name, "Mode");
        assert_eq!(options.model_label(), label("Second", "Fast · gone"));
    }

    #[test]
    fn a_value_named_default_says_nothing_after_the_model() {
        let mut effort = option("Effort", AgentOptionCategory::ThoughtLevel, picked("a"));
        effort.choices[0].name = "Default".to_owned();
        let model = option("Model", AgentOptionCategory::Model, picked("b"));
        let options = AgentOptions::of(&state(HarnessKind::Acp, vec![model, effort]), agent());

        assert_eq!(options.unwrap().model_label(), label("Second", ""));
    }

    #[test]
    fn only_a_program_of_the_acp_has_options_of_its_own() {
        let codex = state(HarnessKind::Codex, Vec::new());
        let silent = state(HarnessKind::Acp, Vec::new());

        assert_eq!(AgentOptions::of(&codex, agent()), None);
        let options = AgentOptions::of(&silent, agent()).unwrap();
        assert_eq!(options, AgentOptions::default());
        assert_eq!(options.model_label(), label(DEFAULT_MODEL, ""));
    }

    #[test]
    fn a_heading_goes_over_the_first_choice_of_its_group() {
        let model = option("Model", AgentOptionCategory::Model, picked("b"));
        let switch = option(
            "Fast",
            AgentOptionCategory::Speed,
            AgentOptionValue::Switch(true),
        );

        let listed = choices(&model);
        let headings: Vec<Option<&str>> = listed.iter().map(|one| one.heading.as_deref()).collect();
        assert_eq!(headings, [Some("Here"), None, Some("There")]);
        let chosen: Vec<bool> = listed.iter().map(|one| one.chosen).collect();
        assert_eq!(chosen, [false, true, false]);
        let sides: Vec<(String, bool)> = choices(&switch)
            .into_iter()
            .map(|one| (one.name, one.chosen))
            .collect();
        assert_eq!(sides, [("Off".to_owned(), false), ("On".to_owned(), true)]);
    }
}
