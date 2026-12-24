//! The reconnect the app tries before it offers a sign-in.
//!
//! Claude Code marks a server `needs-auth` whenever the server answers 401. That includes a
//! server whose header comes from a `headersHelper` with a credential that has expired, and which
//! no sign-in can fix. A reconnect sorts the two apart, as Claude Code connects again with what
//! the server's configuration gives:
//! - a fixed credential connects;
//! - a credential the server still refuses leaves the server `failed`, with Claude Code's error;
//! - a server that needs a sign-in stays `needs-auth`, and only then does the page offer one.
//!
//! The app tries once for each time a server becomes `needs-auth`, for each agent whose servers it
//! shows: every agent on the desktop, and on the phone the one whose servers are on the screen.
//! A program whose servers the app cannot sign in to is left alone.

use std::collections::BTreeMap;

use cockpit_protocol::{
    AgentId, AgentParams, Capability, McpServerParams, McpServerStatus, Request,
};

use super::app_state::AppState;
use super::harnesses;
use super::mcp_reconnect::Reconnect;
use super::mcp_sign_in::SignIn;
use super::requests::{Outgoing, Purpose};
use crate::machine::MachineId;

/// Where the check of a `needs-auth` server stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthCheck {
    /// Claude Code reconnects the server.
    Reconnecting,
    /// Claude Code tried: the app asks for the servers' status. `asked` is true once the request
    /// left.
    Checking { asked: bool },
    /// The status came: the server's page shows it as it is.
    Done,
}

/// Each agent's checks, by server name.
pub type AuthChecks = BTreeMap<(AgentId, String), AuthCheck>;

/// The requests of the checks: a reconnect for each server newly `needs-auth`, then a status
/// request once Claude Code tried. A check starts only while the agent's machine is connected and
/// the app shows the agent's servers.
/// Forgets the checks of the servers that left `needs-auth`, so that the next time one needs it,
/// the app tries again.
pub fn needed_requests(state: &mut AppState) -> Vec<Outgoing> {
    let mut requests = Vec::new();
    let listed: BTreeMap<(AgentId, String), McpServerStatus> = state
        .agents
        .iter()
        .filter_map(|(agent, entry)| Some((*agent, entry.details.loaded()?)))
        .flat_map(|(agent, details)| {
            details
                .mcp_servers
                .iter()
                .map(move |server| ((agent, server.name.clone()), server.status))
        })
        .collect();
    // A server the loaded details do not list keeps its check: nothing says it left `needs-auth`.
    state.ui.mcp_auth_checks.retain(|key, check| {
        *check != AuthCheck::Done
            || listed
                .get(key)
                .is_none_or(|status| *status == McpServerStatus::NeedsAuth)
    });
    let shown = state.ui.shown.mcp;
    let needs_auth = listed
        .into_iter()
        .filter(|((agent, _), status)| {
            shown.includes(*agent) && *status == McpServerStatus::NeedsAuth
        })
        .map(|(key, _)| key);
    for (agent, server) in needs_auth {
        if harnesses::agent_lacks(state, agent, Capability::McpSignIn) {
            continue;
        }
        let key = (agent, server.clone());
        // A sign-in or a reconnect the user started settles the server on its own.
        let user_busy = state
            .ui
            .mcp_sign_ins
            .get(&key)
            .is_some_and(SignIn::is_running)
            || state
                .ui
                .mcp_reconnects
                .get(&key)
                .is_some_and(Reconnect::is_busy);
        if user_busy || !state.reaches_agent(agent) || state.ui.mcp_auth_checks.contains_key(&key) {
            continue;
        }
        state
            .ui
            .mcp_auth_checks
            .insert(key, AuthCheck::Reconnecting);
        requests.push(Outgoing {
            request: Request::AgentMcpReconnect(McpServerParams {
                agent,
                server: server.clone(),
            }),
            purpose: Purpose::McpAuthCheck { agent, server },
            to: MachineId::of(agent),
        });
    }
    for ((agent, server), check) in &mut state.ui.mcp_auth_checks {
        if *check == (AuthCheck::Checking { asked: false }) {
            *check = AuthCheck::Checking { asked: true };
            requests.push(Outgoing {
                request: Request::AgentMcpStatus(AgentParams { agent: *agent }),
                purpose: Purpose::McpAuthChecked {
                    agent: *agent,
                    server: server.clone(),
                    details_seq: state.agents.get(agent).and_then(|entry| entry.details_seq),
                },
                to: MachineId::of(*agent),
            });
        }
    }
    requests
}

