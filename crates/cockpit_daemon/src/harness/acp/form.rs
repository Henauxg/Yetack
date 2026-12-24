//! A form an agent asks the user to fill in, as the cockpit's questions, and the answer it gets.

use std::collections::{BTreeMap, HashMap};

use acp_protocol::{
    FieldId, FieldKind, FieldOption, FieldValue, FormAnswer, FormField, FormRequest,
};
use cockpit_protocol::{
    AnswerState, AskedQuestion, Decline, FreeText, PendingId, Question, QuestionAnswer,
    QuestionOption, Requirement, Selection,
};

use crate::transcript::AnswerError;

const YES: &str = "Yes";
const NO: &str = "No";

/// A form that waits for the user, one [`Asked`] per question of its card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Form {
    Questions(Vec<Asked>),
    /// A form without a field, which only asks for a yes.
    Consent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Asked {
    field: FormField,
    /// The text field that takes an answer that is none of the options.
    other: Option<FieldId>,
}

impl Form {
    pub(crate) fn new(request: &FormRequest) -> Self {
        let mut asked: Vec<Asked> = Vec::new();
        for field in &request.fields {
            match asked.last_mut() {
                Some(choice) if choice.is_completed_by(field) => {
                    choice.other = Some(field.id.clone());
                }
                _ => asked.push(Asked {
                    field: field.clone(),
                    other: None,
                }),
            }
        }
        if asked.is_empty() {
            Self::Consent
        } else {
            Self::Questions(asked)
        }
    }

    /// The card's questions, under the agent's `message`.
    pub(crate) fn question(&self, pending: PendingId, message: &str) -> Question {
        let message = message.trim();
        let questions = match self {
            Self::Consent => vec![AskedQuestion {
                header: String::new(),
                text: message.to_owned(),
                options: yes_or_no(),
                selection: Selection::Single,
                requirement: Requirement::Required,
                free_text: FreeText::Refused,
                default_answer: None,
            }],
            Self::Questions(asked) => {
                // A lone word, such as opencode's "Questions", says nothing the card does not.
                let mut message = Some(message)
                    .filter(|message| !message.chars().all(|letter| letter.is_ascii_alphabetic()));
                asked
                    .iter()
                    .map(|asked| asked.question(message.take()))
                    .collect()
            }
        };
        Question {
            pending,
            questions,
            answer: AnswerState::Waiting,
            decline: match self {
                Self::Questions(_) => Decline::Offered,
                // Its "No" says the same.
                Self::Consent => Decline::Unavailable,
            },
        }
    }

    /// The form as the user filled it in, with one answer per question of the card. An error says
    /// what the agent would not take, and the card then waits on.
    pub(crate) fn answer(&self, answers: &[QuestionAnswer]) -> Result<FormAnswer, AnswerError> {
        let asked = match self {
            Self::Questions(asked) => asked,
            Self::Consent => {
                return match answers {
                    [answer] if picked(answer, YES) => Ok(FormAnswer::Accept {
                        content: BTreeMap::new(),
                    }),
                    [answer] if picked(answer, NO) => Ok(FormAnswer::Decline),
                    _ => Err(refused("the agent only takes a yes or a no")),
                };
            }
        };
        let mut content = BTreeMap::new();
        for (asked, answer) in asked.iter().zip(answers) {
            asked.fill(answer, &mut content)?;
        }
        Ok(FormAnswer::Accept { content })
    }
}

impl Asked {
    /// Whether `field` takes what the options of this choice do not hold. The protocol has no word
    /// for it: an agent names such a field after the choice, as `q0_custom` after `q0`. One it
    /// requires is no such field, since it needs an answer whatever the choice.
    fn is_completed_by(&self, field: &FormField) -> bool {
        let choice = matches!(
            self.field.kind,
            FieldKind::Choice(_) | FieldKind::Choices(_)
        );
        let rest = field.id.as_str().strip_prefix(self.field.id.as_str());
        choice
            && self.other.is_none()
            && field.kind == FieldKind::Text
            && !field.required
            && rest.is_some_and(|rest| rest.starts_with('_'))
    }

    fn name(&self) -> &str {
        filled(self.field.title.as_deref()).unwrap_or(self.field.id.as_str())
    }

