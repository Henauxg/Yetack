//! What the MCP servers' screens show: the list of an agent's servers, and one server's page.

use std::time::Instant;

use cockpit_app::format;
use cockpit_app::machine::MachineId;
use cockpit_app::state::mcp_servers::{self, ReconnectNote, ShownStatus};
use cockpit_app::state::mcp_sign_in_box::SignInStage;
use cockpit_app::state::{AppState, Loadable, McpTab, ToolFilter, mcp_reconnect};
use cockpit_protocol::{AgentId, AgentStatus, McpServer, McpServerStatus};

/// The servers of an agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServersView {
    /// The agent's title.
    pub title: String,
    pub body: ServersBody,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServersBody {
    /// The agent's details are on their way.
    Loading,
    /// Why there is no list.
    Note(String),
    List {
        rows: Vec<ServerRow>,
        /// How many servers the user hid, and whether the list shows them all the same.
        hidden: usize,
        show_hidden: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerRow {
    pub name: String,
    pub status_class: &'static str,
    /// "3 tools", or why it offers none.
    pub detail: String,
    pub hidden: bool,
    /// The list leaves the hidden ones out until the user asks for them.
    pub shown: bool,
}

/// `None` for an agent that is gone.
pub fn servers(state: &AppState, agent: AgentId) -> Option<ServersView> {
    let entry = state.agents.get(&agent)?;
    let body = if entry.summary.status == AgentStatus::Exited {
        ServersBody::Note(mcp_servers::NOT_RUNNING.to_owned())
    } else {
        match &entry.details {
            Loadable::NotRequested | Loadable::Loading => ServersBody::Loading,
            Loadable::Failed(reason) => ServersBody::Note(not_loaded(reason)),
            Loadable::Loaded(details) if details.mcp_servers.is_empty() => {
                ServersBody::Note(mcp_servers::NO_SERVER.to_owned())
            }
            Loadable::Loaded(details) => list(state, agent, &details.mcp_servers),
        }
    };
    Some(ServersView {
        title: entry.summary.title.clone(),
        body,
    })
}

fn not_loaded(reason: &str) -> String {
    format!("The servers did not load: {reason}")
}

fn list(state: &AppState, agent: AgentId, servers: &[McpServer]) -> ServersBody {
    let show_hidden = state.ui.mcp.show_hidden;
    let rows: Vec<ServerRow> = servers
        .iter()
        .map(|server| {
            let hidden = is_hidden(state, agent, &server.name);
            ServerRow {
                name: server.name.clone(),
                status_class: format::mcp_status_class(server.status),
                detail: mcp_servers::row_detail(server),
                hidden,
                shown: show_hidden || !hidden,
            }
        })
        .collect();
    ServersBody::List {
        hidden: rows.iter().filter(|row| row.hidden).count(),
        rows,
        show_hidden,
    }
}

/// Whether the user hid the server, in every agent of the machine.
fn is_hidden(state: &AppState, agent: AgentId, server: &str) -> bool {
    let known = state.machines.get(MachineId::of(agent));
    known.is_some_and(|known| known.settings.hidden_mcp_servers.contains(server))
}

/// What a server's screen shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerScreen {
    /// The agent is gone.
    Gone,
    /// The agent's details are on their way, and the screen drew no page yet.
    Loading,
    /// Why there is no page.
    Note(String),
    /// Claude Code no longer lists the server.
    NotListed,
    Page(Box<ServerView>),
}

/// A server's page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerView {
    pub server: McpServer,
    pub status: ShownStatus,
    /// How the last reconnect went.
    pub note: Option<ReconnectNote>,
    /// Why the server failed.
    pub error: Option<String>,
    pub sign_in: Option<SignInStage>,
    pub hidden: bool,
    pub tab: McpTab,
    pub filter: ToolFilter,
    /// The agent's machine, which the sign-in names.
    pub machine: String,
}

/// The screen of the server `name`. While the details load again, as after a reconnection, it goes
/// on from `drawn`, the server its last page drew: a text typed there stays.
pub fn server(
    state: &AppState,
    agent: AgentId,
    name: &str,
    drawn: Option<&McpServer>,
    now: Instant,
) -> ServerScreen {
    let Some(entry) = state.agents.get(&agent) else {
        return ServerScreen::Gone;
    };
    if entry.summary.status == AgentStatus::Exited {
        return ServerScreen::Note(mcp_servers::NOT_RUNNING.to_owned());
    }
    let server = match &entry.details {
        Loadable::NotRequested | Loadable::Loading => match drawn {
            Some(drawn) => drawn,
            None => return ServerScreen::Loading,
        },
        Loadable::Failed(reason) => return ServerScreen::Note(not_loaded(reason)),
        Loadable::Loaded(details) => {
            let mut listed = details.mcp_servers.iter();
            match listed.find(|server| server.name == name) {
                Some(server) => server,
                None => return ServerScreen::NotListed,
            }
        }
    };
    ServerScreen::Page(Box::new(page(state, agent, server, now)))
}

