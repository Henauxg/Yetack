//! The demo's Claude Code: each machine has the version this release was tested with, and a newer
//! one is out. A server takes the update, and Local's fails.

use std::time::Duration;

use cockpit_app::machine::MachineId;
use cockpit_app::state::claude_code_version::TESTED_VERSION;
use cockpit_app::state::{AppState, harnesses};
use cockpit_client::RequestError;
use cockpit_protocol::{
    HarnessInstall, HarnessKind, HarnessUpdate, HarnessVersion, MachineHarness, Request,
    ResponseBody,
};
use dioxus::prelude::*;

use crate::local;

const UPDATE_TIME: Duration = Duration::from_secs(3);

/// The version after the tested one, made up.
pub fn published() -> HarnessVersion {
    let (start, patch) = TESTED_VERSION
        .rsplit_once('.')
        .unwrap_or((TESTED_VERSION, "0"));
    let patch: u32 = patch.parse().unwrap_or(0);
    HarnessVersion::new(format!("{start}.{}", patch + 22))
}

fn claude(version: HarnessVersion, update: HarnessUpdate) -> Vec<MachineHarness> {
    vec![MachineHarness {
        kind: HarnessKind::ClaudeCode,
        install: HarnessInstall::Installed { version },
        update,
    }]
}

fn tested() -> HarnessVersion {
    HarnessVersion::new(TESTED_VERSION.to_owned())
}

/// `None` for a request about something else.
pub fn answer(
    state: &AppState,
    machine: MachineId,
    request: &Request,
) -> Option<Result<ResponseBody, RequestError>> {
    match request {
        Request::MachineHarnesses => {
            // The page asks again each time it opens: an update made before stays.
            let harnesses = state
                .machines
                .get(machine)
                .and_then(|known| known.installed_harnesses.listed())
                .map_or_else(|| claude(tested(), HarnessUpdate::NotRun), <[_]>::to_vec);
            Some(Ok(ResponseBody::Harnesses { harnesses }))
        }
        Request::MachineUpdateHarness(_) | Request::AgentRestart(_) => Some(Ok(ResponseBody::Done)),
        _ => None,
    }
}

/// A restarted agent runs the version its machine has.
pub fn apply(state: &mut AppState, machine: MachineId, request: &Request) {
    let Request::AgentRestart(params) = request else {
        return;
    };
    let version = state.machines.get(machine).and_then(|known| {
        known
            .installed_harnesses
            .listed()?
            .first()?
            .install
            .version()
            .cloned()
    });
    if let Some(entry) = state.agents.get_mut(&params.agent) {
        entry.summary.harness_version = version;
    }
}

/// Ends the update that Update started, a moment later.
pub async fn play_update(mut state: Signal<AppState>, machine: MachineId) {
    tokio::time::sleep(UPDATE_TIME).await;
    let ended = if machine == local::THIS {
        let error = "claude update failed: cannot reach the download server".to_owned();
        claude(tested(), HarnessUpdate::Failed { error })
    } else {
        claude(published(), HarnessUpdate::Updated)
    };
    harnesses::changed(&mut state.write(), machine, ended);
}

#[cfg(test)]
mod tests {
    use cockpit_app::version_order;

    use super::*;

    #[test]
    fn the_published_version_is_newer_than_the_tested_one() {
        let order = version_order::compare(published().as_str(), TESTED_VERSION);

        assert_eq!(order, Some(std::cmp::Ordering::Greater));
    }
}