/// Claude Code's answer to the reconnect. A refusal is an answer too: Claude Code refuses to
/// reconnect a server that still needs a sign-in, and the status says the rest.
pub fn answered(state: &mut AppState, agent: AgentId, server: &str) {
    if let Some(check) = state
        .ui
        .mcp_auth_checks
        .get_mut(&(agent, server.to_owned()))
    {
        *check = AuthCheck::Checking { asked: false };
    }
}

/// The servers' status came after the reconnect, or the daemon could not give it: either way, the
/// check ends, and the page shows the server as its status says.
pub fn checked(state: &mut AppState, agent: AgentId, server: &str) {
    if let Some(check) = state
        .ui
        .mcp_auth_checks
        .get_mut(&(agent, server.to_owned()))
    {
        *check = AuthCheck::Done;
    }
}

/// The connection to the agent's machine was missing or dropped during the check. The app forgets
/// it, and checks again once the machine is back.
pub fn interrupted(state: &mut AppState, agent: AgentId, server: &str) {
    state.ui.mcp_auth_checks.remove(&(agent, server.to_owned()));
}

/// Whether the app still has to check a `needs-auth` server, before its page says that it needs a
/// sign-in.
pub fn is_to_check(state: &AppState, agent: AgentId, server: &str) -> bool {
    !harnesses::agent_lacks(state, agent, Capability::McpSignIn)
        && !checked_already(state, agent, server)
}

/// Whether the page of a `needs-auth` server may offer a sign-in: only once the app checked it.
pub fn checked_already(state: &AppState, agent: AgentId, server: &str) -> bool {
    state.ui.mcp_auth_checks.get(&(agent, server.to_owned())) == Some(&AuthCheck::Done)
}

#[cfg(test)]
mod tests {
    use cockpit_client::RequestError;
    use cockpit_protocol::{
        AgentDetails, AgentStatus, ErrorBody, ErrorCode, McpServer, ResponseBody,
    };

    use super::*;
    use crate::state::app_state::ConnectionState;
    use crate::state::drafts::Drafts;
    use crate::state::fixtures::{MACHINE, codex_state, the_machine_mut};
    use crate::state::{
        AgentEntry, Loadable, ShownServers, apply_response, mcp_reconnect, mcp_sign_in, state_with,
        summary,
    };

    const SERVER: &str = "builds";

    fn agent() -> AgentId {
        AgentId::new(1)
    }

    fn server(status: McpServerStatus, error: Option<&str>) -> McpServer {
        McpServer {
            name: SERVER.to_owned(),
            status,
            error: error.map(str::to_owned),
            version: None,
            transport: None,
            scope: None,
            tools: Vec::new(),
        }
    }

    fn listing(status: McpServerStatus) -> AppState {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        the_machine_mut(&mut state).connection = ConnectionState::Connected;
        set_status(&mut state, server(status, None));
        state
    }

    fn set_status(state: &mut AppState, listed: McpServer) {
        state.agents.get_mut(&agent()).unwrap().details = Loadable::Loaded(AgentDetails {
            mcp_servers: vec![listed],
            ..AgentDetails::default()
        });
    }

    fn answer(
        state: &mut AppState,
        outgoing: &Outgoing,
        result: Result<ResponseBody, RequestError>,
    ) {
        apply_response(
            state,
            &mut Drafts::default(),
            outgoing.request.method(),
            outgoing.purpose.clone(),
            result,
            MACHINE,
        );
    }

    fn reconnect_refused() -> Result<ResponseBody, RequestError> {
        Err(RequestError::Failed(ErrorBody::new(
            ErrorCode::Internal,
            "Server status: needs-auth".to_owned(),
        )))
    }

