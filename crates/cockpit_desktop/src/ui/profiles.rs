//! The profiles' views: the tag that names an agent's profile, the new agent page's
//! profile picker, the "Profiles" and "Add a profile" pages, the plan card's profiles, and the
//! card of an agent whose profile is not signed in.

use std::time::SystemTime;

use cockpit_app::format;
use cockpit_app::machine::MachineId;
use cockpit_app::path_style::{self, PathStyle};
use cockpit_app::prefs::ProfileColor;
use cockpit_app::state::pages::{self, PageKey};
use cockpit_app::state::profile_usage::{self, UsageRefresh};
use cockpit_app::state::profiles::{
    self, AddProfileForm, Billing, CardUsage, ChoiceDetail, ProfileChoice, ProfileLabel,
    ProfilesPage, ProfilesView, RemoveBlock, SignIns,
};
use cockpit_app::state::sign_in_card::{self, Emphasis, StatusTone, TextPart};
use cockpit_app::state::{AppState, actions, machine_picker, profile_copy};
use cockpit_daemon::{API_KEY_ENV, AUTH_TOKEN_ENV, CLAUDE_CONFIG_DIR_ENV};
use cockpit_protocol::{
    AgentId, CONSOLE_LOGIN_FLAG, CredentialSource, EnvironmentCredentials, LoginKind, ProfileId,
    SignIn, UsageWindow, WindowUsage,
};
use dioxus::prelude::*;
use strum::VariantArray;

use crate::connection::{Clock, Cockpit};
use crate::ui::code::{CopyButton, CopyLook};
use crate::ui::field_help::HelpMark;
use crate::ui::icons::{Icon, IconKind};
use crate::ui::machine_picker::MachinePicker;
use crate::ui::presence::{Presence, use_presence};
use crate::ui::profile_copy::CopyProfilesPage;
use crate::{bridge, local};

/// The add page's fields, which the page's script fills.
const ADD_NAME_FIELD_ID: &str = "add-profile-name";
const ADD_FOLDER_FIELD_ID: &str = "add-profile-folder";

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

/// The profile's first letter in its color, where a line has no room for its name: on a sidebar
/// row. The name shows on hover.
#[component]
pub fn ProfileLetter(label: ProfileLabel) -> Element {
    rsx! {
        span {
            class: "acct-letter",
            style: color_style(label.color),
            title: "Profile: {label.name}",
            span { aria_hidden: true, "{first_letter(&label.name)}" }
            span { class: "visually-hidden", "Profile: {label.name}" }
        }
    }
}

