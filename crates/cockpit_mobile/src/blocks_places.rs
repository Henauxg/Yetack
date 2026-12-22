//! The places over an agent's chat that show what the desktop keeps beside it: its blocks, its MCP
//! servers and one of them.

use cockpit_app::machine::MachineId;
use cockpit_app::state::{
    AppState, Block, Outgoing, RevealPlace, ShownServers, actions, mcp_servers,
};
use cockpit_protocol::{AgentId, ItemId, McpScope};

use crate::phone_state::{PhoneState, Picker, Screen};

/// A card that the blocks' screen brings into view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AskedBlock {
    /// Tells this one from the last, so that the same card asked again comes into view again.
    pub serial: u32,
    pub block: Block,
}

/// The machines whose load the screens show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadsShown {
    All,
    Of(MachineId),
    None,
}

impl LoadsShown {
    pub fn includes(self, machine: MachineId) -> bool {
        match self {
            Self::All => true,
            Self::Of(shown) => shown == machine,
            Self::None => false,
        }
    }
}

impl PhoneState {
    /// Shows `agent`'s blocks, with `block`'s card unfolded and in view.
    pub fn open_block(&mut self, state: &mut AppState, agent: AgentId, block: Block) {
        state.ui.open_blocks.insert(block);
        let serial = self
            .asked_block
            .map_or(0, |last| last.serial.wrapping_add(1));
        self.asked_block = Some(AskedBlock { serial, block });
        self.place(agent, Screen::Blocks(agent));
        self.follow_screens(state, agent);
    }

    /// Shows `agent`'s MCP servers, and asks Claude Code how they are now. An agent whose server is
    /// away shows them as they last were: its details catch up once the server is back.
    pub fn open_mcp_servers(&mut self, state: &mut AppState, agent: AgentId) -> Vec<Outgoing> {
        self.place(agent, Screen::McpServers(agent));
        self.follow_screens(state, agent);
        if state.reaches_agent(agent) {
            actions::ask_mcp_status(state, agent)
        } else {
            Vec::new()
        }
    }

    /// Shows the page of `server`, over the list of the servers.
    pub fn open_mcp_server(&mut self, state: &mut AppState, agent: AgentId, server: String) {
        self.removing = None;
        mcp_servers::open_page(state, server);
        self.place(agent, Screen::McpServer(agent));
        self.follow_screens(state, agent);
    }

    /// Removes `server` from `scope`'s config, once the user agreed on its page.
    pub fn remove_server(
        &mut self,
        agent: AgentId,
        server: String,
        scope: McpScope,
    ) -> Vec<Outgoing> {
        self.removing = Some((agent, server.clone()));
        actions::mcp_remove(agent, server, scope)
    }

    /// Whether the user removed `server` from its page.
    pub fn removes(&self, agent: AgentId, server: &str) -> bool {
        let removing = self.removing.as_ref();
        removing.is_some_and(|(owner, removed)| *owner == agent && removed == server)
    }

    /// Goes from the page of a server the user removed to the list of the servers.
    pub fn leave_removed_server(&mut self, state: &mut AppState, agent: AgentId) {
        self.removing = None;
        self.picker
            .take_if(|picker| *picker == Picker::McpServer(agent));
        self.screens
            .retain(|screen| *screen != Screen::McpServer(agent));
        self.follow_screens(state, agent);
    }

    /// Goes to the sent message `item` in `agent`'s chat.
    pub fn show_message(&mut self, state: &mut AppState, agent: AgentId, item: ItemId) {
        state.ui.reveal_in_chat(agent, item, RevealPlace::Top);
        self.back_to_chat(state, agent);
    }

    /// The machines whose load a screen shows: all of them on the Machines screen, and an agent's own
    /// with its usage, in its menu or over its blocks.
    pub fn loads_shown(&self) -> LoadsShown {
        match (self.picker, self.screens.last().copied()) {
            (Some(Picker::Agent(agent)), _) | (_, Some(Screen::Blocks(agent))) => {
                LoadsShown::Of(MachineId::of(agent))
            }
            (_, Some(Screen::Machines)) => LoadsShown::All,
            _ => LoadsShown::None,
        }
    }