    #[test]
    fn an_app_that_shows_no_server_checks_none_until_it_does() {
        let mut state = listing(McpServerStatus::NeedsAuth);
        state.ui.shown.mcp = ShownServers::None;

        let hidden = needed_requests(&mut state).len();
        state.ui.shown.mcp = ShownServers::Agent(agent());

        assert_eq!((hidden, needed_requests(&mut state).len()), (0, 1));
    }

    #[test]
    fn a_program_the_app_cannot_sign_in_for_is_left_alone() {
        let mut state = codex_state(vec![summary(1, AgentStatus::Idle)]);
        the_machine_mut(&mut state).connection = ConnectionState::Connected;
        set_status(&mut state, server(McpServerStatus::NeedsAuth, None));

        assert!(needed_requests(&mut state).is_empty());
        assert!(!is_to_check(&state, agent(), SERVER));
    }

    #[test]
    fn one_agents_servers_on_the_screen_leave_the_other_agents_ones_alone() {
        let mut state = listing(McpServerStatus::NeedsAuth);
        let other = AgentId::new(2);
        let mut entry = AgentEntry::new(summary(2, AgentStatus::Idle));
        entry.details = state.agents[&agent()].details.clone();
        state.agents.insert(other, entry);
        let reconnected = |state: &mut AppState| -> Vec<AgentId> {
            let asked = needed_requests(state).into_iter();
            asked
                .filter_map(|outgoing| match outgoing.request {
                    Request::AgentMcpReconnect(params) => Some(params.agent),
                    _ => None,
                })
                .collect()
        };

        state.ui.shown.mcp = ShownServers::Agent(other);
        let one = reconnected(&mut state);
        state.ui.shown.mcp = ShownServers::EveryAgent;

        assert_eq!(one, [other]);
        assert_eq!(reconnected(&mut state), [agent()]);
    }

    /// Runs one check to its end: the reconnect, Claude Code's answer, then the status it gives.
    fn check(
        state: &mut AppState,
        reconnect: Result<ResponseBody, RequestError>,
        after: McpServer,
    ) {
        let sent = needed_requests(state);
        let [reconnecting] = sent.as_slice() else {
            panic!("expected one reconnect, got {sent:?}");
        };
        assert!(matches!(
            reconnecting.request,
            Request::AgentMcpReconnect(_)
        ));
        answer(state, reconnecting, reconnect);
        let sent = needed_requests(state);
        let [status] = sent.as_slice() else {
            panic!("expected one status request, got {sent:?}");
        };
        assert!(matches!(status.request, Request::AgentMcpStatus(_)));
        answer(
            state,
            status,
            Ok(ResponseBody::McpServers {
                servers: vec![after],
            }),
        );
    }

    fn listed_status(state: &AppState) -> McpServerStatus {
        state.agents[&agent()].details.loaded().unwrap().mcp_servers[0].status
    }

    #[test]
    fn a_server_that_needs_a_sign_in_is_offered_one_only_after_a_reconnect() {
        let mut state = listing(McpServerStatus::NeedsAuth);
        assert!(!checked_already(&state, agent(), SERVER));

        check(
            &mut state,
            reconnect_refused(),
            server(McpServerStatus::NeedsAuth, None),
        );

        assert!(checked_already(&state, agent(), SERVER));
        assert_eq!(listed_status(&state), McpServerStatus::NeedsAuth);
        // The server still needs a sign-in: the app does not try again.
        assert!(needed_requests(&mut state).is_empty());
    }

    #[test]
    fn a_credential_the_server_still_refuses_shows_as_a_failure_with_its_error() {
        let mut state = listing(McpServerStatus::NeedsAuth);
        let error = "Server rejected the Authorization header minted by the configured headersHelper (HTTP 401).";

        check(
            &mut state,
            Ok(ResponseBody::Done),
            server(McpServerStatus::Failed, Some(error)),
        );

        let listed = &state.agents[&agent()].details.loaded().unwrap().mcp_servers[0];
        assert_eq!(listed.status, McpServerStatus::Failed);
        assert_eq!(listed.error.as_deref(), Some(error));
        assert!(needed_requests(&mut state).is_empty());
    }

