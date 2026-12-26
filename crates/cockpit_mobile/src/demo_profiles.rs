//! What the demo's daemons answer about their profiles. Work stays without a login. An added
//! profile is signed in once the app checks again, as after a sign-in in a terminal.

use std::time::{Duration, SystemTime};

use cockpit_app::machine::MachineId;
use cockpit_app::sample;
use cockpit_app::state::AppState;
use cockpit_app::state::profiles::{self, Billing};
use cockpit_client::RequestError;
use cockpit_protocol::{
    ClaudeRoute, CostUsd, EnvironmentCredentials, ErrorBody, ErrorCode, HarnessKind, LoginKind,
    Profile, ProfileSpend, ProfileState, Request, ResponseBody, SignIn, Timestamp,
};

pub const WORK_PROFILE: u32 = 1;

/// The profile signed in to an Anthropic Console login.
pub const CONSOLE_PROFILE: u32 = 2;

/// The profile signed in to ChatGPT, whose agents run in Codex.
pub const CODEX_PROFILE: u32 = 3;

/// The profile whose agents run in opencode.
pub const ACP_PROFILE: u32 = 4;

const TWO_DAYS: Duration = Duration::from_secs(2 * 24 * 60 * 60);

/// How long a daemon takes for `request`, so that the wait shows.
pub fn answer_time(request: &Request) -> Duration {
    let millis = match request {
        Request::ProfilesRefreshUsage(_) => 1500,
        Request::ProfilesAdd(_) | Request::ProfilesSignIn(_) => 700,
        _ => 0,
    };
    Duration::from_millis(millis)
}

/// `profile` as its daemon tells of it. `kept`: what the app holds of it already.
pub fn profile_state(profile: Profile, kept: Option<&ProfileState>) -> ProfileState {
    let id = profile.id.get();
    let console = id == CONSOLE_PROFILE;
    let sign_in = if profile.harness == HarnessKind::Acp {
        SignIn::Unknown
    } else if id == WORK_PROFILE || (id > ACP_PROFILE && kept.is_none()) {
        SignIn::NotSignedIn
    } else {
        SignIn::SignedIn
    };
    let folder = profile.folder.display();
    let sign_in_command = match profile.harness {
        HarnessKind::Codex => format!("CODEX_HOME='{folder}' codex login --device-auth"),
        HarnessKind::Acp => "opencode".to_owned(),
        HarnessKind::ClaudeCode => format!("CLAUDE_CONFIG_DIR='{folder}' claude auth login"),
    };
    let spend = || {
        let since = Timestamp::from_system_time(SystemTime::now() - TWO_DAYS);
        ProfileSpend {
            spent: CostUsd::new(5.47),
            since: since.unwrap_or_else(|| Timestamp::from_unix_millis(0)),
        }
    };
    ProfileState {
        console_sign_in_command: (profile.harness == HarnessKind::ClaudeCode)
            .then(|| format!("{sign_in_command} --console")),
        sign_in_command,
        login: (sign_in == SignIn::SignedIn).then_some(if console {
            LoginKind::Console
        } else {
            LoginKind::Subscription
        }),
        // The count goes on from what the app holds, as after a reset.
        spend: console.then(|| kept.and_then(|kept| kept.spend).unwrap_or_else(spend)),
        route: ClaudeRoute::Anthropic,
        profile,
        sign_in,
    }
}

/// What `machine`'s daemon answers about its profiles, `None` for another request. The profiles of
/// `state` then change, as the daemon's events change them.
pub fn answer(
    state: &mut AppState,
    machine: MachineId,
    request: &Request,
) -> Option<Result<ResponseBody, RequestError>> {
    let known = state.machines.get(machine)?;
    let told = |profile: Profile| {
        let kept = known.sign_ins.states.get(&profile.id);
        profile_state(profile, kept)
    };
    let answer = match request {
        Request::ProfilesList => Ok(ResponseBody::Profiles {
            profiles: known.profiles.iter().cloned().map(told).collect(),
            environment_credentials: EnvironmentCredentials::Set,
        }),
        Request::ProfilesAdd(_) | Request::ProfilesChange(_) => {
            let requested = sample::profiles::requested(state, machine, request)?;
            requested.map(|profile| ResponseBody::Profile(told(profile)))
        }
        Request::ProfilesSignIn(_) => Ok(ResponseBody::CodeSignIn {
            url: "https://example.org/device".to_owned(),
            code: "K7QM-2XVD".to_owned(),
        }),
        Request::ProfilesRefreshUsage(params)
            if profiles::billing(state, machine, params.profile) != Billing::Plan =>
        {
            Err(RequestError::Failed(ErrorBody::new(
                ErrorCode::Unsupported,
                "Claude Code reports no plan usage for this login".to_owned(),
            )))
        }
        Request::ProfilesRefreshUsage(_)
        | Request::ProfilesResetSpend(_)
        | Request::ProfilesRemove(_)
        | Request::ProfilesSignInCancel(_) => Ok(ResponseBody::Done),
        _ => return None,
    };
    if answer.is_ok() {
        sample::profiles::apply(state, machine, request);
    }
    Some(answer)
}
