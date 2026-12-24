//! The actions of an agent's menu that change the screens, or ask before they act.

use cockpit_app::prefs::ProfileColor;
use cockpit_app::state::projects::{self, ProjectKey};
use cockpit_app::state::{AppState, Drafts, Outgoing, actions, stop_session, unread};
use cockpit_protocol::AgentId;

use crate::phone_state::{PhoneState, Picker, Screen};

impl PhoneState {
    /// Opens the agent's page, for a place over it, unless it is open.
    pub(crate) fn show_agent(&mut self, state: &mut AppState, agent: AgentId) {
        if !self.screens.contains(&Screen::Agent(agent)) {
            self.open_agent(state, agent);
        }
    }

    /// Goes back to the list from the agent's page, and closes the menu.
    fn leave_page(&mut self, state: &mut AppState, agent: AgentId) {
        self.picker = None;
        if !self.screens.contains(&Screen::Agent(agent)) {
            return;
        }
        self.screens
            .retain(|screen| *screen != Screen::Agent(agent));
        self.back_to_chat(state, agent);
        actions::select_none(state);
    }

    /// Marks the agent unread, or read. Its page closes on "unread": an open chat is a read one, and
    /// the list shows the mark.
    pub fn toggle_unread(&mut self, state: &mut AppState, agent: AgentId) {
        if state.is_unread(agent) {
            self.picker = None;
            unread::mark_read(state, agent);
        } else {
            self.leave_page(state, agent);
            unread::mark_unread(state, agent);
        }
    }

    /// Stops the agent's session, after asking when it has a turn.
    pub fn request_stop(&mut self, state: &mut AppState, agent: AgentId) -> Vec<Outgoing> {
        if actions::has_turn(state, agent) {
            self.picker = Some(Picker::StopSession(agent));
            return Vec::new();
        }
        self.stop_session(state, agent)
    }

    pub fn stop_session(&mut self, state: &mut AppState, agent: AgentId) -> Vec<Outgoing> {
        self.picker = None;
        // The session may have ended while the question was open.
        let runs = state
            .agents
            .get(&agent)
            .is_some_and(|entry| stop_session::can_stop(&entry.summary));
        if runs {
            stop_session::stop(state, agent)
        } else {
            Vec::new()
        }
    }

    /// Closes the agent, after asking when that would lose something.
    pub fn request_close(
        &mut self,
        state: &mut AppState,
        drafts: &mut Drafts,
        agent: AgentId,
    ) -> Vec<Outgoing> {
        let asks = state
            .agents
            .get(&agent)
            .is_some_and(|entry| actions::close_warning(state, entry, drafts).is_some());
        if asks {
            self.picker = Some(Picker::CloseAgent(agent));
            return Vec::new();
        }
        self.close_agent(state, drafts, agent)
    }

    /// Closes the agent and its page: the list then offers it back.
    pub fn close_agent(
        &mut self,
        state: &mut AppState,
        drafts: &mut Drafts,
        agent: AgentId,
    ) -> Vec<Outgoing> {
        self.leave_page(state, agent);
        self.opened.take_if(|opened| *opened == agent);
        actions::close_agent(state, drafts, agent)
    }
}

/// A project the agent can move to.
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectChoice {
    pub key: ProjectKey,
    pub name: String,
    /// `None` for "No project".
    pub color: Option<ProfileColor>,
    pub temporary: bool,
    /// The agent is in it.
    pub chosen: bool,
}

pub fn project_choices(state: &AppState, agent: AgentId) -> Option<Vec<ProjectChoice>> {
    let current = projects::project_of(state, state.agents.get(&agent)?);
    let targets = projects::move_targets(state).into_iter();
    let choices = targets.map(|key| {
        let look = projects::look(state, &key);
        ProjectChoice {
            chosen: key == current,
            key,
            name: look.name,
            color: look.color,
            temporary: look.temporary,
        }
    });
    Some(choices.collect())
}

#[cfg(test)]
mod tests {
    use cockpit_app::state::RelocateAction;
    use cockpit_protocol::{AgentStatus, Method};

    use super::*;
    use crate::demo;

    fn methods(requests: &[Outgoing]) -> Vec<Method> {
        requests
            .iter()
            .map(|outgoing| outgoing.request.method())
            .collect()
    }

    /// The demo with an agent's page open, whose agent has `status` and no draft.
    fn opened(status: AgentStatus) -> (AppState, PhoneState, AgentId) {
        let (mut state, phone, agent) = demo::opened();
        let summary = &mut state.agents.get_mut(&agent).unwrap().summary;
        summary.status = status;
        summary.pending_count = 0;
        (state, phone, agent)
    }

