//! The "Copy profiles" page, from the Profiles page's footer. It copies the profiles of the
//! machine that page shows to another machine: their names, letters, colors, order and how they
//! sign in.
//! Logins stay on each machine: a new profile signs in on its own machine.

use std::collections::BTreeSet;

use cockpit_protocol::{
    ClaudeRoute, CredentialSource, EnvironmentCredentials, HarnessKind, ModelServerLogin,
    ProfileAddParams, ProfileChangeParams, ProfileId, Request, ResponseBody,
};

use super::app_state::AppState;
use super::machine_picker::{self, MachineOption};
use super::machines::MachineName;
use super::pages::Page;
use super::profiles::{self, Billing, ProfileLabel, ProfilesPage, ProfilesView};
use super::requests::{Outgoing, Purpose};
use crate::format;
use crate::machine::MachineId;
use crate::prefs::{ProfileColor, ProfileLetters};

pub const TITLE: &str = "Copy profiles";
/// What opens the page.
pub const OPEN_LABEL: &str = "Copy to another machine";
pub const INTRO: &str = "Copies the names, letters, colors and order of the profiles, and how they sign in. Logins stay on each machine: sign in to each new profile there afterwards.";
pub const NO_TARGET: &str = "No other machine answers with profiles yet.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyProfilesForm {
    /// The Profiles page it came from: the copy takes its machine's profiles, and Back goes
    /// back to it.
    pub back: ProfilesView,
    /// The machine whose daemon gets the profiles.
    pub to: Option<MachineId>,
    /// The profiles to copy, by their id on the machine they come from.
    pub ticked: BTreeSet<ProfileId>,
    /// The dropdown of the target is open.
    pub menu: bool,
}

/// What the copy does with one profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopyWhat {
    /// Gives the target's default profile, named `now`, this name, letters, color and way to sign
    /// in. Its login stays the one it has. `environment` is the environment choice it takes, when that
    /// changes the target's. `provider` is as for a new profile.
    NameDefault {
        now: String,
        environment: Option<bool>,
        provider: Option<ClaudeRoute>,
    },
    /// The target has a profile by this name: the copy leaves it as it is.
    AlreadyThere,
    /// The target's default profile, named `now`, has the name of another profile here: the copy
    /// leaves it as it is.
    DefaultKept { now: String },
    /// A new profile on the target, in the folder its daemon proposes, when it proposes one.
    /// `no_key`: it takes the environment's key, which the target's daemon lacks. `provider` is the
    /// one its `settings.json` picks here, which the copy leaves behind.
    New {
        folder: Option<String>,
        environment: bool,
        no_key: bool,
        provider: Option<ClaudeRoute>,
    },
}

