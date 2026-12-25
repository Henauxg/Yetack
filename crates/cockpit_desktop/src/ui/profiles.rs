//! The profiles' views: the tag that names an agent's profile, the new agent page's
//! profile picker, the "Profiles" and "Add a profile" pages, the plan card's profiles, and the
//! card of an agent whose profile is not signed in.

use std::time::SystemTime;

use cockpit_app::format;
use cockpit_app::machine::MachineId;
use cockpit_app::path_style::{self, PathStyle};
use cockpit_app::prefs::{MAX_PROFILE_LETTERS, ProfileColor};
use cockpit_app::state::model_servers::{self, ServerSwitch, Tone};
use cockpit_app::state::pages::{self, PageKey};
use cockpit_app::state::product::Product;
use cockpit_app::state::profile_usage::{self, UsageRefresh};
use cockpit_app::state::profiles::{
    self, AddProfileForm, Billing, CardUsage, ProfileChoice, ProfileLabel, ProfilesPage,
    ProfilesView, RemoveBlock, SignIns,
};
use cockpit_app::state::sign_in_card::{self, Emphasis, StatusTone, TextPart};
use cockpit_app::state::{
    AppState, actions, agent_badge, code_sign_in, machine_picker, profile_copy,
};
use cockpit_daemon::{API_KEY_ENV, AUTH_TOKEN_ENV, CLAUDE_CONFIG_DIR_ENV};
use cockpit_protocol::{
    AgentId, CONSOLE_LOGIN_FLAG, CredentialSource, EnvironmentCredentials, HarnessKind, LoginKind,
    ModelServerLogin, ProfileId, SignIn, UsageWindow, WindowUsage,
};
use dioxus::prelude::*;
use strum::VariantArray;

use crate::connection::{Clock, Cockpit};
use crate::ui::code::{CopyButton, CopyLook};
use crate::ui::code_sign_in::CodeOrCommand;
use crate::ui::field_help::HelpMark;
use crate::ui::harness_tile::HarnessTile;
use crate::ui::icons::{Icon, IconKind};
use crate::ui::machine_picker::MachinePicker;
use crate::ui::model_servers::{
    AddServerPage, LoginChoice, ProfileServer, ServerFold, ServerList, ServerPicker,
};
use crate::ui::presence::{Presence, use_presence};
use crate::ui::profile_copy::CopyProfilesPage;
use crate::{bridge, local};

/// The ids of the add page's fields, for their labels and the page's script.
const ADD_NAME_FIELD_ID: &str = "add-profile-name";
const ADD_FOLDER_FIELD_ID: &str = "add-profile-folder";
const ADD_COMMAND_FIELD_ID: &str = "add-profile-command";
const ADD_VARIABLES_FIELD_ID: &str = "add-profile-variables";

/// The Profiles page's list, which the drag script finds the cards in.
pub const PROFILES_LIST_ID: &str = "profile-list";

const PROFILES_MACHINE_ID: &str = "profiles-machine";

/// The class every profile card carries, which the drag script finds the cards by.
pub const PROFILE_CARD_CLASS: &str = "acct-card";

/// A profile card's id is this prefix and the profile's id.
pub const PROFILE_CARD_ID_PREFIX: &str = "acct-card-";

/// A card's head: a click opens the card, a drag moves it.
pub const PROFILE_HEAD_CLASS: &str = "acct-card-head";

fn profile_card_id(profile: ProfileId) -> String {
    format!("{PROFILE_CARD_ID_PREFIX}{}", profile.get())
}

/// The id of the profile card's head, which keeps the focus as Alt+Up and Alt+Down move it.
fn profile_head_id(profile: ProfileId) -> String {
    format!("{}-head", profile_card_id(profile))
}

pub fn color_style(color: ProfileColor) -> String {
    format!("--acct: {}", color.css())
}

/// The profile's name in its color: after the header's status, on a past session.
#[component]
pub fn ProfileTag(label: ProfileLabel) -> Element {
    rsx! {
        span {
            class: "acct-tag",
            style: color_style(label.color),
            title: "Profile: {label.name}",
            span { class: "acct-name", "{label.name}" }
        }
    }
}

#[component]
pub fn ProfileDot(color: ProfileColor) -> Element {
    rsx! {
        span { class: "acct-dot", style: color_style(color), aria_hidden: true }
    }
}

/// The profile's dot and name, as a recent folder shows it.
#[component]
pub fn ProfileMini(label: ProfileLabel) -> Element {
    rsx! {
        span { class: "acct-mini", title: "Profile: {label.name}",
            ProfileDot { color: label.color }
            span { class: "acct-name", "{label.name}" }
        }
    }
}

/// A command to type in a terminal, with a button that copies it.
#[component]
pub fn CommandBox(command: String) -> Element {
    rsx! {
        div { class: "command-box",
            span { class: "command-text", "{command}" }
            CopyButton { text: command, label: "Copy the command", look: CopyLook::Worded }
        }
    }
}

/// Whether the profile is signed in, as the daemon last saw it, with "Check again". A profile
/// on another provider needs no Claude login: the row names the provider instead.
#[component]
pub fn SignInStatus(machine: MachineId, profile: ProfileId) -> Element {
    let cockpit: Cockpit = use_context();
    let Clock(now) = use_context::<Clock>();
    let Some(status) = sign_in_card::status(&cockpit.state.read(), machine, profile, now()) else {
        return rsx! {};
    };
    let class = match status.tone {
        StatusTone::Signed => "signin-status signed ok",
        StatusTone::Missing => "signin-status missing",
        StatusTone::Plain => "signin-status",
    };
    rsx! {
        div { class,
            span { class: "status-dot", aria_hidden: true }
            span { class: "signin-state", "{status.word}" }
            span { class: "signin-detail", "{status.detail}" }
            span { class: "spacer" }
            CheckAgain { machine, checking: status.checking }
        }
    }
}

#[component]
fn CheckAgain(machine: MachineId, checking: bool) -> Element {
    let cockpit: Cockpit = use_context();
    rsx! {
        button {
            class: "button small",
            disabled: checking,
            onclick: move |_| cockpit.update(|state| profiles::check_again(state, machine)),
            if checking {
                span { class: "spinner", aria_hidden: true }
            } else {
                Icon { kind: IconKind::Reconnect, size: 14 }
            }
            "{sign_in_card::CHECK_AGAIN}"
        }
    }
}

/// The sidebar foot's button: every profile's dot, and the "Profiles" page.
#[component]
pub fn ProfilesButton() -> Element {
    let cockpit: Cockpit = use_context();
    let dots: Vec<ProfileColor> = {
        let state = cockpit.state.read();
        let machine = state.selected_machine();
        if let Some(machine) = machine.filter(|&machine| profiles::shows_labels(&state, machine)) {
            let labels = profiles::labels(&state, machine).into_iter();
            labels.map(|label| label.color).collect()
        } else {
            Vec::new()
        }
    };
    rsx! {
        button {
            class: "foot-profiles",
            title: "Profiles",
            onclick: move |_| cockpit.update(|state| profiles::open_profiles(state, None)),
            if dots.is_empty() {
                Icon { kind: IconKind::Person, size: 14 }
            } else {
                span { class: "dots", aria_hidden: true,
                    for (index, color) in dots.into_iter().enumerate() {
                        span { key: "{index}", class: "acct-dot", style: color_style(color) }
                    }
                }
            }
            "Profiles"
        }
    }
}

/// A profile button, next to the machine, and its menu: the new agent page's and the task
/// page's. `title` heads the menu, and `manage` adds "Manage profiles" at its foot.
#[component]
pub fn ProfilePicker(
    machine: MachineId,
    profile: ProfileId,
    open: bool,
    title: String,
    manage: bool,
    on_toggle: EventHandler<()>,
    on_pick: EventHandler<ProfileId>,
) -> Element {
    let cockpit: Cockpit = use_context();
    let (label, logo) = {
        let state = cockpit.state.read();
        let logo =
            agent_badge::shows_logos(&state).then(|| profiles::product(&state, machine, profile));
        (profiles::label_of(&state, machine, profile), logo)
    };
    let Some(label) = label else {
        return rsx! {};
    };
    rsx! {
        div { class: "menu-anchor",
            button {
                class: if open { "menu-button acct-button open" } else { "menu-button acct-button" },
                aria_haspopup: "menu",
                aria_expanded: open,
                title: "Profile: {label.name}",
                onclick: move |event| {
                    event.stop_propagation();
                    on_toggle.call(());
                },
                if let Some(program) = logo {
                    HarnessTile { program }
                }
                ProfileDot { color: label.color }
                span { class: "menu-button-label", "{label.name}" }
                Icon { kind: IconKind::ChevronDown, size: 12 }
            }
            Presence { open,
                ProfileMenu { machine, profile, title, manage, on_pick }
            }
        }
    }
}

