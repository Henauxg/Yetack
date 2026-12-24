//! The approvals and the questions that Codex's requests show, and the answers it gets.

use cockpit_protocol::{
    AllowOnce, AnswerState, Approval, ApprovalAnswer, ApprovalDecision, AskedQuestion, Decline,
    FreeText, ItemBody, ItemId, McpToolId, PendingId, Question, QuestionAnswer, QuestionOption,
    Requirement, Selection, ToolCall,
};
use codex_protocol::{
    ApprovalDecision as CodexDecision, CommandApproval, Elicitation, FileChangeApproval,
    Question as CodexQuestion, QuestionAnswer as CodexAnswers,
};

use crate::harness::codex::items::{self, COMMAND_TOOL, EDIT_TOOL};
use crate::harness::codex::shell_command;
use crate::transcript::AgentView;
use crate::transcript::tools::one_line;

/// The approval of a command, whose call is `item`.
pub(crate) fn command_approval(
    view: &AgentView,
    pending: PendingId,
    item: Option<ItemId>,
    asked: &CommandApproval,
) -> Approval {
    let call = item.and_then(|item| shown_call(view, item));
    // Codex can ask about a part of the item's command.
    let command = asked.command.as_deref().map(shell_command::inner);
    let same = call.filter(|call| {
        let shown = items::shown_command(call);
        command.is_none() || shown == command.as_deref()
    });
    let command = command.unwrap_or_default();
    let (summary, input) = same.map_or_else(
        || {
            let input = items::command_input(&command, asked.cwd.as_deref());
            (one_line(&command), input)
        },
        |call| (call.summary.clone(), call.input.clone()),
    );
    Approval {
        pending,
        tool: call.map_or_else(|| COMMAND_TOOL.to_owned(), |call| call.tool.clone()),
        summary,
        input,
        edit: None,
        reason: asked.reason.clone(),
        answer: AnswerState::Waiting,
        tool_call: item,
        always: Vec::new(),
        allow_once: AllowOnce::Offered,
    }
}

/// The approval of a change, whose files have a call each. It shows the first one, and says how
/// many follow.
pub(crate) fn change_approval(
    view: &AgentView,
    pending: PendingId,
    calls: &[ItemId],
    asked: &FileChangeApproval,
) -> Approval {
    let item = calls.first().copied();
    let call = item.and_then(|item| shown_call(view, item));
    let first = call.map(|call| call.summary.clone()).unwrap_or_default();
    let summary = match calls.len().saturating_sub(1) {
        0 => first,
        1 => format!("{first} and 1 more file"),
        more => format!("{first} and {more} more files"),
    };
    Approval {
        pending,
        tool: call.map_or_else(|| EDIT_TOOL.to_owned(), |call| call.tool.clone()),
        summary,
        input: call.map(|call| call.input.clone()).unwrap_or_default(),
        edit: call.and_then(|call| call.edit.clone()),
        reason: asked.reason.clone(),
        answer: AnswerState::Waiting,
        tool_call: item,
        always: Vec::new(),
        allow_once: AllowOnce::Offered,
    }
}

/// The tool of an MCP server that Codex asks about.
pub(crate) fn asked_tool(asked: &Elicitation) -> McpToolId {
    let tool = asked.tool.as_ref().map(|tool| tool.name.clone());
    McpToolId {
        server: asked.server_name.clone(),
        tool: tool.unwrap_or_default(),
    }
}

/// The approval of a call of `tool`, which shows as `item`.
pub(crate) fn tool_approval(
    pending: PendingId,
    item: Option<ItemId>,
    tool: &McpToolId,
    asked: &Elicitation,
) -> Approval {
    let arguments = asked.tool.as_ref().map(|tool| tool.arguments.clone());
    Approval {
        pending,
        tool: items::mcp_tool_name(tool),
        summary: String::new(),
        input: arguments.unwrap_or_default(),
        edit: None,
        reason: None,
        answer: AnswerState::Waiting,
        tool_call: item,
        always: Vec::new(),
        allow_once: AllowOnce::Offered,
    }
}

pub(crate) fn question(pending: PendingId, questions: &[CodexQuestion]) -> Question {
    Question {
        pending,
        questions: questions.iter().map(asked_question).collect(),
        answer: AnswerState::Waiting,
        decline: Decline::Unavailable,
    }
}

fn asked_question(question: &CodexQuestion) -> AskedQuestion {
    AskedQuestion {
        header: question.header.clone(),
        text: question.question.clone(),
        options: question
            .options
            .iter()
            .map(|option| QuestionOption {
                label: option.label.clone(),
                description: option.description.clone(),
            })
            .collect(),
        selection: Selection::Single,
        requirement: Requirement::Required,
        free_text: FreeText::Accepted,
        default_answer: None,
    }
}

pub(crate) fn codex_decision(answer: &ApprovalAnswer) -> CodexDecision {
    match answer.decision {
        ApprovalDecision::Allow => CodexDecision::Accept,
        ApprovalDecision::Deny => CodexDecision::Decline,
    }
}

/// `asked` and `answers` are in the same order, one answer per question.
pub(crate) fn codex_answers(asked: &[CodexQuestion], answers: Vec<QuestionAnswer>) -> CodexAnswers {
    let mut given = CodexAnswers::default();
    for (question, answer) in asked.iter().zip(answers) {
        let mut chosen = answer.selected;
        chosen.extend(answer.other);
        given = given.with(question, chosen);
    }
    given
}

fn shown_call(view: &AgentView, item: ItemId) -> Option<&ToolCall> {
    match &view.item(item)?.body {
        ItemBody::ToolCall(call) => Some(call),
        _ => None,
    }
}