impl CopyWhat {
    /// Whether the copy can take the profile: not one the target keeps as it is.
    pub fn can_copy(&self) -> bool {
        !matches!(self, Self::AlreadyThere | Self::DefaultKept { .. })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyRow {
    pub label: ProfileLabel,
    pub what: CopyWhat,
    pub ticked: bool,
}

/// What the page shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyView {
    pub from: MachineName,
    /// Empty without a target.
    pub to: String,
    /// No target is picked, and no machine can take the profiles: the page says `NO_TARGET`.
    pub lacks_target: bool,
    pub rows: Vec<CopyRow>,
    /// The words of the button that copies.
    pub copy_label: String,
    /// A profile is ticked, and the target answers.
    pub can_copy: bool,
}

pub fn view(state: &AppState, form: &CopyProfilesForm) -> CopyView {
    let rows = rows(state, form);
    let count = rows.iter().filter(|row| row.ticked).count();
    let takers: Vec<MachineId> = targets(state, form.back.machine)
        .into_iter()
        .filter(|option| option.blocked.is_none())
        .map(|option| option.machine)
        .collect();
    CopyView {
        from: MachineName::of(state, form.back.machine),
        to: form
            .to
            .map(|to| MachineName::of(state, to).name)
            .unwrap_or_default(),
        lacks_target: form.to.is_none() && takers.is_empty(),
        rows,
        copy_label: match count {
            1 => "Copy 1 profile".to_owned(),
            count => format!("Copy {count} profiles"),
        },
        can_copy: count > 0 && form.to.is_some_and(|to| takers.contains(&to)),
    }
}

/// Whether the Profiles page of `machine` offers the copy.
pub fn is_offered(state: &AppState, machine: MachineId) -> bool {
    state.machines.several() && !profiles::ordered_ids(state, machine).is_empty()
}

/// The machines that the profiles of `from` can go to, and why some cannot take them.
pub fn targets(state: &AppState, from: MachineId) -> Vec<MachineOption> {
    machine_picker::all_options(state)
        .into_iter()
        .filter(|option| option.machine != from)
        .map(|option| {
            let takes = takes_profiles(state, option.machine);
            option.or_blocked((!takes).then_some("older than profiles"))
        })
        .collect()
}

/// Whether the machine can take profiles: its daemon answers, and knows of profiles.
pub fn takes_profiles(state: &AppState, machine: MachineId) -> bool {
    state
        .machines
        .get(machine)
        .is_some_and(|known| known.is_connected() && !known.profiles.is_empty())
}

/// Opens the page from the Profiles page, toward the first other machine that takes
/// profiles, with each new profile ticked.
pub fn open(state: &mut AppState) {
    let Some(ProfilesPage::List(view)) = state.ui.pages.profiles() else {
        return;
    };
    let back = ProfilesView {
        machine_menu: false,
        ..view.clone()
    };
    let to = state
        .machines
        .all()
        .map(|(machine, _)| machine)
        .find(|&machine| machine != back.machine && takes_profiles(state, machine));
    let mut form = CopyProfilesForm {
        back,
        to,
        ticked: BTreeSet::new(),
        menu: false,
    };
    form.ticked = new_profiles(state, &form);
    state
        .ui
        .pages
        .replace(Page::Profiles(ProfilesPage::Copy(form)));
    // Whether the target's daemon has a key comes with its profiles' sign-ins.
    if let Some(to) = to {
        profiles::check_again(state, to);
    }
}

/// Copies to `machine` instead, with each of its new profiles ticked.
pub fn pick_target(state: &mut AppState, machine: MachineId) {
    if !takes_profiles(state, machine) {
        return;
    }
    close_menu(state);
    let Some(ProfilesPage::Copy(form)) = state.ui.pages.profiles() else {
        return;
    };
    let mut form = form.clone();
    if form.back.machine == machine || form.to == Some(machine) {
        return;
    }
    form.to = Some(machine);
    form.ticked = new_profiles(state, &form);
    state
        .ui
        .pages
        .replace(Page::Profiles(ProfilesPage::Copy(form)));
    profiles::check_again(state, machine);
}

/// Opens or closes the dropdown of the target.
pub fn toggle_menu(state: &mut AppState) {
    if let Some(ProfilesPage::Copy(form)) = state.ui.pages.profiles_mut() {
        form.menu = !form.menu;
    }
}

/// A click elsewhere in the page closes the dropdown of the target.
pub fn close_menu(state: &mut AppState) {
    if let Some(ProfilesPage::Copy(form)) = state.ui.pages.profiles_mut() {
        form.menu = false;
    }
}

/// Ticks or unticks a profile the copy can take.
pub fn toggle(state: &mut AppState, profile: ProfileId) {
    let Some(ProfilesPage::Copy(form)) = state.ui.pages.profiles() else {
        return;
    };
    let can_tick = rows(state, form)
        .iter()
        .any(|row| row.label.id == profile && row.what.can_copy());
    if let Some(ProfilesPage::Copy(form)) = state.ui.pages.profiles_mut()
        && can_tick
        && !form.ticked.remove(&profile)
    {
        form.ticked.insert(profile);
    }
}

/// Goes back to the Profiles page it came from.
pub fn back(state: &mut AppState) {
    if let Some(ProfilesPage::Copy(form)) = state.ui.pages.profiles() {
        let back = form.back.clone();
        state
            .ui
            .pages
            .replace(Page::Profiles(ProfilesPage::List(back)));
    }
}

/// Each profile of the machine the profiles come from, in its order, and what the copy does with
/// it. None without a target.
pub fn rows(state: &AppState, form: &CopyProfilesForm) -> Vec<CopyRow> {
    let Some(to) = form.to else {
        return Vec::new();
    };
    let from = form.back.machine;
    // The daemon adds the ticked profiles in this order, each in a folder the ones before left
    // free.
    let mut added = Vec::new();
    profiles::labels(state, from)
        .into_iter()
        .map(|label| {
            let what = what_for(state, from, to, &label, &added);
            let ticked = form.ticked.contains(&label.id) && what.can_copy();
            if ticked
                && let CopyWhat::New {
                    folder: Some(folder),
                    ..
                } = &what
            {
                added.push(folder.clone());
            }
            CopyRow {
                label,
                what,
                ticked,
            }
        })
        .collect()
}

/// What the row says the copy does with its profile on `to_name`.
pub fn note(row: &CopyRow, to_name: &str) -> String {
    let (what, provider) = match &row.what {
        CopyWhat::AlreadyThere => return format!("Already on {to_name}."),
        CopyWhat::DefaultKept { now } => {
            return format!(
                "{to_name}'s default profile is named {now}, as another profile here, and stays as it is."
            );
        }
        CopyWhat::NameDefault {
            now,
            environment,
            provider,
        } => {
            let change = match environment {
                Some(true) => format!(
                    " Its agents then take the API key or token of {to_name}'s environment."
                ),
                Some(false) => {
                    format!(" Its agents then use its sign-in, not {to_name}'s API key or token.")
                }
                None => String::new(),
            };
            (
                format!(
                    "Names {to_name}'s default profile ({now} today) {}, in this color. Its login stays the one it has.{change}",
                    row.label.name
                ),
                provider,
            )
        }
        CopyWhat::New {
            folder,
            environment,
            no_key,
            provider,
        } => {
            let place = folder.as_ref().map_or_else(
                || "in a folder its daemon picks".to_owned(),
                |folder| format!("in {folder}"),
            );
            let sign_in = if *no_key {
                format!(
                    " Uses the API key or token of {to_name}'s environment, which has none yet."
                )
            } else if *environment {
                format!(" Uses the API key or token of {to_name}'s environment.")
            } else if provider.is_some() {
                String::new()
            } else {
                format!(" Sign it in on {to_name} afterwards.")
            };
            (
                format!("New profile on {to_name}, {place}.{sign_in}"),
                provider,
            )
        }
    };
    match provider {
        Some(route) => format!(
            "{what} {}, which its settings.json picks here, stays behind.",
            format::route_label(*route)
        ),
        None => what,
    }
}

/// `added` holds the folders of the ticked new profiles above this one.
fn what_for(
    state: &AppState,
    from: MachineId,
    to: MachineId,
    label: &ProfileLabel,
    added: &[String],
) -> CopyWhat {
    let target = profiles::labels(state, to);
    if target
        .iter()
        .any(|other| same_name(&other.name, &label.name))
    {
        return CopyWhat::AlreadyThere;
    }
    let provider = match profiles::billing(state, from, label.id) {
        Billing::Provider(route) => Some(route),
        Billing::Plan
        | Billing::Console
        | Billing::Environment
        | Billing::NotSignedIn
        | Billing::OwnModels
        | Billing::ModelServer => None,
    };
    let environment = uses_environment(state, from, label.id);
    if label.id.is_default() {
        let now = profiles::profile(state, to, ProfileId::DEFAULT)
            .map(|profile| profile.name.clone())
            .unwrap_or_default();
        let named_like_another = profiles::labels(state, from)
            .iter()
            .any(|other| !other.id.is_default() && same_name(&other.name, &now));
        if named_like_another {
            return CopyWhat::DefaultKept { now };
        }
        let changes = environment != uses_environment(state, to, ProfileId::DEFAULT);
        return CopyWhat::NameDefault {
            now,
            environment: changes.then_some(environment),
            provider,
        };
    }
    let harness = profiles::harness(state, from, label.id);
    CopyWhat::New {
        folder: profiles::proposed_folder_after(state, to, &label.name, harness, added),
        environment,
        // The daemon does not say whether it has a key for Codex.
        no_key: environment && harness == HarnessKind::ClaudeCode && lacks_key(state, to),
        provider,
    }
}

/// Whether the machine's daemon answered that it has neither `ANTHROPIC_API_KEY` nor
/// `ANTHROPIC_AUTH_TOKEN`. Before its answer, nobody knows.
fn lacks_key(state: &AppState, machine: MachineId) -> bool {
    profiles::known(state, machine).is_some_and(|known| {
        known.sign_ins.checked_at.is_some()
            && known.sign_ins.environment_credentials == EnvironmentCredentials::Unset
    })
}

/// The profiles the target does not have: the page ticks them as it opens. It leaves the
/// default profile, whose copy renames the target's own.
fn new_profiles(state: &AppState, form: &CopyProfilesForm) -> BTreeSet<ProfileId> {
    rows(state, form)
        .into_iter()
        .filter(|row| matches!(row.what, CopyWhat::New { .. }))
        .map(|row| row.label.id)
        .collect()
}

fn uses_environment(state: &AppState, machine: MachineId, profile: ProfileId) -> bool {
    profiles::profile(state, machine, profile)
        .is_some_and(|profile| profile.credentials == CredentialSource::Environment)
}

/// The letters chosen for the profile. Empty when they come from its name.
fn chosen_letters(state: &AppState, machine: MachineId, profile: ProfileId) -> ProfileLetters {
    profiles::known(state, machine)
        .and_then(|known| {
            let prefs = &state.prefs.profiles;
            prefs.chosen_letters(&known.daemon.machine, profile)
        })
        .cloned()
        .unwrap_or_default()
}

/// Names compare as a person reads them: "work" is "Work".
fn same_name(one: &str, other: &str) -> bool {
    one.trim().to_lowercase() == other.trim().to_lowercase()
}

/// Asks the target's daemon, while it answers, to add the ticked new profiles, in a folder it
/// picks, and to rename its default profile when that one is ticked. The page then shows the
/// target's profiles, where each new one says how to sign in.
pub fn copy(state: &mut AppState) -> Vec<Outgoing> {
    let Some(ProfilesPage::Copy(form)) = state.ui.pages.profiles() else {
        return Vec::new();
    };
    let Some(to) = form.to.filter(|&to| takes_profiles(state, to)) else {
        return Vec::new();
    };
    let from = form.back.machine;
    let mut outgoing = Vec::new();
    for row in rows(state, form).into_iter().filter(|row| row.ticked) {
        let name = row.label.name;
        let credentials = if uses_environment(state, from, row.label.id) {
            CredentialSource::Environment
        } else {
            CredentialSource::SignIn
        };
        let request = match row.what {
            CopyWhat::New { .. } => Request::ProfilesAdd(ProfileAddParams {
                name: name.clone(),
                folder: None,
                credentials,
                harness: profiles::harness(state, from, row.label.id),
                program: profiles::profile(state, from, row.label.id)
                    .and_then(|profile| profile.program.clone()),
                model_server: None,
                model_server_login: ModelServerLogin::Placeholder,
            }),
            CopyWhat::NameDefault { .. } => Request::ProfilesChange(ProfileChangeParams {
                profile: ProfileId::DEFAULT,
                name: Some(name.clone()),
                credentials: Some(credentials),
                program: None,
                model_server: None,
                model_server_login: None,
            }),
            CopyWhat::AlreadyThere | CopyWhat::DefaultKept { .. } => continue,
        };
        let purpose = Purpose::ProfileCopied {
            from,
            name,
            color: row.label.color,
            letters: chosen_letters(state, from, row.label.id),
        };
        outgoing.push(Outgoing {
            request,
            purpose,
            to,
        });
    }
    if outgoing.is_empty() {
        return outgoing;
    }
    state
        .ui
        .pages
        .replace(Page::Profiles(ProfilesPage::List(ProfilesView {
            machine: to,
            ..ProfilesView::default()
        })));
    profiles::check_again(state, to);
    outgoing
}

/// An answer to a copy's `profiles.add` or `profiles.change` on `machine`: the profile takes the
/// color and the letters it had on `from`, and `machine`'s profiles take `from`'s order.
pub fn copied(
    state: &mut AppState,
    machine: MachineId,
    from: MachineId,
    name: &str,
    color: ProfileColor,
    letters: &ProfileLetters,
    result: Result<ResponseBody, String>,
) {
    let target = MachineName::of(state, machine).name;
    match result {
        Ok(ResponseBody::Profile(profile_state)) => {
            let id = profile_state.profile.id;
            profiles::set_color(state, machine, id, color);
            profiles::set_letters(state, machine, id, letters.as_str());
            profiles::keep_state(state, machine, profile_state);
            // A machine removed since the copy would read as the first machine.
            if state.machines.get(from).is_some() {
                copy_order(state, from, machine);
            }
        }
        Ok(other) => state.ui.report(format!(
            "{name} was not copied to {target}: unexpected {other:?}"
        )),
        Err(error) => state
            .ui
            .report(format!("{name} was not copied to {target}: {error}")),
    }
}

/// Puts `to`'s profiles in `from`'s order, matched by name. Those `from` lacks come after, in
/// their order.
fn copy_order(state: &mut AppState, from: MachineId, to: MachineId) {
    let target = profiles::labels(state, to);
    let mut order: Vec<ProfileId> = Vec::with_capacity(target.len());
    for source in profiles::labels(state, from) {
        let found = target
            .iter()
            .find(|label| same_name(&label.name, &source.name) && !order.contains(&label.id));
        if let Some(label) = found {
            order.push(label.id);
        }
    }
    for label in &target {
        if !order.contains(&label.id) {
            order.push(label.id);
        }
    }
    profiles::save_order(state, to, order);
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use cockpit_protocol::{HarnessKind, Profile, ProfileState, SignIn};

    use super::*;
    use crate::daemon_label::DaemonLabel;
    use crate::state::app_state::MachineState;
    use crate::state::fixtures::{MACHINE, the_machine_mut};
    use crate::state::{ConnectionState, state_with};

    fn profile(id: u32, name: &str, folder: &str, credentials: CredentialSource) -> Profile {
        Profile {
            id: ProfileId::new(id),
            name: name.to_owned(),
            folder: PathBuf::from(folder),
            credentials,
            harness: HarnessKind::ClaudeCode,
            program: None,
            model_server: None,
            model_server_login: ModelServerLogin::Placeholder,
        }
    }

    /// The first machine with four profiles, its Profiles page open, and devbox, connected, with
    /// a default profile named Main and a "work" profile.
    fn two_machines() -> (AppState, MachineId) {
        let mut state = state_with(Vec::new());
        let sign_in = CredentialSource::SignIn;
        the_machine_mut(&mut state).profiles = vec![
            profile(0, "Personal", "/home/sam/.claude", sign_in),
            profile(1, "Work", "/home/sam/.claude-work", sign_in),
            profile(
                2,
                "Lab",
                "/home/sam/.claude-lab",
                CredentialSource::Environment,
            ),
            profile(3, "Client", "/home/sam/.claude-client", sign_in),
        ];
        let devbox = MachineId::new(1);
        let mut known = MachineState::new(DaemonLabel::ssh("devbox".to_owned()));
        known.connection = ConnectionState::Connected;
        known.profiles = vec![
            profile(0, "Main", "/home/dev/.claude", sign_in),
            profile(1, "work", "/home/dev/.claude-work", sign_in),
        ];
        state.machines.insert(devbox, known);
        state
            .ui
            .pages
            .replace(Page::Profiles(ProfilesPage::List(ProfilesView {
                machine: MACHINE,
                expanded: None,
                machine_menu: false,
                login: None,
                ..ProfilesView::default()
            })));
        (state, devbox)
    }

    fn form(state: &AppState) -> CopyProfilesForm {
        match state.ui.pages.profiles() {
            Some(ProfilesPage::Copy(form)) => form.clone(),
            other => panic!("not the copy page: {other:?}"),
        }
    }

    #[test]
    fn a_pick_of_the_target_closes_its_dropdown() {
        let (mut state, devbox) = two_machines();
        open(&mut state);
        toggle_menu(&mut state);
        let opened = form(&state).menu;

        pick_target(&mut state, devbox);

        assert!(opened);
        assert_eq!((form(&state).to, form(&state).menu), (Some(devbox), false));
    }

    #[test]
    fn the_rows_say_what_the_copy_does_with_each_profile() {
        let (mut state, devbox) = two_machines();
        // Client's settings.json picks Amazon Bedrock on the first machine.
        let client = ProfileState {
            profile: profile(
                3,
                "Client",
                "/home/sam/.claude-client",
                CredentialSource::SignIn,
            ),
            sign_in: SignIn::NotSignedIn,
            sign_in_command: "claude auth login".to_owned(),
            console_sign_in_command: None,
            login: None,
            spend: None,
            route: ClaudeRoute::Bedrock,
        };
        the_machine_mut(&mut state)
            .sign_ins
            .states
            .insert(ProfileId::new(3), client);

        open(&mut state);
        let form = form(&state);
        let rows: Vec<(String, CopyWhat, bool)> = rows(&state, &form)
            .into_iter()
            .map(|row| (row.label.name, row.what, row.ticked))
            .collect();

        assert_eq!(form.to, Some(devbox));
        assert_eq!(
            rows,
            [
                (
                    "Personal".to_owned(),
                    CopyWhat::NameDefault {
                        now: "Main".to_owned(),
                        environment: None,
                        provider: None
                    },
                    false
                ),
                ("Work".to_owned(), CopyWhat::AlreadyThere, false),
                (
                    "Lab".to_owned(),
                    CopyWhat::New {
                        folder: Some("/home/dev/.claude-lab".to_owned()),
                        environment: true,
                        no_key: false,
                        provider: None
                    },
                    true
                ),
                (
                    "Client".to_owned(),
                    CopyWhat::New {
                        folder: Some("/home/dev/.claude-client".to_owned()),
                        environment: false,
                        no_key: false,
                        provider: Some(ClaudeRoute::Bedrock)
                    },
                    true
                ),
            ]
        );
    }

    /// The daemon says whether it has Anthropic's key, and nothing of OpenAI's.
    #[test]
    fn a_codex_profile_is_not_said_to_lack_anthropics_key() {
        let (mut state, devbox) = two_machines();
        let mut codex = profile(4, "Side", "/home/sam/.codex", CredentialSource::Environment);
        codex.harness = HarnessKind::Codex;
        the_machine_mut(&mut state).profiles.push(codex);
        open(&mut state);
        let known = state.machines.get_mut(devbox).unwrap();
        known.sign_ins.environment_credentials = EnvironmentCredentials::Unset;
        known.sign_ins.checked_at = Some(std::time::SystemTime::UNIX_EPOCH);

        let rows = rows(&state, &form(&state));
        let sent = copy(&mut state);

        let what = |name: &str| {
            let row = rows.iter().find(|row| row.label.name == name);
            row.map(|row| row.what.clone())
        };
        let new = |folder: &str, no_key| {
            Some(CopyWhat::New {
                folder: Some(folder.to_owned()),
                environment: true,
                no_key,
                provider: None,
            })
        };
        assert_eq!(what("Lab"), new("/home/dev/.claude-lab", true));
        assert_eq!(what("Side"), new("/home/dev/.codex-side", false));
        assert!(sent.iter().any(|outgoing| matches!(
            &outgoing.request,
            Request::ProfilesAdd(params)
                if params.name == "Side" && params.harness == HarnessKind::Codex
        )));
    }

    #[test]
    fn each_copied_row_says_that_its_provider_stays_behind() {
        let (mut state, _) = two_machines();
        let picks = [
            (
                profile(0, "Personal", "/home/sam/.claude", CredentialSource::SignIn),
                ClaudeRoute::Bedrock,
            ),
            (
                profile(
                    2,
                    "Lab",
                    "/home/sam/.claude-lab",
                    CredentialSource::Environment,
                ),
                ClaudeRoute::CustomServer,
            ),
            (
                profile(
                    3,
                    "Client",
                    "/home/sam/.claude-client",
                    CredentialSource::SignIn,
                ),
                ClaudeRoute::Vertex,
            ),
        ];
        for (profile, route) in picks {
            let id = profile.id;
            let picked = ProfileState {
                profile,
                sign_in: SignIn::NotSignedIn,
                sign_in_command: "claude auth login".to_owned(),
                console_sign_in_command: None,
                login: None,
                spend: None,
                route,
            };
            the_machine_mut(&mut state)
                .sign_ins
                .states
                .insert(id, picked);
        }

        open(&mut state);
        let notes: Vec<String> = rows(&state, &form(&state))
            .iter()
            .map(|row| note(row, "devbox"))
            .collect();

        assert_eq!(
            notes,
            [
                "Names devbox's default profile (Main today) Personal, in this color. Its login \
                 stays the one it has. Amazon Bedrock, which its settings.json picks here, stays \
                 behind.",
                "Already on devbox.",
                "New profile on devbox, in /home/dev/.claude-lab. Uses the API key or token of \
                 devbox's environment. A custom server, which its settings.json picks here, stays \
                 behind.",
                "New profile on devbox, in /home/dev/.claude-client. Google Vertex AI, which its \
                 settings.json picks here, stays behind.",
            ]
        );
    }

    #[test]
    fn new_profiles_of_one_folder_name_show_the_folders_the_daemon_gives_in_turn() {
        let (mut state, _) = two_machines();
        let sign_in = CredentialSource::SignIn;
        // Both names give `.claude-lab-1`.
        the_machine_mut(&mut state).profiles = vec![
            profile(0, "Personal", "/home/sam/.claude", sign_in),
            profile(1, "Lab 1", "/home/sam/.claude-lab-1", sign_in),
            profile(2, "Lab-1", "/home/sam/.claude-lab-1-2", sign_in),
        ];
        let folders = |state: &AppState| -> Vec<Option<String>> {
            rows(state, &form(state))
                .into_iter()
                .filter_map(|row| match row.what {
                    CopyWhat::New { folder, .. } => Some(folder),
                    CopyWhat::NameDefault { .. }
                    | CopyWhat::AlreadyThere
                    | CopyWhat::DefaultKept { .. } => None,
                })
                .collect()
        };

        open(&mut state);
        let both = folders(&state);
        toggle(&mut state, ProfileId::new(1));
        let second_alone = folders(&state);

        let lab = Some("/home/dev/.claude-lab-1".to_owned());
        assert_eq!(
            both,
            [lab.clone(), Some("/home/dev/.claude-lab-1-2".to_owned())]
        );
        assert_eq!(second_alone, [lab.clone(), lab]);
    }

    #[test]
    fn nothing_goes_to_a_target_that_stopped_answering() {
        let (mut state, devbox) = two_machines();
        open(&mut state);
        if let Some(known) = state.machines.get_mut(devbox) {
            known.connection = ConnectionState::Connecting { attempt: 1 };
        }

        let sent = copy(&mut state);

        assert!(sent.is_empty());
        assert!(matches!(
            state.ui.pages.profiles(),
            Some(ProfilesPage::Copy(_))
        ));
    }

    #[test]
    fn an_answer_after_the_source_left_keeps_the_target_order() {
        let (mut state, devbox) = two_machines();
        let removed = MachineId::new(2);
        let added = ProfileState {
            profile: profile(
                2,
                "Client",
                "/home/dev/.claude-client",
                CredentialSource::SignIn,
            ),
            sign_in: SignIn::NotSignedIn,
            sign_in_command: "claude auth login".to_owned(),
            console_sign_in_command: None,
            login: None,
            spend: None,
            route: Default::default(),
        };

        copied(
            &mut state,
            devbox,
            removed,
            "Client",
            ProfileColor::Sand,
            &ProfileLetters::default(),
            Ok(ResponseBody::Profile(added)),
        );

        assert_eq!(
            state.prefs.profiles.color("devbox", ProfileId::new(2)),
            ProfileColor::Sand
        );
        let daemon_order: Vec<ProfileId> = [0, 1, 2].map(ProfileId::new).into();
        assert_eq!(profiles::ordered_ids(&state, devbox), daemon_order);
    }

    /// The daemon refuses an ACP profile without its command.
    #[test]
    fn the_copy_of_an_acp_profile_takes_its_program_along() {
        let (mut state, _) = two_machines();
        let program = serde_json::from_str(r#"{"command": "opencode acp"}"#).ok();
        let lab = the_machine_mut(&mut state)
            .profiles
            .iter_mut()
            .find(|profile| profile.name == "Lab")
            .unwrap();
        lab.harness = HarnessKind::Acp;
        lab.program = program.clone();
        open(&mut state);

        let sent = copy(&mut state);

        assert!(sent.iter().any(|outgoing| matches!(
            &outgoing.request,
            Request::ProfilesAdd(params)
                if params.harness == HarnessKind::Acp && params.program == program
        )));
    }

    #[test]
    fn the_copy_adds_the_new_profiles_and_names_the_default_one_when_ticked() {
        let (mut state, devbox) = two_machines();
        profiles::set_letters(&mut state, MACHINE, ProfileId::new(3), "KL");
        open(&mut state);
        toggle(&mut state, ProfileId::DEFAULT);
        // Work is on devbox already: it cannot be ticked.
        toggle(&mut state, ProfileId::new(1));

        let sent = copy(&mut state);
        let requests: Vec<(Request, MachineId)> = sent
            .iter()
            .map(|outgoing| (outgoing.request.clone(), outgoing.to))
            .collect();

        assert_eq!(
            requests,
            [
                (
                    Request::ProfilesChange(ProfileChangeParams {
                        profile: ProfileId::DEFAULT,
                        name: Some("Personal".to_owned()),
                        credentials: Some(CredentialSource::SignIn),
                        program: None,
                        model_server: None,
                        model_server_login: None,
                    }),
                    devbox
                ),
                (
                    Request::ProfilesAdd(ProfileAddParams {
                        name: "Lab".to_owned(),
                        folder: None,
                        credentials: CredentialSource::Environment,
                        harness: HarnessKind::ClaudeCode,
                        program: None,
                        model_server: None,
                        model_server_login: ModelServerLogin::Placeholder,
                    }),
                    devbox
                ),
                (
                    Request::ProfilesAdd(ProfileAddParams {
                        name: "Client".to_owned(),
                        folder: None,
                        credentials: CredentialSource::SignIn,
                        harness: HarnessKind::ClaudeCode,
                        program: None,
                        model_server: None,
                        model_server_login: ModelServerLogin::Placeholder,
                    }),
                    devbox
                ),
            ]
        );
        assert!(matches!(
            sent.first().map(|outgoing| &outgoing.purpose),
            Some(Purpose::ProfileCopied { from, name, .. })
                if *from == MACHINE && name == "Personal"
        ));
        let letters: Vec<&str> = sent
            .iter()
            .filter_map(|outgoing| match &outgoing.purpose {
                Purpose::ProfileCopied { letters, .. } => Some(letters.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(letters, ["", "", "KL"]);
        assert!(matches!(
            state.ui.pages.profiles(),
            Some(ProfilesPage::List(view)) if view.machine == devbox
        ));
    }

    #[test]
    fn an_answer_takes_the_color_and_the_order_of_the_machine_it_came_from() {
        let (mut state, devbox) = two_machines();
        let ids = |raw: &[u32]| raw.iter().map(|id| ProfileId::new(*id)).collect::<Vec<_>>();
        state
            .prefs
            .profiles
            .set_order("build-box", ids(&[3, 0, 2, 1]));
        let added = ProfileState {
            profile: profile(
                2,
                "Client",
                "/home/dev/.claude-client",
                CredentialSource::SignIn,
            ),
            sign_in: SignIn::NotSignedIn,
            sign_in_command: "claude auth login".to_owned(),
            console_sign_in_command: None,
            login: None,
            spend: None,
            route: Default::default(),
        };

        copied(
            &mut state,
            devbox,
            MACHINE,
            "Client",
            ProfileColor::Sand,
            &ProfileLetters::new("KL"),
            Ok(ResponseBody::Profile(added)),
        );
        copied(
            &mut state,
            devbox,
            MACHINE,
            "Lab",
            ProfileColor::Pink,
            &ProfileLetters::default(),
            Err("the folder is taken".to_owned()),
        );

        assert_eq!(
            state.prefs.profiles.color("devbox", ProfileId::new(2)),
            ProfileColor::Sand
        );
        let letters = state
            .prefs
            .profiles
            .letters("devbox", ProfileId::new(2), "Client");
        assert_eq!(letters.as_str(), "KL");
        // Client and Work in the first machine's order, then Main, which it lacks.
        assert_eq!(profiles::ordered_ids(&state, devbox), ids(&[2, 1, 0]));
        assert!(
            state
                .ui
                .errors
                .iter()
                .any(|note| note.text == "Lab was not copied to devbox: the folder is taken")
        );
    }

    #[test]
    fn a_servers_profiles_copy_to_the_first_machine() {
        let (mut state, devbox) = two_machines();
        the_machine_mut(&mut state).connection = ConnectionState::Connected;
        state
            .ui
            .pages
            .replace(Page::Profiles(ProfilesPage::List(ProfilesView {
                machine: devbox,
                expanded: None,
                machine_menu: false,
                login: None,
                ..ProfilesView::default()
            })));

        open(&mut state);
        toggle(&mut state, ProfileId::DEFAULT);
        let form = form(&state);
        let from = view(&state, &form).from.name;
        let rows: Vec<(String, CopyWhat)> = rows(&state, &form)
            .into_iter()
            .map(|row| (row.label.name, row.what))
            .collect();
        let sent: Vec<(Request, MachineId)> = copy(&mut state)
            .into_iter()
            .map(|outgoing| (outgoing.request, outgoing.to))
            .collect();

        assert_eq!(from, "devbox");
        assert_eq!(form.to, Some(MACHINE));
        assert_eq!(
            rows,
            [
                (
                    "Main".to_owned(),
                    CopyWhat::NameDefault {
                        now: "Personal".to_owned(),
                        environment: None,
                        provider: None
                    }
                ),
                ("work".to_owned(), CopyWhat::AlreadyThere),
            ]
        );
        assert_eq!(
            sent,
            [(
                Request::ProfilesChange(ProfileChangeParams {
                    profile: ProfileId::DEFAULT,
                    name: Some("Main".to_owned()),
                    credentials: Some(CredentialSource::SignIn),
                    program: None,
                    model_server: None,
                    model_server_login: None,
                }),
                MACHINE
            )]
        );
        assert!(matches!(
            state.ui.pages.profiles(),
            Some(ProfilesPage::List(view)) if view.machine == MACHINE
        ));
    }

    #[test]
    fn a_default_named_like_another_profile_here_stays_as_it_is() {
        let (mut state, devbox) = two_machines();
        if let Some(known) = state.machines.get_mut(devbox) {
            known.profiles = vec![profile(
                0,
                "Work",
                "/home/dev/.claude",
                CredentialSource::SignIn,
            )];
        }

        open(&mut state);
        toggle(&mut state, ProfileId::DEFAULT);
        let personal = rows(&state, &form(&state))
            .into_iter()
            .find(|row| row.label.id.is_default());
        let sent = copy(&mut state);

        assert_eq!(
            personal.map(|row| (row.what, row.ticked)),
            Some((
                CopyWhat::DefaultKept {
                    now: "Work".to_owned()
                },
                false
            ))
        );
        assert!(
            sent.iter()
                .all(|outgoing| !matches!(outgoing.request, Request::ProfilesChange(_)))
        );
    }

    #[test]
    fn the_notes_say_when_the_default_changes_its_key_and_when_the_target_lacks_one() {
        let (mut state, devbox) = two_machines();
        if let Some(known) = state.machines.get_mut(devbox) {
            known.profiles[0].credentials = CredentialSource::Environment;
        }
        open(&mut state);
        let mut answered = |credentials| {
            if let Some(known) = state.machines.get_mut(devbox) {
                known.sign_ins.checked_at = Some(std::time::SystemTime::UNIX_EPOCH);
                known.sign_ins.environment_credentials = credentials;
            }
            let rows = rows(&state, &form(&state));
            let notes: Vec<String> = rows.iter().map(|row| note(row, "devbox")).collect();
            (rows, notes)
        };

        let (without, notes) = answered(EnvironmentCredentials::Unset);
        let (with, _) = answered(EnvironmentCredentials::Set);

        assert_eq!(
            without.first().map(|row| row.what.clone()),
            Some(CopyWhat::NameDefault {
                now: "Main".to_owned(),
                environment: Some(false),
                provider: None
            })
        );
        assert!(
            notes[0].ends_with("Its agents then use its sign-in, not devbox's API key or token."),
            "{notes:?}"
        );
        // Lab takes the environment's key.
        assert!(notes[2].ends_with("which has none yet."), "{notes:?}");
        assert!(matches!(
            with.get(2).map(|row| &row.what),
            Some(CopyWhat::New { no_key: false, .. })
        ));
    }

    #[test]
    fn the_copy_waits_for_a_tick_and_a_target_that_answers() {
        let (mut state, devbox) = two_machines();
        open(&mut state);
        let shown = |state: &AppState| {
            let view = view(state, &form(state));
            (view.copy_label, view.can_copy)
        };

        let opened = shown(&state);
        toggle(&mut state, ProfileId::new(2));
        let one = shown(&state);
        toggle(&mut state, ProfileId::new(3));
        let none = shown(&state);
        toggle(&mut state, ProfileId::new(3));
        if let Some(known) = state.machines.get_mut(devbox) {
            known.connection = ConnectionState::Connecting { attempt: 1 };
        }
        let gone = shown(&state);

        assert_eq!(opened, ("Copy 2 profiles".to_owned(), true));
        assert_eq!(one, ("Copy 1 profile".to_owned(), true));
        assert_eq!(none, ("Copy 0 profiles".to_owned(), false));
        assert_eq!(gone, ("Copy 1 profile".to_owned(), false));
    }

    #[test]
    fn the_page_lacks_a_target_until_a_machine_answers() {
        let (mut state, devbox) = two_machines();
        let connect = |state: &mut AppState, connection| {
            if let Some(known) = state.machines.get_mut(devbox) {
                known.connection = connection;
            }
        };
        connect(&mut state, ConnectionState::Connecting { attempt: 1 });
        open(&mut state);
        let lacks_target = |state: &AppState| view(state, &form(state)).lacks_target;

        let alone = lacks_target(&state);
        connect(&mut state, ConnectionState::Connected);
        let answered = lacks_target(&state);
        pick_target(&mut state, devbox);
        connect(&mut state, ConnectionState::Connecting { attempt: 1 });

        assert!(alone);
        assert!(!answered);
        assert!(!lacks_target(&state), "the picked machine still shows");
    }

    #[test]
    fn the_copy_is_offered_from_a_machine_with_profiles_beside_another() {
        let (mut state, devbox) = two_machines();

        assert!(is_offered(&state, devbox));
        if let Some(known) = state.machines.get_mut(devbox) {
            known.profiles.clear();
        }
        assert!(is_offered(&state, MACHINE));
        assert!(!is_offered(&state, devbox));
        let alone = {
            let mut state = state_with(Vec::new());
            the_machine_mut(&mut state).profiles = vec![profile(
                0,
                "Personal",
                "/home/sam/.claude",
                CredentialSource::SignIn,
            )];
            is_offered(&state, MACHINE)
        };
        assert!(!alone);
    }
}
