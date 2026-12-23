//! Terminals on another machine than their agent's, such as a shell on this computer in the dock
//! of an agent on a server. The shell runs in the daemon of its own machine, which keeps the
//! agent that owns it, by the ids of the agent's daemon. Every window that reaches both machines
//! shows it in that agent's docks.
//!
//! A terminal whose owner's daemon answers without the agent closes: the agent closed, in this
//! window or in another one. While that daemon does not answer, the terminal stays.

use std::path::PathBuf;

use cockpit_protocol::{
    AgentId, MachineTerminalInfo, MachineTerminalOpenParams, Request, ShellChoice, TerminalChange,
    TerminalExit, TerminalId, TerminalInfo, TerminalOwner, TerminalParams, TerminalUpdate,
};

use super::app_state::AppState;
use super::docks::Dock;
use super::projects::{self, ProjectKey};
use super::requests::{Outgoing, Purpose};
use super::terminals::{self, Listing, OPENING_SIZE};
use crate::machine::MachineId;

/// The terminals of a machine that belong to none of its agents, and what a new one can run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MachineTerminals {
    pub listing: Listing,
    /// Oldest first, by the app's terminal ids.
    pub list: Vec<MachineTerminalInfo>,
    /// The shells a terminal can run, the default one among them.
    pub shells: Vec<ShellChoice>,
    /// The daemon answered with `shells`: empty, they say it found none.
    pub shells_listed: bool,
    /// The folder a terminal opened without one starts in.
    pub home: Option<PathBuf>,
}

/// Where a new terminal of a machine starts, for an agent of another machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartFolder {
    /// The folder of an agent of the same project on that machine, with the agent's title.
    Project {
        folder: PathBuf,
        agent_title: String,
    },
    /// The home folder of the machine's user, when the daemon said where it is.
    Home(Option<PathBuf>),
}

impl StartFolder {
    /// The folder the request names: `None` starts in the home folder.
    pub fn into_folder(self) -> Option<PathBuf> {
        match self {
            Self::Project { folder, .. } => Some(folder),
            Self::Home(_) => None,
        }
    }
}

/// Whether `terminal` runs on another machine than `agent`'s.
pub fn elsewhere(agent: AgentId, terminal: TerminalId) -> bool {
    MachineId::of_terminal(terminal) != MachineId::of(agent)
}

/// Whether the machine of `terminal` lists its terminals again, after a new connection.
pub fn relisting(state: &AppState, terminal: TerminalId) -> bool {
    state
        .machines
        .get(MachineId::of_terminal(terminal))
        .is_some_and(|known| known.terminals.listing != Listing::Listed)
}

/// Names `terminal` to its daemon: as one of `agent`'s, or as one of its machine's.
pub fn params(agent: AgentId, terminal: TerminalId) -> TerminalParams {
    TerminalParams {
        agent: (!elsewhere(agent, terminal)).then_some(agent),
        terminal,
    }
}

/// The agent `owner` names, when the app reaches its daemon.
pub fn owner_agent(state: &AppState, owner: &TerminalOwner) -> Option<AgentId> {
    state
        .machines
        .all()
        .find(|(_, known)| known.daemon_id.as_ref() == Some(&owner.daemon))
        .map(|(machine, _)| machine.app_agent(owner.agent))
}

/// `agent`, as the daemon of another machine keeps it. `None` until its daemon said its id.
fn owner_of(state: &AppState, agent: AgentId) -> Option<TerminalOwner> {
    let daemon = state
        .machines
        .get(MachineId::of(agent))?
        .daemon_id
        .clone()?;
    Some(TerminalOwner {
        daemon,
        agent: MachineId::daemon_agent(agent),
    })
}

/// The machines whose terminals `agent` can open: its own first, then the others in the
/// config's order.
pub fn machines_for(state: &AppState, agent: AgentId) -> Vec<MachineId> {
    let own = MachineId::of(agent);
    let mut machines = vec![own];
    machines.extend(
        state
            .machines
            .all()
            .map(|(machine, _)| machine)
            .filter(|&machine| machine != own),
    );
    machines
}

