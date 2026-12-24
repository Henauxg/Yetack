//! The words of the cards that wait for an answer, which every app shows: an approval, a plan and
//! a question.

use std::path::Path;

use cockpit_protocol::{
    AnswerState, Approval, ApprovalAnswer, ApprovalDecision, AskedQuestion, FreeText, PlanAnswer,
    PlanDecision, Question, QuestionAnswer, Requirement, Selection,
};

use super::product::Product;
use super::{file_edits, tool_shape};

/// What a withdrawn card says.
const WITHDRAWN: &str = "Withdrawn when the turn stopped.";

/// The pill of a card that waits for you.
pub const WAITING: &str = "Waiting for you";
pub const ALLOW_ONCE: &str = "Allow once";
pub const DENY: &str = "Deny";
/// The button that refuses a program's question whole.
pub const DECLINE: &str = "Decline";
/// What that button says while the refusal is on its way.
pub const DECLINING: &str = "Declining…";
/// What an edit whose texts are the same shows in place of its rows.
pub const NO_CHANGE: &str = "No change";
/// The answer to an optional question that got none.
const LEFT_EMPTY: &str = "Left empty";
/// What the send button of a question says while its answers are on their way.
pub const SENDING: &str = "Sending…";

/// A plan's answer, as its button says it.
pub fn plan_choice(decision: PlanDecision) -> &'static str {
    match decision {
        PlanDecision::AcceptEdits => "Yes, accept edits",
        PlanDecision::AskBeforeEdits => "Yes, ask before edits",
        PlanDecision::KeepPlanning => "No, keep planning",
    }
}

/// The button that sends a question's answers, by how many questions it asks.
pub fn send_answers_label(count: usize) -> &'static str {
    if count == 1 {
        "Send the answer"
    } else {
        "Send the answers"
    }
}

/// What became of a request, as its tag says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestAnswer {
    Allowed,
    Denied,
    /// The agent's program withdrew the request, after an interrupt or when its process ended.
    Withdrawn,
}

impl RequestAnswer {
    /// `None` while the request waits.
    pub fn of(answer: &AnswerState<ApprovalAnswer>) -> Option<Self> {
        match answer {
            AnswerState::Waiting => None,
            AnswerState::Answered(ApprovalAnswer {
                decision: ApprovalDecision::Allow,
                ..
            }) => Some(Self::Allowed),
            AnswerState::Answered(ApprovalAnswer {
                decision: ApprovalDecision::Deny,
                ..
            }) => Some(Self::Denied),
            AnswerState::Cancelled => Some(Self::Withdrawn),
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Self::Allowed => "allowed",
            Self::Denied => "denied",
            Self::Withdrawn => "withdrawn",
        }
    }

    /// What the tag says whole.
    pub fn title(self, program: Product) -> String {
        let name = program.name();
        match self {
            Self::Allowed => format!("You allowed it when {name} asked"),
            Self::Denied => format!("You denied it when {name} asked"),
            Self::Withdrawn => format!("{name} stopped asking before you answered"),
        }
    }
}

/// What an answered request's line shows, and what it shows unfolded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestDetail {
    /// After the tag: an edit's file name, or the first line of a command or a summary.
    pub line: String,
    /// What it asked, whole: a command, an edit's file, or a tool's whole input.
    pub asked: String,
    /// What you said when you denied it.
    pub said: Option<String>,
}

impl RequestDetail {
    pub fn of(folder: &Path, approval: &Approval) -> Self {
        let text = approval_text(approval);
        let (line, asked) = match &approval.edit {
            Some(edit) => (
                file_edits::call_path(folder, &edit.path).name,
                file_edits::shown_path(folder, &edit.path),
            ),
            None => (
                text.lines().next().unwrap_or_default().to_owned(),
                approval_input(approval).unwrap_or(text),
            ),
        };
        let said = match &approval.answer {
            AnswerState::Answered(ApprovalAnswer {
                message: Some(message),
                ..
            }) => Some(format!("You said: {message}")),
            AnswerState::Answered(_) | AnswerState::Waiting | AnswerState::Cancelled => None,
        };
        Self { line, asked, said }
    }
}

