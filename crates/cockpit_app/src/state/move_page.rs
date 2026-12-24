//! The words of the page that forks or moves a conversation, on both apps: its heading, its button,
//! and what its buttons do.

use super::move_progress::{self, Phase, Run};
use super::relocate;
use super::ui_state::{RelocateAction, RelocateForm};

/// The page's checkbox, when it offers to copy the memory.
pub const COPY_MEMORY: &str = "Copy the project’s memory too";

/// Opens the page from a refused Resume whose folder is gone.
pub const MOVE_ELSEWHERE: &str = "Move to another folder…";

/// Stops the fork or the move while it still can, from the page and from the bar.
pub const GIVE_UP: &str = "Give up";

/// What the page's buttons do, from what it shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// The form, before the fork or the move is sent.
    Form,
    /// Under way: it can be hidden, and maybe given up.
    Running {
        can_give_up: bool,
        giving_up: bool,
    },
    Failed {
        unsure: bool,
    },
}

impl Mode {
    /// `run`: the form's, once it has a step.
    pub fn of(form: &RelocateForm, run: Option<&Run>) -> Self {
        match run.map(|run| &run.phase) {
            Some(Phase::Failed { unsure, .. }) => Self::Failed { unsure: *unsure },
            Some(Phase::GivingUp) => Self::Running {
                can_give_up: false,
                giving_up: true,
            },
            Some(Phase::Running { can_give_up }) => Self::Running {
                can_give_up: *can_give_up,
                giving_up: false,
            },
            None if form.sending => Self::Running {
                can_give_up: false,
                giving_up: false,
            },
            None => Self::Form,
        }
    }

    /// The page's title: what it asks, what it does, or how it ended.
    pub fn heading(self, action: RelocateAction) -> &'static str {
        match (self, action) {
            (Self::Form, RelocateAction::Fork) => "Fork a conversation",
            (Self::Form, RelocateAction::Move) => "Move a conversation",
            (Self::Running { .. }, RelocateAction::Fork) => "Forking the conversation",
            (Self::Running { .. }, RelocateAction::Move) => "Moving the conversation",
            (Self::Failed { unsure }, _) => relocate::not_done_words(action, unsure),
        }
    }
}

/// The word of the button that sends the form.
pub fn confirm_word(action: RelocateAction) -> &'static str {
    match action {
        RelocateAction::Fork => "Fork",
        RelocateAction::Move => "Move",
    }
}

/// "Moving…", while it goes.
pub fn doing_words(action: RelocateAction) -> String {
    format!("{}…", move_progress::doing_word(action))
}

/// The headings of what goes along and of what stays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FactTitles {
    pub goes: &'static str,
    pub stays: &'static str,
}

impl FactTitles {
    pub fn of(action: RelocateAction) -> Self {
        match action {
            RelocateAction::Fork => Self {
                goes: "Copied",
                stays: "Not copied",
            },
            RelocateAction::Move => Self {
                goes: "Moves",
                stays: "Does not move",
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::{AgentId, AgentStatus, SessionId};

    use super::*;
    use crate::state::drafts::Drafts;
    use crate::state::fixtures::{state_with, summary};

    #[test]
    fn a_form_that_was_sent_runs_before_its_first_step() {
        let agent = AgentId::new(1);
        let mut idle = summary(1, AgentStatus::Idle);
        idle.session = Some(SessionId::new("session-1".to_owned()));
        let mut state = state_with(vec![idle]);
        relocate::open(
            &mut state,
            &mut Drafts::default(),
            agent,
            RelocateAction::Move,
        );
        let form = state.ui.pages.relocate_mut(agent).unwrap();
        let before = Mode::of(form, None);
        form.sending = true;

        let sent = Mode::of(form, None);

        assert_eq!(before.heading(form.action), "Move a conversation");
        assert_eq!(sent.heading(form.action), "Moving the conversation");
    }
}