    fn question(&self, message: Option<&str>) -> AskedQuestion {
        let (options, selection) = match &self.field.kind {
            FieldKind::Text | FieldKind::Integer | FieldKind::Number => {
                (Vec::new(), Selection::Single)
            }
            FieldKind::Switch => (yes_or_no(), Selection::Single),
            FieldKind::Choice(options) => (shown(options), Selection::Single),
            FieldKind::Choices(options) => (shown(options), Selection::Multiple),
        };
        let own = filled(self.field.description.as_deref());
        let text = match (message, own) {
            (Some(message), Some(own)) => format!("{message}\n\n{own}"),
            (Some(text), None) | (None, Some(text)) => text.to_owned(),
            (None, None) => self.name().to_owned(),
        };
        AskedQuestion {
            header: self.name().to_owned(),
            text,
            options,
            selection,
            requirement: if self.field.required {
                Requirement::Required
            } else {
                Requirement::Optional
            },
            free_text: self.free_text(),
            default_answer: None,
        }
    }

    fn free_text(&self) -> FreeText {
        let typed = match self.field.kind {
            FieldKind::Text | FieldKind::Integer | FieldKind::Number => true,
            FieldKind::Switch => false,
            FieldKind::Choice(_) | FieldKind::Choices(_) => self.other.is_some(),
        };
        if typed {
            FreeText::Accepted
        } else {
            FreeText::Refused
        }
    }

    /// Adds what `answer` gives this question's fields. An empty answer leaves them out, where the
    /// agent allows it.
    fn fill(
        &self,
        answer: &QuestionAnswer,
        content: &mut BTreeMap<FieldId, FieldValue>,
    ) -> Result<(), AnswerError> {
        let name = self.name();
        // `yetack answer` gives every text as an option.
        let typed = filled(answer.other.as_deref())
            .or_else(|| filled(answer.selected.first().map(String::as_str)));
        let is_empty = match &self.field.kind {
            // The label of an option can be blank.
            FieldKind::Choice(_) | FieldKind::Choices(_) => {
                answer.selected.is_empty() && typed.is_none()
            }
            FieldKind::Text | FieldKind::Integer | FieldKind::Number | FieldKind::Switch => {
                typed.is_none()
            }
        };
        if is_empty {
            return if self.field.required {
                Err(refused(&format!("{name} needs an answer")))
            } else {
                Ok(())
            };
        }
        let value = match &self.field.kind {
            FieldKind::Text => typed.map(|text| FieldValue::Text(text.to_owned())),
            FieldKind::Integer => typed
                .map(|text| text.parse::<i64>().map(FieldValue::Integer))
                .transpose()
                .map_err(|_| refused(&format!("{name} takes a whole number")))?,
            FieldKind::Number => typed
                .map(|text| number(text).ok_or_else(|| refused(&format!("{name} takes a number"))))
                .transpose()?,
            FieldKind::Switch if picked(answer, YES) => Some(FieldValue::Switch(true)),
            FieldKind::Switch if picked(answer, NO) => Some(FieldValue::Switch(false)),
            FieldKind::Switch => {
                return Err(refused(&format!("{name} takes a yes or a no")));
            }
            FieldKind::Choice(options) => {
                let mut values = self.values(options, answer, content)?;
                values.pop().map(FieldValue::Text)
            }
            FieldKind::Choices(options) => {
                let values = self.values(options, answer, content)?;
                (!values.is_empty()).then_some(FieldValue::Choices(values))
            }
        };
        if let Some(value) = value {
            content.insert(self.field.id.clone(), value);
        }
        Ok(())
    }

    /// The values of the options picked. A text goes to the field that takes it, or counts as the
    /// option it names.
    fn values(
        &self,
        options: &[FieldOption],
        answer: &QuestionAnswer,
        content: &mut BTreeMap<FieldId, FieldValue>,
    ) -> Result<Vec<String>, AnswerError> {
        let labels = labels(options);
        let value_of = |label: &str| {
            // Two options can differ by the case alone.
            let exact = labels.iter().position(|shown| shown == label);
            let named = || {
                let mut shown = labels.iter();
                shown.position(|shown| shown.eq_ignore_ascii_case(label))
            };
            let option = options.get(exact.or_else(named)?)?;
            Some(option.value.clone())
        };
        let not_offered = || refused(&format!("{} takes only its options", self.name()));
        let picked = answer.selected.iter().map(|label| value_of(label));
        let mut values = picked
            .collect::<Option<Vec<String>>>()
            .ok_or_else(not_offered)?;
        if let Some(text) = filled(answer.other.as_deref()) {
            match &self.other {
                Some(field) => {
                    content.insert(field.clone(), FieldValue::Text(text.to_owned()));
                }
                None => values.push(value_of(text).ok_or_else(not_offered)?),
            }
        }
        Ok(values)
    }
}

