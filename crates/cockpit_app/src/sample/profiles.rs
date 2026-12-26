//! What the demo's daemons do with the profiles: they add, change and remove them, and update
//! their usage, as real ones would. Each app's demo says itself how its profiles are signed in.

use std::time::SystemTime;

use cockpit_client::RequestError;
use cockpit_protocol::{
    CostUsd, ErrorBody, ErrorCode, ModelServerChoice, Profile, ProfileId, ProfileSpend, Request,
    Timestamp, profile_folder_name,
};

use super::{at, in_folder};
use crate::machine::MachineId;
use crate::state::AppState;

/// The home folder of the demo's machines.
pub const HOME: &str = "/home/dev";

/// The profile as `request` adds or changes it, `None` for another request.
pub fn requested(
    state: &AppState,
    machine: MachineId,
    request: &Request,
) -> Option<Result<Profile, RequestError>> {
    let known = state.machines.get(machine);
    let profiles = known.map_or(&[][..], |known| known.profiles.as_slice());
    match request {
        Request::ProfilesAdd(params) => {
            let last = profiles.iter().map(|profile| profile.id).max();
            let folder = params.folder.clone();
            Some(Ok(Profile {
                id: last.and_then(ProfileId::next).unwrap_or(ProfileId::DEFAULT),
                name: params.name.trim().to_owned(),
                folder: folder.unwrap_or_else(|| {
                    in_folder(HOME, profile_folder_name(&params.name, params.harness))
                }),
                credentials: params.credentials,
                harness: params.harness,
                program: params.program.clone(),
                model_server: params.model_server,
                model_server_login: params.model_server_login,
            }))
        }
        Request::ProfilesChange(params) => {
            let kept = profiles
                .iter()
                .find(|profile| profile.id == params.profile)
                .cloned();
            let Some(mut profile) = kept else {
                let message = "The demo has no such profile.".to_owned();
                let error = ErrorBody::new(ErrorCode::NotFound, message);
                return Some(Err(RequestError::Failed(error)));
            };
            if let Some(name) = &params.name {
                profile.name.clone_from(name);
            }
            if let Some(credentials) = params.credentials {
                profile.credentials = credentials;
            }
            if params.program.is_some() {
                profile.program.clone_from(&params.program);
            }
            match params.model_server {
                Some(ModelServerChoice::Server(server)) => profile.model_server = Some(server),
                Some(ModelServerChoice::None) => profile.model_server = None,
                None => {}
            }
            if let Some(login) = params.model_server_login {
                profile.model_server_login = login;
            }
            Some(Ok(profile))
        }
        _ => None,
    }
}

/// What the request changes, as the daemon then tells every client.
pub fn apply(state: &mut AppState, machine: MachineId, request: &Request) {
    let requested = requested(state, machine, request);
    let Some(known) = state.machines.get_mut(machine) else {
        return;
    };
    match request {
        Request::ProfilesAdd(_) | Request::ProfilesChange(_) => {
            let Some(Ok(profile)) = requested else {
                return;
            };
            match known.profiles.iter_mut().find(|kept| kept.id == profile.id) {
                Some(kept) => *kept = profile,
                None => known.profiles.push(profile),
            }
        }
        Request::ProfilesRemove(params) => {
            known
                .profiles
                .retain(|profile| profile.id != params.profile);
        }
        // Claude Code reads the plan again: its numbers stay, as just updated.
        Request::ProfilesRefreshUsage(params) => {
            let usage = if params.profile.is_default() {
                Some(&mut known.plan_usage)
            } else {
                known.other_plan_usage.get_mut(&params.profile)
            };
            let now = Timestamp::from_system_time(SystemTime::now());
            if let Some(usage) = usage {
                for window in usage.windows.values_mut() {
                    window.updated_at = now;
                }
            }
        }
        Request::ProfilesResetSpend(params) => {
            if let Some(kept) = known.sign_ins.states.get_mut(&params.profile) {
                kept.spend = Some(ProfileSpend {
                    spent: CostUsd::new(0.0),
                    since: at(SystemTime::now(), 0),
                });
            }
        }
        _ => {}
    }
}
