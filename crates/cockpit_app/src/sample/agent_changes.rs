//! What a daemon holding the sample agents does with the requests that change one: a rename shows in
//! the title and a mark on the row, a stopped task ends, and an MCP server connects, turns off or
//! goes.

use std::time::{Duration, SystemTime};

use cockpit_client::RequestError;
use cockpit_protocol::{
    AgentDetails, AgentId, BackgroundTaskStatus, ItemId, McpServer, McpServerStatus, McpSignIn,
    McpToggleAction, Request, ResponseBody, StopTaskParams, SubagentRun, SubagentStatus, Timestamp,
};

use crate::state::AppState;

/// How long Claude Code tries an MCP server, so that the wait shows.
pub const RECONNECT_TIME: Duration = Duration::from_millis(600);

/// Changes `state` as the daemon's events would after `request`. Returns whether it is one of these
/// requests.
pub fn apply(state: &mut AppState, request: &Request) -> bool {
    match request {
        Request::AgentRename(params) => {
            if let Some(entry) = state.agents.get_mut(&params.agent) {
                entry.summary.title.clone_from(&params.title);
            }
        }
        Request::AgentMark(params) => {
            if let Some(entry) = state.agents.get_mut(&params.agent) {
                entry.summary.mark = params.mark;
            }
        }
        Request::AgentStopTask(params) => {
            if let Some(details) = details_mut(state, params.agent) {
                stop_task(
                    details,
                    params,
                    Timestamp::from_system_time(SystemTime::now()),
                );
            }
        }
        Request::AgentMcpReconnect(params) => {
            // As Claude Code does, a reconnect leaves a server that needs a sign-in as it is.
            if let Some(server) = server_mut(state, params.agent, &params.server)
                && server.status != McpServerStatus::NeedsAuth
            {
                connect(server);
            }
        }
        Request::AgentMcpToggle(params) => {
            if let Some(server) = server_mut(state, params.agent, &params.server) {
                server.status = match params.action {
                    McpToggleAction::Enable => McpServerStatus::Connected,
                    McpToggleAction::Disable => McpServerStatus::Disabled,
                };
            }
        }
        Request::McpRemove(params) => {
            if let Some(details) = details_mut(state, params.agent) {
                details
                    .mcp_servers
                    .retain(|server| server.name != params.server);
            }
        }
        _ => return false,
    }
    true
}

/// As `apply`, with the daemon's answer. It answers too for the servers' status, for a sign-in,
/// which needs no browser here, and for the settings an app keeps itself. `None` for any other
/// request.
pub fn act(state: &mut AppState, request: &Request) -> Option<Result<ResponseBody, RequestError>> {
    let answer = match request {
        Request::AgentMcpStatus(params) => {
            let servers = details_mut(state, params.agent)?.mcp_servers.clone();
            ResponseBody::McpServers { servers }
        }
        Request::AgentMcpSignIn(params) => {
            connect(server_mut(state, params.agent, &params.server)?);
            ResponseBody::McpSignIn(McpSignIn::NotNeeded)
        }
        Request::SettingsSet(_) => ResponseBody::Done,
        _ => {
            if !apply(state, request) {
                return None;
            }
            ResponseBody::Done
        }
    };
    Some(Ok(answer))
}

fn details_mut(state: &mut AppState, agent: AgentId) -> Option<&mut AgentDetails> {
    state.agents.get_mut(&agent)?.details.loaded_mut()
}

fn server_mut<'state>(
    state: &'state mut AppState,
    agent: AgentId,
    name: &str,
) -> Option<&'state mut McpServer> {
    let servers = &mut details_mut(state, agent)?.mcp_servers;
    servers.iter_mut().find(|server| server.name == name)
}

fn connect(server: &mut McpServer) {
    server.status = McpServerStatus::Connected;
    server.error = None;
}