fn page(state: &AppState, agent: AgentId, server: &McpServer, now: Instant) -> ServerView {
    let name = &server.name;
    let reconnect = mcp_reconnect::shown(state, agent, name, now);
    let failed = server.status == McpServerStatus::Failed;
    let known = state.machines.get(MachineId::of(agent));
    ServerView {
        status: ShownStatus::of(state, agent, server, now),
        note: reconnect.as_ref().and_then(ReconnectNote::of),
        error: server.error.clone().filter(|_| failed),
        sign_in: SignInStage::of(state, agent, server, now),
        hidden: is_hidden(state, agent, name),
        tab: state.ui.mcp.tab(agent, name),
        filter: state.ui.mcp.filter,
        machine: known.map_or_else(String::new, |known| known.daemon.machine.clone()),
        server: server.clone(),
    }
}

#[cfg(test)]
mod tests {
    use cockpit_app::state::actions;

    use super::*;
    use crate::demo;

    fn rows(state: &AppState, agent: AgentId) -> Vec<ServerRow> {
        match servers(state, agent).unwrap().body {
            ServersBody::List { rows, .. } => rows,
            body => panic!("{body:?}"),
        }
    }

    #[test]
    fn a_hidden_server_leaves_the_list_until_the_user_asks_for_it() {
        let (mut state, _, agent) = demo::opened();
        let shown = |state: &AppState| -> Vec<String> {
            let rows = rows(state, agent).into_iter().filter(|row| row.shown);
            rows.map(|row| row.name).collect()
        };

        let before = shown(&state);
        actions::set_mcp_hidden(&mut state, "metrics", true);
        let hidden = shown(&state);
        state.ui.mcp.show_hidden = true;

        assert_eq!(
            before,
            ["search", "tickets", "yetack", "metrics", "calendar"]
        );
        assert_eq!(hidden, ["search", "tickets", "yetack", "calendar"]);
        assert_eq!(shown(&state), before);
    }

    #[test]
    fn a_list_that_is_not_there_says_why() {
        let (mut state, _) = demo::agents();
        let agent = demo::first_agent();
        let body = |state: &AppState| servers(state, agent).unwrap().body;

        let loading = body(&state);
        if let Some(entry) = state.agents.get_mut(&agent) {
            entry.summary.status = AgentStatus::Exited;
        }

        assert_eq!(loading, ServersBody::Loading);
        assert_eq!(
            body(&state),
            ServersBody::Note("The agent is not running.".to_owned())
        );
    }

    fn screen(state: &AppState, agent: AgentId, name: &str) -> ServerScreen {
        server(state, agent, name, None, Instant::now())
    }

    fn page_of(state: &AppState, agent: AgentId, name: &str) -> ServerView {
        match screen(state, agent, name) {
            ServerScreen::Page(view) => *view,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_page_shows_the_error_of_a_failed_server_and_the_check_of_a_sign_in() {
        let (state, _, agent) = demo::opened();

        let metrics = page_of(&state, agent, "metrics");
        let calendar = page_of(&state, agent, "calendar");

        assert!(metrics.error.unwrap().contains("exited with status 1"));
        assert_eq!(metrics.sign_in, None);
        assert_eq!(calendar.sign_in, Some(SignInStage::Checking));
        assert!(calendar.status.reconnecting);
    }

    #[test]
    fn only_a_server_missing_from_the_loaded_list_is_not_listed() {
        let (mut state, _, agent) = demo::opened();
        let with = |state: &mut AppState, details| {
            state.agents.get_mut(&agent).unwrap().details = details;
            screen(state, agent, "tickets")
        };

        let gone = screen(&state, agent, "gone");
        let not_asked = with(&mut state, Loadable::NotRequested);
        let loading = with(&mut state, Loadable::Loading);
        let failed = with(&mut state, Loadable::Failed("busy".to_owned()));
        state.agents.remove(&agent);

        assert_eq!(gone, ServerScreen::NotListed);
        assert_eq!(
            (not_asked, loading),
            (ServerScreen::Loading, ServerScreen::Loading)
        );
        assert_eq!(
            failed,
            ServerScreen::Note("The servers did not load: busy".to_owned())
        );
        assert_eq!(screen(&state, agent, "tickets"), ServerScreen::Gone);
    }

    #[test]
    fn a_page_stays_while_the_details_load_again_and_follows_its_sign_in() {
        use cockpit_app::state::mcp_sign_in::SignIn;

        let (mut state, _, agent) = demo::opened();
        let drawn = page_of(&state, agent, "calendar").server;
        state.agents.get_mut(&agent).unwrap().details = Loadable::Loading;
        let key = (agent, "calendar".to_owned());
        state.ui.mcp_sign_ins.insert(key, SignIn::Starting);

        let screen = server(&state, agent, "calendar", Some(&drawn), Instant::now());

        let ServerScreen::Page(view) = screen else {
            panic!("{screen:?}");
        };
        assert_eq!(view.server, drawn);
        assert_eq!(view.sign_in, Some(SignInStage::Step(SignIn::Starting)));
    }

    #[test]
    fn the_page_of_an_agent_that_exited_says_it_does_not_run() {
        let (mut state, _, agent) = demo::opened();
        let drawn = page_of(&state, agent, "tickets").server;
        state.agents.get_mut(&agent).unwrap().summary.status = AgentStatus::Exited;

        let screen = server(&state, agent, "tickets", Some(&drawn), Instant::now());

        assert_eq!(
            screen,
            ServerScreen::Note("The agent is not running.".to_owned())
        );
    }
}
