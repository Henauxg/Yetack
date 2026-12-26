//! The words of the messages an agent has not read yet, which every app shows above its composer.

use std::time::Instant;

use cockpit_protocol::{COMMAND_PREFIX, HarnessKind, ItemId, WaitingPrompt, WaitingState};

use super::product::Product;
use super::{MessageHold, harnesses};
use crate::format;

/// The state of a message that has not reached the daemon.
pub const SENDING: &str = "Sending";
pub const SEND_NOW: &str = "Send now";
/// Sends a message that could not go at its time.
pub const RETRY: &str = "Retry";
pub const EDIT: &str = "Edit the message";
pub const CANCEL: &str = "Cancel the message";

/// What the list of these messages is called.
pub fn list_name(program: Product) -> String {
    format!("Messages {} has not read yet", program.named())
}

/// "Send now: Claude reads it at its next step".
pub fn send_now_title(program: Product) -> String {
    format!(
        "{SEND_NOW}: {} reads it {}",
        program.named(),
        harnesses::read_moment(program.harness())
    )
}

/// What the messages that the daemon holds wait for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueuedFor {
    TurnEnd,
    /// The agent's model server.
    Model,
}

/// What a waiting message's row says of its state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitingWords {
    /// Ends in "waits for " when something holds the message: its name comes next.
    pub label: &'static str,
    pub title: String,
}

impl WaitingWords {
    /// `hold` is what the agent's next step waits for.
    pub fn of(
        program: Product,
        state: WaitingState,
        hold: Option<&MessageHold>,
        queued_for: QueuedFor,
    ) -> Self {
        if state == WaitingState::Queued && queued_for == QueuedFor::Model {
            return Self {
                label: "Waits for the model",
                title: "Sent once the model server runs".to_owned(),
            };
        }
        let speaker = program.speaker();
        let (label, title) = match (state, hold) {
            (WaitingState::Sent, Some(MessageHold::Answer { .. })) => (
                "Sent · waits for ",
                format!("{speaker} has it, and reads it once you answer"),
            ),
            (WaitingState::Sent, Some(MessageHold::Calls(call))) => (
                "Sent · waits for ",
                match call.others {
                    0 => format!(
                        "{speaker} has it, and reads it when this call ends. Stop the call in the chat to have it read now."
                    ),
                    others => format!(
                        "{speaker} has it, and reads it when its {} running calls end",
                        others + 1
                    ),
                },
            ),
            (WaitingState::Sent, None) => (
                match program.harness() {
                    HarnessKind::ClaudeCode => "Sent · read at the next step",
                    HarnessKind::Codex => "Sent",
                    HarnessKind::Acp => "Sent · read after this turn",
                },
                format!(
                    "{speaker} has it, and reads it {}",
                    harnesses::read_moment(program.harness())
                ),
            ),
            (WaitingState::Queued, _) => ("After this turn", "Sent when the turn ends".to_owned()),
        };
        Self { label, title }
    }
}

/// What holds a message the agent has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldBy {
    /// What it is in the chat.
    pub item: ItemId,
    /// "your answer", "Bash", or "Bash +2" with two other calls.
    pub name: String,
    /// When the app saw the call start.
    pub since: Option<Instant>,
}

impl HeldBy {
    /// `None` for a message the daemon holds itself, whatever the agent's next step waits for.
    pub fn of(state: WaitingState, hold: Option<&MessageHold>) -> Option<Self> {
        if state != WaitingState::Sent {
            return None;
        }
        Some(match hold? {
            MessageHold::Answer { item } => Self {
                item: *item,
                name: "your answer".to_owned(),
                since: None,
            },
            MessageHold::Calls(call) => Self {
                item: call.item,
                name: match call.others {
                    0 => call.name.clone(),
                    others => format!("{} +{others}", call.name),
                },
                since: call.since,
            },
        })
    }
}

/// "+2 images", for a message whose images the row does not show.
pub fn images_count(count: u32) -> Option<String> {
    let count = usize::try_from(count).unwrap_or(usize::MAX);
    (count > 0).then(|| format!("+{}", format::count(count, "image", "images")))
}