/// The text without the space around it, or `None` when nothing is left.
fn filled(text: Option<&str>) -> Option<&str> {
    text.map(str::trim).filter(|text| !text.is_empty())
}

/// JSON has no infinity.
fn number(text: &str) -> Option<FieldValue> {
    let number: f64 = text.parse().ok()?;
    number.is_finite().then_some(FieldValue::Number(number))
}

fn picked(answer: &QuestionAnswer, label: &str) -> bool {
    let mut given = answer.selected.iter().chain(&answer.other);
    given.any(|given| given.trim().eq_ignore_ascii_case(label))
}

fn yes_or_no() -> Vec<QuestionOption> {
    let option = |label: &str| QuestionOption {
        label: label.to_owned(),
        description: String::new(),
    };
    vec![option(YES), option(NO)]
}

/// The options for people. An answer names an option by its label alone, so one whose title is
/// empty or another's too shows its value.
fn labels(options: &[FieldOption]) -> Vec<String> {
    let mut titles: HashMap<&str, usize> = HashMap::new();
    for option in options {
        *titles.entry(option.title.as_str()).or_default() += 1;
    }
    let label = |option: &FieldOption| match titles.get(option.title.as_str()) {
        _ if option.title.trim().is_empty() => option.value.clone(),
        Some(2..) if option.title != option.value => format!("{} ({})", option.title, option.value),
        _ => option.title.clone(),
    };
    options.iter().map(label).collect()
}

fn shown(options: &[FieldOption]) -> Vec<QuestionOption> {
    let labelled = labels(options).into_iter().zip(options);
    labelled
        .map(|(label, option)| QuestionOption {
            label,
            description: option.description.clone().unwrap_or_default(),
        })
        .collect()
}

fn refused(why: &str) -> AnswerError {
    AnswerError::Mismatch(why.to_owned())
}

#[cfg(test)]
mod tests {
    use acp_protocol::{AgentMessage, AgentRequest};
    use serde_json::{Value, json};

    use super::*;