/// Where a terminal of `machine` starts for `agent`: the folder of the agent of the same project
/// there that did something last, else the home folder.
pub fn start_folder(state: &AppState, agent: AgentId, machine: MachineId) -> StartFolder {
    let home = state
        .machines
        .get(machine)
        .and_then(|known| known.terminals.home.clone());
    let Some(entry) = state.agents.get(&agent) else {
        return StartFolder::Home(home);
    };
    let project = projects::project_of(state, entry);
    if project == ProjectKey::None {
        return StartFolder::Home(home);
    }
    let sibling = state
        .agents
        .values()
        .filter(|other| MachineId::of(other.id()) == machine)
        .filter(|other| projects::project_of(state, other) == project)
        .max_by_key(|other| {
            other
                .summary
                .last_activity_at
                .unwrap_or(other.summary.started_at)
        });
    match sibling {
        Some(other) => StartFolder::Project {
            folder: other.summary.folder.clone(),
            agent_title: other.summary.title.clone(),
        },
        None => StartFolder::Home(home),
    }
}

/// Opens a terminal of `machine` in `folder`, or in the home folder, in `agent`'s `dock`.
pub fn open(
    state: &mut AppState,
    agent: AgentId,
    machine: MachineId,
    shell: Option<PathBuf>,
    folder: Option<PathBuf>,
    dock: Dock,
) -> Vec<Outgoing> {
    let Some(owner) = owner_of(state, agent) else {
        return Vec::new();
    };
    if !terminals::start_opening(state, agent, dock) {
        return Vec::new();
    }
    vec![Outgoing {
        request: Request::MachineTerminalOpen(MachineTerminalOpenParams {
            owner,
            folder: folder.clone(),
            size: OPENING_SIZE,
            shell,
        }),
        purpose: Purpose::MachineTerminalOpened { agent, folder },
        to: machine,
    }]
}

/// `machine.terminal_open` answered: the terminal joins its machine's list, and `agent`'s pane
/// shows it.
pub fn opened(
    state: &mut AppState,
    agent: AgentId,
    folder: Option<PathBuf>,
    opened: Option<TerminalId>,
) {
    if let Some(terminal) = opened
        && let Some(owner) = owner_of(state, agent)
        && let Some(known) = state.machines.get_mut(MachineId::of_terminal(terminal))
    {
        let folder = folder
            .or_else(|| known.terminals.home.clone())
            .unwrap_or_default();
        if !known
            .terminals
            .list
            .iter()
            .any(|listed| listed.info.terminal == terminal)
        {
            known.terminals.list.push(MachineTerminalInfo {
                info: TerminalInfo {
                    terminal,
                    title: String::new(),
                    exited: None,
                    shared: false,
                    name: None,
                },
                folder,
                owner,
            });
        }
    }
    terminals::opened(state, agent, opened);
    place(state);
}

/// `machine.terminals` answered.
pub fn listed(
    state: &mut AppState,
    machine: MachineId,
    list: Vec<MachineTerminalInfo>,
    shells: Vec<ShellChoice>,
    home: Option<PathBuf>,
) {
    let Some(known) = state.machines.get_mut(machine) else {
        return;
    };
    known.terminals = MachineTerminals {
        listing: Listing::Listed,
        list,
        shells,
        shells_listed: true,
        home,
    };
    place(state);
}

/// `machine.terminals` was lost with the connection: the list is asked again once it is back.
pub fn listing_lost(state: &mut AppState, machine: MachineId) {
    if let Some(known) = state.machines.get_mut(machine) {
        known.terminals.listing = Listing::NotAsked;
    }
}

/// `machine.terminals` failed. The app does not ask again before the next connection.
pub fn listing_failed(state: &mut AppState, machine: MachineId) {
    listed(state, machine, Vec::new(), Vec::new(), None);
    if let Some(known) = state.machines.get_mut(machine) {
        known.terminals.shells_listed = false;
    }
}