/// Whether the agent can read a waiting message at its next step. A slash command waits for the
/// turn's end, as every message of an ACP agent does: the daemon refuses to send it sooner. A
/// message for the model has no next step before the model runs.
pub fn can_send_now(harness: HarnessKind, prompt: &WaitingPrompt, queued_for: QueuedFor) -> bool {
    harnesses::steers(harness)
        && queued_for == QueuedFor::TurnEnd
        && prompt.state == WaitingState::Queued
        && !prompt.text.starts_with(COMMAND_PREFIX)
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::PromptId;

    use super::*;
    use crate::state::BlockingCall;

    const CLAUDE: Product = Product::ClaudeCode;

    fn calls(others: usize) -> MessageHold {
        MessageHold::Calls(BlockingCall {
            item: ItemId::new(7),
            name: "Bash".to_owned(),
            since: None,
            others,
        })
    }

    #[test]
    fn a_message_the_agent_has_names_what_holds_it() {
        let name = |hold: &MessageHold| HeldBy::of(WaitingState::Sent, Some(hold)).unwrap().name;

        assert_eq!(name(&calls(0)), "Bash");
        assert_eq!(name(&calls(2)), "Bash +2");
        let answer = MessageHold::Answer {
            item: ItemId::new(7),
        };
        assert_eq!(name(&answer), "your answer");
        let words = WaitingWords::of(
            CLAUDE,
            WaitingState::Sent,
            Some(&calls(0)),
            QueuedFor::TurnEnd,
        );
        assert_eq!(words.label, "Sent · waits for ");
    }

    #[test]
    fn a_waiting_message_names_who_reads_it_and_when() {
        let sent =
            |program| WaitingWords::of(program, WaitingState::Sent, None, QueuedFor::TurnEnd);

        assert_eq!(
            sent(CLAUDE).title,
            "Claude has it, and reads it at its next step"
        );
        assert_eq!(
            sent(Product::Codex),
            WaitingWords {
                label: "Sent",
                title: "Codex has it, and reads it at once".to_owned(),
            }
        );
        assert_eq!(list_name(Product::Codex), "Messages Codex has not read yet");
        assert_eq!(
            send_now_title(Product::Codex),
            "Send now: Codex reads it at once"
        );
    }

    #[test]
    fn a_message_the_daemon_holds_waits_for_the_turn_alone() {
        let words = WaitingWords::of(
            CLAUDE,
            WaitingState::Queued,
            Some(&calls(0)),
            QueuedFor::TurnEnd,
        );

        assert_eq!(words.label, "After this turn");
        assert_eq!(HeldBy::of(WaitingState::Queued, Some(&calls(0))), None);
    }

    #[test]
    fn a_message_the_daemon_holds_for_the_model_says_so() {
        let words = |state| WaitingWords::of(CLAUDE, state, None, QueuedFor::Model).label;

        assert_eq!(words(WaitingState::Queued), "Waits for the model");
        assert_eq!(words(WaitingState::Sent), "Sent · read at the next step");
    }

    #[test]
    fn a_command_waits_for_the_turns_end() {
        let prompt = |text: &str, state| WaitingPrompt {
            id: PromptId::new(1),
            text: text.to_owned(),
            image_count: 0,
            state,
            sent_at: None,
        };

        assert!(can_send_now(
            HarnessKind::ClaudeCode,
            &prompt("Update the notes.", WaitingState::Queued),
            QueuedFor::TurnEnd,
        ));
        assert!(!can_send_now(
            HarnessKind::ClaudeCode,
            &prompt("/compact", WaitingState::Queued),
            QueuedFor::TurnEnd,
        ));
        assert!(
            !can_send_now(
                HarnessKind::ClaudeCode,
                &prompt("Update the notes.", WaitingState::Queued),
                QueuedFor::Model,
            ),
            "the model does not run"
        );
        assert!(!can_send_now(
            HarnessKind::Acp,
            &prompt("Then this", WaitingState::Queued),
            QueuedFor::TurnEnd,
        ));
        assert!(!can_send_now(
            HarnessKind::ClaudeCode,
            &prompt("Update the notes.", WaitingState::Sent),
            QueuedFor::TurnEnd,
        ));
    }
}
