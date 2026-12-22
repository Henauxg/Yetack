//! What the screen of an agent's terminal shows: the terminal its side dock shows, or why there
//! is none.

use cockpit_app::machine::MachineId;
use cockpit_app::state::AppState;
use cockpit_app::state::terminals::Listing;
use cockpit_protocol::{AgentId, TerminalId};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalView {
    /// The terminal's name, or the shell's title.
    pub title: String,
    pub machine: String,
    pub agent_title: String,
    /// The server does not answer: what is typed goes nowhere.
    pub away: bool,
    /// "exit 0", once the shell ended.
    pub exited: Option<String>,
    pub place: Place,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// The daemon starts its shell, or lists the terminals again after a new connection.
    Opening,
    Shown(TerminalId),
    /// The daemon did not start its shell. A note says why.
    Failed,
    Closed,
}

/// The terminal `agent`'s screen shows, or `None` once the agent is gone.
pub fn view(state: &AppState, agent: AgentId) -> Option<TerminalView> {
    let entry = state.agents.get(&agent)?;
    let terminals = &entry.terminals;
    let picked = state.ui.side_terminal.get(&agent);
    let tab = picked.and_then(|picked| terminals.tab(*picked));
    let place = match tab {
        _ if terminals.opening => Place::Opening,
        Some(tab) => Place::Shown(tab.terminal),
        None if terminals.listing != Listing::Listed && picked.is_some() => Place::Opening,
        None if terminals.open_failed => Place::Failed,
        None => Place::Closed,
    };
    let shown = tab.filter(|_| matches!(place, Place::Shown(_)));
    let machine = state.machines.get(MachineId::of(agent));
    Some(TerminalView {
        title: shown.map_or_else(|| "Terminal".to_owned(), |tab| tab.label().to_owned()),
        machine: machine.map_or_else(String::new, |known| known.daemon.machine.clone()),
        agent_title: entry.summary.title.clone(),
        away: !state.reaches_agent(agent),
        exited: shown.and_then(|tab| tab.exit_label()),
        place,
    })
}

#[cfg(test)]
mod tests {
    use cockpit_app::state::terminals;
    use cockpit_protocol::{TerminalChange, TerminalUpdate};

    use super::*;
    use crate::demo;

    #[test]
    fn a_new_terminal_shows_once_its_shell_runs() {
        let (mut state, mut phone, agent) = demo::opened();

        let sent = phone.new_terminal(&mut state, agent);
        let opening = view(&state, agent).unwrap();
        terminals::opened(&mut state, agent, None);
        let failed = view(&state, agent).unwrap();
        phone.new_terminal(&mut state, agent);
        let terminal = MachineId::of(agent).app_terminal(TerminalId::new(7));
        terminals::opened(&mut state, agent, Some(terminal));
        let shown = view(&state, agent).unwrap();

        assert_eq!(sent.len(), 1);
        assert_eq!(
            (opening.place, opening.title.as_str()),
            (Place::Opening, "Terminal")
        );
        assert_eq!(failed.place, Place::Failed);
        assert_eq!(
            (shown.place, shown.title.as_str()),
            (Place::Shown(terminal), "shell")
        );
    }

    #[test]
    fn a_terminal_whose_shell_ends_stays_and_one_closed_elsewhere_goes() {
        let (mut state, mut phone, agent) = demo::opened();
        let terminal = state.agents[&agent].terminals.tabs[0].terminal;
        phone.show_terminal(&mut state, agent, terminal);
        let mut change = |change| {
            let update = TerminalUpdate {
                agent: Some(agent),
                terminal,
                change,
            };
            terminals::apply_update(&mut state, update);
            view(&state, agent).unwrap()
        };

        let ended = change(TerminalChange::Exited { code: Some(0) });
        let closed = change(TerminalChange::Closed);

        assert_eq!(ended.place, Place::Shown(terminal));
        assert_eq!(ended.exited.as_deref(), Some("exit 0"));
        assert_eq!((closed.place, closed.exited), (Place::Closed, None));
    }

    /// The daemon lists the terminals again after a new connection.
    #[test]
    fn a_terminal_waits_for_the_list_of_a_new_connection() {
        let (mut state, mut phone, agent) = demo::opened();
        let terminal = state.agents[&agent].terminals.tabs[0].terminal;
        phone.show_terminal(&mut state, agent, terminal);

        terminals::connected(&mut state, MachineId::of(agent));
        let waiting = view(&state, agent).unwrap().place;
        demo::settle(&mut state);

        assert_eq!(waiting, Place::Opening);
        assert_eq!(view(&state, agent).unwrap().place, Place::Shown(terminal));
    }
}