    fn request(message: &str, properties: &Value) -> FormRequest {
        // The text keeps the order of the fields, which a `Value` does not.
        let line = format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"elicitation/create","params":{{"mode":"form",
            "sessionId":"s1","message":"{message}","requestedSchema":{{"type":"object",
            "properties":{properties}}}}}}}"#
        );
        let AgentMessage::Request {
            request: AgentRequest::Form(form),
            ..
        } = line.parse().unwrap()
        else {
            panic!("not a form");
        };
        form
    }

    fn form(properties: &Value) -> Form {
        Form::new(&request("Questions", properties))
    }

    fn questions(form: &Form, message: &str) -> Vec<AskedQuestion> {
        let pending = PendingId::new("p1".to_owned());
        form.question(pending, message).questions
    }

    fn answer(selected: &[&str], other: Option<&str>) -> QuestionAnswer {
        QuestionAnswer {
            selected: selected.iter().map(|&label| label.to_owned()).collect(),
            other: other.map(str::to_owned),
        }
    }

    fn sent(form: &Form, answers: &[QuestionAnswer]) -> Value {
        serde_json::to_value(form.answer(answers).unwrap()).unwrap()
    }

    fn stores() -> Value {
        json!([{"const": "sqlite", "title": "SQLite", "description": "One file"},
            {"const": "redis", "title": "Redis"}])
    }

    #[test]
    fn a_text_field_named_after_a_choice_is_its_other() {
        let form = form(&json!({
            "q0": {"type": "string", "title": "Store", "description": "Which store?",
                "oneOf": stores()},
            "q0_custom": {"type": "string", "title": "Store (other)"},
            "q1": {"type": "array", "title": "Copies", "items": {"anyOf": stores()}},
            "q1_custom": {"type": "string"},
        }));

        let shown = questions(&form, "Questions");

        assert_eq!(shown.len(), 2);
        assert_eq!(shown[0].header, "Store");
        assert_eq!(shown[0].text, "Which store?");
        assert_eq!(shown[0].options[0].label, "SQLite");
        assert_eq!(shown[0].options[0].description, "One file");
        assert_eq!(shown[1].selection, Selection::Multiple);
        assert_eq!(
            sent(
                &form,
                &[
                    answer(&["Redis"], None),
                    answer(&["SQLite", "Redis"], Some("A tape"))
                ]
            ),
            json!({"action": "accept", "content":
                {"q0": "redis", "q1": ["sqlite", "redis"], "q1_custom": "A tape"}})
        );
        assert_eq!(
            sent(&form, &[answer(&[], Some("A tape")), answer(&[], None)]),
            json!({"action": "accept", "content": {"q0_custom": "A tape"}})
        );
    }

    #[test]
    fn a_question_offers_a_text_only_where_the_form_takes_one() {
        let form = form(&json!({
            "a": {"type": "string", "oneOf": stores()},
            "a_custom": {"type": "string"},
            "b": {"type": "string", "oneOf": stores()},
            "c": {"type": "boolean"},
            "d": {"type": "integer"},
        }));
        let takes = |form: &Form| -> Vec<FreeText> {
            let shown = questions(form, "Questions");
            shown.iter().map(|asked| asked.free_text).collect()
        };

        assert_eq!(
            takes(&form),
            [
                FreeText::Accepted,
                FreeText::Refused,
                FreeText::Refused,
                FreeText::Accepted
            ]
        );
        assert_eq!(takes(&Form::Consent), [FreeText::Refused]);
    }

    #[test]
    fn a_choice_without_an_other_takes_its_options_alone() {
        let form = form(&json!({"store": {"type": "string", "title": "Store", "oneOf": stores()}}));

        assert_eq!(
            sent(&form, &[answer(&[], Some("redis"))]),
            json!({"action": "accept", "content": {"store": "redis"}})
        );
        let error = form.answer(&[answer(&[], Some("A tape"))]).unwrap_err();
        assert_eq!(error, refused("Store takes only its options"));
    }

    /// The card's answer names an option by its label alone.
    #[test]
    fn options_with_like_titles_keep_their_own_values() {
        let form = form(&json!({"branch": {"type": "string", "oneOf": [
            {"const": "upper", "title": "Main"}, {"const": "lower", "title": "main"},
            {"const": "a1", "title": "Fix the cart"}, {"const": "b2", "title": "Fix the cart"},
            {"const": "none", "title": ""}]}}));
        let shown = questions(&form, "Questions");
        let labels = shown[0].options.iter().map(|option| option.label.as_str());
        let labels: Vec<&str> = labels.collect();
        let values = labels.iter().map(|label| {
            let sent = sent(&form, &[answer(&[label], None)]);
            sent["content"]["branch"].as_str().unwrap().to_owned()
        });

        assert_eq!(
            values.collect::<Vec<String>>(),
            ["upper", "lower", "a1", "b2", "none"]
        );
        assert_eq!(
            labels,
            [
                "Main",
                "main",
                "Fix the cart (a1)",
                "Fix the cart (b2)",
                "none"
            ]
        );
    }

    #[test]
    fn numbers_and_switches_go_as_such() {
        let form = form(&json!({"a": {"type": "integer"}, "b": {"type": "number"},
            "c": {"type": "boolean"}, "d": {"type": "string"}}));
        let typed = |text: &str| answer(&[], Some(text));
        let answered = |hours: &str, ratio: &str| {
            form.answer(&[
                typed(hours),
                typed(ratio),
                answer(&["No"], None),
                typed("Oslo"),
            ])
        };

        assert_eq!(
            serde_json::to_value(answered("3", "0.5").unwrap()).unwrap(),
            json!({"action": "accept", "content": {"a": 3, "b": 0.5, "c": false, "d": "Oslo"}})
        );
        assert_eq!(
            answered("soon", "0.5"),
            Err(refused("a takes a whole number"))
        );
        assert_eq!(answered("3", "inf"), Err(refused("b takes a number")));
    }

    #[test]
    fn only_a_field_the_agent_requires_needs_an_answer() {
        let properties = json!({"city": {"type": "string"}, "later": {"type": "boolean"}});
        let mut request = request("Questions", &properties);
        request.fields[0].required = true;
        let form = Form::new(&request);

        let shown = questions(&form, "Questions");
        let needs: Vec<Requirement> = shown.iter().map(|asked| asked.requirement).collect();

        assert_eq!(needs, [Requirement::Required, Requirement::Optional]);
        assert_eq!(
            sent(&form, &[answer(&[], Some("Oslo")), answer(&[], None)]),
            json!({"action": "accept", "content": {"city": "Oslo"}})
        );
        assert_eq!(
            form.answer(&[answer(&[], Some(" ")), answer(&["Yes"], None)]),
            Err(refused("city needs an answer"))
        );
    }

    #[test]
    fn a_typed_answer_goes_without_the_choice_even_where_the_agent_requires_it() {
        let properties = json!({"q0": {"type": "string", "oneOf": stores()},
            "q0_custom": {"type": "string"}});
        let mut request = request("Questions", &properties);
        request.fields[0].required = true;
        let form = Form::new(&request);

        assert_eq!(
            sent(&form, &[answer(&[], Some("A tape"))]),
            json!({"action": "accept", "content": {"q0_custom": "A tape"}})
        );
    }

    #[test]
    fn a_text_field_the_agent_requires_is_a_question_of_its_own() {
        let properties = json!({"size": {"type": "string", "enum": ["small", "large"]},
            "size_reason": {"type": "string"}});
        let mut request = request("Questions", &properties);
        request.fields[1].required = true;
        let form = Form::new(&request);

        let shown = questions(&form, "Questions");
        let needs: Vec<(&str, Requirement)> = shown
            .iter()
            .map(|asked| (asked.header.as_str(), asked.requirement))
            .collect();

        assert_eq!(
            needs,
            [
                ("size", Requirement::Optional),
                ("size_reason", Requirement::Required)
            ]
        );
        assert_eq!(
            form.answer(&[answer(&["small"], None), answer(&[], None)]),
            Err(refused("size_reason needs an answer"))
        );
    }

    /// `yetack answer` does not know the question's options, so it gives every text as one.
    #[test]
    fn a_field_without_options_takes_a_text_given_as_an_option() {
        let properties = json!({"city": {"type": "string"}, "hours": {"type": "integer"}});
        let mut request = request("Questions", &properties);
        request.fields[0].required = true;
        let form = Form::new(&request);

        assert_eq!(
            sent(&form, &[answer(&["Oslo"], None), answer(&["3"], None)]),
            json!({"action": "accept", "content": {"city": "Oslo", "hours": 3}})
        );
        assert_eq!(
            form.answer(&[answer(&["Oslo"], None), answer(&["soon"], None)]),
            Err(refused("hours takes a whole number"))
        );
        assert_eq!(
            form.answer(&[answer(&[" "], None), answer(&["3"], None)]),
            Err(refused("city needs an answer"))
        );
    }

    #[test]
    fn a_form_without_a_field_takes_a_yes_or_a_no() {
        let form = form(&json!({}));

        let shown = questions(&form, "Send the report now?");

        assert_eq!(shown[0].text, "Send the report now?");
        assert_eq!(
            sent(&form, &[answer(&["Yes"], None)]),
            json!({"action": "accept", "content": {}})
        );
        assert_eq!(
            sent(&form, &[answer(&["No"], None)]),
            json!({"action": "decline"})
        );
        assert!(form.answer(&[answer(&[], Some("Later"))]).is_err());
    }

    #[test]
    fn the_message_shows_unless_it_is_a_lone_word() {
        let bare = form(&json!({"city": {"type": "string"}}));
        let told = form(&json!({"city": {"type": "string", "description": "Which city?"}}));

        assert_eq!(questions(&bare, "Questions")[0].text, "city");
        assert_eq!(questions(&bare, "Where to?")[0].text, "Where to?");
        assert_eq!(
            questions(&told, "I need a place.")[0].text,
            "I need a place.\n\nWhich city?"
        );
    }
}