    /// Forgets the loads that come on screen again, given what showed `before`: nobody measured them
    /// meanwhile.
    pub fn forget_old_loads(&mut self, before: LoadsShown) {
        let shown = self.loads_shown();
        self.loads
            .retain(|machine, _| before.includes(*machine) || !shown.includes(*machine));
    }

    /// Has the servers that need a sign-in tried only while the MCP servers show, and leaves the page
    /// of a server whose screen closed.
    pub(crate) fn follow_mcp(&self, state: &mut AppState, agent: AgentId) {
        let page = self.screens.contains(&Screen::McpServer(agent));
        state.ui.shown.mcp = if page || self.screens.contains(&Screen::McpServers(agent)) {
            ShownServers::Agent(agent)
        } else {
            ShownServers::None
        };
        if !page && state.ui.mcp.detail.is_some() {
            mcp_servers::close_page(state, agent);
        }
    }
}

#[cfg(test)]
mod tests {
    use cockpit_app::state::ConnectionState;
    use cockpit_protocol::{Method, Request};

    use super::*;
    use crate::demo;
    use crate::phone_state::MAX_SCREENS;

    fn methods(requests: &[Outgoing]) -> Vec<Method> {
        let requests = requests.iter();
        requests.map(|outgoing| outgoing.request.method()).collect()
    }

    fn asked(state: &mut AppState) -> Vec<Method> {
        methods(&cockpit_app::state::needed_requests(state))
    }

    #[test]
    fn a_menu_row_opens_the_blocks_with_its_card_unfolded() {
        let (mut state, mut phone, agent) = demo::opened();
        state.ui.open_blocks.clear();
        phone.picker = Some(Picker::Agent(agent));
        let in_the_menu = phone.loads_shown();

        phone.open_block(&mut state, agent, Block::Running);
        let first = phone.asked_block.unwrap();
        phone.open_block(&mut state, agent, Block::Running);
        let again = phone.asked_block.unwrap();

        assert_eq!(phone.screens, [Screen::Agent(agent), Screen::Blocks(agent)]);
        assert_eq!(phone.picker, None);
        assert_eq!(
            (in_the_menu, phone.loads_shown()),
            (LoadsShown::Of(MachineId::of(agent)), in_the_menu)
        );
        assert!(state.ui.open_blocks.contains(&Block::Running));
        assert_eq!(first.block, Block::Running);
        assert_ne!(first, again, "the card comes into view again");
        phone.leave(&mut state, agent);
        assert_eq!(phone.loads_shown(), LoadsShown::None);
    }

    #[test]
    fn every_place_of_the_blocks_is_two_steps_from_the_chat_at_most() {
        let (mut state, mut phone, agent) = demo::opened();
        let chat = Screen::Agent(agent);

        phone.open_block(&mut state, agent, Block::Tasks);
        phone.open_mcp_servers(&mut state, agent);
        phone.open_mcp_server(&mut state, agent, "tickets".to_owned());
        assert_eq!(phone.screens.len(), MAX_SCREENS);
        phone.leave(&mut state, agent);
        assert_eq!(phone.screens.last(), Some(&Screen::McpServers(agent)));
        phone.leave(&mut state, agent);
        assert_eq!(phone.screens, [chat]);
        assert_eq!(state.ui.selected, Some(agent));
    }

    #[test]
    fn the_servers_are_asked_about_only_while_they_show() {
        let (mut state, mut phone, agent) = demo::opened();

        let in_the_chat = asked(&mut state);
        phone.open_block(&mut state, agent, Block::Tasks);
        let in_the_blocks = asked(&mut state);
        let opening = methods(&phone.open_mcp_servers(&mut state, agent));
        let in_the_list = asked(&mut state);
        phone.leave(&mut state, agent);
        state.ui.mcp_auth_checks.clear();

        assert_eq!((in_the_chat, in_the_blocks), (vec![], vec![]));
        assert_eq!(opening, [Method::AgentMcpStatus]);
        assert_eq!(
            in_the_list,
            [Method::AgentMcpReconnect],
            "the server that needs a sign-in is tried first"
        );
        assert_eq!(asked(&mut state), []);
    }

