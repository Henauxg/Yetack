//! The demo's model servers: one that runs for the profile of the sample opencode agent, and one
//! at rest. A start and a stop take effect at once.

use cockpit_client::RequestError;
use cockpit_protocol::{
    ClaudeCommandLine, ErrorBody, ErrorCode, ModelServer, ModelServerId, ModelServerSettings,
    ModelServerState, ModelServerStatus, ReadyAddress, Request, ResponseBody, StartedBy,
};

use crate::machine::MachineId;
use crate::state::model_servers::ServerListing;
use crate::state::{AppState, model_servers};

/// The server the profile "Local models" picks.
pub const CODER_LARGE: u32 = 1;

pub const CODER_SMALL: u32 = 2;

fn sample(
    id: u32,
    name: &str,
    script: &str,
    port: u16,
    state: ModelServerState,
) -> Option<ModelServerStatus> {
    let command = |word: &str| {
        ClaudeCommandLine::parse(&format!("{script} {word}"))
            .ok()
            .flatten()
    };
    Some(ModelServerStatus {
        server: ModelServer {
            id: ModelServerId::new(id),
            settings: ModelServerSettings {
                name: name.to_owned(),
                start: command("start")?,
                ready_address: ReadyAddress::parse(&format!("http://127.0.0.1:{port}/health"))
                    .ok()?,
                stop: command("stop"),
                idle_minutes: Some(15),
            },
        },
        state,
    })
}

const RUNNING: ModelServerState = ModelServerState::Running {
    started_by: StartedBy::Yetack,
    idle_since: None,
    stop_failed: None,
};

pub fn servers() -> ServerListing {
    let large = sample(
        CODER_LARGE,
        "Coder Large",
        "/home/dev/models/coder-large.sh",
        8080,
        RUNNING,
    );
    let small = sample(
        CODER_SMALL,
        "Coder Small",
        "/home/dev/models/coder-small.sh",
        8081,
        ModelServerState::Stopped,
    );
    ServerListing::Listed(large.into_iter().chain(small).collect())
}

/// What the machine's daemon answers to a request about its model servers, `None` for another
/// request.
pub fn answer(
    state: &AppState,
    machine: MachineId,
    request: &Request,
) -> Option<Result<ResponseBody, RequestError>> {
    let listed = model_servers::servers(state, machine);
    let known = |id: ModelServerId| listed.iter().find(|status| status.server.id == id);
    let missing = || {
        let message = "The demo has no such model server.".to_owned();
        RequestError::Failed(ErrorBody::new(ErrorCode::NotFound, message))
    };
    Some(match request {
        Request::ModelServersList => Ok(ResponseBody::ModelServers {
            servers: listed.to_vec(),
        }),
        Request::ModelServersAdd(settings) => {
            Ok(ResponseBody::ModelServer(Box::new(added(listed, settings))))
        }
        Request::ModelServersChange(params) => match known(params.server) {
            Some(status) => {
                let mut status = status.clone();
                status.server.settings = params.settings.clone();
                Ok(ResponseBody::ModelServer(Box::new(status)))
            }
            None => Err(missing()),
        },
        Request::ModelServersRemove(params)
        | Request::ModelServersStart(params)
        | Request::ModelServersStop(params) => match known(params.server) {
            Some(_) => Ok(ResponseBody::Done),
            None => Err(missing()),
        },
        _ => return None,
    })
}

fn added(listed: &[ModelServerStatus], settings: &ModelServerSettings) -> ModelServerStatus {
    let last = listed.iter().map(|status| status.server.id).max();
    ModelServerStatus {
        server: ModelServer {
            id: last
                .and_then(ModelServerId::next)
                .unwrap_or(ModelServerId::new(1)),
            settings: settings.clone(),
        },
        state: ModelServerState::Stopped,
    }
}

/// What the request changes, as the daemon then tells every client.
pub fn apply(state: &mut AppState, machine: MachineId, request: &Request) {
    let mut servers = model_servers::servers(state, machine).to_vec();
    let mut set = |id: ModelServerId, state: ModelServerState| {
        if let Some(status) = servers.iter_mut().find(|status| status.server.id == id) {
            status.state = state;
        }
    };
    match request {
        Request::ModelServersAdd(settings) => servers.push(added(&servers, settings)),
        Request::ModelServersChange(params) => {
            let mut servers = servers.iter_mut();
            if let Some(status) = servers.find(|status| status.server.id == params.server) {
                status.server.settings = params.settings.clone();
            }
        }
        Request::ModelServersRemove(params) => {
            servers.retain(|status| status.server.id != params.server);
        }
        Request::ModelServersStart(params) => set(params.server, RUNNING),
        Request::ModelServersStop(params) => set(params.server, ModelServerState::Stopped),
        _ => return,
    }
    model_servers::changed(state, machine, servers);
}