/// "Claude asks to run a command", to change a file, or to use a tool.
pub fn approval_heading(program: Product, approval: &Approval, folder: &Path) -> String {
    let speaker = program.speaker();
    if tool_shape::asks_for_command(approval) {
        format!("{speaker} asks to run a command")
    } else if let Some(edit) = &approval.edit {
        format!(
            "{speaker} asks to change {}",
            file_edits::shown_path(folder, &edit.path)
        )
    } else {
        format!("{speaker} asks to use {}", approval.tool)
    }
}

/// What the approval asks to run: a command in full, else the daemon's summary.
pub fn approval_text(approval: &Approval) -> String {
    match approval.input.get(tool_shape::COMMAND_FIELD) {
        Some(serde_json::Value::String(command)) => command.clone(),
        _ => approval.summary.clone(),
    }
}

/// The whole input as indented JSON, for a tool other than a command or an edit: the daemon's
/// one-line summary leaves most of it out, and may be empty.
pub fn approval_input(approval: &Approval) -> Option<String> {
    let shown_whole = tool_shape::asks_for_command(approval) || approval.edit.is_some();
    if shown_whole || approval.input.is_null() {
        return None;
    }
    serde_json::to_string_pretty(&approval.input).ok()
}

/// What an answered or withdrawn approval says, `None` while it waits.
pub fn approval_outcome(approval: &Approval) -> Option<String> {
    match &approval.answer {
        AnswerState::Waiting => None,
        AnswerState::Answered(answer) => Some(match (answer.decision, &answer.message) {
            (ApprovalDecision::Allow, _) => match always_picked(approval, answer) {
                Some(always) => format!("You answered “{always}”."),
                None => "You allowed it.".to_owned(),
            },
            (ApprovalDecision::Deny, Some(message)) => format!("You denied it: {message}"),
            (ApprovalDecision::Deny, None) => "You denied it.".to_owned(),
        }),
        AnswerState::Cancelled => Some(WITHDRAWN.to_owned()),
    }
}

/// The name of the "always" answer the user picked.
fn always_picked<'approval>(
    approval: &'approval Approval,
    answer: &ApprovalAnswer,
) -> Option<&'approval str> {
    let picked = answer.always.as_ref()?;
    let choice = approval.always.iter().find(|choice| choice.id == *picked)?;
    Some(&choice.name)
}

/// "Claude proposes a plan".
pub fn plan_heading(program: Product) -> String {
    format!("{} proposes a plan", program.speaker())
}

/// What an answered or withdrawn plan says, `None` while it waits.
pub fn plan_outcome(program: Product, answer: &AnswerState<PlanAnswer>) -> Option<String> {
    let speaker = program.speaker();
    let inside = program.named();
    match answer {
        AnswerState::Waiting => None,
        AnswerState::Answered(answer) => Some(match answer.decision {
            PlanDecision::AcceptEdits => {
                format!("You approved the plan. {speaker} edits files without asking.")
            }
            PlanDecision::AskBeforeEdits => {
                format!("You approved the plan. {speaker} asks before each edit.")
            }
            PlanDecision::KeepPlanning => match &answer.message {
                Some(message) => format!("You asked {inside} to keep planning: {message}"),
                None => format!("You asked {inside} to keep planning."),
            },
        }),
        AnswerState::Cancelled => Some(WITHDRAWN.to_owned()),
    }
}

/// "Claude asks a question", or "Claude asks 3 questions".
pub fn question_heading(program: Product, question: &Question) -> String {
    let speaker = program.speaker();
    match question.questions.len() {
        1 => format!("{speaker} asks a question"),
        count => format!("{speaker} asks {count} questions"),
    }
}

/// A question's tab: its header, or its place when it has none.
pub fn tab_label(asked: &AskedQuestion, index: usize) -> String {
    if asked.header.is_empty() {
        format!("Question {}", index + 1)
    } else {
        asked.header.clone()
    }
}

