//! What an agent lets its user choose, in whichever of the protocol's three ways it tells it.

use acp_protocol::{
    ChosenValue, ClientRequest, ConfigId, ConfigOption, ConfigValue, ModeChoice, ModeState,
    ModelChoice, ModelState, OpenWord, OptionCategory, OptionChoice, OptionValue, SessionId,
    SwitchType,
};
use cockpit_protocol::{
    AgentOption, AgentOptionCategory, AgentOptionChoice, AgentOptionId, AgentOptionValue,
};

use crate::harness::ChosenOption;
use crate::transcript::tools;

/// The ids of the options made from the modes and the models of older agents. No agent's own
/// option has them.
const MODES_ID: &str = "yetack:mode";
const MODELS_ID: &str = "yetack:model";
const MODES_NAME: &str = "Mode";
const MODELS_NAME: &str = "Model";
/// Every change of the options sends them all to each client that shows the agent.
const MAX_OPTIONS: usize = 50;
const MAX_CHOICES: usize = 1000;

/// The option that chooses the model, and the model in force.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ModelInForce {
    pub(crate) option: AgentOptionId,
    pub(crate) model: String,
}

/// The settings of a session, as the agent last told them.
#[derive(Debug, Clone, Default)]
pub(crate) struct SessionOptions {
    told: Vec<ConfigOption>,
    modes: Option<ModeState>,
    models: Option<ModelState>,
}

impl SessionOptions {
    /// Takes what the agent told as the session opened. What it told before that stays where the
    /// answer says nothing.
    pub(crate) fn opened(
        &mut self,
        told: Vec<ConfigOption>,
        modes: Option<ModeState>,
        models: Option<ModelState>,
    ) {
        self.replace(told);
        self.modes = modes;
        self.models = models;
    }

    /// An agent tells all its options at once. Returns whether it told any.
    pub(crate) fn replace(&mut self, told: Vec<ConfigOption>) -> bool {
        let any = !told.is_empty();
        if any {
            self.told = told;
        }
        any
    }

    /// The agent went into `mode` by itself. One that has both ways may tell it in the older one
    /// alone.
    pub(crate) fn enter_mode(&mut self, mode: String) {
        let modes = self
            .told
            .iter_mut()
            .filter(|told| category(told) == AgentOptionCategory::Mode);
        for told in modes {
            if let OptionValue::Select { current, values } = &mut told.value
                && values.iter().any(|value| value.value == mode)
            {
                current.clone_from(&mode);
            }
        }
        if let Some(modes) = &mut self.modes {
            modes.current = mode;
        }
    }

    /// The options as the user sees them. The modes and the models of older agents join only where
    /// no option stands for them: some agents tell both.
    pub(crate) fn shown(&self) -> Vec<AgentOption> {
        let mut shown: Vec<AgentOption> = self.told.iter().filter_map(shown).collect();
        let has = |shown: &[AgentOption], category| {
            shown.iter().any(|option| option.category == category)
        };
        if let Some(models) = &self.models
            && !has(&shown, AgentOptionCategory::Model)
        {
            let choices = models.models.iter();
            let choices =
                choices.map(|model| choice(&model.id, &model.name, model.description.as_deref()));
            shown.insert(
                0,
                AgentOption {
                    id: AgentOptionId::new(MODELS_ID.to_owned()),
                    name: MODELS_NAME.to_owned(),
                    description: None,
                    category: AgentOptionCategory::Model,
                    current: AgentOptionValue::Choice(models.current.clone()),
                    choices: choices.take(MAX_CHOICES).collect(),
                },
            );
        }
        if let Some(modes) = &self.modes
            && !has(&shown, AgentOptionCategory::Mode)
        {
            let choices = modes.modes.iter();
            let choices =
                choices.map(|mode| choice(&mode.id, &mode.name, mode.description.as_deref()));
            shown.insert(
                0,
                AgentOption {
                    id: AgentOptionId::new(MODES_ID.to_owned()),
                    name: MODES_NAME.to_owned(),
                    description: None,
                    category: AgentOptionCategory::Mode,
                    current: AgentOptionValue::Choice(modes.current.clone()),
                    choices: choices.take(MAX_CHOICES).collect(),
                },
            );
        }
        shown.truncate(MAX_OPTIONS);
        shown
    }

    pub(crate) fn model(&self) -> Option<ModelInForce> {
        let option = self.shown().into_iter().find(AgentOption::chooses_model)?;
        match option.current {
            AgentOptionValue::Choice(model) => Some(ModelInForce {
                option: option.id,
                model,
            }),
            AgentOptionValue::Switch(_) => None,
        }
    }