/// The first letter of `name`, in capitals. A letter whose capital is two letters keeps both.
fn first_letter(name: &str) -> String {
    name.chars().take(1).flat_map(char::to_uppercase).collect()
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
    let label = profiles::label_of(&cockpit.state.read(), machine, profile);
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
    rsx! {
        div {
            class: "popover menu form-menu profile-menu",
            onclick: move |event| event.stop_propagation(),
            span { class: "menu-title", "{title}" }
            for choice in choices {
                ProfileItem { key: "{choice.label.id.get()}", chosen: choice.label.id == profile, choice, on_pick }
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
                span { class: "acct-item-detail", {choice_detail(choice.detail)} }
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

fn choice_detail(detail: ChoiceDetail) -> Element {
    match detail {
        ChoiceDetail::Console => rsx! { "API billing (Console), billed per token" },
        ChoiceDetail::Environment => {
            rsx! { "API key or token from the environment, no plan limits" }
        }
        ChoiceDetail::NotSignedIn => rsx! {
            span { class: "warn", "{sign_in_card::NOT_SIGNED_IN}" }
        },
        ChoiceDetail::Provider(route) => rsx! {
            "{format::route_label(route)}, no Claude login needed"
        },
        ChoiceDetail::Plan {
            five_hour,
            seven_day,
        } => {
            let near = five_hour.is_some_and(|percent| percent >= format::CLOSE_TO_LIMIT_PERCENT);
            let five = percent_text(five_hour);
            let seven = percent_text(seven_day);
            rsx! {
                "Subscription · "
                span { class: if near { "warn" } else { "" }, "5-hour {five}" }
                " · 7-day {seven}"
            }
        }
    }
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
    let (label, billing, windows) = {
        let state = cockpit.state.read();
        let Some(label) = profiles::label_of(&state, machine, profile) else {
            return rsx! {};
        };
        let billing = profiles::billing(&state, machine, profile);
        (label, billing, plan_windows(&state, machine, profile))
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
                }
            }
            match billing {
                Billing::Console => rsx! { SpendLines { machine, profile } },
                Billing::Environment => rsx! {
                    span { class: "muted small", "No plan limits: Claude bills the API key or token per token." }
                },
                Billing::Provider(_) => rsx! {
                    span { class: "muted small", "No plan limits: the provider bills its use. The profile's settings.json chooses it." }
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
                        span { class: "muted small", "{UNREPORTED_PLAN}" }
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

/// What a plan says before Claude Code reported its usage.
const UNREPORTED_PLAN: &str = "Claude Code has not reported this plan's usage yet.";

/// A plan's refresh, which says when Claude Code last reported its usage: "Updated 34 min ago".
/// While the refresh runs, it shows a spinner and "Refreshing".
#[component]
pub fn RefreshChip(machine: MachineId, profile: ProfileId) -> Element {
    let cockpit: Cockpit = use_context();
    let Clock(now) = use_context::<Clock>();
    let (running, updated_at) = {
        let state = cockpit.state.read();
        let running =
            profile_usage::refresh_state(&state, machine, profile) == Some(&UsageRefresh::Running);
        let updated_at =
            profiles::plan_usage(&state, machine, profile).and_then(profiles::updated_at);
        (running, updated_at)
    };
    let updated = updated_at.map_or_else(
        || "Not updated yet".to_owned(),
        |moment| format!("Updated {}", format::ago_in_sentence(moment, now())),
    );
    rsx! {
        button {
            class: "outline-chip",
            aria_busy: running,
            title: if running { "Reading this plan's usage from Claude Code" } else { "Refresh this plan's usage" },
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
    /// A command for each kind of login, in the order of the choice.
    Each(Vec<(LoginKind, String)>),
}

fn sign_in_commands(sign_ins: Option<&SignIns>, profile: ProfileId) -> SignInCommands {
    let Some(sign_ins) = sign_ins else {
        return SignInCommands::Unknown;
    };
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

/// Whether the profile takes its credentials from the daemon's environment, and what it means:
/// under the box, or in the line's tooltip behind a "?" when `note_in_tooltip`.
#[component]
fn EnvironmentChoice(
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
                    code { "{API_KEY_ENV}" }
                    ", "
                    code { "{AUTH_TOKEN_ENV}" }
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
        "Each profile has its own sign-in, Claude Code settings and plan limits. An agent keeps the profile it started with. Add a second profile to pick one for each agent."
    } else {
        "Each profile has its own sign-in, Claude Code settings and plan limits. An agent keeps the profile it started with. Drag a profile, or press Alt+Up or Alt+Down on it, to change its place: the plan card and the profile menus follow this order."
    };
    let older_daemon = ids.is_empty();
    let other_machines = !machines.is_empty();
    let menu_open = view.machine_menu;
    let close = move |_| cockpit.update(|state| pages::close(state, PageKey::Profiles));
    let close_menu = move || {
        if menu_open {
            cockpit.update(profiles::close_machine_menu);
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
                // An open dropdown would stay behind.
                onscroll: move |_| close_menu(),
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
                    for id in ids {
                        ProfileCard { key: "{id.get()}", machine, profile: id, open: view.expanded == Some(id), picked: view.login }
                    }
                }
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
    folder: String,
    uses_environment: bool,
    billing: Billing,
    sign_in: Option<SignIn>,
    agents: usize,
    blocked: Option<RemoveBlock>,
    machine: String,
    /// The short note of usage in the head.
    usage: Option<CardUsage>,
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
        folder: path_style::shown(&profile.folder),
        uses_environment: profile.credentials == CredentialSource::Environment,
        billing: profiles::billing(state, machine, id),
        sign_in: known.sign_ins.sign_in(id),
        agents: profiles::agent_count(state, machine, id),
        blocked: profiles::remove_block(state, machine, id),
        machine: known.daemon.machine.clone(),
        usage: profiles::card_usage(state, machine, id, now),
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
    let Some(data) = card_data(&cockpit.state.read(), machine, profile, now()) else {
        return rsx! {};
    };
    let agents = format::count(data.agents, "agent", "agents");
    let (state_class, state_text) = match (data.billing, data.sign_in) {
        (Billing::Environment, _) => ("acct-card-state key", "API key"),
        (Billing::Provider(route), _) => ("acct-card-state key", format::route_short_label(route)),
        (_, Some(SignIn::NotSignedIn)) => ("acct-card-state missing", sign_in_card::NOT_SIGNED_IN),
        (_, Some(SignIn::SignedIn)) => ("acct-card-state ok", sign_in_card::SIGNED_IN),
        (_, Some(SignIn::Unknown)) => ("acct-card-state", sign_in_card::CANNOT_TELL),
        (_, None) => ("acct-card-state", sign_in_card::CHECKING),
    };
    let name = data.label.name.clone();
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
                span { class: state_class,
                    span { class: "status-dot", aria_hidden: true }
                    "{state_text}"
                }
                span { class: "acct-card-agents", "{agents}" }
                span { class: if open { "chevron open" } else { "chevron" },
                    Icon { kind: IconKind::ChevronRight, size: 14 }
                }
            }
            if open {
                div { class: "acct-card-body",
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
                        div { class: "field-group",
                            span { class: "field-label", "Color" }
                            Swatches {
                                chosen: data.label.color,
                                onpick: move |color| cockpit.update(|state| profiles::set_color(state, machine, profile, color)),
                            }
                        }
                    }
                    EnvironmentChoice {
                        uses: data.uses_environment,
                        note_in_tooltip: true,
                        note: if data.uses_environment {
                            "On: its agents bill the API key or token per token. A change applies to the agents it starts from now on.".to_owned()
                        } else {
                            format!("Off: its agents use its sign-in, without {API_KEY_ENV} or {AUTH_TOKEN_ENV}. A change applies to the agents it starts from now on.")
                        },
                        onchange: move |uses| cockpit.change(|_| profiles::set_environment_credentials(machine, profile, uses)),
                    }
                    match data.billing {
                        Billing::Console => rsx! { CardSpend { machine, profile } },
                        Billing::Plan => rsx! { CardPlan { machine, profile } },
                        Billing::Environment | Billing::NotSignedIn | Billing::Provider(_) => rsx! {},
                    }
                    if !data.uses_environment {
                        div { class: "field-group",
                            span { class: "field-label", "Sign in again, or to another login, in a terminal on {data.machine}" }
                            SignInCommand {
                                machine,
                                profile,
                                picked,
                                onpick: move |kind| cockpit.update(|state| profiles::pick_card_login(state, kind)),
                            }
                            SignInStatus { machine, profile }
                        }
                    }
                    div { class: "acct-card-actions",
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
    let windows = plan_windows(&cockpit.state.read(), machine, profile);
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
                    span { class: "hint", "{UNREPORTED_PLAN}" }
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
    let (name, folder) = {
        let drafts = cockpit.drafts.read();
        let draft = &drafts.add_profile;
        (draft.name.clone(), draft.folder.clone())
    };
    // The fields start from the drafts, then follow the keyboard alone.
    let name_seed = use_hook(|| name.clone());
    let folder_seed = use_hook(|| folder.clone());
    let (machine, key_is_set, added, windows, proposes) = {
        let state = cockpit.state.read();
        let added = form.added.and_then(|id| {
            card_data(&state, form.machine, id, SystemTime::now()).map(|data| (id, data))
        });
        let known = state
            .machines
            .get(form.machine)
            .unwrap_or(local::this(&state));
        (
            known.daemon.machine.clone(),
            known.sign_ins.environment_credentials == EnvironmentCredentials::Set,
            added,
            known.daemon.path_style() == PathStyle::Windows,
            profiles::proposed_folder(&state, form.machine, "").is_some(),
        )
    };
    let folder_placeholder = if proposes {
        "The profile's folder"
    } else {
        "Leave empty for .claude-<name> in the home folder"
    };
    let can_add = !name.trim().is_empty() && !form.adding && form.added.is_none();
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
    let key_note = if uses_environment {
        format!(
            "On: this profile's agents get {API_KEY_ENV} and {AUTH_TOKEN_ENV} from the daemon's environment, and Claude bills the key or token per token. No sign-in is needed."
        )
    } else {
        format!(
            "Off: this profile's agents use its sign-in. The app removes {API_KEY_ENV} and {AUTH_TOKEN_ENV} from their environment, so a subscription is never billed to an API key or token by accident."
        )
    };
    let shell = if windows { "PowerShell" } else { "a terminal" };
    rsx! {
        div {
            class: "page-form add-profile",
            role: "region",
            aria_label: "Add a profile",
            div { class: "page-head",
                h2 { "Add a profile" }
            }
            div { class: "page-body",
                div { class: "step-title", span { class: "step-number", "1" } "The profile" }
                if let Some((_, data)) = &added {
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
                        span { class: "hint",
                            "Claude Code keeps this profile's sign-in, settings and sessions here ("
                            span { class: "mono", "{CLAUDE_CONFIG_DIR_ENV}" }
                            "). A folder you already use keeps its sign-in."
                        }
                    }
                    EnvironmentChoice {
                        uses: uses_environment,
                        note: key_note,
                        onchange: move |uses| cockpit.update(|state| profiles::with_add_form(state, |form| form.use_environment = uses)),
                    }
                    if let Some(error) = &form.error {
                        span { class: "form-error", role: "alert", "{error}" }
                    }
                }
                div { class: "sep" }
                if uses_environment {
                    div { class: "step-title", span { class: "step-number", "2" } "API key or token" }
                    div { class: if key_is_set { "signin-status signed ok" } else { "signin-status missing" },
                        span { class: "status-dot", aria_hidden: true }
                        span { class: "signin-state",
                            if key_is_set {
                                "{API_KEY_ENV} or {AUTH_TOKEN_ENV} is set on {machine}"
                            } else {
                                "Neither {API_KEY_ENV} nor {AUTH_TOKEN_ENV} is set on {machine}"
                            }
                        }
                        span { class: "spacer" }
                        CheckAgain {
                            machine: form.machine,
                            checking: cockpit.state.read().machines.get(form.machine).is_some_and(|known| known.sign_ins.checking),
                        }
                    }
                    span { class: "hint",
                        "The app only checks whether the variables are set in the daemon's environment. It never reads, shows or stores the key or token."
                    }
                } else {
                    div { class: "step-title", span { class: "step-number", "2" } "Sign in" }
                    if let Some((id, _)) = added {
                        span { class: "page-note",
                            "Run this in {shell} on "
                            b { "{machine}" }
                            ". Claude Code opens the sign-in page, and exits once you are signed in."
                        }
                        SignInCommand {
                            machine: form.machine,
                            profile: id,
                            picked: form.login,
                            onpick: move |kind| cockpit.update(|state| profiles::with_add_form(state, |form| form.login = Some(kind))),
                        }
                        span { class: "hint", "The sign-in stays in the profile's folder: the app never sees or stores a key." }
                        SignInStatus { machine: form.machine, profile: id }
                    } else {
                        span { class: "hint", "The command that signs in shows here once the profile is added." }
                    }
                }
            }
            div { class: "page-footer row",
                span { class: "hint",
                    if form.added.is_none() && !uses_environment {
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
            if !card.refused && let Some(command) = card.command.clone() {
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
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use cockpit_app::state::fixtures::{MACHINE, the_machine_mut};
    use cockpit_protocol::{ClaudeRoute, HarnessKind, Profile, ProfileState};
    use dioxus::dioxus_core::Mutation;

    use super::*;

    #[test]
    fn a_profiles_letter_is_its_first_one_in_capitals() {
        let letters: Vec<String> = ["work", "Élan", "ßeta", ""]
            .into_iter()
            .map(first_letter)
            .collect();

        assert_eq!(letters, ["W", "É", "SS", ""]);
    }

    #[test]
    fn the_shared_help_names_the_daemons_variables() {
        assert!(sign_in_card::REFUSED_HELP.contains(API_KEY_ENV));
        assert!(sign_in_card::REFUSED_HELP.contains(AUTH_TOKEN_ENV));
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