    #[test]
    fn a_server_that_needs_a_sign_in_again_later_gets_a_new_check() {
        let mut state = listing(McpServerStatus::NeedsAuth);
        check(
            &mut state,
            Ok(ResponseBody::Done),
            server(McpServerStatus::Connected, None),
        );
        assert!(needed_requests(&mut state).is_empty());

        set_status(&mut state, server(McpServerStatus::NeedsAuth, None));

        assert!(!checked_already(&state, agent(), SERVER));
        check(
            &mut state,
            Ok(ResponseBody::Done),
            server(McpServerStatus::Connected, None),
        );
        assert_eq!(listed_status(&state), McpServerStatus::Connected);
    }

    #[test]
    fn a_failed_status_request_ends_the_check_with_the_status_known() {
        let mut state = listing(McpServerStatus::NeedsAuth);
        let sent = needed_requests(&mut state);
        answer(&mut state, &sent[0], reconnect_refused());
        let sent = needed_requests(&mut state);

        answer(
            &mut state,
            &sent[0],
            Err(RequestError::Failed(ErrorBody::new(
                ErrorCode::Internal,
                "The agent exited.".to_owned(),
            ))),
        );

        assert!(checked_already(&state, agent(), SERVER));
        assert!(needed_requests(&mut state).is_empty());
    }

    #[test]
    fn a_check_the_connection_cut_runs_again_once_the_machine_is_back() {
        let mut state = listing(McpServerStatus::NeedsAuth);
        let sent = needed_requests(&mut state);
        the_machine_mut(&mut state).connection = ConnectionState::Connecting { attempt: 1 };
        answer(&mut state, &sent[0], Err(RequestError::Disconnected));
        // No daemon takes a request while the machine is away.
        for _ in 0..3 {
            for outgoing in needed_requests(&mut state) {
                answer(&mut state, &outgoing, Err(RequestError::NotConnected));
            }
        }

        assert!(!checked_already(&state, agent(), SERVER));
        the_machine_mut(&mut state).connection = ConnectionState::Connected;
        let sent = needed_requests(&mut state);
        let [reconnecting] = sent.as_slice() else {
            panic!("expected one reconnect, got {sent:?}");
        };
        assert!(matches!(
            reconnecting.request,
            Request::AgentMcpReconnect(_)
        ));
    }

    #[test]
    fn a_sign_in_the_user_started_is_left_alone() {
        let mut state = listing(McpServerStatus::NeedsAuth);
        mcp_sign_in::start(&mut state, agent(), SERVER);

        assert!(needed_requests(&mut state).is_empty());
    }

    #[test]
    fn a_reconnect_the_user_started_is_left_alone() {
        let mut state = listing(McpServerStatus::NeedsAuth);
        mcp_reconnect::start(&mut state, agent(), SERVER);

        assert!(needed_requests(&mut state).is_empty());
    }

    #[test]
    fn a_done_check_outlasts_a_reload_of_the_details() {
        let mut state = listing(McpServerStatus::NeedsAuth);
        check(
            &mut state,
            reconnect_refused(),
            server(McpServerStatus::NeedsAuth, None),
        );

        state.agents.get_mut(&agent()).unwrap().details = Loadable::Loading;
        assert!(needed_requests(&mut state).is_empty());
        set_status(&mut state, server(McpServerStatus::NeedsAuth, None));

        assert!(needed_requests(&mut state).is_empty());
        assert!(checked_already(&state, agent(), SERVER));
    }

    #[test]
    fn servers_that_do_not_need_a_sign_in_are_not_reconnected() {
        for status in [
            McpServerStatus::Connected,
            McpServerStatus::Failed,
            McpServerStatus::Pending,
            McpServerStatus::Disabled,
        ] {
            let mut state = listing(status);
            assert!(needed_requests(&mut state).is_empty(), "{status:?}");
        }
    }
}