    #[test]
    fn an_agent_marked_unread_in_its_chat_shows_so_in_the_list_until_opened() {
        let (mut state, mut phone, agent) = opened(AgentStatus::Idle);
        phone.picker = Some(Picker::Agent(agent));

        phone.toggle_unread(&mut state, agent);
        let marked = (state.is_unread(agent), phone.screens.clone(), phone.picker);
        phone.open_agent(&mut state, agent);

        assert_eq!(marked, (true, Vec::new(), None));
        assert!(!state.is_unread(agent));
    }

    #[test]
    fn a_row_marked_read_leaves_the_page_of_another_agent_alone() {
        let (mut state, mut phone, agent) = opened(AgentStatus::Idle);
        let other = *state.agents.keys().find(|id| **id != agent).unwrap();
        unread::mark_unread(&mut state, other);

        phone.toggle_unread(&mut state, other);

        assert!(!state.is_unread(other));
        assert_eq!(phone.screens, [Screen::Agent(agent)]);
        assert_eq!(state.ui.selected, Some(agent));
    }

    #[test]
    fn an_idle_session_stops_at_once_and_a_working_one_asks_first() {
        let (mut state, mut phone, agent) = opened(AgentStatus::Working);
        let asked = phone.request_stop(&mut state, agent);
        let question = phone.picker;
        let confirmed = phone.stop_session(&mut state, agent);
        let (mut idle, mut on_idle, agent) = opened(AgentStatus::Idle);

        let at_once = on_idle.request_stop(&mut idle, agent);

        assert!(asked.is_empty());
        assert_eq!(question, Some(Picker::StopSession(agent)));
        assert_eq!(methods(&confirmed), [Method::AgentStop]);
        assert_eq!(phone.picker, None);
        assert_eq!(methods(&at_once), [Method::AgentStop]);
        assert_eq!(on_idle.screens, [Screen::Agent(agent)], "the chat stays");
    }

    #[test]
    fn a_session_that_ended_under_the_question_is_not_stopped() {
        let (mut state, mut phone, agent) = opened(AgentStatus::Working);
        phone.request_stop(&mut state, agent);
        state.agents.get_mut(&agent).unwrap().summary.status = AgentStatus::Exited;

        assert!(phone.stop_session(&mut state, agent).is_empty());
        assert_eq!(phone.picker, None);
    }

    #[test]
    fn a_closed_agent_leaves_the_list_and_its_page() {
        let (mut state, mut phone, agent) = opened(AgentStatus::Idle);
        phone.picker = Some(Picker::Agent(agent));

        let sent = phone.request_close(&mut state, &mut Drafts::default(), agent);

        assert_eq!(methods(&sent), [Method::AgentClose]);
        assert!(!state.agents.contains_key(&agent));
        assert_eq!(phone.screens, []);
        assert_eq!((phone.picker, phone.opened), (None, None));
        assert_eq!(state.ui.selected, None);
    }

    #[test]
    fn a_working_agent_closes_only_once_confirmed() {
        let (mut state, mut phone, agent) = opened(AgentStatus::Working);
        let mut drafts = Drafts::default();

        let asked = phone.request_close(&mut state, &mut drafts, agent);
        let question = phone.picker;
        let kept = state.agents.contains_key(&agent);
        let confirmed = phone.close_agent(&mut state, &mut drafts, agent);

        assert!(asked.is_empty() && kept);
        assert_eq!(question, Some(Picker::CloseAgent(agent)));
        assert_eq!(methods(&confirmed), [Method::AgentClose]);
    }

    #[test]
    fn a_place_opened_from_the_list_stands_over_the_agents_page() {
        let (mut state, mut phone) = demo::agents();
        let agent = demo::first_agent();
        let mut drafts = Drafts::default();

        phone.open_uncommitted(&mut state, agent);
        let files = phone.screens.clone();
        let (mut state, mut phone) = {
            drop((state, phone));
            demo::agents()
        };
        phone.open_relocate(&mut state, &mut drafts, agent, RelocateAction::Fork);

        assert_eq!(files, [Screen::Agent(agent), Screen::Files(agent)]);
        assert_eq!(
            phone.screens,
            [Screen::Agent(agent), Screen::Relocate(agent)]
        );
    }

    #[test]
    fn the_agents_project_is_the_one_chosen() {
        let (mut state, _, agent) = opened(AgentStatus::Idle);
        projects::create_named_for(&mut state, agent, " Harbor maps ");

        let choices = project_choices(&state, agent).unwrap();

        let chosen: Vec<&str> = choices
            .iter()
            .filter(|choice| choice.chosen)
            .map(|choice| choice.name.as_str())
            .collect();
        assert_eq!(chosen, ["Harbor maps"]);
        assert_eq!(
            choices.last().map(|last| &last.key),
            Some(&ProjectKey::None)
        );
    }
}
