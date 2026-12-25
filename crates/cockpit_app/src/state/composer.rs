//! The rules every app's composer follows: what its end button does, when its Stop is off, and how
//! long it rests after a send.

use std::time::Duration;

use cockpit_protocol::{AgentId, AgentStatus, HarnessKind, ItemBody, Subagent, SubagentStatus};

use super::app_state::{AgentEntry, AppState};
use super::drafts::Draft;
use super::product::Product;
use super::{chat_rows, profiles};

/// For this long after the button sends, it stays an inactive Send rather than turning into Stop.
/// The send empties the message, and the second click or tap of a double one lands on the button.
pub const STOP_AFTER_SEND: Duration = Duration::from_secs(1);

/// What the model button says when no model is named: the agent has not said it, or a page
/// keeps Claude Code's default.
pub const DEFAULT_MODEL: &str = "Default model";

/// What the button at the end of the composer does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndButton {
    /// The agent works or waits for you, and the message is empty.
    Stop,
    /// The agent works or waits for you: Claude reads the message at its next step.
    SendNow,
    /// The agent is idle or has exited. The button is off while the message is empty.
    Send,
}

/// Why Stop can stop nothing, `None` while it can: only subagents wait for the user, between two
/// turns, and the agent's program cannot stop them. Claude Code's own Stop reaches its subagents.
pub fn stop_refusal(state: &AppState, agent: AgentId) -> Option<String> {
    let entry = state.agents.get(&agent)?;
    let summary = &entry.summary;
    if summary.harness == HarnessKind::ClaudeCode
        || profiles::turn_status(summary) != AgentStatus::NeedsYou
        || summary.turn_started_at.is_some()
    {
        return None;
    }
    let subagents = entry.details.loaded()?.subagents.iter();
    let waiting: Vec<&Subagent> = subagents
        .filter(|subagent| subagent.status == SubagentStatus::NeedsYou)
        .collect();
    if waiting.is_empty() || waiting.iter().any(|subagent| subagent.task.is_some()) {
        return None;
    }
    if worked_since_its_turn(entry) {
        return None;
    }
    let asked_by_subagents = entry
        .transcript
        .items()
        .filter(|item| item.parent.is_some() && chat_rows::waits_for_answer(item))
        .count();
    if usize::from(summary.pending_count) > asked_by_subagents {
        return None;
    }
    let program = Product::of_summary(state, summary).speaker();
    let (subagents, asked) = if waiting.len() == 1 {
        ("subagent that waits", "it asks")
    } else {
        ("subagents that wait", "they ask")
    };
    Some(format!(
        "{program} cannot stop the {subagents} for you. Answer what {asked} instead."
    ))
}

/// Whether the agent itself did something since its last turn, as with what a subagent reported.
/// It may still be at it, which a stop ends: its program does not say when it is done.
fn worked_since_its_turn(entry: &AgentEntry) -> bool {
    let own = entry
        .transcript
        .items()
        .rev()
        .filter(|item| item.parent.is_none());
    own.take_while(|item| !matches!(item.body, ItemBody::TurnEnd(_)))
        .any(|item| {
            matches!(
                item.body,
                ItemBody::AssistantText { .. }
                    | ItemBody::Thinking { .. }
                    | ItemBody::ToolCall(_)
                    | ItemBody::Subagent(_)
            )
        })
}

impl EndButton {
    /// `status` is the agent's turn status (`profiles::turn_status`): an agent that waits only for
    /// its profile's sign-in has no turn to stop.
    pub fn new(status: AgentStatus, draft: &Draft) -> Self {
        match status {
            AgentStatus::Working | AgentStatus::NeedsYou if draft.is_empty() => Self::Stop,
            AgentStatus::Working | AgentStatus::NeedsYou => Self::SendNow,
            AgentStatus::Idle | AgentStatus::Exited => Self::Send,
        }
    }
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::{
        CostUsd, ItemId, Timestamp, TokenUsage, ToolCall, ToolCallStatus, TranscriptItem, TurnEnd,
        TurnOutcome,
    };
    use serde_json::Value;

    use super::*;
    use crate::state::fixtures::{acp_state_with_a_waiting_subagent, approval_item};

    fn agent() -> AgentId {
        AgentId::new(1)
    }