#[component]
fn ProfileMenu(
    machine: MachineId,
    profile: ProfileId,
    title: String,
    manage: bool,
    on_pick: EventHandler<ProfileId>,
) -> Element {
    let cockpit: Cockpit = use_context();
    // The menu is open for a moment: the time as it opens is enough.
    let Clock(clock) = use_context::<Clock>();
    let now = *clock.peek();
    let choices = profiles::choices(&cockpit.state.read(), machine, now);
    let groups = profiles::by_program(choices, |choice| choice.program);
    let several_programs = groups.len() > 1;
    rsx! {
        div {
            class: "popover menu form-menu profile-menu",
            onclick: move |event| event.stop_propagation(),
            span { class: "menu-title", "{title}" }
            for (program, choices) in groups {
                if several_programs {
                    ProgramHead { key: "{program.name()}", program }
                }
                for choice in choices {
                    ProfileItem { key: "{choice.label.id.get()}", chosen: choice.label.id == profile, choice, on_pick }
                }
            }
            if manage {
                div { class: "menu-divider" }
                button {
                    class: "menu-item quiet",
                    onclick: move |_| cockpit.update(|state| profiles::open_profiles(state, None)),
                    Icon { kind: IconKind::Person, size: 14 }
                    "Manage profiles"
                }
            }
        }
    }
}

/// A program above its profiles.
#[component]
fn ProgramHead(program: Product) -> Element {
    rsx! {
        span { class: "program-head",
            HarnessTile { program }
            "{program.name()}"
        }
    }
}

/// The list of programs, for a new profile.
#[component]
fn ProgramChoice(
    programs: Vec<Product>,
    chosen: Product,
    open: bool,
    on_pick: EventHandler<Product>,
) -> Element {
    let cockpit: Cockpit = use_context();
    let toggle = move || {
        cockpit.update(|state| {
            profiles::with_add_form(state, |form| form.program_menu = !form.program_menu);
        });
    };
    let name = program_choice_name(chosen);
    let first_acp = programs
        .iter()
        .position(|program| program.harness() == HarnessKind::Acp);
    rsx! {
        div { class: "field-group",
            span { class: "field-label", "Program" }
            div { class: "menu-anchor program-anchor",
                button {
                    class: if open { "menu-button acct-button open" } else { "menu-button acct-button" },
                    aria_haspopup: "menu",
                    aria_expanded: open,
                    title: "Program: {name}",
                    onclick: move |event| {
                        event.stop_propagation();
                        toggle();
                    },
                    HarnessTile { program: chosen }
                    span { class: "menu-button-label", "{name}" }
                    Icon { kind: IconKind::ChevronDown, size: 12 }
                }
                Presence { open,
                    div {
                        class: "popover menu form-menu profile-menu program-menu",
                        onclick: move |event| event.stop_propagation(),
                        for (at, program) in programs.into_iter().enumerate() {
                            if at > 0 && (first_acp == Some(at) || program == Product::OtherAcp) {
                                div { class: "menu-divider" }
                            }
                            if first_acp == Some(at) {
                                span { class: "menu-title", "Through the Agent Client Protocol" }
                            }
                            ProgramItem { program, chosen: program == chosen, on_pick }
                        }
                    }
                }
            }
        }
    }
}

/// How the list names a program.
fn program_choice_name(program: Product) -> &'static str {
    match program {
        Product::OtherAcp => "Another program",
        known => known.name(),
    }
}

#[component]
fn ProgramItem(program: Product, chosen: bool, on_pick: EventHandler<Product>) -> Element {
    let setup = program.acp_setup();
    let detail = match (program, setup) {
        (_, Some(setup)) => setup.command,
        (Product::ClaudeCode, None) => "Claude subscription, API key, Bedrock or Vertex",
        (Product::Codex, None) => "ChatGPT plan or API key",
        (_, None) => "Any program that speaks the Agent Client Protocol",
    };
    rsx! {
        button {
            class: if chosen { "acct-item chosen" } else { "acct-item" },
            aria_pressed: chosen,
            onclick: move |_| on_pick.call(program),
            HarnessTile { program }
            span { class: "acct-item-text",
                span { class: "acct-item-name", "{program_choice_name(program)}" }
                span { class: if setup.is_some() { "acct-item-detail mono" } else { "acct-item-detail" }, "{detail}" }
            }
            if chosen {
                Icon { kind: IconKind::Check, size: 14 }
            }
        }
    }
}