    /// The request that makes `choice`. `None` when the session has no such option.
    pub(crate) fn request(
        &self,
        session_id: SessionId,
        choice: &ChosenOption,
    ) -> Option<ClientRequest> {
        let ChosenOption { option, value } = choice;
        if !self.shown().iter().any(|shown| shown.id == *option) {
            return None;
        }
        match (option.as_str(), value) {
            (MODES_ID, AgentOptionValue::Choice(mode)) => {
                let mode = mode.clone();
                return Some(ClientRequest::SetMode(ModeChoice { session_id, mode }));
            }
            (MODELS_ID, AgentOptionValue::Choice(model)) => {
                let model = model.clone();
                return Some(ClientRequest::SetModel(ModelChoice { session_id, model }));
            }
            _ => {}
        }
        let told = self
            .told
            .iter()
            .find(|told| told.id.as_str() == option.as_str())?;
        let value = match (&told.value, value) {
            (OptionValue::Select { .. }, AgentOptionValue::Choice(value)) => ChosenValue::Value {
                value: value.clone(),
            },
            (OptionValue::Switch(_), AgentOptionValue::Switch(value)) => ChosenValue::Switch {
                kind: SwitchType::Boolean,
                value: *value,
            },
            _ => return None,
        };
        Some(ClientRequest::SetOption(OptionChoice {
            session_id,
            option: ConfigId::new(option.as_str().to_owned()),
            value,
        }))
    }

    /// The agent took `choice`, and did not tell its options again.
    pub(crate) fn chosen(&mut self, choice: ChosenOption) {
        let ChosenOption { option, value } = choice;
        match (option.as_str(), value) {
            (MODES_ID, AgentOptionValue::Choice(mode)) => self.enter_mode(mode),
            (MODELS_ID, AgentOptionValue::Choice(model)) => {
                if let Some(models) = &mut self.models {
                    models.current = model;
                }
            }
            (_, value) => {
                let told = self
                    .told
                    .iter_mut()
                    .find(|told| told.id.as_str() == option.as_str());
                match (told.map(|told| &mut told.value), value) {
                    (
                        Some(OptionValue::Select { current, .. }),
                        AgentOptionValue::Choice(value),
                    ) => {
                        *current = value;
                    }
                    (Some(OptionValue::Switch(on)), AgentOptionValue::Switch(value)) => *on = value,
                    _ => {}
                }
            }
        }
    }
}

/// `None` for an option of a type no client can show.
fn shown(told: &ConfigOption) -> Option<AgentOption> {
    let (current, choices) = match &told.value {
        OptionValue::Select { current, values } => {
            let choices: Vec<AgentOptionChoice> =
                values.iter().take(MAX_CHOICES).map(told_choice).collect();
            (AgentOptionValue::Choice(current.clone()), choices)
        }
        OptionValue::Switch(on) => (AgentOptionValue::Switch(*on), Vec::new()),
        OptionValue::Other => return None,
    };
    Some(AgentOption {
        id: AgentOptionId::new(told.id.as_str().to_owned()),
        name: tools::one_line(&told.name),
        description: line_of(told.description.as_deref()),
        category: category(told),
        current,
        choices,
    })
}

fn told_choice(value: &ConfigValue) -> AgentOptionChoice {
    AgentOptionChoice {
        group: line_of(value.group.as_deref()),
        ..choice(&value.value, &value.name, value.description.as_deref())
    }
}

fn choice(value: &str, name: &str, description: Option<&str>) -> AgentOptionChoice {
    AgentOptionChoice {
        value: value.to_owned(),
        name: tools::one_line(name),
        description: line_of(description),
        group: None,
    }
}

fn line_of(text: Option<&str>) -> Option<String> {
    let line = tools::one_line(text?);
    (!line.is_empty()).then_some(line)
}

fn category(told: &ConfigOption) -> AgentOptionCategory {
    match &told.category {
        Some(OpenWord::Known(OptionCategory::Mode)) => AgentOptionCategory::Mode,
        Some(OpenWord::Known(OptionCategory::Model)) => AgentOptionCategory::Model,
        Some(OpenWord::Known(OptionCategory::ModelConfig)) => AgentOptionCategory::ModelConfig,
        Some(OpenWord::Known(OptionCategory::Speed)) => AgentOptionCategory::Speed,
        Some(OpenWord::Known(OptionCategory::ThoughtLevel)) => AgentOptionCategory::ThoughtLevel,
        Some(OpenWord::Unknown(_)) | None => AgentOptionCategory::Other,
    }
}

#[cfg(test)]
mod tests {
    use acp_protocol::SessionAnswer;
    use serde_json::{Value, json};

    use super::*;

    fn opened(answer: Value) -> SessionOptions {
        let answer = SessionAnswer::try_from(answer).unwrap();
        let mut options = SessionOptions::default();
        options.opened(answer.config_options, answer.modes, answer.models);
        options
    }

    fn select(id: &str, category: Option<&str>) -> Value {
        json!({"id": id, "name": id, "category": category, "type": "select", "currentValue": "a",
            "options": [{"value": "a", "name": "A"}, {"value": "b", "name": "B"}]})
    }

    fn choice(option: &str, value: &str) -> ChosenOption {
        ChosenOption {
            option: AgentOptionId::new(option.to_owned()),
            value: AgentOptionValue::Choice(value.to_owned()),
        }
    }

    fn session() -> SessionId {
        SessionId::new("s1".to_owned())
    }