    #[test]
    fn stop_is_off_only_while_it_can_stop_nothing() {
        let refused = |state: &AppState| stop_refusal(state, agent()).is_some();
        let stuck = acp_state_with_a_waiting_subagent(None);
        assert_eq!(
            stop_refusal(&stuck, agent()).as_deref(),
            Some(
                "opencode cannot stop the subagent that waits for you. Answer what it asks instead."
            )
        );
        assert!(
            !refused(&acp_state_with_a_waiting_subagent(Some("session-2"))),
            "its task stops it"
        );

        let mut turn = stuck.clone();
        let entry = turn.agents.get_mut(&agent()).unwrap();
        entry.summary.turn_started_at = Some(Timestamp::from_unix_millis(2_000));
        assert!(!refused(&turn), "the turn stops");

        let mut asks_too = stuck.clone();
        let entry = asks_too.agents.get_mut(&agent()).unwrap();
        entry.summary.pending_count = 2;
        entry.transcript.append(approval_item(3, None));
        assert!(!refused(&asks_too), "the agent's own question ends");

        let mut answered = stuck;
        let entry = answered.agents.get_mut(&agent()).unwrap();
        entry.summary.status = AgentStatus::Idle;
        assert!(!refused(&answered));
    }

    /// opencode goes on by itself with what one subagent reported, while another one waits.
    #[test]
    fn stop_stays_on_for_an_agent_that_works_on_after_its_turn() {
        let own = |id: u32, body| TranscriptItem {
            id: ItemId::new(id),
            parent: None,
            body,
        };
        let says = || ItemBody::AssistantText {
            markdown: "The rates are right.".to_owned(),
            sent_at: None,
        };
        let starts_another = ItemBody::Subagent(ToolCall {
            tool: "task".to_owned(),
            summary: "Check the totals".to_owned(),
            kind: None,
            input: Value::Null,
            status: ToolCallStatus::Running,
            output: None,
            exit_code: None,
            edit: None,
        });
        let end = ItemBody::TurnEnd(TurnEnd {
            duration: Duration::from_secs(3),
            cost: CostUsd::new(0.0),
            usage: TokenUsage::default(),
            outcome: TurnOutcome::Completed,
            error: None,
            ended_at: None,
        });
        let mut state = acp_state_with_a_waiting_subagent(None);
        let entry = state.agents.get_mut(&agent()).unwrap();
        entry.transcript.append(own(3, says()));
        entry.transcript.append(own(4, end));
        entry.transcript.append(approval_item(5, Some(1)));
        entry.summary.pending_count = 2;
        let after_its_turn = stop_refusal(&state, agent());

        assert!(after_its_turn.is_some(), "it spoke before its turn ended");
        for work in [says(), starts_another] {
            let mut state = state.clone();
            let entry = state.agents.get_mut(&agent()).unwrap();
            entry.transcript.append(own(6, work));

            assert_eq!(stop_refusal(&state, agent()), None);
        }
    }

    #[test]
    fn the_reason_counts_the_subagents_that_wait() {
        let mut state = acp_state_with_a_waiting_subagent(None);
        let entry = state.agents.get_mut(&agent()).unwrap();
        let details = entry.details.loaded_mut().unwrap();
        let mut second = details.subagents[0].clone();
        second.item = ItemId::new(3);
        details.subagents.push(second);
        entry.transcript.append(approval_item(4, Some(3)));
        entry.summary.pending_count = 2;

        assert_eq!(
            stop_refusal(&state, agent()).as_deref(),
            Some(
                "opencode cannot stop the subagents that wait for you. Answer what they ask instead."
            )
        );
    }

    #[test]
    fn the_end_button_stops_a_busy_agent_until_a_message_is_written() {
        let empty = Draft::default();
        let written = Draft {
            text: "Also check the tests.".to_owned(),
            ..Draft::default()
        };
        let end = |status, draft: &Draft| EndButton::new(status, draft);

        assert_eq!(end(AgentStatus::Working, &empty), EndButton::Stop);
        assert_eq!(end(AgentStatus::NeedsYou, &empty), EndButton::Stop);
        assert_eq!(end(AgentStatus::Working, &written), EndButton::SendNow);
        assert_eq!(end(AgentStatus::NeedsYou, &written), EndButton::SendNow);
        assert_eq!(end(AgentStatus::Idle, &empty), EndButton::Send);
        assert_eq!(end(AgentStatus::Idle, &written), EndButton::Send);
        assert_eq!(end(AgentStatus::Exited, &written), EndButton::Send);
    }
}