fn stop_task(details: &mut AgentDetails, params: &StopTaskParams, ended: Option<Timestamp>) {
    for task in &mut details.background_tasks {
        if task.id == params.task && task.status == BackgroundTaskStatus::Running {
            task.status = BackgroundTaskStatus::Stopped;
            task.ended_at = ended;
        }
    }
    let mut stopped: Vec<ItemId> = Vec::new();
    for subagent in &mut details.subagents {
        if subagent.task.as_ref() == Some(&params.task) && subagent.status.is_running() {
            subagent.status = SubagentStatus::Stopped;
            subagent.ended_at = ended;
            stopped.push(subagent.item);
        }
    }
    // A foreground subagent cannot outlive the subagent that started it.
    while let Some(parent) = stopped.pop() {
        for subagent in &mut details.subagents {
            let under = subagent.parent == Some(parent);
            if under && subagent.run == SubagentRun::Foreground && subagent.status.is_running() {
                subagent.status = SubagentStatus::Stopped;
                subagent.ended_at = ended;
                stopped.push(subagent.item);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::{
        AgentParams, AgentStatus, BackgroundTaskId, McpRemoveParams, McpScope, McpServerParams,
        McpToggleParams,
    };

    use super::*;
    use crate::sample;
    use crate::state::{Loadable, state_with, summary};

    fn agent() -> AgentId {
        AgentId::new(1)
    }

    fn sampled() -> AppState {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        let parser = sample::agents(SystemTime::UNIX_EPOCH).swap_remove(0);
        if let Some(entry) = state.agents.get_mut(&agent()) {
            entry.details = Loadable::Loaded(parser.details);
        }
        state
    }

    fn server_params(server: &str) -> McpServerParams {
        McpServerParams {
            agent: agent(),
            server: server.to_owned(),
        }
    }

    /// The servers' status, as a daemon would answer.
    fn statuses(state: &mut AppState) -> Vec<(String, McpServerStatus)> {
        let asked = Request::AgentMcpStatus(AgentParams { agent: agent() });
        let Some(Ok(ResponseBody::McpServers { servers })) = act(state, &asked) else {
            panic!("the servers' status");
        };
        let statuses = servers.into_iter();
        statuses
            .map(|server| (server.name, server.status))
            .collect()
    }

    #[test]
    fn a_failed_server_reconnects_and_one_that_needs_a_sign_in_waits_for_it() {
        let mut state = sampled();

        apply(
            &mut state,
            &Request::AgentMcpReconnect(server_params("metrics")),
        );
        apply(
            &mut state,
            &Request::AgentMcpReconnect(server_params("calendar")),
        );
        let reconnected = statuses(&mut state);
        act(
            &mut state,
            &Request::AgentMcpSignIn(server_params("calendar")),
        );

        let calendar = |status| ("calendar".to_owned(), status);
        assert!(reconnected.contains(&("metrics".to_owned(), McpServerStatus::Connected)));
        assert!(reconnected.contains(&calendar(McpServerStatus::NeedsAuth)));
        assert!(statuses(&mut state).contains(&calendar(McpServerStatus::Connected)));
    }

    #[test]
    fn a_server_turns_off_and_another_goes() {
        let mut state = sampled();

        apply(
            &mut state,
            &Request::AgentMcpToggle(McpToggleParams {
                agent: agent(),
                server: "search".to_owned(),
                action: McpToggleAction::Disable,
            }),
        );
        apply(
            &mut state,
            &Request::McpRemove(McpRemoveParams {
                agent: agent(),
                server: "metrics".to_owned(),
                scope: McpScope::User,
            }),
        );

        let left = statuses(&mut state);
        assert!(left.contains(&("search".to_owned(), McpServerStatus::Disabled)));
        assert!(left.iter().all(|(name, _)| name != "metrics"));
    }

    #[test]
    fn a_stopped_task_ends_with_its_subagent() {
        let mut state = sampled();
        let task = BackgroundTaskId::new("demo-task-5".to_owned());

        let known = apply(
            &mut state,
            &Request::AgentStopTask(StopTaskParams {
                agent: agent(),
                task: task.clone(),
            }),
        );

        let details = state.agents[&agent()].details.loaded().unwrap();
        let stopped = details
            .background_tasks
            .iter()
            .find(|listed| listed.id == task);
        assert!(known);
        assert_eq!(
            stopped.map(|stopped| (stopped.status, stopped.ended_at.is_some())),
            Some((BackgroundTaskStatus::Stopped, true))
        );
        assert!(!apply(&mut state, &Request::MachineLoad));
    }
}