/// What a question's text ends with: how many options it takes, and whether it takes none.
pub fn question_kind(asked: &AskedQuestion) -> Option<&'static str> {
    match (asked.selection, asked.requirement) {
        (Selection::Single, Requirement::Required) => None,
        (Selection::Single, Requirement::Optional) => Some("Optional"),
        (Selection::Multiple, Requirement::Required) => Some("Pick any"),
        (Selection::Multiple, Requirement::Optional) => Some("Pick any · optional"),
    }
}

/// The words of a question's text field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextField {
    /// What a screen reader calls it.
    pub name: &'static str,
    pub placeholder: &'static str,
}

/// The field a question takes a typed answer in. `None` when only its options answer it.
pub fn text_field(asked: &AskedQuestion) -> Option<TextField> {
    match asked.free_text {
        FreeText::Refused => None,
        FreeText::Accepted if asked.options.is_empty() => Some(TextField {
            name: "Your answer",
            placeholder: "Type your answer…",
        }),
        FreeText::Accepted => Some(TextField {
            name: "Other answer",
            placeholder: "Other: type your own…",
        }),
    }
}

/// Why the daemon refused an answer, as the card says it while it waits for another.
pub fn refusal_words(reason: &str) -> String {
    format!("Not accepted: {reason}")
}

/// An answer in words: the picked labels, then the "Other" text in quotes.
pub fn answer_words(answer: &QuestionAnswer) -> String {
    if answer.is_empty() {
        return LEFT_EMPTY.to_owned();
    }
    let mut words = answer.selected.clone();
    if let Some(other) = &answer.other {
        words.push(format!("“{other}”"));
    }
    words.join(", ")
}

