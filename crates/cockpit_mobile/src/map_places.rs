//! The places over an agent's chat that show its subagents: the agent map, and the page of one of
//! them.

use cockpit_app::state::AppState;
use cockpit_app::state::agent_map::{self, MapView};
use cockpit_protocol::{AgentId, ItemId};

use crate::phone_state::{PhoneState, Screen};

impl PhoneState {
    /// Shows `agent`'s map, folded as the user left it.
    pub fn open_map(&mut self, state: &mut AppState, agent: AgentId) {
        if self.map_of(agent).is_none() {
            self.map = Some(MapView::new(agent));
        }
        self.place(agent, Screen::AgentMap(agent));
        self.follow_screens(state, agent);
    }

    pub fn map_of(&self, agent: AgentId) -> Option<&MapView> {
        self.map.as_ref().filter(|map| map.agent == agent)
    }

    /// Changes what `agent`'s map folds and leaves out.
    pub fn change_map(&mut self, agent: AgentId, change: impl FnOnce(&mut MapView)) {
        if let Some(map) = self.map.as_mut().filter(|map| map.agent == agent) {
            change(map);
        }
    }

    /// Shows the page of `agent`'s subagent of `item`, in the place of another subagent's: back goes
    /// to the map.
    pub fn open_subagent(&mut self, state: &mut AppState, agent: AgentId, item: ItemId) {
        self.place(agent, Screen::Subagent(agent, item));
        self.follow_screens(state, agent);
    }

    /// As `open_subagent`, from a link on another subagent's page: the map unfolds what hides its row.
    pub fn follow_subagent(&mut self, state: &mut AppState, agent: AgentId, item: ItemId) {
        if let Some(entry) = state.agents.get(&agent)
            && let Some(details) = entry.details.loaded()
        {
            let turn = agent_map::current_turn(&entry.summary);
            self.change_map(agent, |map| {
                agent_map::reveal(map, &details.subagents, turn, item);
            });
        }
        self.open_subagent(state, agent, item);
    }

    /// Goes to the call of the subagent of `item` in `agent`'s chat.
    pub fn show_subagent_call(&mut self, state: &mut AppState, agent: AgentId, item: ItemId) {
        self.picker = None;
        agent_map::show_call_in_chat(state, agent, item);
        self.back_to_chat(state, agent);
    }
}

#[cfg(test)]
mod tests {
    use cockpit_app::state::Block;
    use cockpit_app::state::agent_map::Level;

    use super::*;
    use crate::demo::{self, child_subagent, parent_subagent, waiting_subagent};
    use crate::phone_state::{MAX_SCREENS, Picker};

    #[test]
    fn a_subagents_page_goes_back_to_the_map_and_takes_the_place_of_anothers() {
        let (mut state, mut phone, agent) = demo::opened_map();
        let (first, second) = (waiting_subagent(), parent_subagent());

        phone.open_subagent(&mut state, agent, first);
        phone.follow_subagent(&mut state, agent, second);
        let on_top = phone.screens.clone();
        phone.leave(&mut state, agent);
        let back = phone.screens.last().copied();
        phone.leave(&mut state, agent);

        assert_eq!(
            on_top,
            [
                Screen::Agent(agent),
                Screen::AgentMap(agent),
                Screen::Subagent(agent, second)
            ]
        );
        assert_eq!(back, Some(Screen::AgentMap(agent)));
        assert_eq!(phone.screens, [Screen::Agent(agent)]);
        assert_eq!(state.ui.selected, Some(agent));
    }

    #[test]
    fn the_map_opens_again_as_it_was_left_and_afresh_for_another_agent() {
        let (mut state, mut phone, agent) = demo::opened_map();

        phone.change_map(agent, |map| map.only_live = true);
        phone.leave(&mut state, agent);
        phone.open_map(&mut state, agent);
        let again = phone.map_of(agent).map(|map| map.only_live);
        let other = demo::first_agent();
        phone.leave(&mut state, agent);
        phone.leave(&mut state, agent);
        phone.open_agent(&mut state, other);
        phone.open_map(&mut state, other);

        assert_eq!(again, Some(true));
        assert_eq!(phone.map_of(other), Some(&MapView::new(other)));
        assert_eq!(phone.map_of(agent), None);
    }

    #[test]
    fn a_tap_on_a_row_folds_nothing_and_a_link_unfolds_what_hides_its_subagent() {
        let (mut state, mut phone, agent) = demo::opened_map();
        phone.change_map(agent, |map| {
            map.folds.insert(parent_subagent(), true);
        });
        let left = phone.map.clone();

        phone.open_subagent(&mut state, agent, child_subagent());
        let tapped = phone.map.clone();
        phone.follow_subagent(&mut state, agent, child_subagent());

        assert_eq!(tapped, left);
        let map = phone.map_of(agent).unwrap();
        assert_eq!(map.folds.get(&parent_subagent()), Some(&false));
        assert!(!map.levels_open.contains(&Level::Turn));
    }

    #[test]
    fn a_subagents_call_shows_in_the_chat_which_every_place_over_it_leaves() {
        let (mut state, mut phone, agent) = demo::opened_map();
        phone.open_subagent(&mut state, agent, waiting_subagent());
        phone.picker = Some(Picker::Subagent(agent, waiting_subagent()));

        phone.show_subagent_call(&mut state, agent, waiting_subagent());

        assert_eq!(phone.screens, [Screen::Agent(agent)]);
        assert_eq!(phone.picker, None);
        let reveal = state.ui.chat_reveal.unwrap();
        assert_eq!((reveal.agent, reveal.item), (agent, waiting_subagent()));
    }

    #[test]
    fn a_file_opened_from_a_subagent_has_a_screen_and_goes_back_to_it() {
        let (mut state, mut phone, agent) = demo::opened_map();
        phone.leave(&mut state, agent);
        phone.open_block(&mut state, agent, Block::Running);
        phone.open_map(&mut state, agent);
        phone.open_subagent(&mut state, agent, waiting_subagent());

        phone.open_file(&mut state, agent, "/home/dev/tides/src/lib.rs".into(), None);
        phone.open_tabs(&mut state, agent);
        phone.open_files(&mut state, agent);
        phone.open_file(&mut state, agent, "/home/dev/tides/src/tz.rs".into(), None);
        let deepest = phone.screens.len();
        phone.leave(&mut state, agent);
        phone.leave(&mut state, agent);

        assert!(
            deepest <= MAX_SCREENS,
            "every screen has a layer to show in"
        );
        assert_eq!(
            phone.screens.last(),
            Some(&Screen::Subagent(agent, waiting_subagent()))
        );
    }
}
