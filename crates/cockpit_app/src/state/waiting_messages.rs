//! The words of the messages Claude has not read yet, which every app shows above its composer.

use std::time::Instant;

use cockpit_protocol::{COMMAND_PREFIX, ItemId, WaitingPrompt, WaitingState};

use super::{MessageHold, tool_shape};
use crate::format;

/// What the list of these messages is called.
pub const LIST_NAME: &str = "Messages Claude has not read yet";
/// The state of a message that has not reached the daemon.
pub const SENDING: &str = "Sending";
pub const SEND_NOW: &str = "Send now";
/// Sends a message that could not go at its time.
pub const RETRY: &str = "Retry";
pub const EDIT: &str = "Edit the message";
pub const CANCEL: &str = "Cancel the message";

/// What a waiting message's row says of its state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitingWords {
    /// Ends in "waits for " when something holds the message: its name comes next.
    pub label: &'static str,
    pub title: String,
}

impl WaitingWords {
    /// `hold` is what Claude's next step waits for.
    pub fn of(state: WaitingState, hold: Option<&MessageHold>) -> Self {
        let (label, title) = match (state, hold) {
            (WaitingState::Sent, Some(MessageHold::Answer { .. })) => (
                "Sent · waits for ",
                "Claude has it, and reads it once you answer".to_owned(),
            ),
            (WaitingState::Sent, Some(MessageHold::Calls(call))) => (
                "Sent · waits for ",
                match call.others {
                    0 => "Claude has it, and reads it when this call ends. Stop the call in the chat to have it read now.".to_owned(),
                    others => format!("Claude has it, and reads it when its {} running calls end", others + 1),
                },
            ),
            (WaitingState::Sent, None) => (
                "Sent · read at the next step",
                "Claude has it, and reads it at its next step".to_owned(),
            ),
            (WaitingState::Queued, _) => ("After this turn", "Sent when the turn ends".to_owned()),
        };
        Self { label, title }
    }
}

/// What holds a message Claude has.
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
    /// `None` for a message the daemon holds itself, whatever Claude's next step waits for.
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
                    0 => tool_shape::call_name(&call.tool),
                    others => format!("{} +{others}", tool_shape::call_name(&call.tool)),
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

/// Whether Claude can read a waiting message at its next step. A slash command waits for the
/// turn's end: the daemon refuses to send it sooner.
pub fn can_send_now(prompt: &WaitingPrompt) -> bool {
    prompt.state == WaitingState::Queued && !prompt.text.starts_with(COMMAND_PREFIX)
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::PromptId;

    use super::*;
    use crate::state::BlockingCall;

    fn calls(others: usize) -> MessageHold {
        MessageHold::Calls(BlockingCall {
            item: ItemId::new(7),
            tool: "Bash".to_owned(),
            since: None,
            others,
        })
    }

    #[test]
    fn a_message_claude_has_names_what_holds_it() {
        let name = |hold: &MessageHold| HeldBy::of(WaitingState::Sent, Some(hold)).unwrap().name;

        assert_eq!(name(&calls(0)), "Bash");
        assert_eq!(name(&calls(2)), "Bash +2");
        let answer = MessageHold::Answer {
            item: ItemId::new(7),
        };
        assert_eq!(name(&answer), "your answer");
        let words = WaitingWords::of(WaitingState::Sent, Some(&calls(0)));
        assert_eq!(words.label, "Sent · waits for ");
    }

    #[test]
    fn a_message_the_daemon_holds_waits_for_the_turn_alone() {
        let words = WaitingWords::of(WaitingState::Queued, Some(&calls(0)));

        assert_eq!(words.label, "After this turn");
        assert_eq!(HeldBy::of(WaitingState::Queued, Some(&calls(0))), None);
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

        assert!(can_send_now(&prompt(
            "Update the notes.",
            WaitingState::Queued
        )));
        assert!(!can_send_now(&prompt("/compact", WaitingState::Queued)));
        assert!(!can_send_now(&prompt(
            "Update the notes.",
            WaitingState::Sent
        )));
    }
}