/// A connection to `machine`'s daemon came: its terminals are listed again, since it may be a new
/// daemon, and the updates sent while the app was away are lost.
pub fn connected(state: &mut AppState, machine: MachineId) {
    if let Some(known) = state.machines.get_mut(machine) {
        known.terminals = MachineTerminals::default();
    }
    place(state);
}

/// A change to a terminal of a machine, from any client.
pub fn apply_update(state: &mut AppState, update: &TerminalUpdate) {
    let machine = MachineId::of_terminal(update.terminal);
    let Some(known) = state.machines.get_mut(machine) else {
        return;
    };
    let terminals = &mut known.terminals;
    let listed = terminals
        .list
        .iter_mut()
        .find(|listed| listed.info.terminal == update.terminal);
    match (&update.change, listed) {
        // The list names its folder and owner.
        (TerminalChange::Opened { .. }, _) => {
            if terminals.listing == Listing::Listed {
                terminals.listing = Listing::NotAsked;
            }
        }
        (TerminalChange::Exited { code }, Some(listed)) => {
            listed.info.exited = Some(TerminalExit { code: *code });
        }
        (TerminalChange::Renamed { name }, Some(listed)) => listed.info.name.clone_from(name),
        (TerminalChange::Closed, Some(_)) => {
            terminals
                .list
                .retain(|listed| listed.info.terminal != update.terminal);
        }
        _ => {}
    }
    place(state);
}

/// A tab's "×" on a terminal of another machine: it leaves its machine's list, so that it does not
/// come back before the daemon's update.
pub fn forget(state: &mut AppState, terminal: TerminalId) {
    if let Some(known) = state.machines.get_mut(MachineId::of_terminal(terminal)) {
        known
            .terminals
            .list
            .retain(|listed| listed.info.terminal != terminal);
    }
}

/// Puts each terminal of a machine in its owner's tabs, and takes out of each agent's tabs the
/// terminals of other machines that no longer belong to it.
pub fn place(state: &mut AppState) {
    let mut owned: Vec<(AgentId, MachineTerminalInfo)> = Vec::new();
    for (machine, known) in state.machines.all() {
        for listed in &known.terminals.list {
            if let Some(agent) = owner_agent(state, &listed.owner)
                && MachineId::of(agent) != machine
                && state.agents.contains_key(&agent)
            {
                owned.push((agent, listed.clone()));
            }
        }
    }
    let agents: Vec<AgentId> = state.agents.keys().copied().collect();
    for agent in agents {
        let mine: Vec<MachineTerminalInfo> = owned
            .iter()
            .filter(|(owner, _)| *owner == agent)
            .map(|(_, listed)| listed.clone())
            .collect();
        terminals::keep_elsewhere(state, agent, mine);
    }
}

/// The terminals of a machine whose owner the app knows no daemon of, as one opened from another
/// computer: the shell menu offers to close them.
pub fn unplaced(state: &AppState, machine: MachineId) -> Vec<MachineTerminalInfo> {
    let Some(known) = state.machines.get(machine) else {
        return Vec::new();
    };
    known
        .terminals
        .list
        .iter()
        .filter(|listed| owner_agent(state, &listed.owner).is_none())
        .cloned()
        .collect()
}

/// The shell menu's "Close" on a terminal that no dock shows.
pub fn close_unplaced(state: &mut AppState, terminal: TerminalId) -> Vec<Outgoing> {
    forget(state, terminal);
    vec![Outgoing {
        request: Request::TerminalClose(TerminalParams {
            agent: None,
            terminal,
        }),
        purpose: Purpose::Action,
        to: MachineId::of_terminal(terminal),
    }]
}