    #[test]
    fn an_agent_whose_server_is_away_is_asked_nothing() {
        let (mut state, mut phone, agent) = demo::opened();
        if let Some(known) = state.machines.get_mut(MachineId::of(agent)) {
            known.connection = ConnectionState::Connecting { attempt: 1 };
        }

        let opening = phone.open_mcp_servers(&mut state, agent);

        assert!(opening.is_empty());
        assert_eq!(phone.screens.last(), Some(&Screen::McpServers(agent)));
        assert_eq!(asked(&mut state), []);
    }

    #[test]
    fn a_load_left_for_a_while_is_forgotten_as_it_shows_again() {
        let (_, mut phone, agent) = demo::opened();
        let machine = MachineId::of(agent);
        let change = |phone: &mut PhoneState, picker| {
            let before = phone.loads_shown();
            phone.picker = picker;
            phone.forget_old_loads(before);
        };
        let load = phone.loads[&machine].clone();
        let others = phone.loads.len() - 1;

        change(&mut phone, Some(Picker::Agent(agent)));
        let opened = phone.loads.contains_key(&machine);
        phone.loads.insert(machine, load);
        change(&mut phone, None);
        let leaving = phone.loads.contains_key(&machine);
        change(&mut phone, Some(Picker::Agent(agent)));

        assert!(!opened);
        assert!(leaving, "the menu that slides away keeps its line");
        assert!(!phone.loads.contains_key(&machine));
        assert_eq!(phone.loads.len(), others);
    }

    #[test]
    fn a_server_the_user_removed_gives_its_place_to_the_list() {
        let (mut state, mut phone, agent) = demo::opened();
        phone.open_mcp_servers(&mut state, agent);
        phone.open_mcp_server(&mut state, agent, "tickets".to_owned());

        let asked = phone.remove_server(agent, "tickets".to_owned(), McpScope::Project);
        let removes = (
            phone.removes(agent, "tickets"),
            phone.removes(agent, "search"),
        );
        phone.leave_removed_server(&mut state, agent);

        assert_eq!(methods(&asked), [Method::McpRemove]);
        assert_eq!(removes, (true, false));
        assert_eq!(phone.screens.last(), Some(&Screen::McpServers(agent)));
        assert_eq!(state.ui.mcp.detail, None);
        assert!(!phone.removes(agent, "tickets"));
    }

    #[test]
    fn one_agents_servers_on_the_screen_leave_another_agents_alone() {
        let (mut state, mut phone, agent) = demo::opened();
        let other = MachineId::of(agent).app_agent(AgentId::new(2));
        let details = state.agents[&agent].details.clone();
        state.agents.get_mut(&other).unwrap().details = details;

        phone.open_mcp_servers(&mut state, agent);
        let requests = cockpit_app::state::needed_requests(&mut state).into_iter();
        let reconnected: Vec<AgentId> = requests
            .filter_map(|outgoing| match outgoing.request {
                Request::AgentMcpReconnect(params) => Some(params.agent),
                _ => None,
            })
            .collect();

        assert_eq!(reconnected, [agent]);
    }

    #[test]
    fn leaving_a_servers_page_forgets_it() {
        let (mut state, mut phone, agent) = demo::opened();
        phone.open_mcp_servers(&mut state, agent);
        phone.open_mcp_server(&mut state, agent, "tickets".to_owned());
        let shown = state.ui.mcp.detail.clone();

        phone.leave(&mut state, agent);

        assert_eq!(shown.as_deref(), Some("tickets"));
        assert_eq!(state.ui.mcp.detail, None);
    }

    #[test]
    fn a_message_of_the_blocks_shows_in_the_chat() {
        let (mut state, mut phone, agent) = demo::opened();
        phone.open_block(&mut state, agent, Block::Messages);
        let sent = state.agents[&agent].transcript.sent_messages();
        let (item, _) = sent.last().unwrap();

        phone.show_message(&mut state, agent, item);

        assert_eq!(phone.screens, [Screen::Agent(agent)]);
        let reveal = state.ui.chat_reveal.unwrap();
        assert_eq!((reveal.agent, reveal.item), (agent, item));
    }
}
