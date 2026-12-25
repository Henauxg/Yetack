//! What a profile's agents used, on demand: a refresh of a plan's usage, which Claude Code
//! reports by itself only during a turn, and the reset of a Console login's spend.

use cockpit_protocol::{ProfileId, ProfileParams, ProfileSpend, Request};

use super::app_state::AppState;
use super::profiles::{self, Billing};
use super::requests::{Outgoing, Purpose};
use crate::machine::MachineId;

/// A refresh of a profile's plan usage that the user asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UsageRefresh {
    /// `profiles.refresh_usage` is on its way.
    Running,
    /// Why the last refresh failed. The plan keeps its last numbers.
    Failed(String),
}

pub fn refresh_state(
    state: &AppState,
    machine: MachineId,
    profile: ProfileId,
) -> Option<&UsageRefresh> {
    state.machines.get(machine)?.usage_refreshes.get(&profile)
}

/// Whether a refresh of one of the machine's plans is on its way.
pub fn any_running(state: &AppState, machine: MachineId) -> bool {
    state.machines.get(machine).is_some_and(|known| {
        known
            .usage_refreshes
            .values()
            .any(|refresh| *refresh == UsageRefresh::Running)
    })
}

/// The line under a plan whose refresh failed: "Could not refresh: claude did not answer within
/// 15 seconds."
pub fn failure_line(message: &str) -> String {
    let message = message.trim_end();
    if message.ends_with('.') {
        format!("Could not refresh: {message}")
    } else {
        format!("Could not refresh: {message}.")
    }
}

/// Asks the daemon to read the profile's plan usage now, unless a refresh of it is on its way.
/// A new refresh clears the last one's failure.
pub fn refresh(state: &mut AppState, machine: MachineId, profile: ProfileId) -> Vec<Outgoing> {
    let Some(known) = state.machines.get_mut(machine) else {
        return Vec::new();
    };
    if known.usage_refreshes.get(&profile) == Some(&UsageRefresh::Running) {
        return Vec::new();
    }
    known.usage_refreshes.insert(profile, UsageRefresh::Running);
    vec![Outgoing {
        request: Request::ProfilesRefreshUsage(ProfileParams { profile }),
        purpose: Purpose::UsageRefresh { profile },
        to: machine,
    }]
}

/// The profiles of the machine billed to a plan. A Console login, the environment's key, a
/// provider and a profile not signed in have no plan to read.
fn plan_profiles(state: &AppState, machine: MachineId) -> Vec<ProfileId> {
    profiles::ordered_ids(state, machine)
        .into_iter()
        .filter(|id| profiles::billing(state, machine, *id) == Billing::Plan)
        .collect()
}

/// Whether "Refresh every plan" has a plan to refresh on the machine.
pub fn has_plan(state: &AppState, machine: MachineId) -> bool {
    !plan_profiles(state, machine).is_empty()
}

/// "Refresh every plan": each profile of the machine billed to a plan.
pub fn refresh_every_plan(state: &mut AppState, machine: MachineId) -> Vec<Outgoing> {
    let mut sent = Vec::new();
    for id in plan_profiles(state, machine) {
        sent.extend(refresh(state, machine, id));
    }
    sent
}

/// The daemon's answer to a refresh: the usage itself came as an event before it. `Err` holds
/// why it failed.
pub(super) fn refreshed(
    state: &mut AppState,
    machine: MachineId,
    profile: ProfileId,
    outcome: Result<(), String>,
) {
    let Some(known) = state.machines.get_mut(machine) else {
        return;
    };
    match outcome {
        Ok(()) => {
            known.usage_refreshes.remove(&profile);
        }
        Err(message) => {
            known
                .usage_refreshes
                .insert(profile, UsageRefresh::Failed(message));
        }
    }
}

/// New usage of the profile arrived, as after a turn: a failed refresh says nothing more. A
/// refresh on its way waits for its answer.
pub(super) fn usage_arrived(state: &mut AppState, machine: MachineId, profile: ProfileId) {
    let Some(known) = state.machines.get_mut(machine) else {
        return;
    };
    if matches!(
        known.usage_refreshes.get(&profile),
        Some(UsageRefresh::Failed(_))
    ) {
        known.usage_refreshes.remove(&profile);
    }
}

