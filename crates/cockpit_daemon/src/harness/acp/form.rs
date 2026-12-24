//! A form an agent asks the user to fill in, as the cockpit's questions, and the answer it gets.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Display;

use acp_protocol::{
    FieldId, FieldKind, FieldOption, FieldValue, FormAnswer, FormField, FormRequest, Limits,
};
use cockpit_protocol::{
    AnswerState, AskedQuestion, Decline, FreeText, PendingId, Question, QuestionAnswer,
    QuestionOption, Requirement, Selection,
};

use crate::transcript::AnswerError;
use crate::transcript::tools::MAX_OUTPUT_BYTES;

const YES: &str = "Yes";
const NO: &str = "No";

/// A form that waits for the user, one [`Asked`] per question of its card.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Form {
    Questions(Vec<Asked>),
    /// A form without a field, which only asks for a yes.
    Consent,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Asked {
    field: FormField,
    other: Option<OtherField>,
}

/// The text field that takes an answer that is none of the options.
#[derive(Debug, Clone, PartialEq, Eq)]
struct OtherField {
    id: FieldId,
    limits: Limits<u64>,
    default: Option<String>,
}

impl Form {
    pub(crate) fn new(request: &FormRequest) -> Self {
        let mut asked: Vec<Asked> = Vec::new();
        for field in &request.fields {
            if let Some(choice) = asked.last_mut()
                && let Some(other) = choice.other_field(field)
            {
                choice.other = Some(other);
                continue;
            }
            asked.push(Asked {
                field: field.clone(),
                other: None,
            });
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
    /// `field`, when it takes what the options of this choice do not hold. The protocol has no word
    /// for it: an agent names such a field after the choice, as `q0_custom` after `q0`. One it
    /// requires is no such field, since it needs an answer whatever the choice.
    fn other_field(&self, field: &FormField) -> Option<OtherField> {
        let FieldKind::Text(limits) = field.kind else {
            return None;
        };
        let choice = matches!(
            self.field.kind,
            FieldKind::Choice(_) | FieldKind::Choices { .. }
        );
        let rest = field.id.as_str().strip_prefix(self.field.id.as_str());
        let completes = choice
            && self.other.is_none()
            && !field.required
            && rest.is_some_and(|rest| rest.starts_with('_'));
        completes.then(|| OtherField {
            id: field.id.clone(),
            limits,
            default: match &field.default {
                Some(FieldValue::Text(text)) => Some(text.clone()),
                _ => None,
            },
        })
    }

    fn name(&self) -> &str {
        filled(self.field.title.as_deref()).unwrap_or(self.field.id.as_str())
    }

    fn question(&self, message: Option<&str>) -> AskedQuestion {
        let (options, selection) = match &self.field.kind {
            FieldKind::Text(_) | FieldKind::Integer(_) | FieldKind::Number(_) => {
                (Vec::new(), Selection::Single)
            }
            FieldKind::Switch => (yes_or_no(), Selection::Single),
            FieldKind::Choice(options) => (shown(options), Selection::Single),
            FieldKind::Choices { options, .. } => (shown(options), Selection::Multiple),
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
            requirement: if self.field.required && self.empty_default().is_none() {
                Requirement::Required
            } else {
                Requirement::Optional
            },
            free_text: self.free_text(),
            default_answer: self.default_answer(),
        }
    }

    /// The answer that gives the agent's own defaults, `None` when it has none or would refuse
    /// it: the card then starts empty.
    fn default_answer(&self) -> Option<QuestionAnswer> {
        // Each option once, the first of those with its value.
        let picks = |options: &[FieldOption], values: &[String]| -> Vec<String> {
            let labelled = options.iter().zip(labels(options)).rev();
            let mut labels: HashMap<&str, String> = labelled
                .map(|(option, label)| (option.value.as_str(), label))
                .collect();
            let picked = values.iter().map(String::as_str);
            picked.filter_map(|value| labels.remove(value)).collect()
        };
        let mut answer = QuestionAnswer {
            selected: Vec::new(),
            other: None,
        };
        match (&self.field.kind, &self.field.default) {
            (_, Some(FieldValue::Text(text))) if text.len() > MAX_OUTPUT_BYTES => {}
            (FieldKind::Text(_), Some(FieldValue::Text(text))) => {
                answer.other = Some(text.clone());
            }
            (FieldKind::Integer(_), Some(FieldValue::Integer(number))) => {
                answer.other = Some(number.to_string());
            }
            (FieldKind::Number(_), Some(FieldValue::Number(number))) => {
                answer.other = Some(number.to_string());
            }
            (FieldKind::Switch, Some(FieldValue::Switch(on))) => {
                let label = if *on { YES } else { NO };
                answer.selected.push(label.to_owned());
            }
            (FieldKind::Choice(options), Some(FieldValue::Text(value))) => {
                answer.selected = picks(options, std::slice::from_ref(value));
            }
            (FieldKind::Choices { options, .. }, Some(FieldValue::Choices(values))) => {
                answer.selected = picks(options, values);
            }
            _ => {}
        }
        // One choice goes without a typed answer.
        let takes_both = matches!(self.field.kind, FieldKind::Choices { .. });
        if let Some(text) = self.other.as_ref().and_then(|other| other.default.as_ref())
            && text.len() <= MAX_OUTPUT_BYTES
            && (takes_both || answer.selected.is_empty())
        {
            answer.other = Some(text.clone());
        }
        answer.other = answer.other.filter(|text| !text.trim().is_empty());
        let fits = !answer.is_empty() && self.fill(&answer, &mut BTreeMap::new()).is_ok();
        fits.then_some(answer)
    }

    /// The default of a field that starts empty: the agent takes an empty answer to it, even
    /// where it requires one.
    fn empty_default(&self) -> Option<FieldValue> {
        let default = self.field.default.as_ref()?;
        let is_empty = match (&self.field.kind, default) {
            (FieldKind::Text(limits), FieldValue::Text(text)) => {
                text.is_empty() && limits.allows(&0)
            }
            (FieldKind::Choices { count, .. }, FieldValue::Choices(values)) => {
                values.is_empty() && count.allows(&0)
            }
            _ => false,
        };
        is_empty.then(|| default.clone())
    }

    fn free_text(&self) -> FreeText {
        let typed = match self.field.kind {
            FieldKind::Text(_) | FieldKind::Integer(_) | FieldKind::Number(_) => true,
            FieldKind::Switch => false,
            FieldKind::Choice(_) | FieldKind::Choices { .. } => self.other.is_some(),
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
            FieldKind::Choice(_) | FieldKind::Choices { .. } => {
                answer.selected.is_empty() && typed.is_none()
            }
            FieldKind::Text(_)
            | FieldKind::Integer(_)
            | FieldKind::Number(_)
            | FieldKind::Switch => typed.is_none(),
        };
        if is_empty {
            if self.field.required {
                let empty = self.empty_default();
                let empty = empty.ok_or_else(|| refused(&format!("{name} needs an answer")))?;
                content.insert(self.field.id.clone(), empty);
            }
            return Ok(());
        }
        let value = match &self.field.kind {
            FieldKind::Text(limits) => typed
                .map(|text| text_value(name, text, limits))
                .transpose()?,
            FieldKind::Integer(limits) => typed
                .map(|text| {
                    let number: i64 = text
                        .parse()
                        .map_err(|_| refused(&format!("{name} takes a whole number")))?;
                    within(name, number, limits).map(FieldValue::Integer)
                })
                .transpose()?,
            FieldKind::Number(limits) => typed
                .map(|text| {
                    let number =
                        number(text).ok_or_else(|| refused(&format!("{name} takes a number")))?;
                    within(name, number, limits).map(FieldValue::Number)
                })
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
            FieldKind::Choices { options, count } => {
                let values = self.values(options, answer, content)?;
                let picked = u64::try_from(values.len()).unwrap_or(u64::MAX);
                if picked > 0 && !count.allows(&picked) {
                    let takes = counted(count, "option");
                    return Err(refused(&format!("{name} takes {takes}")));
                }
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
        // The first option of a label counts.
        let labelled = labels.iter().enumerate().rev();
        let places: HashMap<&str, usize> = labelled
            .map(|(place, label)| (label.as_str(), place))
            .collect();
        let value_of = |label: &str| {
            // Two options can differ by the case alone.
            let exact = places.get(label).copied();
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
                Some(other) => {
                    let value = text_value(self.name(), text, &other.limits)?;
                    content.insert(other.id.clone(), value);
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
fn number(text: &str) -> Option<f64> {
    let number: f64 = text.parse().ok()?;
    number.is_finite().then_some(number)
}

/// `text` as the answer to the field `name`, whose limits count characters.
fn text_value(name: &str, text: &str, limits: &Limits<u64>) -> Result<FieldValue, AnswerError> {
    let length = u64::try_from(text.chars().count()).unwrap_or(u64::MAX);
    if !limits.allows(&length) {
        let takes = counted(limits, "character");
        return Err(refused(&format!(
            "{name} takes {takes}, and this is {length}"
        )));
    }
    Ok(FieldValue::Text(text.to_owned()))
}

/// `number` as the answer to the field `name`.
fn within<T: PartialOrd + Display>(
    name: &str,
    number: T,
    limits: &Limits<T>,
) -> Result<T, AnswerError> {
    if limits.allows(&number) {
        return Ok(number);
    }
    let takes = match (&limits.least, &limits.most) {
        (Some(least), Some(most)) => format!("a number from {least} to {most}"),
        (Some(least), None) => format!("a number of {least} or more"),
        (None, Some(most)) => format!("a number of {most} or less"),
        (None, None) => "a number".to_owned(),
    };
    Err(refused(&format!("{name} takes {takes}")))
}

/// How many of `unit` the limits allow, in words.
fn counted(limits: &Limits<u64>, unit: &str) -> String {
    let (words, last) = match (limits.least, limits.most) {
        (Some(least), Some(most)) if least == most => (most.to_string(), most),
        (Some(least), Some(most)) => (format!("{least} to {most}"), most),
        (Some(least), None) => (format!("at least {least}"), least),
        (None, Some(most)) => (format!("at most {most}"), most),
        (None, None) => ("any number of".to_owned(), 0),
    };
    if last == 1 {
        format!("{words} {unit}")
    } else {
        format!("{words} {unit}s")
    }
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
    fn a_value_outside_a_fields_limits_is_refused_with_the_limits() {
        let field = |schema: Value| form(&json!({"a": schema}));
        let typed = |text: &str| answer(&[], Some(text));
        let picked = |labels: &[&str]| answer(labels, None);
        let days = json!({"enum": ["sat", "sun", "mon"]});
        for (schema, taken, given, why) in [
            (
                json!({"type": "string", "minLength": 2, "maxLength": 4}),
                typed("\u{c5}l\u{f8}y"),
                typed("Trondheim"),
                "a takes 2 to 4 characters, and this is 9",
            ),
            (
                json!({"type": "string", "maxLength": 1}),
                typed("x"),
                typed("xy"),
                "a takes at most 1 character, and this is 2",
            ),
            (
                json!({"type": "integer", "minimum": 1, "maximum": 5}),
                typed("5"),
                typed("6"),
                "a takes a number from 1 to 5",
            ),
            (
                json!({"type": "number", "maximum": 0.5}),
                typed("0.5"),
                typed("0.6"),
                "a takes a number of 0.5 or less",
            ),
            (
                json!({"type": "number", "minimum": 2}),
                typed("2"),
                typed("-3"),
                "a takes a number of 2 or more",
            ),
            (
                json!({"type": "array", "items": days, "minItems": 2}),
                picked(&["sat", "sun"]),
                picked(&["sat"]),
                "a takes at least 2 options",
            ),
        ] {
            let form = field(schema);

            assert!(form.answer(&[taken]).is_ok(), "{why}");
            assert_eq!(form.answer(&[given]), Err(refused(why)));
        }
    }

    /// The least number of options is for those who pick some.
    #[test]
    fn limits_leave_an_optional_field_optional() {
        let form = form(&json!({
            "a": {"type": "string", "minLength": 2},
            "b": {"type": "array", "items": {"enum": ["sat", "sun"]}, "minItems": 1},
            "c": {"type": "string", "oneOf": stores()},
            "c_custom": {"type": "string", "maxLength": 3},
        }));
        let none = || answer(&[], None);

        assert_eq!(
            sent(&form, &[none(), none(), none()]),
            json!({"action": "accept", "content": {}})
        );
        assert_eq!(
            form.answer(&[none(), none(), answer(&[], Some("A tape"))]),
            Err(refused("c takes at most 3 characters, and this is 6"))
        );
    }

    #[test]
    fn a_question_starts_with_the_forms_default() {
        let form = form(&json!({
            "a": {"type": "string", "default": "Oslo"},
            "b": {"type": "integer", "default": 3},
            "c": {"type": "number", "default": 0.5},
            "d": {"type": "boolean", "default": false},
            "e": {"type": "string", "oneOf": stores(), "default": "redis"},
            "f": {"type": "array", "items": {"anyOf": stores()},
                "default": ["redis", "tape"]},
            "g": {"type": "string", "oneOf": stores()},
            "g_custom": {"type": "string", "default": "A tape"},
        }));

        let shown = questions(&form, "Questions");
        let defaults: Vec<QuestionAnswer> = shown
            .into_iter()
            .map(|asked| asked.default_answer.unwrap())
            .collect();

        assert_eq!(
            defaults,
            [
                answer(&[], Some("Oslo")),
                answer(&[], Some("3")),
                answer(&[], Some("0.5")),
                answer(&["No"], None),
                answer(&["Redis"], None),
                answer(&["Redis"], None),
                answer(&[], Some("A tape")),
            ]
        );
        assert_eq!(
            sent(&form, &defaults),
            json!({"action": "accept", "content": {"a": "Oslo", "b": 3, "c": 0.5,
                "d": false, "e": "redis", "f": ["redis"], "g_custom": "A tape"}})
        );
    }

    #[test]
    fn a_default_that_names_an_option_twice_picks_it_once() {
        let form = form(&json!({
            "a": {"type": "array", "items": {"anyOf": stores()}, "maxItems": 2,
                "default": ["redis", "redis", "sqlite"]},
        }));

        let shown = questions(&form, "Questions");

        assert_eq!(
            shown[0].default_answer,
            Some(answer(&["Redis", "SQLite"], None))
        );
    }

    #[test]
    fn a_default_the_form_would_refuse_is_left_out() {
        let form = form(&json!({
            "none": {"type": "string"},
            "long": {"type": "string", "maxLength": 3, "default": "Oslo"},
            "low": {"type": "integer", "minimum": 5, "default": 3},
            "unknown": {"type": "string", "oneOf": stores(), "default": "tape"},
            "few": {"type": "array", "items": {"anyOf": stores()}, "minItems": 2,
                "default": ["redis"]},
            "blank": {"type": "string", "default": " "},
            "large": {"type": "string", "default": "x".repeat(MAX_OUTPUT_BYTES + 1)},
        }));

        let shown = questions(&form, "Questions");

        assert_eq!(shown.len(), 7);
        for asked in shown {
            assert_eq!(asked.default_answer, None, "{}", asked.header);
        }
    }

    #[test]
    fn a_required_field_whose_default_is_empty_can_be_left_empty() {
        let properties = json!({
            "a": {"type": "string", "default": ""},
            "b": {"type": "array", "items": {"anyOf": stores()}, "default": []},
            "c": {"type": "string", "minLength": 1, "default": ""},
        });
        let mut request = request("Questions", &properties);
        for field in &mut request.fields {
            field.required = true;
        }
        let form = Form::new(&request);
        let needs = questions(&form, "Questions").into_iter();
        let needs: Vec<Requirement> = needs.map(|asked| asked.requirement).collect();
        let none = || answer(&[], None);

        assert_eq!(
            needs,
            [
                Requirement::Optional,
                Requirement::Optional,
                Requirement::Required
            ]
        );
        assert_eq!(
            sent(&form, &[none(), none(), answer(&[], Some("x"))]),
            json!({"action": "accept", "content": {"a": "", "b": [], "c": "x"}})
        );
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