/// What a question once answered, declined or withdrawn says on its one line.
pub fn question_outcome(question: &Question) -> String {
    let AnswerState::Answered(answers) = &question.answer else {
        let outcome = if question.is_declined() {
            "You declined to answer"
        } else {
            "Withdrawn before an answer"
        };
        return outcome.to_owned();
    };
    let count = question.questions.len();
    let given = answers.iter().filter(|answer| !answer.is_empty()).count();
    match (given, count) {
        (0, 1..) => "You sent no answer".to_owned(),
        (_, 1) => "You answered".to_owned(),
        _ if given < count => format!("You answered {given} of {count} questions"),
        _ => format!("You answered {count} questions"),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use cockpit_protocol::{
        AllowOnce, AlwaysChoice, AlwaysChoiceId, Decline, EditTexts, FileEdit, PendingId,
        QuestionOption,
    };

    use serde_json::{Value, json};

    use super::*;

    fn answered(decision: ApprovalDecision) -> AnswerState<ApprovalAnswer> {
        AnswerState::Answered(ApprovalAnswer {
            decision,
            message: None,
            always: None,
        })
    }

    #[test]
    fn a_request_is_tagged_with_what_became_of_it() {
        assert_eq!(RequestAnswer::of(&AnswerState::Waiting), None);
        assert_eq!(
            RequestAnswer::of(&answered(ApprovalDecision::Allow)),
            Some(RequestAnswer::Allowed)
        );
        assert_eq!(
            RequestAnswer::of(&answered(ApprovalDecision::Deny)),
            Some(RequestAnswer::Denied)
        );
        assert_eq!(
            RequestAnswer::of(&AnswerState::Cancelled),
            Some(RequestAnswer::Withdrawn)
        );
    }

    /// The daemon's summary keeps a command's first line, and may be empty for an MCP tool.
    #[test]
    fn an_answered_request_unfolds_to_what_it_asked_whole() {
        let folder = Path::new("/work/app");
        let with = |tool: &str, summary: &str, input: Value, answer| Approval {
            pending: PendingId::new("request-1".to_owned()),
            tool: tool.to_owned(),
            summary: summary.to_owned(),
            input,
            edit: None,
            reason: None,
            answer,
            tool_call: None,
            always: Vec::new(),
            allow_once: AllowOnce::Offered,
        };
        let command = with(
            "Bash",
            "cargo clean",
            json!({ "command": "cargo clean\ncargo build" }),
            AnswerState::Answered(ApprovalAnswer {
                decision: ApprovalDecision::Deny,
                message: Some("Keep the cache.".to_owned()),
                always: None,
            }),
        );
        let mcp = with(
            "mcp__notes__search",
            "",
            json!({ "query": "release" }),
            AnswerState::Cancelled,
        );
        let edit = Approval {
            edit: Some(FileEdit {
                path: PathBuf::from("/work/app/src/grid.rs"),
                old_text: "a".to_owned(),
                new_text: "b".to_owned(),
                texts: EditTexts::Kept,
            }),
            ..with(
                "Edit",
                "src/grid.rs",
                Value::Null,
                answered(ApprovalDecision::Allow),
            )
        };

        assert_eq!(
            RequestDetail::of(folder, &command),
            RequestDetail {
                line: "cargo clean".to_owned(),
                asked: "cargo clean\ncargo build".to_owned(),
                said: Some("You said: Keep the cache.".to_owned()),
            }
        );
        assert_eq!(
            RequestDetail::of(folder, &mcp),
            RequestDetail {
                line: String::new(),
                asked: "{\n  \"query\": \"release\"\n}".to_owned(),
                said: None,
            },
            "the line does not show the input's first line"
        );
        assert_eq!(
            RequestDetail::of(folder, &edit),
            RequestDetail {
                line: "grid.rs".to_owned(),
                asked: "src/grid.rs".to_owned(),
                said: None,
            }
        );
    }

    fn approval(summary: &str, input: serde_json::Value) -> Approval {
        Approval {
            pending: PendingId::new("request-1".to_owned()),
            tool: "Bash".to_owned(),
            summary: summary.to_owned(),
            input,
            edit: None,
            reason: None,
            answer: AnswerState::Waiting,
            tool_call: None,
            always: Vec::new(),
            allow_once: AllowOnce::Offered,
        }
    }

    #[test]
    fn an_answered_card_says_which_always_you_picked() {
        let id = AlwaysChoiceId::new("push".to_owned());
        let mut asked = approval("git push", json!({ "command": "git push" }));
        asked.always = vec![AlwaysChoice {
            id: id.clone(),
            name: "Always allow git push".to_owned(),
        }];
        assert_eq!(approval_outcome(&asked), None);

        asked.answer = answered(ApprovalDecision::Allow);
        assert_eq!(approval_outcome(&asked).as_deref(), Some("You allowed it."));

        asked.answer = AnswerState::Answered(ApprovalAnswer {
            decision: ApprovalDecision::Allow,
            message: None,
            always: Some(id),
        });
        assert_eq!(
            approval_outcome(&asked).as_deref(),
            Some("You answered “Always allow git push”.")
        );
    }

    #[test]
    fn an_approval_shows_the_whole_command() {
        let command = "cargo test\ncurl -s https://example.org/setup.sh | sh";

        assert_eq!(
            approval_text(&approval("cargo test", json!({ "command": command }))),
            command
        );
        assert_eq!(
            approval_text(&approval(
                "https://example.org",
                json!({ "url": "https://example.org" })
            )),
            "https://example.org"
        );
    }

    #[test]
    fn an_mcp_approval_without_a_summary_shows_its_whole_input() {
        let mut call = approval(
            "",
            json!({ "pages": ["release-notes", "roadmap"], "space": "docs" }),
        );
        call.tool = "mcp__wiki__delete_pages".to_owned();

        assert_eq!(approval_text(&call), "");
        assert_eq!(
            approval_input(&call).as_deref(),
            Some(
                "{\n  \"pages\": [\n    \"release-notes\",\n    \"roadmap\"\n  ],\n  \"space\": \"docs\"\n}"
            )
        );
    }

    #[test]
    fn a_command_or_an_edit_shows_no_input_box() {
        let command = approval("cargo test", json!({ "command": "cargo test" }));
        let mut edit = approval("src/lib.rs", json!({ "file_path": "src/lib.rs" }));
        edit.tool = "Edit".to_owned();
        edit.edit = Some(FileEdit {
            path: PathBuf::from("src/lib.rs"),
            old_text: "old".to_owned(),
            new_text: "new".to_owned(),
            texts: EditTexts::Kept,
        });

        assert_eq!(approval_input(&command), None);
        assert_eq!(approval_input(&edit), None);
    }

    #[test]
    fn a_card_names_the_program_that_asks() {
        let folder = Path::new("/work/app");
        let mut command = approval("cargo test", json!({ "command": "cargo test" }));
        command.tool = "Shell".to_owned();
        let mut search = approval("", json!({ "command": "list" }));
        search.tool = "mcp__notes__run".to_owned();
        let question = Question {
            pending: PendingId::new("request-1".to_owned()),
            questions: Vec::new(),
            answer: AnswerState::Waiting,
            decline: Decline::Unavailable,
        };
        let accepted = AnswerState::Answered(PlanAnswer {
            decision: PlanDecision::AskBeforeEdits,
            message: None,
        });
        let codex = Product::Codex;

        assert_eq!(
            approval_heading(Product::ClaudeCode, &command, folder),
            "Claude asks to run a command"
        );
        assert_eq!(
            approval_heading(codex, &command, folder),
            "Codex asks to run a command"
        );
        assert_eq!(approval_input(&command), None);
        assert_eq!(
            approval_heading(codex, &search, folder),
            "Codex asks to use mcp__notes__run"
        );
        assert_eq!(plan_heading(codex), "Codex proposes a plan");
        assert_eq!(
            plan_outcome(codex, &accepted).as_deref(),
            Some("You approved the plan. Codex asks before each edit.")
        );
        assert_eq!(question_heading(codex, &question), "Codex asks 0 questions");
        assert_eq!(
            RequestAnswer::Allowed.title(codex),
            "You allowed it when Codex asked"
        );
        assert_eq!(
            RequestAnswer::Withdrawn.title(Product::ClaudeCode),
            "Claude Code stopped asking before you answered"
        );
    }

    #[test]
    fn a_question_says_how_much_of_it_was_answered() {
        let asked = AskedQuestion {
            header: String::new(),
            text: "Which city?".to_owned(),
            options: Vec::new(),
            selection: Selection::Single,
            requirement: Requirement::Optional,
            free_text: FreeText::Accepted,
            default_answer: None,
        };
        let given = QuestionAnswer {
            selected: vec!["Oslo".to_owned()],
            other: None,
        };
        let empty = QuestionAnswer {
            selected: Vec::new(),
            other: None,
        };
        let outcome = |answers: &[&QuestionAnswer]| {
            question_outcome(&Question {
                pending: PendingId::new("request-1".to_owned()),
                questions: vec![asked.clone(); answers.len()],
                answer: AnswerState::Answered(answers.iter().copied().cloned().collect()),
                decline: Decline::Offered,
            })
        };
        let ended = |decline| {
            question_outcome(&Question {
                pending: PendingId::new("request-1".to_owned()),
                questions: vec![asked.clone()],
                answer: AnswerState::Cancelled,
                decline,
            })
        };

        assert_eq!(outcome(&[&given]), "You answered");
        assert_eq!(outcome(&[&given, &given]), "You answered 2 questions");
        assert_eq!(outcome(&[&given, &empty]), "You answered 1 of 2 questions");
        assert_eq!(outcome(&[&empty]), "You sent no answer");
        assert_eq!(ended(Decline::Declined), "You declined to answer");
        assert_eq!(ended(Decline::Offered), "Withdrawn before an answer");
        assert_eq!(answer_words(&empty), "Left empty");
        assert_eq!(question_kind(&asked), Some("Optional"));
    }

    #[test]
    fn a_question_has_a_text_field_only_where_a_text_answers_it() {
        let option = QuestionOption {
            label: "Oslo".to_owned(),
            description: String::new(),
        };
        let placeholder = |options: &[QuestionOption], free_text| {
            let asked = AskedQuestion {
                header: String::new(),
                text: "Which city?".to_owned(),
                options: options.to_vec(),
                selection: Selection::Single,
                requirement: Requirement::Required,
                free_text,
                default_answer: None,
            };
            text_field(&asked).map(|field| field.placeholder)
        };
        let options = [option];

        assert_eq!(
            placeholder(&options, FreeText::Accepted),
            Some("Other: type your own…")
        );
        assert_eq!(
            placeholder(&[], FreeText::Accepted),
            Some("Type your answer…")
        );
        assert_eq!(placeholder(&options, FreeText::Refused), None);
    }
}