    fn categories(options: &SessionOptions) -> Vec<(String, AgentOptionCategory)> {
        let shown = options.shown().into_iter();
        shown
            .map(|option| (option.id.as_str().to_owned(), option.category))
            .collect()
    }

    #[test]
    fn every_option_shows_but_one_of_an_unknown_type() {
        let options = opened(json!({"configOptions": [
            select("llm", Some("model")),
            select("tone", Some("mood")),
            select("depth", None),
            {"id": "web", "name": "Web\nsearch", "type": "boolean", "currentValue": true},
            {"id": "heat", "name": "Heat", "type": "slider", "currentValue": 3},
        ]}));

        let expected = [
            ("llm", AgentOptionCategory::Model),
            ("tone", AgentOptionCategory::Other),
            ("depth", AgentOptionCategory::Other),
            ("web", AgentOptionCategory::Other),
        ];
        assert_eq!(
            categories(&options),
            expected.map(|(id, category)| (id.to_owned(), category))
        );
        assert_eq!(options.shown()[3].current, AgentOptionValue::Switch(true));
        assert_eq!(options.shown()[3].name, "Web");
        assert_eq!(
            options.model(),
            Some(ModelInForce {
                option: AgentOptionId::new("llm".to_owned()),
                model: "a".to_owned(),
            })
        );
    }

    #[test]
    fn older_modes_and_models_stand_in_for_missing_options() {
        let modes = json!({"currentModeId": "ask",
            "availableModes": [{"id": "ask", "name": "Ask"}, {"id": "plan", "name": "Plan"}]});
        let models = json!({"currentModelId": "small",
            "availableModels": [{"modelId": "small", "name": "Small"}]});
        let old = opened(json!({"modes": modes, "models": models}));
        let both = opened(json!({"modes": modes, "models": models,
            "configOptions": [select("llm", Some("model")), select("how", Some("mode"))]}));

        assert_eq!(
            categories(&old),
            [
                (MODES_ID.to_owned(), AgentOptionCategory::Mode),
                (MODELS_ID.to_owned(), AgentOptionCategory::Model),
            ]
        );
        assert_eq!(
            categories(&both),
            [
                ("llm".to_owned(), AgentOptionCategory::Model),
                ("how".to_owned(), AgentOptionCategory::Mode),
            ]
        );
    }

    /// An agent that has both ways can tell a change in the older one alone.
    #[test]
    fn a_mode_told_the_older_way_changes_the_option_too() {
        let mut options = opened(json!({
            "modes": {"currentModeId": "a", "availableModes": []},
            "configOptions": [select("tone", None), select("how", Some("mode"))],
        }));

        options.enter_mode("b".to_owned());
        options.enter_mode("unknown".to_owned());

        let current: Vec<_> = options
            .shown()
            .into_iter()
            .map(|option| option.current)
            .collect();
        assert_eq!(
            current,
            ["a", "b"].map(|value| AgentOptionValue::Choice(value.to_owned()))
        );
    }

    #[test]
    fn a_choice_goes_the_way_the_agent_told_the_option() {
        let options = opened(json!({
            "modes": {"currentModeId": "ask", "availableModes": []},
            "configOptions": [select("tone", None),
                {"id": "web", "name": "Web", "type": "boolean", "currentValue": true}],
        }));
        let off = |option: &str| ChosenOption {
            option: AgentOptionId::new(option.to_owned()),
            value: AgentOptionValue::Switch(false),
        };

        let request = |choice| options.request(session(), &choice);

        assert!(matches!(
            request(choice(MODES_ID, "plan")),
            Some(ClientRequest::SetMode(ModeChoice { mode, .. })) if mode == "plan"
        ));
        assert!(matches!(
            request(choice("tone", "b")),
            Some(ClientRequest::SetOption(OptionChoice { value: ChosenValue::Value { value }, .. }))
                if value == "b"
        ));
        assert!(matches!(
            request(off("web")),
            Some(ClientRequest::SetOption(OptionChoice {
                value: ChosenValue::Switch { value: false, .. },
                ..
            }))
        ));
        for none in [choice(MODELS_ID, "small"), choice("gone", "b"), off("tone")] {
            assert_eq!(request(none), None);
        }
    }

    #[test]
    fn a_choice_the_agent_took_shows() {
        let mut options = opened(json!({
            "modes": {"currentModeId": "ask", "availableModes": []},
            "configOptions": [select("tone", None),
                {"id": "web", "name": "Web", "type": "boolean", "currentValue": true}],
        }));

        options.chosen(choice(MODES_ID, "plan"));
        options.chosen(choice("tone", "b"));
        options.chosen(ChosenOption {
            option: AgentOptionId::new("web".to_owned()),
            value: AgentOptionValue::Switch(false),
        });

        let current: Vec<_> = options
            .shown()
            .into_iter()
            .map(|option| option.current)
            .collect();
        assert_eq!(
            current,
            [
                AgentOptionValue::Choice("plan".to_owned()),
                AgentOptionValue::Choice("b".to_owned()),
                AgentOptionValue::Switch(false),
            ]
        );
    }
}