/// How the daemon runs a program of the ACP: its command and, for one the app does not know, the
/// variables that give it the profile's folder.
#[component]
fn CommandFields(machine: String, program: Product, on_submit: EventHandler<()>) -> Element {
    let cockpit: Cockpit = use_context();
    // The fields start from the drafts, then follow the keyboard alone.
    let (command, variables) = use_hook(|| {
        let drafts = cockpit.drafts.peek();
        let draft = &drafts.add_profile;
        (draft.command.clone(), draft.folder_variables.clone())
    });
    let submit_on_command_enter = move |event: KeyboardEvent| {
        let held = event.modifiers().ctrl() || event.modifiers().meta();
        if held && event.key() == Key::Enter {
            on_submit.call(());
        }
    };
    let known = program.acp_setup();
    rsx! {
        div { class: "field-group",
            label { class: "field-label", r#for: ADD_COMMAND_FIELD_ID, "Command on {machine}" }
            input {
                id: ADD_COMMAND_FIELD_ID,
                class: "text-input mono",
                r#type: "text",
                spellcheck: false,
                placeholder: "my-agent acp",
                initial_value: "{command}",
                oninput: move |event: FormEvent| cockpit.with_drafts(|_, drafts| drafts.add_profile.command = event.value()),
                onkeydown: submit_on_command_enter,
            }
            span { class: "hint",
                if let Some(setup) = known {
                    "{program.name()} must be installed. Change the command to run it in another environment, such as "
                    span { class: "mono", "direnv exec . {setup.command}" }
                    "."
                } else {
                    "What starts the program for a client of the Agent Client Protocol. It runs without a shell."
                }
            }
        }
        if known.is_none() {
            div { class: "field-group",
                label { class: "field-label", r#for: ADD_VARIABLES_FIELD_ID, "Variables that give it its folder" }
                input {
                    id: ADD_VARIABLES_FIELD_ID,
                    class: "text-input mono",
                    r#type: "text",
                    spellcheck: false,
                    placeholder: "MY_AGENT_HOME",
                    initial_value: "{variables}",
                    oninput: move |event: FormEvent| cockpit.with_drafts(|_, drafts| drafts.add_profile.folder_variables = event.value()),
                    onkeydown: submit_on_command_enter,
                }
            }
        }
    }
}

#[component]
fn ProfileItem(choice: ProfileChoice, chosen: bool, on_pick: EventHandler<ProfileId>) -> Element {
    let id = choice.label.id;
    rsx! {
        button {
            class: if chosen { "acct-item chosen" } else { "acct-item" },
            aria_pressed: chosen,
            onclick: move |_| on_pick.call(id),
            ProfileDot { color: choice.label.color }
            span { class: "acct-item-text",
                span { class: "acct-item-name",
                    "{choice.label.name}"
                    if id.is_default() {
                        span { class: "default-word", "default" }
                    }
                }
                span { class: "acct-item-detail",
                    for part in choice.detail.parts(choice.program.harness()) {
                        span { class: if part.warns { "warn" } else { "" }, "{part.text}" }
                    }
                }
            }
            if chosen {
                Icon { kind: IconKind::Check, size: 14 }
            }
        }
    }
}

fn percent_text(percent: Option<u8>) -> String {
    percent.map_or_else(|| "?".to_owned(), |percent| format!("{percent}%"))
}

/// The plan card's profiles, the selected agent's first, under "Plans" and two tools: a refresh
/// of every plan of the machine, when it has one, and the Profiles page.
#[component]
pub fn PlanProfiles(machine: MachineId, agent_profile: ProfileId) -> Element {
    let cockpit: Cockpit = use_context();
    let (ids, refreshing, has_plan) = {
        let state = cockpit.state.read();
        (
            profiles::plan_card_profiles(&state, machine, agent_profile),
            profile_usage::any_running(&state, machine),
            profile_usage::has_plan(&state, machine),
        )
    };
    rsx! {
        div { class: "card-section",
            div { class: "plans-head",
                span { class: "section-title", "Plans" }
                span { class: "plans-tools",
                    if has_plan {
                        button {
                            class: "icon-button plans-tool",
                            title: "Refresh every plan",
                            aria_label: "Refresh every plan",
                            onclick: move |_| cockpit.change(|state| profile_usage::refresh_every_plan(state, machine)),
                            if refreshing {
                                span { class: "spinner", role: "status", aria_label: "Refreshing the plans" }
                            } else {
                                Icon { kind: IconKind::Reconnect, size: 15 }
                            }
                        }
                    }
                    button {
                        class: "icon-button plans-tool",
                        title: "Manage profiles",
                        aria_label: "Manage profiles",
                        onclick: move |_| cockpit.update(|state| profiles::open_profiles(state, None)),
                        Icon { kind: IconKind::Person, size: 15 }
                    }
                }
            }
            for id in ids {
                PlanProfile { key: "{id.get()}", machine, profile: id, current: id == agent_profile }
            }
        }
    }
}

/// The profile's plan windows, as Claude Code last reported them.
pub fn plan_windows(
    state: &AppState,
    machine: MachineId,
    profile: ProfileId,
) -> Vec<(UsageWindow, WindowUsage)> {
    profiles::plan_usage(state, machine, profile)
        .map(|usage| {
            usage
                .windows
                .iter()
                .map(|(window, usage)| (*window, *usage))
                .collect()
        })
        .unwrap_or_default()
}

#[component]
fn PlanProfile(machine: MachineId, profile: ProfileId, current: bool) -> Element {
    let cockpit: Cockpit = use_context();
    let Clock(now) = use_context::<Clock>();
    let (label, billing, harness, windows, server_note) = {
        let state = cockpit.state.read();
        let Some(label) = profiles::label_of(&state, machine, profile) else {
            return rsx! {};
        };
        let billing = profiles::billing(&state, machine, profile);
        let harness = profiles::harness(&state, machine, profile);
        let windows = plan_windows(&state, machine, profile);
        let server_note = profiles::model_server_note(&state, machine, profile);
        (label, billing, harness, windows, server_note)
    };
    let now = now();
    rsx! {
        div {
            class: if current { "plan-acct current" } else { "plan-acct" },
            div { class: "plan-acct-head",
                ProfileDot { color: label.color }
                span { class: "name", title: "{label.name}", "{label.name}" }
                if current {
                    span { class: "this-agent", "This agent" }
                }
                match billing {
                    // The windows below say it is a subscription.
                    Billing::Plan => rsx! { RefreshChip { machine, profile } },
                    Billing::Console => rsx! { span { class: "kind", "API billing" } },
                    Billing::Environment => rsx! { span { class: "kind", "API key or token from the environment" } },
                    Billing::NotSignedIn => rsx! {
                        span { class: "kind", span { class: "warning", "{sign_in_card::NOT_SIGNED_IN}" } }
                    },
                    Billing::Provider(route) => rsx! { span { class: "kind", "{format::route_label(route)}" } },
                    Billing::OwnModels => rsx! { span { class: "kind", "Its own models" } },
                    Billing::ModelServer => rsx! { span { class: "kind", "Model server" } },
                }
            }
            match billing {
                Billing::Console => rsx! { SpendLines { machine, profile } },
                Billing::Environment => rsx! {
                    span { class: "muted small", "No plan limits: the API key or token is billed per token." }
                },
                Billing::Provider(_) => rsx! {
                    span { class: "muted small", "No plan limits: the provider bills its use. The profile's settings.json chooses it." }
                },
                Billing::OwnModels => rsx! {
                    span { class: "muted small", "{profiles::OWN_MODELS_NOTE}" }
                },
                Billing::ModelServer => rsx! {
                    span { class: "muted small", "{server_note}" }
                },
                Billing::NotSignedIn => rsx! {
                    span { class: "muted small",
                        "Its agents cannot run until you sign in. "
                        button {
                            class: "link-button",
                            onclick: move |_| cockpit.update(|state| profiles::open_profiles(state, Some(profile))),
                            "How to sign in"
                        }
                    }
                },
                Billing::Plan => rsx! {
                    RefreshFailure { machine, profile }
                    if windows.is_empty() {
                        span { class: "muted small", "{unreported_plan(harness)}" }
                    } else {
                        div { class: "plan-windows",
                            for (window, usage) in windows {
                                PlanWindow { key: "{format::window_label(window)}", window, usage, now }
                            }
                        }
                    }
                },
            }
        }
    }
}

/// What a plan says before its program reported its usage.
fn unreported_plan(harness: HarnessKind) -> String {
    format!(
        "{} has not reported this plan's usage yet.",
        Product::from(harness).name()
    )
}

/// A plan's refresh, which says when its program last reported its usage: "Updated 34 min ago".
/// While the refresh runs, it shows a spinner and "Refreshing".
#[component]
pub fn RefreshChip(machine: MachineId, profile: ProfileId) -> Element {
    let cockpit: Cockpit = use_context();
    let Clock(now) = use_context::<Clock>();
    let (running, updated_at, program) = {
        let state = cockpit.state.read();
        let program = Product::from(profiles::harness(&state, machine, profile)).name();
        let running =
            profile_usage::refresh_state(&state, machine, profile) == Some(&UsageRefresh::Running);
        let updated_at =
            profiles::plan_usage(&state, machine, profile).and_then(profiles::updated_at);
        (running, updated_at, program)
    };
    let updated = updated_at.map_or_else(
        || "Not updated yet".to_owned(),
        |moment| format!("Updated {}", format::ago_in_sentence(moment, now())),
    );
    rsx! {
        button {
            class: "outline-chip",
            aria_busy: running,
            title: if running { format!("Reading this plan's usage from {program}") } else { "Refresh this plan's usage".to_owned() },
            onclick: move |_| {
                if !running {
                    cockpit.change(|state| profile_usage::refresh(state, machine, profile));
                }
            },
            if running {
                span { class: "spinner", aria_hidden: true }
                "Refreshing"
            } else {
                Icon { kind: IconKind::Reconnect, size: 11 }
                "{updated}"
            }
        }
    }
}

/// Why a plan's last refresh failed, under its head. The plan keeps its last numbers. The line
/// folds open and shut, so what is under it moves with it.
#[component]
pub fn RefreshFailure(machine: MachineId, profile: ProfileId) -> Element {
    let cockpit: Cockpit = use_context();
    let failure = match profile_usage::refresh_state(&cockpit.state.read(), machine, profile) {
        Some(UsageRefresh::Failed(message)) => Some(profile_usage::failure_line(message)),
        Some(UsageRefresh::Running) | None => None,
    };
    let Some(shown) = use_presence(failure) else {
        return rsx! {};
    };
    rsx! {
        div {
            class: if shown.leaving { "refresh-failure leaving" } else { "refresh-failure" },
            inert: shown.leaving.then_some(true),
            div { class: "refresh-failure-clip",
                p { class: "refresh-failure-text", role: "status", "{shown.value}" }
            }
        }
    }
}

/// What a Console login's agents spent on the machine since the count started, and its reset.
/// An older daemon does not count it.
#[component]
pub fn SpendLines(machine: MachineId, profile: ProfileId) -> Element {
    let cockpit: Cockpit = use_context();
    let Clock(now) = use_context::<Clock>();
    let (spend, machine_name) = {
        let state = cockpit.state.read();
        let machine_name = state
            .machines
            .get(machine)
            .map(|known| known.daemon.machine.clone())
            .unwrap_or_default();
        (profiles::spend(&state, machine, profile), machine_name)
    };
    let Some(spend) = spend else {
        return rsx! {
            span { class: "muted small", "Billed per token: no plan limits." }
        };
    };
    let note = match format::count_start(spend.since, format::local_day(now())) {
        Some(since) => {
            format!("Since {since}, at API prices. Agents on other machines are not counted.")
        }
        None => "At API prices. Agents on other machines are not counted.".to_owned(),
    };
    rsx! {
        div { class: "spend-lines",
            div { class: "card-row",
                span { class: "spend-place", title: "Spent on {machine_name}", "Spent on {machine_name}" }
                span { "{format::cost(spend.spent)}" }
            }
            div { class: "card-row spend-note",
                span { class: "muted small", "{note}" }
                ResetChip { machine, profile }
            }
        }
    }
}

/// Starts a Console login's spend count on the machine again from $0.
#[component]
fn ResetChip(machine: MachineId, profile: ProfileId) -> Element {
    let cockpit: Cockpit = use_context();
    rsx! {
        button {
            class: "outline-chip",
            title: "Start the count again from $0",
            onclick: move |_| cockpit.change(|_| profile_usage::reset_spend(machine, profile)),
            Icon { kind: IconKind::Reset, size: 11 }
            "Reset"
        }
    }
}

#[component]
fn PlanWindow(window: UsageWindow, usage: WindowUsage, now: SystemTime) -> Element {
    let percent = profiles::current_utilization(&usage, now).map(format::percent);
    let width = percent.unwrap_or(0);
    let near = percent.is_some_and(|percent| percent >= format::CLOSE_TO_LIMIT_PERCENT);
    let reset = usage
        .resets_at
        .and_then(|moment| format::reset_time(moment, now))
        .unwrap_or_default();
    rsx! {
        div { class: "plan-window",
            div { class: "card-row",
                span { "{format::window_label(window)}" }
                span { "{percent_text(percent)}" }
            }
            div { class: "bar",
                div { class: if near { "bar-fill warning" } else { "bar-fill accent" }, style: "width: {width}%" }
            }
            span { class: "muted small", title: "{reset}", "{reset}" }
        }
    }
}

/// Six swatches; a click picks one.
#[component]
pub fn Swatches(chosen: ProfileColor, onpick: EventHandler<ProfileColor>) -> Element {
    use strum::VariantArray;

    rsx! {
        div { class: "swatches", role: "radiogroup", aria_label: "Color",
            for color in ProfileColor::VARIANTS.iter().copied() {
                button {
                    key: "{color.name()}",
                    class: if color == chosen { "swatch chosen" } else { "swatch" },
                    style: color_style(color),
                    role: "radio",
                    aria_checked: color == chosen,
                    title: color.name(),
                    onclick: move |_| onpick.call(color),
                }
            }
        }
    }
}

/// What a profile's sign-in step shows of its commands, as the daemon last told them.
#[derive(Debug, PartialEq, Eq)]
enum SignInCommands {
    /// The daemon has not told them yet.
    Unknown,
    /// An older daemon's, which gives the subscription's alone.
    Subscription(String),
    /// The one command of another program, whatever the login.
    OtherProgram(String),
    /// A command for each kind of login, in the order of the choice.
    Each(Vec<(LoginKind, String)>),
}

fn sign_in_commands(sign_ins: Option<&SignIns>, profile: ProfileId) -> SignInCommands {
    let Some(sign_ins) = sign_ins else {
        return SignInCommands::Unknown;
    };
    if let Some(state) = sign_ins.states.get(&profile)
        && state.profile.harness != HarnessKind::ClaudeCode
    {
        return SignInCommands::OtherProgram(state.sign_in_command.clone());
    }
    let each: Option<Vec<(LoginKind, String)>> = LoginKind::VARIANTS
        .iter()
        .map(|&kind| Some((kind, sign_ins.command(profile, kind)?.to_owned())))
        .collect();
    match (each, sign_ins.command(profile, LoginKind::Subscription)) {
        (Some(each), _) => SignInCommands::Each(each),
        (None, Some(command)) => SignInCommands::Subscription(command.to_owned()),
        (None, None) => SignInCommands::Unknown,
    }
}

/// The command that signs in to a profile, under the choice of the login it makes when the
/// daemon gives a command for each: the one `picked`, else the one the daemon found. Each login's
/// command and note share one place, so that a pick moves nothing below them, and each box keeps
/// its own "Copied".
#[component]
fn SignInCommand(
    machine: MachineId,
    profile: ProfileId,
    picked: Option<LoginKind>,
    onpick: EventHandler<LoginKind>,
    /// The profile still waits for its first sign-in: a code's button stands out.
    #[props(default)]
    primary: bool,
) -> Element {
    let cockpit: Cockpit = use_context();
    let (commands, login) = {
        let state = cockpit.state.read();
        let commands = sign_in_commands(
            state.machines.get(machine).map(|known| &known.sign_ins),
            profile,
        );
        (
            commands,
            profiles::shown_login(&state, machine, profile, picked),
        )
    };
    match commands {
        SignInCommands::Unknown => rsx! {},
        SignInCommands::OtherProgram(command) => {
            if code_sign_in::offered(&cockpit.state.read(), machine, profile) {
                rsx! { CodeOrCommand { machine, profile, command: Some(command), primary } }
            } else {
                rsx! { CommandBox { command } }
            }
        }
        SignInCommands::Subscription(command) => rsx! {
            CommandBox { command }
            span { class: "hint",
                "You can sign in with a Claude subscription (Pro, Max, Team or Enterprise), or with an Anthropic Console account, which bills per token like an API key: add "
                span { class: "mono", "{CONSOLE_LOGIN_FLAG}" }
                " to the command for that."
            }
        },
        SignInCommands::Each(each) => rsx! {
            div { class: "segmented login-kind", role: "group", aria_label: "Kind of login",
                for &kind in LoginKind::VARIANTS {
                    button {
                        key: "{profiles::login_label(kind)}",
                        class: if kind == login { "segment chosen" } else { "segment" },
                        aria_pressed: kind == login,
                        onclick: move |_| onpick.call(kind),
                        "{profiles::login_label(kind)}"
                    }
                }
            }
            div { class: "login-commands",
                for (kind, command) in each {
                    div {
                        key: "{profiles::login_label(kind)}",
                        class: if kind == login { "login-command chosen" } else { "login-command" },
                        CommandBox { command }
                        span { class: "hint", "{profiles::login_note(kind)}" }
                    }
                }
            }
        },
    }
}

/// The variable that gives Codex its folder.
const CODEX_HOME_ENV: &str = "CODEX_HOME";
const OPENAI_API_KEY_ENV: &str = "OPENAI_API_KEY";

/// The variables the daemon removes from the environment of a Codex agent that signs in.
const CODEX_CREDENTIALS_ENV: [&str; 3] =
    [OPENAI_API_KEY_ENV, "CODEX_API_KEY", "CODEX_ACCESS_TOKEN"];

/// The most common of the variables the daemon removes for an ACP program that signs in.
const ACP_CREDENTIALS_ENV: [&str; 3] = [OPENAI_API_KEY_ENV, "GEMINI_API_KEY", API_KEY_ENV];

/// The variables that hold a key or a token for the program.
fn credential_names(harness: HarnessKind) -> &'static [&'static str] {
    match harness {
        HarnessKind::ClaudeCode => &[API_KEY_ENV, AUTH_TOKEN_ENV],
        HarnessKind::Codex => &CODEX_CREDENTIALS_ENV,
        HarnessKind::Acp => &ACP_CREDENTIALS_ENV,
    }
}

/// "A or B", "A, B or C".
fn any_credential(harness: HarnessKind) -> String {
    match credential_names(harness) {
        [others @ .., last] if !others.is_empty() => format!("{} or {last}", others.join(", ")),
        names => names.concat(),
    }
}

/// Whether the profile takes its credentials from the daemon's environment, and what it means:
/// under the box, or in the line's tooltip behind a "?" when `note_in_tooltip`.
#[component]
fn EnvironmentChoice(
    harness: HarnessKind,
    uses: bool,
    note: String,
    onchange: EventHandler<bool>,
    #[props(default)] note_in_tooltip: bool,
) -> Element {
    rsx! {
        label { class: "check-row", title: note_in_tooltip.then(|| note.clone()),
            input {
                r#type: "checkbox",
                checked: uses,
                onchange: move |_| onchange.call(!uses),
            }
            span { class: "check-text",
                span {
                    "Use the API key or token from my environment ("
                    for (at, name) in credential_names(harness).iter().enumerate() {
                        if at > 0 { ", " }
                        code { "{name}" }
                    }
                    ")"
                    if note_in_tooltip {
                        HelpMark {}
                    }
                }
                if !note_in_tooltip {
                    span { class: "hint", "{note}" }
                }
            }
        }
    }
}

/// Every profile, each a card that opens to rename it, change its color or its environment choice,
/// sign in to it again, or remove it.
#[component]
pub fn ProfilesListPage(view: ProfilesView) -> Element {
    let cockpit: Cockpit = use_context();
    let machine = view.machine;
    let (ids, machines) = {
        let state = cockpit.state.read();
        let ids = if state.machines.get(machine).is_some() {
            profiles::ordered_ids(&state, machine)
        } else {
            Vec::new()
        };
        (ids, machine_picker::all_options(&state))
    };
    let intro = if ids.len() < 2 {
        "Each profile has its own program, sign-in, settings and plan limits. An agent keeps the profile it started with. Add a second profile to pick one for each agent."
    } else {
        "Each profile has its own program, sign-in, settings and plan limits. An agent keeps the profile it started with. Drag a profile, or press Alt+Up or Alt+Down on it, to change its place: the plan card and the profile menus follow this order."
    };
    let older_daemon = ids.is_empty();
    let groups = {
        let state = cockpit.state.read();
        profiles::by_program(ids, |&id| profiles::product(&state, machine, id))
    };
    let several_programs = groups.len() > 1;
    let other_machines = !machines.is_empty();
    let menu_open = view.machine_menu;
    let close = move |_| cockpit.update(|state| pages::close(state, PageKey::Profiles));
    let server_menu = view.server_menu;
    let close_menu = move || {
        if menu_open {
            cockpit.update(profiles::close_machine_menu);
        }
        if server_menu {
            cockpit.update(model_servers::close_menu);
        }
    };
    rsx! {
        div {
            class: "page-form profiles",
            role: "region",
            aria_label: "Profiles",
            tabindex: "-1",
            onmounted: move |event| async move {
                // The page may have closed already: nothing to focus then.
                let _ = event.data().set_focus(true).await;
            },
            onclick: move |_| close_menu(),
            div { class: "page-head",
                h2 { title: "{intro}", "Profiles" HelpMark {} }
            }
            div {
                class: "page-body",
                // An open machine dropdown would stay behind. A card's list moves with its card.
                onscroll: move |_| {
                    if menu_open {
                        cockpit.update(profiles::close_machine_menu);
                    }
                },
                if other_machines {
                    div { class: "field-group",
                        span { class: "field-label", "Machine" }
                        MachinePicker {
                            id: PROFILES_MACHINE_ID,
                            options: machines,
                            picked: Some(machine),
                            open: menu_open,
                            on_toggle: move |()| cockpit.update(profiles::toggle_machine_menu),
                            on_pick: move |picked| {
                                cockpit.update(|state| profiles::pick_profiles_machine(state, picked));
                            },
                        }
                    }
                }
                if older_daemon {
                    span { class: "page-note", "This daemon is older than profiles: it runs every agent with its own login." }
                }
                div { id: PROFILES_LIST_ID, class: "acct-list",
                    for (program, ids) in groups {
                        if several_programs {
                            ProgramHead { key: "{program.name()}", program }
                        }
                        for id in ids {
                            ProfileCard { key: "{id.get()}", machine, profile: id, open: view.expanded == Some(id), picked: view.login }
                        }
                    }
                }
                ServerList { machine, view: view.clone() }
            }
            div { class: "page-footer row",
                if !older_daemon {
                    button {
                        class: "button",
                        onclick: move |_| cockpit.update_with_drafts(profiles::open_add_profile),
                        Icon { kind: IconKind::Plus, size: 14 }
                        "Add a profile"
                    }
                }
                if !older_daemon && other_machines {
                    button {
                        class: "button",
                        onclick: move |_| cockpit.update(profile_copy::open),
                        "Copy to another machine"
                    }
                }
                span { class: "spacer" }
                button { class: "button", onclick: close, "Close" }
            }
        }
    }
}

/// What a card needs from the state.
#[derive(Debug, Clone, PartialEq)]
struct CardData {
    label: ProfileLabel,
    harness: HarnessKind,
    /// The command of a program of the ACP.
    command: Option<String>,
    folder: String,
    uses_environment: bool,
    billing: Billing,
    sign_in: Option<SignIn>,
    agents: usize,
    blocked: Option<RemoveBlock>,
    machine: String,
    /// The short note of usage in the head.
    usage: Option<CardUsage>,
    has_spend: bool,
    server: Option<CardServer>,
    /// Its daemon knows model servers.
    servers_offered: bool,
    server_login: ModelServerLogin,
}

impl CardData {
    fn has_server(&self) -> bool {
        self.billing == Billing::ModelServer
    }

    /// Without a spend, its part would show empty between two lines.
    fn shows_spend(&self) -> bool {
        self.billing == Billing::Console && self.has_spend
    }

    fn shows_login_choice(&self) -> bool {
        self.has_server() && model_servers::asks_about_login(self.harness)
    }

    fn shows_server_part(&self) -> bool {
        self.servers_offered || self.shows_login_choice()
    }
}

/// The model server a profile's card names.
#[derive(Debug, Clone, PartialEq)]
struct CardServer {
    /// The class of the dot of what it does.
    class: &'static str,
    name: String,
}

fn card_data(
    state: &AppState,
    machine: MachineId,
    id: ProfileId,
    now: SystemTime,
) -> Option<CardData> {
    let known = state.machines.get(machine)?;
    let profile = profiles::profile(state, machine, id)?;
    Some(CardData {
        label: profiles::label_of(state, machine, id)?,
        harness: profile.harness,
        command: profile
            .program
            .as_ref()
            .map(|program| program.command.text().to_owned()),
        folder: path_style::shown(&profile.folder),
        uses_environment: profile.credentials == CredentialSource::Environment,
        billing: profiles::billing(state, machine, id),
        sign_in: known.sign_ins.sign_in(id),
        agents: profiles::agent_count(state, machine, id),
        blocked: profiles::remove_block(state, machine, id),
        machine: known.daemon.machine.clone(),
        usage: profiles::card_usage(state, machine, id, now),
        has_spend: profiles::spend(state, machine, id).is_some(),
        server: model_servers::of_profile(state, machine, id).map(|status| {
            let users = model_servers::users(state, machine, status.server.id);
            let class = match model_servers::state_words(status, users, now).tone {
                Tone::Good => "acct-card-state ok",
                Tone::Bad => "acct-card-state missing",
                Tone::Quiet | Tone::Working => "acct-card-state",
            };
            CardServer {
                class,
                name: status.server.settings.name.clone(),
            }
        }),
        servers_offered: model_servers::offered(state, machine),
        server_login: profile.model_server_login,
    })
}

#[component]
fn ProfileCard(
    machine: MachineId,
    profile: ProfileId,
    open: bool,
    picked: Option<LoginKind>,
) -> Element {
    let cockpit: Cockpit = use_context();
    let Clock(now) = use_context::<Clock>();
    // The field keeps the text typed, even when the letters stay as they were: a new key mounts it
    // afresh, on the letters kept.
    let mut letters_typed = use_signal(|| 0_u32);
    let Some(data) = card_data(&cockpit.state.read(), machine, profile, now()) else {
        return rsx! {};
    };
    let agents = format::count(data.agents, "agent", "agents");
    let command = data.command.clone();
    // The machine may not have listed it yet.
    let server = data.server.clone().unwrap_or_else(|| CardServer {
        class: "acct-card-state",
        name: "Model server".to_owned(),
    });
    let (state_class, state_text) = match (data.billing, data.sign_in) {
        (Billing::Environment, _) => ("acct-card-state key", "API key"),
        (Billing::Provider(route), _) => ("acct-card-state key", format::route_short_label(route)),
        (Billing::ModelServer, _) => (server.class, server.name.as_str()),
        (Billing::OwnModels, _) => ("acct-card-state", "Its own sign-in"),
        (_, Some(SignIn::NotSignedIn)) => ("acct-card-state missing", sign_in_card::NOT_SIGNED_IN),
        (_, Some(SignIn::SignedIn)) => ("acct-card-state ok", sign_in_card::SIGNED_IN),
        (_, Some(SignIn::Unknown)) => ("acct-card-state", sign_in_card::CANNOT_TELL),
        (_, None) => ("acct-card-state", sign_in_card::CHECKING),
    };
    let name = data.label.name.clone();
    let has_server = data.has_server();
    rsx! {
        div {
            id: profile_card_id(profile),
            class: if open { "acct-card open" } else { "acct-card" },
            style: color_style(data.label.color),
            button {
                id: profile_head_id(profile),
                class: PROFILE_HEAD_CLASS,
                aria_expanded: open,
                title: "Drag, or Alt+Up and Alt+Down, to move the profile",
                // Alt+Up and Alt+Down move the profile here, not the selected agent.
                "data-own-moves": true,
                onclick: move |_| cockpit.update(|state| profiles::toggle_profile(state, profile)),
                onkeydown: move |event| {
                    let modifiers = event.modifiers();
                    if !modifiers.alt() || modifiers.ctrl() || modifiers.shift() || modifiers.meta() {
                        return;
                    }
                    let direction = match event.key() {
                        Key::ArrowUp => actions::Direction::Up,
                        Key::ArrowDown => actions::Direction::Down,
                        _ => return,
                    };
                    event.prevent_default();
                    cockpit.update(|state| profiles::step_profile(state, machine, profile, direction));
                    bridge::keep_focus(profile_head_id(profile));
                },
                span { class: "acct-swatch", aria_hidden: true }
                span { class: "acct-card-name",
                    b {
                        "{data.label.name}"
                        if profile.is_default() {
                            span { class: "default-tag", "Default" }
                        }
                    }
                    span { class: "acct-card-folder", title: "{data.folder}", "{data.folder}" }
                }
                if let Some(usage) = &data.usage {
                    span {
                        class: if usage.near_limit { "acct-card-usage warning" } else { "acct-card-usage" },
                        title: "{usage.text}",
                        "{usage.text}"
                    }
                }
                span { class: state_class, title: has_server.then_some(state_text),
                    span { class: "status-dot", aria_hidden: true }
                    if has_server {
                        span { class: "acct-card-server", "{state_text}" }
                    } else {
                        "{state_text}"
                    }
                }
                span { class: "acct-card-agents", "{agents}" }
                span { class: if open { "chevron open" } else { "chevron" },
                    Icon { kind: IconKind::ChevronRight, size: 14 }
                }
            }
            if open {
                div { class: "acct-card-body",
                    ServerFold { open: data.shows_spend(),
                        div { class: "acct-part usage", CardSpend { machine, profile } }
                    }
                    ServerFold { open: data.billing == Billing::Plan,
                        div { class: "acct-part usage", CardPlan { machine, profile } }
                    }
                    div { class: "acct-part",
                        div { class: "form-row",
                            div { class: "field-group",
                                label { class: "field-label", "Name" }
                                input {
                                    // A rename from elsewhere mounts the field afresh, with the new name.
                                    key: "{name}",
                                    class: "text-input",
                                    r#type: "text",
                                    spellcheck: false,
                                    aria_label: "Profile name",
                                    initial_value: "{name}",
                                    onchange: move |event: FormEvent| {
                                        let typed = event.value();
                                        cockpit.change(|state| profiles::rename_profile(state, machine, profile, &typed));
                                    },
                                }
                            }
                            div { class: "field-group letters-field",
                                label { class: "field-label", title: LETTERS_HELP, "Letters" }
                                input {
                                    key: "{data.label.letters.as_str()} {letters_typed}",
                                    class: "text-input",
                                    r#type: "text",
                                    spellcheck: false,
                                    maxlength: "{MAX_PROFILE_LETTERS}",
                                    title: LETTERS_HELP,
                                    aria_label: "Letters of the profile",
                                    initial_value: "{data.label.letters.as_str()}",
                                    onchange: move |event: FormEvent| {
                                        let typed = event.value();
                                        cockpit.update(|state| profiles::set_letters(state, machine, profile, &typed));
                                        letters_typed += 1;
                                    },
                                }
                            }
                            div { class: "field-group",
                                span { class: "field-label", "Color" }
                                Swatches {
                                    chosen: data.label.color,
                                    onpick: move |color| cockpit.update(|state| profiles::set_color(state, machine, profile, color)),
                                }
                            }
                        }
                        if let Some(command) = command {
                            div { class: "field-group",
                                label { class: "field-label", "Command" }
                                input {
                                    key: "{command}",
                                    class: "text-input mono",
                                    r#type: "text",
                                    spellcheck: false,
                                    aria_label: "Command of the program",
                                    title: "Its agents run it from their next start on",
                                    initial_value: "{command}",
                                    onchange: move |event: FormEvent| {
                                        let typed = event.value();
                                        cockpit.change(|state| profiles::change_command(state, machine, profile, &typed));
                                    },
                                }
                            }
                        }
                    }
                    ServerFold { open: !has_server,
                        div { class: "acct-part",
                            ServerFold { open: !data.uses_environment,
                                div { class: "field-group",
                                    span { class: "field-label",
                                        if data.harness == HarnessKind::ClaudeCode {
                                            "Sign in again, or to another login, in a terminal on {data.machine}"
                                        } else {
                                            "Sign in again, or to another login"
                                        }
                                    }
                                    SignInCommand {
                                        machine,
                                        profile,
                                        picked,
                                        onpick: move |kind| cockpit.update(|state| profiles::pick_card_login(state, kind)),
                                    }
                                    SignInStatus { machine, profile }
                                }
                            }
                            EnvironmentChoice {
                                harness: data.harness,
                                uses: data.uses_environment,
                                note_in_tooltip: true,
                                note: if data.uses_environment {
                                    "On: its agents bill the API key or token per token. A change applies to the agents it starts from now on.".to_owned()
                                } else {
                                    format!("Off: its agents use its sign-in, without {}. A change applies to the agents it starts from now on.", any_credential(data.harness))
                                },
                                onchange: move |uses| cockpit.change(|_| profiles::set_environment_credentials(machine, profile, uses)),
                            }
                        }
                    }
                    if data.shows_server_part() {
                        div { class: "acct-part",
                            if data.servers_offered {
                                ProfileServer { machine, profile, harness: data.harness }
                            }
                            ServerFold { open: data.shows_login_choice(),
                                LoginChoice {
                                    login: data.server_login,
                                    onchange: move |login| cockpit.change(|_| model_servers::set_login(machine, profile, login)),
                                }
                            }
                        }
                    }
                    div { class: "acct-part acct-card-actions",
                        button {
                            class: "button danger small",
                            disabled: data.blocked.is_some(),
                            title: match data.blocked {
                                Some(RemoveBlock::Default) => "The default profile is your existing login: it stays.".to_owned(),
                                Some(RemoveBlock::InUse(count)) => format!(
                                    "{} {} {}: close {} first. Removing leaves {} on {}.",
                                    count,
                                    if count == 1 { "agent uses" } else { "agents use" },
                                    data.label.name,
                                    if count == 1 { "it" } else { "them" },
                                    data.folder,
                                    data.machine,
                                ),
                                None => format!("Removing leaves {} on {}.", data.folder, data.machine),
                            },
                            onclick: move |_| cockpit.change(|state| profiles::remove_profile(state, machine, profile)),
                            "Remove"
                        }
                    }
                }
            }
        }
    }
}

const LETTERS_HELP: &str = "Up to three letters for the badge of its agents, when Settings show letters. Empty takes them from the name.";

/// The note on an open Console card's usage, in its title's tooltip.
const SPEND_HELP: &str = "At API prices, from each turn's cost. Use outside Yetack, such as direct API calls, is not counted.";

/// An open Console card's usage: what its agents spent on the machine since the count started,
/// and its reset. An older daemon does not count it.
#[component]
fn CardSpend(machine: MachineId, profile: ProfileId) -> Element {
    let cockpit: Cockpit = use_context();
    let Clock(now) = use_context::<Clock>();
    let (spend, machine_name) = {
        let state = cockpit.state.read();
        let machine_name = state
            .machines
            .get(machine)
            .map(|known| known.daemon.machine.clone())
            .unwrap_or_default();
        (profiles::spend(&state, machine, profile), machine_name)
    };
    let Some(spend) = spend else {
        return rsx! {};
    };
    let place = match format::count_start(spend.since, format::local_day(now())) {
        Some(since) => format!("Spent on {machine_name} since {since}"),
        None => format!("Spent on {machine_name}"),
    };
    rsx! {
        div { class: "field-group",
            span { class: "field-label", title: SPEND_HELP, "Usage" HelpMark {} }
            div { class: "usage-line",
                span { class: "usage-place", title: "{place}", "{place}" }
                span { class: "usage-sum", "{format::cost(spend.spent)}" }
                ResetChip { machine, profile }
            }
        }
    }
}

/// An open plan card's usage: its windows, and its refresh by the title.
#[component]
fn CardPlan(machine: MachineId, profile: ProfileId) -> Element {
    let cockpit: Cockpit = use_context();
    let Clock(now) = use_context::<Clock>();
    let (windows, harness) = {
        let state = cockpit.state.read();
        let harness = profiles::harness(&state, machine, profile);
        (plan_windows(&state, machine, profile), harness)
    };
    let now = now();
    rsx! {
        div { class: "field-group",
            div { class: "usage-head",
                span { class: "field-label", "Usage" }
                RefreshChip { machine, profile }
            }
            RefreshFailure { machine, profile }
            div { class: "usage-box",
                if windows.is_empty() {
                    span { class: "hint", "{unreported_plan(harness)}" }
                } else {
                    div { class: "plan-windows",
                        for (window, usage) in windows {
                            PlanWindow { key: "{format::window_label(window)}", window, usage, now }
                        }
                    }
                }
            }
        }
    }
}

/// The two steps of a new profile: its name, color, folder and environment choice, then, once the
/// daemon added it, how to sign in to it.
#[component]
pub fn AddProfilePage(form: AddProfileForm) -> Element {
    let cockpit: Cockpit = use_context();
    let (name, folder, can_add) = {
        let drafts = cockpit.drafts.read();
        let draft = &drafts.add_profile;
        let can_add = profiles::can_add_profile(&form, draft);
        (draft.name.clone(), draft.folder.clone(), can_add)
    };
    // The fields start from the drafts, then follow the keyboard alone.
    let name_seed = use_hook(|| name.clone());
    let folder_seed = use_hook(|| folder.clone());
    let harness = form.program.harness();
    let product = form.program;
    let program = product.name();
    let own_folder = product
        .acp_setup()
        .is_some_and(|setup| setup.folder_variables.is_empty());
    let keys = any_credential(harness);
    let (machine, added, proposes, programs) = {
        let state = cockpit.state.read();
        let added = form
            .added
            .and_then(|id| card_data(&state, form.machine, id, SystemTime::now()));
        let known = state
            .machines
            .get(form.machine)
            .unwrap_or(local::this(&state));
        (
            known.daemon.machine.clone(),
            added,
            profiles::proposed_folder(&state, form.machine, "", harness).is_some(),
            profiles::programs(&state, form.machine),
        )
    };
    let folder_placeholder = if proposes {
        "The profile's folder"
    } else {
        match harness {
            HarnessKind::ClaudeCode => "Leave empty for .claude-<name> in the home folder",
            HarnessKind::Codex => "Leave empty for .codex-<name> in the home folder",
            HarnessKind::Acp => "Leave empty for .acp-<name> in the home folder",
        }
    };
    let add =
        move || cockpit.change_with_drafts(|state, drafts| profiles::add_profile(state, drafts));
    let add_on_command_enter = move |event: KeyboardEvent| {
        let command = event.modifiers().ctrl() || event.modifiers().meta();
        if command && event.key() == Key::Enter {
            add();
        }
    };
    let close = move |_| cockpit.update(profiles::close_add_profile);
    let uses_environment = form.use_environment;
    let has_server = form.model_server.is_some();
    let servers_offered = model_servers::offered(&cockpit.state.read(), form.machine);
    let key_note = if uses_environment {
        format!(
            "On: this profile's agents get {keys} from the daemon's environment, and the key or token is billed per token. No sign-in is needed."
        )
    } else {
        format!(
            "Off: this profile's agents use its sign-in. Their environment has no {keys}, so a subscription is never billed to an API key or token by accident."
        )
    };
    rsx! {
        div {
            class: "page-form add-profile",
            role: "region",
            onclick: move |_| {
                if form.program_menu || form.server_menu {
                    cockpit.update(|state| profiles::with_add_form(state, |form| {
                        form.program_menu = false;
                        form.server_menu = false;
                    }));
                }
            },
            aria_label: "Add a profile",
            div { class: "page-head",
                h2 { "Add a profile" }
            }
            div { class: "page-body",
                if !has_server {
                    div { class: "step-title", span { class: "step-number", "1" } "The profile" }
                }
                if let Some(data) = &added {
                    div { class: "added-profile", style: color_style(data.label.color),
                        span { class: "acct-swatch", aria_hidden: true }
                        span { class: "acct-card-name",
                            b { "{data.label.name}" }
                            span { class: "acct-card-folder", title: "{data.folder}", "{data.folder}" }
                        }
                        span { class: "acct-card-state ok",
                            Icon { kind: IconKind::Check, size: 14 }
                            "Added"
                        }
                    }
                } else {
                    if programs.len() > 1 {
                        ProgramChoice {
                            programs,
                            chosen: product,
                            open: form.program_menu,
                            on_pick: move |picked| {
                                let mut folder = None;
                                cockpit.update_with_drafts(|state, drafts| {
                                    folder = profiles::pick_program(state, drafts, picked);
                                });
                                if let Some(folder) = folder {
                                    bridge::set_field_text(ADD_FOLDER_FIELD_ID, folder);
                                }
                            },
                        }
                    }
                    div { class: "form-row",
                        div { class: "field-group",
                            label { class: "field-label", r#for: ADD_NAME_FIELD_ID, "Name" }
                            input {
                                id: ADD_NAME_FIELD_ID,
                                class: "text-input",
                                r#type: "text",
                                spellcheck: false,
                                placeholder: "Work",
                                initial_value: "{name_seed}",
                                onmounted: move |event| async move {
                                    // The page may have closed already: nothing to focus then.
                                    let _ = event.data().set_focus(true).await;
                                },
                                oninput: move |event: FormEvent| {
                                    let folder = cockpit.with_drafts(|state, drafts| profiles::type_profile_name(state, drafts, event.value()));
                                    if let Some(folder) = folder {
                                        bridge::set_field_text(ADD_FOLDER_FIELD_ID, folder);
                                    }
                                },
                                onkeydown: add_on_command_enter,
                            }
                        }
                        div { class: "field-group",
                            span { class: "field-label", "Color" }
                            Swatches {
                                chosen: form.color,
                                onpick: move |color| cockpit.update(|state| profiles::with_add_form(state, |form| form.color = color)),
                            }
                        }
                    }
                    if harness == HarnessKind::Acp {
                        // Another program mounts the fields afresh, on its own command.
                        CommandFields { key: "{program}", machine: machine.clone(), program: product, on_submit: move |()| add() }
                    }
                    div { class: "field-group",
                        label { class: "field-label", r#for: ADD_FOLDER_FIELD_ID, "Config folder on {machine}" }
                        div { class: "folder-field",
                            Icon { kind: IconKind::Folder, size: 16 }
                            input {
                                id: ADD_FOLDER_FIELD_ID,
                                class: "folder-input mono",
                                r#type: "text",
                                spellcheck: false,
                                placeholder: folder_placeholder,
                                initial_value: "{folder_seed}",
                                oninput: move |event: FormEvent| cockpit.with_drafts(|_, drafts| profiles::type_profile_folder(drafts, event.value())),
                                onkeydown: add_on_command_enter,
                            }
                        }
                        if own_folder {
                            span { class: "hint",
                                "{program} takes no folder: every profile of it shares its sign-in and settings."
                            }
                        } else if product == Product::OtherAcp {
                            span { class: "hint",
                                "The program gets this folder in the variables above. Without one, it uses a folder of its own."
                            }
                        } else {
                            span { class: "hint",
                                "{program} keeps this profile's sign-in, settings and sessions here ("
                                span { class: "mono",
                                    match product.acp_setup() {
                                        Some(setup) => setup.folder_variables.join(", "),
                                        None if harness == HarnessKind::Codex => CODEX_HOME_ENV.to_owned(),
                                        None => CLAUDE_CONFIG_DIR_ENV.to_owned(),
                                    }
                                }
                                "). A folder you already use"
                                if harness == HarnessKind::Codex {
                                    ", such as "
                                    span { class: "mono", "~/.codex" }
                                    ","
                                }
                                " keeps its sign-in."
                            }
                        }
                    }
                    if servers_offered {
                        ServerPicker {
                            machine: form.machine,
                            harness,
                            switch: ServerSwitch::of_form(&form),
                            on_switch: move |()| cockpit.update(model_servers::turn_form_switch),
                            on_toggle: move |()| cockpit.update(model_servers::toggle_menu),
                            on_pick: move |server| cockpit.update(|state| profiles::with_add_form(state, |form| form.pick_server(Some(server)))),
                            on_add: move |()| cockpit.update_with_drafts(|state, drafts| model_servers::open_add(state, drafts, None)),
                        }
                    }
                    if has_server && model_servers::asks_about_login(harness) {
                        LoginChoice {
                            login: form.server_login,
                            onchange: move |login| cockpit.update(|state| profiles::with_add_form(state, |form| form.server_login = login)),
                        }
                    }
                    if !has_server {
                        EnvironmentChoice {
                            harness,
                            uses: uses_environment,
                            note: key_note,
                            onchange: move |uses| cockpit.update(|state| profiles::with_add_form(state, |form| form.use_environment = uses)),
                        }
                    }
                    if product.acp_setup().is_some_and(|setup| setup.asks_little) {
                        div { class: "program-warning",
                            Icon { kind: IconKind::Warning, size: 16 }
                            span {
                                b { "{program} runs nearly every command without asking. " }
                                "Its own settings decide what it asks, and Yetack shows what it asks."
                            }
                        }
                    }
                    if let Some(error) = &form.error {
                        span { class: "form-error", role: "alert", "{error}" }
                    }
                }
                if !has_server {
                    div { class: "sep" }
                }
                if has_server {
                    // Its server asks for no sign-in.
                } else if uses_environment {
                    KeyStep { machine: form.machine, harness }
                } else {
                    SignInStep {
                        machine: form.machine,
                        harness,
                        added: added.map(|data| data.label.id),
                        picked: form.login,
                    }
                }
            }
            div { class: "page-footer row",
                span { class: "hint",
                    if form.added.is_none() && !uses_environment && !has_server {
                        "You can add it now and sign in later, from Profiles."
                    }
                }
                div { class: "page-actions",
                    if form.added.is_some() {
                        button { class: "button primary", onclick: close, "Done" }
                    } else {
                        button { class: "button", onclick: close, "Cancel" }
                        button {
                            class: if can_add { "button primary" } else { "button disabled" },
                            disabled: !can_add,
                            onclick: move |_| add(),
                            if form.adding {
                                span { class: "spinner", aria_hidden: true }
                                "Adding"
                            } else {
                                "Add the profile"
                            }
                            span { class: "key-hint", "Ctrl Enter" }
                        }
                    }
                }
            }
        }
    }
}

/// The second step of a new profile that takes a key or token from the daemon's environment. The
/// daemon tells only of Claude Code's variables whether they are set.
#[component]
fn KeyStep(machine: MachineId, harness: HarnessKind) -> Element {
    let cockpit: Cockpit = use_context();
    let (name, is_set, checking) = {
        let state = cockpit.state.read();
        let known = state.machines.get(machine).unwrap_or(local::this(&state));
        (
            known.daemon.machine.clone(),
            known.sign_ins.environment_credentials == EnvironmentCredentials::Set,
            known.sign_ins.checking,
        )
    };
    rsx! {
        div { class: "step-title", span { class: "step-number", "2" } "API key or token" }
        if harness == HarnessKind::ClaudeCode {
            div { class: if is_set { "signin-status signed ok" } else { "signin-status missing" },
                span { class: "status-dot", aria_hidden: true }
                span { class: "signin-state",
                    if is_set {
                        "{API_KEY_ENV} or {AUTH_TOKEN_ENV} is set on {name}"
                    } else {
                        "Neither {API_KEY_ENV} nor {AUTH_TOKEN_ENV} is set on {name}"
                    }
                }
                span { class: "spacer" }
                CheckAgain { machine, checking }
            }
            span { class: "hint",
                "The app only checks whether the variables are set in the daemon's environment. It never reads, shows or stores the key or token."
            }
        } else {
            span { class: "hint",
                "Set {any_credential(harness)} in the daemon's environment. The app never reads, shows or stores the key or token."
            }
        }
    }
}

/// The second step of a new profile that signs in: how to, once the daemon `added` it.
#[component]
fn SignInStep(
    machine: MachineId,
    harness: HarnessKind,
    added: Option<ProfileId>,
    picked: Option<LoginKind>,
) -> Element {
    let cockpit: Cockpit = use_context();
    let (name, shell) = {
        let state = cockpit.state.read();
        let known = state.machines.get(machine).unwrap_or(local::this(&state));
        let shell = match known.daemon.path_style() {
            PathStyle::Windows => "PowerShell",
            PathStyle::Unix => "a terminal",
        };
        (known.daemon.machine.clone(), shell)
    };
    rsx! {
        div { class: "step-title", span { class: "step-number", "2" } "Sign in" }
        if let Some(profile) = added {
            if harness == HarnessKind::ClaudeCode {
                span { class: "page-note",
                    "Run this in {shell} on "
                    b { "{name}" }
                    ". Claude Code opens the sign-in page, and exits once you are signed in."
                }
            }
            SignInCommand {
                machine,
                profile,
                picked,
                primary: true,
                onpick: move |kind| cockpit.update(|state| profiles::with_add_form(state, |form| form.login = Some(kind))),
            }
            span { class: "hint", "The sign-in stays in the profile's folder: the app never sees or stores a key." }
            SignInStatus { machine, profile }
        } else {
            span { class: "hint",
                if harness == HarnessKind::ClaudeCode {
                    "The command that signs in shows here once the profile is added."
                } else {
                    "The sign-in shows here once the profile is added."
                }
            }
        }
    }
}

/// The card in the chat of an agent whose profile found no login: how to sign in, whether it is
/// signed in now, and the message to send again.
#[component]
pub fn SignInCard(agent: AgentId) -> Element {
    let cockpit: Cockpit = use_context();
    let Some(card) = sign_in_card::card(&cockpit.state.read(), agent) else {
        return rsx! {};
    };
    let sends = card.sends;
    rsx! {
        div { class: if card.waits { "card waiting signin-card" } else { "card signin-card" },
            div { class: "card-head",
                Icon { kind: IconKind::Warning, size: 16 }
                span { "{card.heading()}" }
            }
            span { class: "card-note", TextParts { parts: card.intro() } }
            span { class: "card-note", TextParts { parts: card.how_to() } }
            if card.waits && card.by_code {
                CodeOrCommand { machine: card.machine, profile: card.profile, command: card.command.clone(), primary: true }
            } else if let Some(command) = card.command_alone() {
                CommandBox { command }
            }
            if card.waits {
                SignInStatus { machine: card.machine, profile: card.profile }
            } else {
                div { class: "signin-status signed ok",
                    span { class: "status-dot", aria_hidden: true }
                    span { class: "signin-state", "{sign_in_card::SIGNED_IN}" }
                    span { class: "signin-detail", "{card.signed_in_detail()}" }
                }
            }
            div { class: "card-actions",
                button {
                    class: if sends { "button primary" } else { "button disabled" },
                    disabled: !sends,
                    onclick: move |_| cockpit.change(|state| profiles::send_again(state, agent)),
                    if sends {
                        span { class: "key-hint", "Enter" }
                    }
                    "{sign_in_card::SEND_AGAIN}"
                }
                if let Some(note) = card.others_note() {
                    span { class: "card-note", "{note}" }
                }
            }
        }
    }
}

/// A sentence whose names stand out.
#[component]
fn TextParts(parts: Vec<TextPart>) -> Element {
    rsx! {
        for (at, part) in parts.into_iter().enumerate() {
            match part.emphasis {
                Emphasis::Plain => rsx! { span { key: "{at}", "{part.text}" } },
                Emphasis::Strong => rsx! { b { key: "{at}", "{part.text}" } },
                Emphasis::Code => rsx! { span { key: "{at}", class: "mono", "{part.text}" } },
            }
        }
    }
}

/// The Profiles page, on its list or one of its steps.
pub fn page(page: ProfilesPage) -> Element {
    match page {
        ProfilesPage::List(view) => rsx! {
            ProfilesListPage { view }
        },
        ProfilesPage::Add(form) => rsx! {
            AddProfilePage { form }
        },
        ProfilesPage::Copy(form) => rsx! {
            CopyProfilesPage { form }
        },
        ProfilesPage::Server(form) => rsx! {
            AddServerPage { form }
        },
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use cockpit_app::state::fixtures::{MACHINE, the_machine_mut};
    use cockpit_protocol::{ClaudeRoute, ModelServerId, Profile, ProfileState};
    use dioxus::dioxus_core::Mutation;

    use super::*;

    #[test]
    fn the_shared_help_names_the_daemons_variables() {
        assert!(sign_in_card::REFUSED_HELP.contains(API_KEY_ENV));
        assert!(sign_in_card::REFUSED_HELP.contains(AUTH_TOKEN_ENV));
    }

    #[test]
    fn a_plan_without_numbers_names_the_program_that_reports_them() {
        assert_eq!(
            unreported_plan(HarnessKind::Codex),
            "Codex has not reported this plan's usage yet."
        );
    }

    #[test]
    fn the_variables_of_a_key_read_as_a_sentence() {
        let claude = any_credential(HarnessKind::ClaudeCode);
        let codex = any_credential(HarnessKind::Codex);

        assert_eq!(claude, "ANTHROPIC_API_KEY or ANTHROPIC_AUTH_TOKEN");
        assert_eq!(codex, "OPENAI_API_KEY, CODEX_API_KEY or CODEX_ACCESS_TOKEN");
    }

    const SUBSCRIPTION_COMMAND: &str =
        "CLAUDE_CONFIG_DIR='/home/sam/.claude-work' claude auth login";
    const CONSOLE_COMMAND: &str =
        "CLAUDE_CONFIG_DIR='/home/sam/.claude-work' claude auth login --console";

    fn work() -> ProfileId {
        ProfileId::new(1)
    }

    /// What a daemon says of the Work profile: `console` is `None` from one that predates the
    /// Console command.
    fn work_state(console: Option<&str>) -> ProfileState {
        ProfileState {
            profile: Profile {
                id: work(),
                name: "Work".to_owned(),
                folder: PathBuf::from("/home/sam/.claude-work"),
                credentials: CredentialSource::SignIn,
                harness: HarnessKind::ClaudeCode,
                program: None,
                model_server: None,
                model_server_login: ModelServerLogin::Placeholder,
            },
            sign_in: SignIn::NotSignedIn,
            sign_in_command: SUBSCRIPTION_COMMAND.to_owned(),
            console_sign_in_command: console.map(str::to_owned),
            login: None,
            spend: None,
            route: ClaudeRoute::Anthropic,
        }
    }

    /// The Work profile's sign-in step, with the subscription picked, on a daemon that gives
    /// both commands.
    #[component]
    fn WorkSignIn() -> Element {
        crate::connection::use_test_cockpit(|| {
            let mut state = cockpit_app::state::state_with(Vec::new());
            the_machine_mut(&mut state)
                .sign_ins
                .states
                .insert(work(), work_state(Some(CONSOLE_COMMAND)));
            state
        });
        rsx! {
            SignInCommand {
                machine: MACHINE,
                profile: work(),
                picked: Some(LoginKind::Subscription),
                onpick: |_| {},
            }
        }
    }

    /// Each login's command has its box, the one not picked hidden in the same place: a pick
    /// moves nothing below, and "Copied" stays with the command it copied.
    #[test]
    fn each_logins_command_has_its_own_box() {
        let mut dom = VirtualDom::new(WorkSignIn);
        let texts: Vec<String> = dom
            .rebuild_to_vec()
            .edits
            .into_iter()
            .filter_map(|edit| match edit {
                Mutation::CreateTextNode { value, .. } => Some(value),
                _ => None,
            })
            .collect();

        assert!(texts.iter().any(|text| text == SUBSCRIPTION_COMMAND));
        assert!(texts.iter().any(|text| text == CONSOLE_COMMAND));
    }

    /// `codex login` has no `--console`: the step gives no hint about adding it.
    #[test]
    fn a_codex_profiles_command_shows_without_the_console_hint() {
        let mut codex = work_state(None);
        codex.profile.harness = HarnessKind::Codex;
        codex.sign_in_command = "CODEX_HOME='/home/sam/.codex-work' codex login".to_owned();
        let mut sign_ins = SignIns::default();
        sign_ins.states.insert(work(), codex.clone());

        let commands = sign_in_commands(Some(&sign_ins), work());

        assert_eq!(
            commands,
            SignInCommands::OtherProgram(codex.sign_in_command)
        );
    }

    /// The machine has not listed its servers, and only Claude Code has a login to ask about.
    #[test]
    fn a_card_shows_no_empty_part() {
        let mut state = cockpit_app::state::state_with(Vec::new());
        let machine = the_machine_mut(&mut state);
        let mut claude = work_state(None);
        claude.sign_in = SignIn::SignedIn;
        claude.login = Some(LoginKind::Console);
        let mut codex = claude.profile.clone();
        codex.id = ProfileId::new(2);
        codex.harness = HarnessKind::Codex;
        codex.model_server = Some(ModelServerId::new(1));
        machine.profiles = vec![claude.profile.clone(), codex.clone()];
        machine.sign_ins.states.insert(work(), claude);
        let card = |id| card_data(&state, MACHINE, id, SystemTime::UNIX_EPOCH).unwrap();

        let (claude, codex) = (card(work()), card(codex.id));

        assert_eq!(claude.billing, Billing::Console);
        assert!(!claude.shows_spend(), "the daemon gave no spend");
        assert!(codex.has_server());
        assert!(!codex.shows_server_part());
    }

    /// Before the daemon tells a profile's commands, as after a connection, the step shows no
    /// hint about adding `--console` to a command it does not show. An older daemon's command
    /// comes alone, with that hint.
    #[test]
    fn the_commands_show_as_the_daemon_tells_them() {
        let mut sign_ins = SignIns::default();
        let unknown = sign_in_commands(Some(&sign_ins), work());
        sign_ins.states.insert(work(), work_state(None));
        let older = sign_in_commands(Some(&sign_ins), work());
        sign_ins
            .states
            .insert(work(), work_state(Some(CONSOLE_COMMAND)));
        let both = sign_in_commands(Some(&sign_ins), work());

        assert_eq!(unknown, SignInCommands::Unknown);
        assert_eq!(sign_in_commands(None, work()), SignInCommands::Unknown);
        assert_eq!(
            older,
            SignInCommands::Subscription(SUBSCRIPTION_COMMAND.to_owned())
        );
        assert_eq!(
            both,
            SignInCommands::Each(vec![
                (LoginKind::Subscription, SUBSCRIPTION_COMMAND.to_owned()),
                (LoginKind::Console, CONSOLE_COMMAND.to_owned()),
            ])
        );
    }
}
