//! Where a tool call stands, and where a step of a turn stands, as each app's chat says them.

use cockpit_protocol::{ItemBody, ToolCall, ToolCallStatus, TranscriptItem};

use super::chat_rows::waits_for_answer;

/// Where a tool call stands, as its line says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallStage {
    /// Claude Code asked whether the call may run, and nobody answered yet.
    AwaitsApproval,
    Running,
    Done,
    Failed,
}
impl CallStage {
    pub fn new(call: &ToolCall, awaits_approval: bool) -> Self {
        match call.status {
            ToolCallStatus::Running if awaits_approval => Self::AwaitsApproval,
            ToolCallStatus::Running => Self::Running,
            ToolCallStatus::Done => Self::Done,
            ToolCallStatus::Failed => Self::Failed,
        }
    }
}
/// Where a step of a turn stands, as its dot's color says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepState {
    /// Text and thinking, which neither succeed nor fail.
    Plain,
    Running,
    Done,
    Failed,
    /// A tool call, an approval, a question or a plan waits for an answer.
    Waiting,
}
impl StepState {
    /// `None` for what is not a step of the agent's turn: a user message, a notice, a turn's end.
    pub fn new(item: &TranscriptItem, awaits_approval: bool) -> Option<Self> {
        let state = match &item.body {
            ItemBody::AssistantText { .. } | ItemBody::Thinking { .. } => Self::Plain,
            ItemBody::ToolCall(call) => Self::from_stage(CallStage::new(call, awaits_approval)),
            ItemBody::Subagent(call) => Self::from_stage(CallStage::new(call, false)),
            ItemBody::Approval(_) | ItemBody::Question(_) | ItemBody::Plan(_) => {
                if waits_for_answer(item) {
                    Self::Waiting
                } else {
                    Self::Plain
                }
            }
            ItemBody::UserMessage(_) | ItemBody::TurnEnd(_) | ItemBody::Notice { .. } => {
                return None;
            }
        };
        Some(state)
    }

    /// A run of reads and searches, or of the agent's work: running while a call runs, failed when
    /// one failed. Thinking alone neither succeeds nor fails.
    pub fn of_run(items: &[&TranscriptItem]) -> Self {
        let stages: Vec<Self> = items
            .iter()
            .filter_map(|item| Self::new(item, false))
            .collect();
        if stages.contains(&Self::Running) {
            Self::Running
        } else if stages.contains(&Self::Failed) {
            Self::Failed
        } else if stages.iter().all(|stage| *stage == Self::Plain) {
            Self::Plain
        } else {
            Self::Done
        }
    }

    fn from_stage(stage: CallStage) -> Self {
        match stage {
            CallStage::AwaitsApproval => Self::Waiting,
            CallStage::Running => Self::Running,
            CallStage::Done => Self::Done,
            CallStage::Failed => Self::Failed,
        }
    }
}

impl From<CallStage> for StepState {
    fn from(stage: CallStage) -> Self {
        Self::from_stage(stage)
    }
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::{
        AllowOnce, AnswerState, Approval, ApprovalAnswer, ApprovalDecision, ItemId, NoticeKind,
        PendingId, UserMessage,
    };

    use super::*;

    fn call(tool: &str, summary: &str, status: ToolCallStatus) -> ToolCall {
        ToolCall {
            tool: tool.to_owned(),
            summary: summary.to_owned(),
            kind: None,
            input: serde_json::Value::Null,
            status,
            output: None,
            exit_code: None,
            edit: None,
        }
    }

    fn approval(tool: &str, summary: &str, answer: AnswerState<ApprovalAnswer>) -> ItemBody {
        ItemBody::Approval(Approval {
            pending: PendingId::new("request-1".to_owned()),
            tool: tool.to_owned(),
            summary: summary.to_owned(),
            input: serde_json::Value::Null,
            edit: None,
            reason: None,
            answer,
            tool_call: None,
            always: Vec::new(),
            allow_once: AllowOnce::Offered,
        })
    }

    fn item(id: u32, parent: Option<u32>, body: ItemBody) -> TranscriptItem {
        TranscriptItem {
            id: ItemId::new(id),
            parent: parent.map(ItemId::new),
            body,
        }
    }

    #[test]
    fn a_step_takes_its_dot_from_its_call_or_its_answer() {
        let step =
            |body: ItemBody, awaits_approval| StepState::new(&item(1, None, body), awaits_approval);
        let bash = |status| ItemBody::ToolCall(call("Bash", "cargo test", status));
        let allowed = AnswerState::Answered(ApprovalAnswer {
            decision: ApprovalDecision::Allow,
            message: None,
            always: None,
        });
        let message = ItemBody::UserMessage(UserMessage {
            text: "Run the tests".to_owned(),
            images: Vec::new(),
            sent_at: None,
            origin: None,
        });

        assert_eq!(
            step(bash(ToolCallStatus::Running), true),
            Some(StepState::Waiting)
        );
        assert_eq!(
            step(bash(ToolCallStatus::Running), false),
            Some(StepState::Running)
        );
        assert_eq!(
            step(bash(ToolCallStatus::Failed), false),
            Some(StepState::Failed)
        );
        assert_eq!(
            step(approval("Bash", "ls", AnswerState::Waiting), false),
            Some(StepState::Waiting)
        );
        assert_eq!(
            step(approval("Bash", "ls", allowed), false),
            Some(StepState::Plain)
        );
        assert_eq!(
            step(
                ItemBody::AssistantText {
                    markdown: "Done.".to_owned(),
                    sent_at: None,
                },
                false
            ),
            Some(StepState::Plain)
        );
        assert_eq!(step(message, false), None);
        assert_eq!(
            step(
                ItemBody::Notice {
                    text: String::new(),
                    detail: None,
                    kind: NoticeKind::Plain,
                },
                false
            ),
            None
        );
    }
    #[test]
    fn a_run_of_thinking_only_takes_the_plain_dot() {
        let thinking = |id| {
            item(
                id,
                None,
                ItemBody::Thinking {
                    text: "The lexer counts from 0.".to_owned(),
                },
            )
        };
        let (first, second) = (thinking(1), thinking(2));
        let bash = item(
            3,
            None,
            ItemBody::ToolCall(call("Bash", "cargo test", ToolCallStatus::Done)),
        );

        assert_eq!(StepState::of_run(&[&first, &second]), StepState::Plain);
        assert_eq!(StepState::of_run(&[&first, &bash]), StepState::Done);
    }
}
