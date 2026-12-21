//! The rules every app's composer follows: what its end button does, and how long it rests after
//! a send.

use std::time::Duration;

use cockpit_protocol::AgentStatus;

use super::drafts::Draft;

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
    use super::*;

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
