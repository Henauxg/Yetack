//! The composer as the agent's page draws it: its placeholder, its end button, the choice of when
//! Claude reads a message, and the model and the mode it runs with.

use cockpit_app::format;
use cockpit_app::state::composer::{DEFAULT_MODEL, EndButton};
use cockpit_app::state::{AppState, Draft, Drafts, accounts};
use cockpit_protocol::{AgentId, AgentStatus, PermissionMode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposerView {
    pub placeholder: &'static str,
    pub end: EndButton,
    /// The button sent a message a moment ago: it shows an inactive Send, so that a second tap
    /// stops nothing.
    pub resting: bool,
    /// The message can go: it has text, and the agent has not exited.
    pub can_send: bool,
    /// Claude reads the message during a turn: the user chooses when.
    pub steers: bool,
    /// "Opus 4.6", or "Default model" before the agent says.
    pub model: String,
    pub mode: PermissionMode,
    /// An agent that exited takes no message until it resumes.
    pub exited: bool,
}

/// The composer of `agent`, or `None` once it is gone. `just_sent`: the button sent to this agent
/// within `STOP_AFTER_SEND`.
pub fn view(
    state: &AppState,
    drafts: &Drafts,
    agent: AgentId,
    just_sent: bool,
) -> Option<ComposerView> {
    let summary = &state.agents.get(&agent)?.summary;
    let empty = Draft::default();
    let draft = drafts.draft(agent).unwrap_or(&empty);
    let status = accounts::turn_status(summary);
    let resting = just_sent && draft.is_empty();
    let end = if resting {
        EndButton::Send
    } else {
        EndButton::new(status, draft)
    };
    let exited = status == AgentStatus::Exited;
    Some(ComposerView {
        placeholder: placeholder(status),
        end,
        resting,
        can_send: !exited && !draft.is_empty(),
        steers: end == EndButton::SendNow,
        model: summary
            .model
            .as_deref()
            .map_or_else(|| DEFAULT_MODEL.to_owned(), format::model_label),
        mode: summary.mode,
        exited,
    })
}

fn placeholder(status: AgentStatus) -> &'static str {
    match status {
        AgentStatus::NeedsYou => "Answer above, or tell Claude what to do instead",
        AgentStatus::Working => "Claude reads this at its next step.",
        AgentStatus::Idle => "Ask for a change.",
        AgentStatus::Exited => "Resume the agent to send a message",
    }
}

#[cfg(test)]
mod tests {
    use cockpit_app::state::fixtures::{state_with, summary};
    use cockpit_protocol::SignInWait;

    use super::*;

    fn agent() -> AgentId {
        AgentId::new(1)
    }

    fn composer(status: AgentStatus, text: &str) -> ComposerView {
        let state = state_with(vec![summary(1, status)]);
        let mut drafts = Drafts::default();
        drafts.draft_mut(agent()).text = text.to_owned();
        view(&state, &drafts, agent(), false).unwrap()
    }

    #[test]
    fn an_idle_agent_takes_a_message_once_it_has_text() {
        let empty = composer(AgentStatus::Idle, "");
        let written = composer(AgentStatus::Idle, "Fix the offset.");

        assert_eq!(empty.end, EndButton::Send);
        assert!(!empty.can_send);
        assert!(written.can_send);
        assert!(!written.steers, "an idle agent reads it at once");
        assert_eq!(empty.placeholder, "Ask for a change.");
    }

    #[test]
    fn a_busy_agent_stops_while_the_message_is_empty_and_else_asks_when_to_read_it() {
        let empty = composer(AgentStatus::Working, "");
        let written = composer(AgentStatus::Working, "Also the March night.");
        let waiting = composer(AgentStatus::NeedsYou, "");
        let answering = composer(AgentStatus::NeedsYou, "Use the old table.");

        assert_eq!(empty.end, EndButton::Stop);
        assert!(!empty.steers);
        assert_eq!(written.end, EndButton::SendNow);
        assert!(written.steers);
        assert_eq!(waiting.end, EndButton::Stop);
        assert!(answering.steers);
    }

    #[test]
    fn an_agent_that_waits_only_for_its_sign_in_has_no_turn_to_stop() {
        let mut waiting = summary(1, AgentStatus::NeedsYou);
        waiting.sign_in_wait = SignInWait::Waiting;
        waiting.pending_count = 0;
        let state = state_with(vec![waiting]);

        let shown = view(&state, &Drafts::default(), agent(), false).unwrap();

        assert_eq!(shown.end, EndButton::Send);
        assert_eq!(shown.placeholder, "Ask for a change.");
    }

    #[test]
    fn right_after_a_send_the_button_rests_instead_of_stopping() {
        let state = state_with(vec![summary(1, AgentStatus::Working)]);

        let resting = view(&state, &Drafts::default(), agent(), true).unwrap();
        let later = view(&state, &Drafts::default(), agent(), false).unwrap();

        assert_eq!(resting.end, EndButton::Send);
        assert!(resting.resting);
        assert_eq!(later.end, EndButton::Stop);
    }

    #[test]
    fn an_exited_agent_takes_no_message() {
        let exited = composer(AgentStatus::Exited, "Go on.");

        assert!(exited.exited);
        assert!(!exited.can_send);
        assert_eq!(exited.placeholder, "Resume the agent to send a message");
    }

    #[test]
    fn the_model_reads_as_its_family_and_version() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        let drafts = Drafts::default();
        let before = view(&state, &drafts, agent(), false).unwrap().model;
        state.agents.get_mut(&agent()).unwrap().summary.model = Some("claude-opus-4-6".to_owned());

        let after = view(&state, &drafts, agent(), false).unwrap().model;

        assert_eq!(before, "Default model");
        assert_eq!(after, "Opus 4.6");
    }
}