/// The terminals whose owner closed: the owner's daemon answers, and has no such agent.
fn leftovers(state: &AppState) -> Vec<TerminalId> {
    let mut gone = Vec::new();
    for (_, known) in state.machines.all() {
        for listed in &known.terminals.list {
            let owner_daemon = state
                .machines
                .all()
                .find(|(_, other)| other.daemon_id.as_ref() == Some(&listed.owner.daemon));
            let Some((owner_machine, owner_known)) = owner_daemon else {
                continue;
            };
            let agent = owner_machine.app_agent(listed.owner.agent);
            if owner_known.is_connected()
                && owner_known.caught_up
                && !state.agents.contains_key(&agent)
            {
                gone.push(listed.info.terminal);
            }
        }
    }
    gone
}

/// The lists of the machines that answer and have not listed their terminals, and the closing of
/// the terminals whose agent closed. With one machine, no terminal is of another machine.
pub fn needed_requests(state: &mut AppState) -> Vec<Outgoing> {
    let mut requests = Vec::new();
    if !state.machines.several() {
        return requests;
    }
    let unlisted: Vec<MachineId> = state
        .machines
        .all()
        .filter(|(_, known)| known.is_connected() && known.terminals.listing == Listing::NotAsked)
        .map(|(machine, _)| machine)
        .collect();
    for machine in unlisted {
        if let Some(known) = state.machines.get_mut(machine) {
            known.terminals.listing = Listing::Asking;
        }
        requests.push(Outgoing {
            request: Request::MachineTerminals,
            purpose: Purpose::MachineTerminals,
            to: machine,
        });
    }
    for terminal in leftovers(state) {
        forget(state, terminal);
        requests.push(Outgoing {
            request: Request::TerminalClose(TerminalParams {
                agent: None,
                terminal,
            }),
            purpose: Purpose::LeftoverClose,
            to: MachineId::of_terminal(terminal),
        });
    }
    if !requests.is_empty() {
        place(state);
    }
    requests
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::{AgentStatus, DaemonId, Repository, TerminalChange};

    use super::*;
    use crate::daemon_label::DaemonLabel;
    use crate::state::app_state::ConnectionState;
    use crate::state::docks::{self, TabKey};
    use crate::state::fixtures::{MACHINE, the_machine, the_machine_mut};
    use crate::state::terminal_tab_menu::{self, TerminalTabItem};
    use crate::state::terminals::ShellsNote;
    use crate::state::{AgentEntry, Drafts, MachineState, MenuSide, machines, state_with, summary};

    /// The server the agent runs on.
    fn server() -> MachineId {
        MachineId::new(1)
    }

    /// The agent, on the server, by the app's id.
    fn agent() -> AgentId {
        server().app_agent(AgentId::new(1))
    }

    /// A terminal of this computer, by the app's id.
    fn local_terminal(raw: u32) -> TerminalId {
        MACHINE.app_terminal(TerminalId::new(raw))
    }

    fn server_daemon() -> DaemonId {
        DaemonId::new("server-daemon".to_owned())
    }

    fn owner(agent: u32) -> TerminalOwner {
        TerminalOwner {
            daemon: server_daemon(),
            agent: AgentId::new(agent),
        }
    }

    fn listed(raw: u32, owner: TerminalOwner) -> MachineTerminalInfo {
        MachineTerminalInfo {
            info: TerminalInfo {
                terminal: local_terminal(raw),
                title: "pwsh".to_owned(),
                exited: None,
                shared: false,
                name: None,
            },
            folder: PathBuf::from("/home/sam/shop"),
            owner,
        }
    }

    /// This computer and the server, both connected, the agent on the server.
    fn two_machines() -> AppState {
        let mut state = state_with(Vec::new());
        the_machine_mut(&mut state).connection = ConnectionState::Connected;
        the_machine_mut(&mut state).caught_up = true;
        the_machine_mut(&mut state).daemon_id = Some(DaemonId::new("local-daemon".to_owned()));
        let mut known = MachineState::new(DaemonLabel::ssh("build-01".to_owned()));
        known.connection = ConnectionState::Connected;
        known.caught_up = true;
        known.daemon_id = Some(server_daemon());
        // The server has listed its terminals: none.
        known.terminals.listing = Listing::Listed;
        state.machines.insert(server(), known);
        let mut on_server = summary(1, AgentStatus::Idle);
        on_server.id = agent();
        state
            .agents
            .insert(on_server.id, AgentEntry::new(on_server));
        state
    }

    fn tabs(state: &AppState) -> Vec<TerminalId> {
        state.agents[&agent()]
            .terminals
            .tabs
            .iter()
            .map(|tab| tab.terminal)
            .collect()
    }

    fn local_list(state: &AppState) -> Vec<TerminalId> {
        the_machine(state)
            .terminals
            .list
            .iter()
            .map(|listed| listed.info.terminal)
            .collect()
    }

    #[test]
    fn a_terminal_opened_on_another_machine_names_the_agent_by_its_daemon_and_shows_in_its_dock() {
        let mut state = two_machines();

        let mut sent = open(&mut state, agent(), MACHINE, None, None, Dock::Bottom);
        opened(&mut state, agent(), None, Some(local_terminal(4)));

        let [outgoing] = sent.as_mut_slice() else {
            panic!("one request, got {sent:?}");
        };
        assert_eq!(outgoing.machine(), MACHINE);
        let Request::MachineTerminalOpen(params) = &outgoing.request else {
            panic!("not an opening: {outgoing:?}");
        };
        assert_eq!(params.owner, owner(1), "the agent by its own daemon's ids");
        assert_eq!(params.folder, None, "the home folder");
        assert_eq!(tabs(&state), [local_terminal(4)]);
        assert_eq!(local_list(&state), [local_terminal(4)]);
    }

    #[test]
    fn a_terminal_of_another_machine_is_named_without_an_agent_and_reaches_its_own_machine() {
        let own = server().app_terminal(TerminalId::new(2));
        let elsewhere = local_terminal(2);

        let mut own_input = terminals::input(agent(), own, "ls\r".to_owned());
        let mut other_input = terminals::input(agent(), elsewhere, "ls\r".to_owned());

        assert_eq!(params(agent(), own).agent, Some(agent()));
        assert_eq!(params(agent(), elsewhere).agent, None);
        assert_eq!(own_input.machine(), server());
        assert_eq!(other_input.machine(), MACHINE);
    }

    #[test]
    fn a_listed_terminal_goes_to_its_owners_dock_with_its_folder() {
        let mut state = two_machines();

        super::listed(
            &mut state,
            MACHINE,
            vec![listed(4, owner(1))],
            Vec::new(),
            None,
        );

        assert_eq!(tabs(&state), [local_terminal(4)]);
        let tab = &state.agents[&agent()].terminals.tabs[0];
        assert_eq!(tab.folder, Some(PathBuf::from("/home/sam/shop")));
        assert_eq!(tab.title, "pwsh");
    }

    #[test]
    fn a_terminal_whose_agent_closed_closes_once_the_agents_daemon_answers() {
        let mut state = two_machines();
        super::listed(
            &mut state,
            MACHINE,
            vec![listed(4, owner(9))],
            Vec::new(),
            None,
        );
        if let Some(known) = state.machines.get_mut(server()) {
            known.connection = ConnectionState::Connecting { attempt: 1 };
            known.caught_up = false;
        }

        let while_away = needed_requests(&mut state);
        if let Some(known) = state.machines.get_mut(server()) {
            known.connection = ConnectionState::Connected;
        }
        // Connected, its replay still on its way: the agent may come in it.
        let replaying = needed_requests(&mut state);
        if let Some(known) = state.machines.get_mut(server()) {
            known.caught_up = true;
        }
        let mut back = needed_requests(&mut state);

        assert!(
            while_away.is_empty(),
            "the agent's daemon does not answer: {while_away:?}"
        );
        assert!(
            replaying.is_empty(),
            "the replay may bring the agent: {replaying:?}"
        );
        let [close] = back.as_mut_slice() else {
            panic!("one closing, got {back:?}");
        };
        assert_eq!(
            close.request,
            Request::TerminalClose(TerminalParams {
                agent: None,
                terminal: local_terminal(4),
            })
        );
        assert_eq!(close.machine(), MACHINE);
        assert!(local_list(&state).is_empty());
        assert!(needed_requests(&mut state).is_empty(), "closed once");
    }

    #[test]
    fn closing_the_agent_closes_its_terminals_on_other_machines() {
        let mut state = two_machines();
        super::listed(
            &mut state,
            MACHINE,
            vec![listed(4, owner(1))],
            Vec::new(),
            None,
        );

        state.agents.remove(&agent());
        let sent = needed_requests(&mut state);

        assert!(matches!(
            sent.as_slice(),
            [Outgoing {
                request: Request::TerminalClose(TerminalParams { agent: None, .. }),
                ..
            }]
        ));
    }

    #[test]
    fn a_terminal_of_a_daemon_the_app_does_not_reach_stays_unplaced() {
        let mut state = two_machines();
        let stranger = TerminalOwner {
            daemon: DaemonId::new("another-computer".to_owned()),
            agent: AgentId::new(1),
        };

        super::listed(
            &mut state,
            MACHINE,
            vec![listed(4, stranger)],
            Vec::new(),
            None,
        );

        let in_menu: Vec<TerminalId> = unplaced(&state, MACHINE)
            .iter()
            .map(|listed| listed.info.terminal)
            .collect();
        assert!(tabs(&state).is_empty());
        assert_eq!(in_menu, [local_terminal(4)]);
        assert!(needed_requests(&mut state).is_empty(), "nothing closes it");
    }

    #[test]
    fn updates_of_a_machine_terminal_reach_its_tab_and_a_closing_takes_it_out() {
        let mut state = two_machines();
        super::listed(
            &mut state,
            MACHINE,
            vec![listed(4, owner(1))],
            Vec::new(),
            None,
        );
        let update = |change| TerminalUpdate {
            agent: None,
            terminal: local_terminal(4),
            change,
        };

        terminals::apply_update(&mut state, update(TerminalChange::Exited { code: Some(0) }));
        let exited = state.agents[&agent()].terminals.tabs[0].exited;
        terminals::apply_update(&mut state, update(TerminalChange::Closed));

        assert_eq!(exited, Some(TerminalExit { code: Some(0) }));
        assert!(tabs(&state).is_empty());
        assert!(local_list(&state).is_empty());
    }

    #[test]
    fn another_window_opening_one_lists_the_machine_again() {
        let mut state = two_machines();
        super::listed(&mut state, MACHINE, Vec::new(), Vec::new(), None);

        terminals::apply_update(
            &mut state,
            TerminalUpdate {
                agent: None,
                terminal: local_terminal(5),
                change: TerminalChange::Opened {
                    title: "pwsh".to_owned(),
                },
            },
        );
        let sent = needed_requests(&mut state);

        assert!(matches!(
            sent.as_slice(),
            [Outgoing {
                request: Request::MachineTerminals,
                to: MACHINE,
                ..
            }]
        ));
    }

    #[test]
    fn a_new_terminal_starts_where_an_agent_of_the_project_runs_on_that_machine_else_at_home() {
        let mut state = two_machines();
        let repository = Repository::from_remote("git@example.org:sam/shop.git");
        if let Some(entry) = state.agents.get_mut(&agent()) {
            entry.summary.repository = Some(repository.clone());
        }
        super::listed(
            &mut state,
            MACHINE,
            Vec::new(),
            Vec::new(),
            Some(PathBuf::from("/home/sam")),
        );
        let alone = start_folder(&state, agent(), MACHINE);
        let mut local = summary(2, AgentStatus::Idle);
        local.folder = PathBuf::from("/work/shop");
        local.title = "Fix the checkout".to_owned();
        local.repository = Some(repository);
        state.agents.insert(local.id, AgentEntry::new(local));

        let beside = start_folder(&state, agent(), MACHINE);

        assert_eq!(alone, StartFolder::Home(Some(PathBuf::from("/home/sam"))));
        assert_eq!(
            beside,
            StartFolder::Project {
                folder: PathBuf::from("/work/shop"),
                agent_title: "Fix the checkout".to_owned(),
            }
        );
    }

    #[test]
    fn the_tab_menu_of_a_terminal_of_another_machine_names_it_and_offers_no_sharing() {
        let mut state = two_machines();
        if let Some(known) = state.machines.get_mut(server()) {
            known.agent_tools = true;
        }
        super::listed(
            &mut state,
            MACHINE,
            vec![listed(4, owner(1))],
            Vec::new(),
            None,
        );

        terminal_tab_menu::open(&mut state, agent(), local_terminal(4), 10, 20);
        let menu = terminal_tab_menu::target(&state).expect("the menu is open");

        assert_eq!(menu.heading, "Terminal 4 on build-box");
        let shows = |item| menu.rows.iter().any(|row| row.item == item);
        assert!(!shows(TerminalTabItem::Share));
        assert!(!shows(TerminalTabItem::CopyId));
    }

    #[test]
    fn forgetting_a_machine_takes_its_terminals_out_of_the_docks_of_other_machines() {
        let mut state = two_machines();
        let local = summary(2, AgentStatus::Idle);
        let local_agent = local.id;
        state.agents.insert(local_agent, AgentEntry::new(local));
        let on_server = server().app_terminal(TerminalId::new(4));
        let mut listed = listed(4, owner(1));
        listed.info.terminal = on_server;
        listed.owner = TerminalOwner {
            daemon: DaemonId::new("local-daemon".to_owned()),
            agent: AgentId::new(2),
        };
        super::listed(&mut state, server(), vec![listed], Vec::new(), None);
        let before = state.agents[&local_agent].terminals.tabs.len();

        machines::forget(&mut state, &mut Drafts::default(), server());

        assert_eq!(before, 1);
        assert!(
            state.agents[&local_agent].terminals.tabs.is_empty(),
            "no daemon runs the tab's shell any more"
        );
    }

    #[test]
    fn a_tab_keeps_its_dock_and_its_pin_while_its_machine_lists_its_terminals_again() {
        let mut state = two_machines();
        super::listed(
            &mut state,
            MACHINE,
            vec![listed(4, owner(1))],
            Vec::new(),
            None,
        );
        let tab = TabKey::Terminal(local_terminal(4));
        terminals::move_terminal(&mut state, agent(), local_terminal(4), Dock::Side, None);
        docks::toggle_pin(&mut state, agent(), &tab);

        connected(&mut state, MACHINE);
        let _ = needed_requests(&mut state);
        super::listed(
            &mut state,
            MACHINE,
            vec![listed(4, owner(1))],
            Vec::new(),
            None,
        );

        assert_eq!(tabs(&state), [local_terminal(4)]);
        assert_eq!(
            docks::terminals_in(&state, agent(), Dock::Side),
            [local_terminal(4)]
        );
        assert!(docks::is_pinned(&state, agent(), &tab));
    }

    #[test]
    fn the_agents_own_list_keeps_the_place_of_a_terminal_whose_machine_lists_again() {
        let mut state = two_machines();
        super::listed(
            &mut state,
            MACHINE,
            vec![listed(4, owner(1))],
            Vec::new(),
            None,
        );
        let tab = TabKey::Terminal(local_terminal(4));
        terminals::move_terminal(&mut state, agent(), local_terminal(4), Dock::Side, None);
        docks::toggle_pin(&mut state, agent(), &tab);

        connected(&mut state, MACHINE);
        terminals::connected(&mut state, server());
        terminals::listed(&mut state, agent(), Some(Vec::new()), Vec::new());
        super::listed(
            &mut state,
            MACHINE,
            vec![listed(4, owner(1))],
            Vec::new(),
            None,
        );

        assert_eq!(tabs(&state), [local_terminal(4)]);
        assert!(docks::is_pinned(&state, agent(), &tab));
    }

    #[test]
    fn a_tab_whose_machine_lists_it_no_more_after_a_new_connection_leaves_the_layout() {
        let mut state = two_machines();
        super::listed(
            &mut state,
            MACHINE,
            vec![listed(4, owner(1))],
            Vec::new(),
            None,
        );
        terminals::move_terminal(&mut state, agent(), local_terminal(4), Dock::Side, None);

        connected(&mut state, MACHINE);
        let kept_meanwhile = docks::placed_terminals(&state, agent());
        super::listed(&mut state, MACHINE, Vec::new(), Vec::new(), None);

        assert_eq!(kept_meanwhile, [local_terminal(4)]);
        assert!(docks::placed_terminals(&state, agent()).is_empty());
    }

    #[test]
    fn a_reconnected_machine_lists_its_terminals_again_and_keeps_the_tabs_meanwhile_out() {
        let mut state = two_machines();
        super::listed(
            &mut state,
            MACHINE,
            vec![listed(4, owner(1))],
            Vec::new(),
            None,
        );

        connected(&mut state, MACHINE);
        let sent = needed_requests(&mut state);

        assert!(
            tabs(&state).is_empty(),
            "the old list may name another daemon's terminals"
        );
        assert!(matches!(
            sent.as_slice(),
            [Outgoing {
                request: Request::MachineTerminals,
                ..
            }]
        ));
    }

    /// The agent's own shells come with its terminals, which the app lists only while they show.
    /// Opened from a dock of files, the menu takes the shells its machine listed.
    #[test]
    fn the_shell_menu_shows_the_agents_machine_shells_before_its_terminals_are_listed() {
        let mut state = two_machines();
        let shells = vec![
            ShellChoice {
                program: PathBuf::from("/bin/bash"),
                name: "bash".to_owned(),
                default: true,
            },
            ShellChoice {
                program: PathBuf::from("/bin/zsh"),
                name: "zsh".to_owned(),
                default: false,
            },
        ];
        super::listed(&mut state, server(), Vec::new(), shells.clone(), None);
        state.ui.selected = Some(agent());

        terminals::toggle_shell_menu(&mut state, agent(), Dock::Side, 40, 60, MenuSide::Below);
        let menu = terminals::shell_menu(&state).expect("two machines make a menu");

        let own = menu.machines.iter().find(|machine| machine.own);
        assert_eq!(own.map(|machine| &machine.shells), Some(&shells));
    }

    /// A machine that answered with no shell says so, rather than that it still looks for them.
    /// A failed listing found nothing: the next connection asks again.
    #[test]
    fn a_machine_that_listed_no_shell_is_told_from_one_not_listed_yet() {
        let mut state = two_machines();
        state.ui.selected = Some(agent());
        state.machines.get_mut(server()).unwrap().terminals = MachineTerminals::default();
        let notes = |state: &mut AppState| {
            terminals::toggle_shell_menu(state, agent(), Dock::Side, 40, 60, MenuSide::Below);
            let menu = terminals::shell_menu(state).expect("two machines make a menu");
            state.ui.popover = None;
            menu.machines
                .iter()
                .map(|machine| (machine.own, machine.note))
                .collect::<Vec<_>>()
        };

        let asking = notes(&mut state);
        terminals::listed(&mut state, agent(), Some(Vec::new()), Vec::new());
        listing_failed(&mut state, MACHINE);
        let answered = notes(&mut state);

        assert!(
            asking.contains(&(true, Some(ShellsNote::Finding))),
            "{asking:?}"
        );
        assert!(
            answered.contains(&(true, Some(ShellsNote::NoneFound))),
            "{answered:?}"
        );
        assert!(
            answered.contains(&(false, Some(ShellsNote::Finding))),
            "{answered:?}"
        );
    }
}