/// A snapshot brings every profile's usage, maybe from another daemon whose ids name other
/// profiles: no failure says more. A refresh on its way waits for its answer.
pub(super) fn snapshot_arrived(state: &mut AppState, machine: MachineId) {
    if let Some(known) = state.machines.get_mut(machine) {
        known
            .usage_refreshes
            .retain(|_, refresh| *refresh == UsageRefresh::Running);
    }
}

/// Starts the profile's spend count on `machine` again from zero. The daemon's event brings the
/// new count, and only a failure shows.
pub fn reset_spend(machine: MachineId, profile: ProfileId) -> Vec<Outgoing> {
    vec![Outgoing {
        request: Request::ProfilesResetSpend(ProfileParams { profile }),
        purpose: Purpose::Action,
        to: machine,
    }]
}

/// The daemon's new count of what the profile's agents spent, after a turn or a reset.
pub(super) fn spend_changed(
    state: &mut AppState,
    machine: MachineId,
    profile: ProfileId,
    spend: ProfileSpend,
) {
    let kept = state
        .machines
        .get_mut(machine)
        .and_then(|known| known.sign_ins.states.get_mut(&profile));
    // A profile the app has no state of yet comes with its spend in the next list.
    if let Some(kept) = kept {
        kept.spend = Some(spend);
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use cockpit_client::RequestError;
    use cockpit_protocol::{
        Catchup, ClaudeRoute, CostUsd, CredentialSource, ErrorBody, ErrorCode, Event, EventRecord,
        HarnessKind, LoginKind, Method, ModelServerLogin, PlanUsage, Profile, ProfilePlanUsage,
        ProfileState, ResponseBody, Seq, Settings, SignIn, Snapshot, Timestamp,
    };

    use super::*;
    use crate::state::drafts::Drafts;
    use crate::state::fixtures::{MACHINE, the_machine, the_machine_mut};
    use crate::state::{apply, apply_response, state_with};

    const PERSONAL: u32 = 0;
    const STUDIO: u32 = 1;
    const STUDIO_API: u32 = 2;
    const LAB: u32 = 3;
    const CLOUD: u32 = 4;
    const CLIENT: u32 = 5;

    fn id(raw: u32) -> ProfileId {
        ProfileId::new(raw)
    }

    /// Two plans, Personal and Studio, beside a Console login, the environment's key, Amazon
    /// Bedrock and a profile not signed in.
    fn six_profiles() -> AppState {
        let mut state = state_with(Vec::new());
        let known = the_machine_mut(&mut state);
        let profiles = [
            (PERSONAL, "Personal", CredentialSource::SignIn),
            (STUDIO, "Studio", CredentialSource::SignIn),
            (STUDIO_API, "Studio API", CredentialSource::SignIn),
            (LAB, "Lab", CredentialSource::Environment),
            (CLOUD, "Cloud", CredentialSource::SignIn),
            (CLIENT, "Client", CredentialSource::SignIn),
        ];
        for (id, name, credentials) in profiles {
            let profile = Profile {
                id: ProfileId::new(id),
                name: name.to_owned(),
                folder: PathBuf::from(format!("/home/sam/.claude-{id}")),
                credentials,
                harness: HarnessKind::ClaudeCode,
                program: None,
                model_server: None,
                model_server_login: ModelServerLogin::Placeholder,
            };
            known.profiles.push(profile.clone());
            let (sign_in, login) = match id {
                CLIENT => (SignIn::NotSignedIn, None),
                STUDIO_API => (SignIn::SignedIn, Some(LoginKind::Console)),
                _ => (SignIn::SignedIn, Some(LoginKind::Subscription)),
            };
            let route = if id == CLOUD {
                ClaudeRoute::Bedrock
            } else {
                ClaudeRoute::Anthropic
            };
            let profile_state = ProfileState {
                profile,
                sign_in,
                sign_in_command: "claude auth login".to_owned(),
                console_sign_in_command: None,
                login,
                spend: None,
                route,
            };
            known
                .sign_ins
                .states
                .insert(ProfileId::new(id), profile_state);
        }
        state
    }

    fn refreshed_profiles(sent: &[Outgoing]) -> Vec<ProfileId> {
        sent.iter()
            .map(|outgoing| match (&outgoing.request, &outgoing.purpose) {
                (Request::ProfilesRefreshUsage(params), Purpose::UsageRefresh { profile }) => {
                    assert_eq!(params.profile, *profile);
                    *profile
                }
                other => panic!("not a refresh: {other:?}"),
            })
            .collect()
    }

    fn answer(
        state: &mut AppState,
        profile: ProfileId,
        result: Result<ResponseBody, RequestError>,
    ) {
        apply_response(
            state,
            &mut Drafts::default(),
            Method::ProfilesRefreshUsage,
            Purpose::UsageRefresh { profile },
            result,
            MACHINE,
        );
    }

    fn event(state: &mut AppState, event: Event) {
        apply::apply(
            state,
            &mut Drafts::default(),
            EventRecord {
                seq: Seq::new(1),
                event,
            },
            MACHINE,
        );
    }

    fn timeout() -> RequestError {
        RequestError::Failed(ErrorBody::new(
            ErrorCode::Timeout,
            "claude did not answer within 15 seconds".to_owned(),
        ))
    }

    #[test]
    fn every_plan_refreshes_once_and_no_other_billing() {
        let mut state = six_profiles();

        let first = refresh_every_plan(&mut state, MACHINE);
        let again = refresh_every_plan(&mut state, MACHINE);
        let one_again = refresh(&mut state, MACHINE, id(STUDIO));

        assert_eq!(refreshed_profiles(&first), [id(PERSONAL), id(STUDIO)]);
        assert_eq!(first[0].to, MACHINE);
        assert_eq!(again, []);
        assert_eq!(one_again, []);
        assert!(any_running(&state, MACHINE));
    }

    /// A machine whose profiles have no plan, such as a Console login's or the environment's key,
    /// has nothing for "Refresh every plan" to do.
    #[test]
    fn a_machine_without_a_plan_profile_has_nothing_to_refresh() {
        let mut state = six_profiles();
        let with_plans = has_plan(&state, MACHINE);
        state
            .machines
            .get_mut(MACHINE)
            .unwrap()
            .profiles
            .retain(|profile| ![id(PERSONAL), id(STUDIO)].contains(&profile.id));

        assert!(with_plans);
        assert!(!has_plan(&state, MACHINE));
        assert_eq!(refresh_every_plan(&mut state, MACHINE), []);
    }

    #[test]
    fn a_failed_refresh_says_why_until_a_new_refresh_or_new_usage() {
        let mut state = six_profiles();
        refresh_every_plan(&mut state, MACHINE);

        answer(&mut state, id(PERSONAL), Ok(ResponseBody::Done));
        answer(&mut state, id(STUDIO), Err(timeout()));
        let failed = refresh_state(&state, MACHINE, id(STUDIO)).cloned();
        let running = any_running(&state, MACHINE);
        let retry = refresh(&mut state, MACHINE, id(STUDIO));
        let retrying = refresh_state(&state, MACHINE, id(STUDIO)).cloned();
        // Usage from a turn while the refresh runs leaves it running.
        event(
            &mut state,
            Event::ProfilePlanUsageChanged(ProfilePlanUsage {
                profile: id(STUDIO),
                usage: PlanUsage::default(),
            }),
        );
        let after_turn = refresh_state(&state, MACHINE, id(STUDIO)).cloned();
        answer(&mut state, id(STUDIO), Err(timeout()));
        event(
            &mut state,
            Event::ProfilePlanUsageChanged(ProfilePlanUsage {
                profile: id(STUDIO),
                usage: PlanUsage::default(),
            }),
        );

        assert_eq!(refresh_state(&state, MACHINE, id(PERSONAL)), None);
        assert_eq!(
            failed,
            Some(UsageRefresh::Failed(
                "claude did not answer within 15 seconds".to_owned()
            ))
        );
        assert!(!running);
        assert_eq!(refreshed_profiles(&retry), [id(STUDIO)]);
        assert_eq!(retrying, Some(UsageRefresh::Running));
        assert_eq!(after_turn, Some(UsageRefresh::Running));
        assert_eq!(refresh_state(&state, MACHINE, id(STUDIO)), None);
    }

    #[test]
    fn the_default_profiles_usage_ends_its_failure_and_an_older_daemon_asks_for_an_update() {
        let mut state = six_profiles();
        refresh(&mut state, MACHINE, id(PERSONAL));
        refresh(&mut state, MACHINE, id(STUDIO));
        let unknown = ErrorBody::new(
            ErrorCode::InvalidRequest,
            format!(
                "{}, expected one of …",
                Method::unknown_message(Method::ProfilesRefreshUsage.as_str())
            ),
        );

        answer(&mut state, id(PERSONAL), Err(timeout()));
        answer(&mut state, id(STUDIO), Err(RequestError::Failed(unknown)));
        event(&mut state, Event::PlanUsageChanged(PlanUsage::default()));

        assert_eq!(refresh_state(&state, MACHINE, id(PERSONAL)), None);
        assert_eq!(
            refresh_state(&state, MACHINE, id(STUDIO)),
            Some(&UsageRefresh::Failed(
                "the daemon needs an update to refresh a plan".to_owned()
            ))
        );
    }

    #[test]
    fn a_snapshot_ends_the_failures_and_leaves_a_refresh_on_its_way() {
        let mut state = six_profiles();
        refresh(&mut state, MACHINE, id(PERSONAL));
        refresh(&mut state, MACHINE, id(STUDIO));
        answer(&mut state, id(STUDIO), Err(timeout()));

        // The new connection may reach another daemon, whose Studio is another profile.
        apply::apply_catchup(
            &mut state,
            &mut Drafts::default(),
            Catchup::Snapshot(Snapshot {
                agents: Vec::new(),
                plan_usage: PlanUsage::default(),
                settings: Settings::default(),
                last_seq: None,
                profiles: Vec::new(),
                other_plan_usage: Vec::new(),
            }),
            MACHINE,
        );

        assert_eq!(refresh_state(&state, MACHINE, id(STUDIO)), None);
        assert_eq!(
            refresh_state(&state, MACHINE, id(PERSONAL)),
            Some(&UsageRefresh::Running)
        );
    }

    #[test]
    fn a_spend_event_or_a_reset_changes_the_profiles_count() {
        let mut state = six_profiles();
        let spend = ProfileSpend {
            spent: CostUsd::new(0.0),
            since: Timestamp::from_unix_millis(1_800_000_000_000),
        };

        let reset = reset_spend(MACHINE, id(STUDIO_API));
        event(
            &mut state,
            Event::ProfileSpendChanged {
                profile: id(STUDIO_API),
                spend,
            },
        );
        // A profile the app has not listed yet waits for the next list.
        event(
            &mut state,
            Event::ProfileSpendChanged {
                profile: ProfileId::new(9),
                spend,
            },
        );

        assert_eq!(
            reset,
            [Outgoing {
                request: Request::ProfilesResetSpend(ProfileParams {
                    profile: id(STUDIO_API)
                }),
                purpose: Purpose::Action,
                to: MACHINE,
            }]
        );
        assert_eq!(
            the_machine(&state).sign_ins.spend(id(STUDIO_API)),
            Some(spend)
        );
        assert_eq!(the_machine(&state).sign_ins.spend(ProfileId::new(9)), None);
    }

    #[test]
    fn a_failure_reads_as_one_sentence() {
        assert_eq!(
            failure_line("claude did not answer within 15 seconds"),
            "Could not refresh: claude did not answer within 15 seconds."
        );
        assert_eq!(
            failure_line("Claude Code reports no plan usage for this login."),
            "Could not refresh: Claude Code reports no plan usage for this login."
        );
    }
}
