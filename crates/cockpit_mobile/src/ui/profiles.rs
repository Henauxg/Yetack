//! The profiles of a machine with its model servers, a profile's page, and the question before a
//! profile is removed.

use cockpit_app::format;
use cockpit_app::machine::MachineId;
use cockpit_app::prefs::MAX_PROFILE_LETTERS;
use cockpit_app::state::model_servers::ServerSwitch;
use cockpit_app::state::profile_cards::{
    self, ADD_LABEL, CANNOT_RUN, COMMAND_NOTE, CardState, CardTone, KEY_NOT_READ, LIST_INTRO,
    OLDER_DAEMON, ProfileCard, SIGN_IN_AGAIN, SPEND_HELP, SignInCommands,
};
use cockpit_app::state::profiles::{self, Billing, ProfilesPage, ProfilesView};
use cockpit_app::state::{
    AppState, agent_badge, code_sign_in, machine_picker, model_servers, profile_copy,
    profile_usage, sign_in_card,
};
use cockpit_protocol::{HarnessKind, ProfileId, UsageWindow};
use dioxus::prelude::*;

use super::agent_menu::MenuRow;
use super::agents::AgentBadgeView;
use super::ask_sheet::Ask;
use super::fields::{SavedField, SwitchRow};
use super::icons::{HarnessLogo, Icon, IconKind};
use super::model_servers::{ServerList, ServerPart};
use super::parts::{self, AppBar, Button, ButtonKind, Empty, Lead, PageFold, TapButton};
use super::pickers::{ChoiceRow, Mark};
use super::presence::{use_last, use_presence};
use super::profile_order;
use super::projects::ColorDots;
use super::rows::use_rows;
use super::sign_in::{CheckAgain, SignInStatusRow, SignInSteps};
use crate::phone::{Clock, Phone};
use crate::phone_state::{Picker, Screen};

pub const REMOVE_TITLE: &str = "Remove the profile";
const KEY_LABEL: &str = "Use the API key from the environment";

/// The badge of a profile, as its agents have it.
pub fn profile_mark(state: &AppState, machine: MachineId, profile: ProfileId) -> Mark {
    agent_badge::of_profile(state, machine, profile).map_or(Mark::None, Mark::Profile)
}

/// The machine whose profiles the page is about.
pub fn use_machine(phone: Phone) -> Option<MachineId> {
    let machine = use_memo(move || {
        let state = phone.state.read();
        state.ui.pages.profiles().map(ProfilesPage::machine)
    });
    // The screen shows it as it leaves.
    use_last(machine())
}

#[component]
pub fn ProfileList() -> Element {
    let phone: Phone = use_context();
    let Some(machine) = use_machine(phone) else {
        return rsx! {};
    };
    let (ids, name, several_machines, has_menu) = {
        let state = phone.state.read();
        let known = state.machines.get(machine);
        (
            known.map_or_else(Vec::new, |_| profiles::ordered_ids(&state, machine)),
            known.map_or_else(String::new, |known| known.daemon.machine.clone()),
            state.machines.several(),
            profile_order::can_order(&state, machine) || profile_copy::is_offered(&state, machine),
        )
    };
    let is_empty = ids.is_empty();
    let groups = {
        let state = phone.state.read();
        profiles::by_program(ids, |&id| profiles::product(&state, machine, id))
    };
    rsx! {
        AppBar { title: "Profiles", lead: Lead::Back,
            if !is_empty {
                TapButton {
                    icon: IconKind::Plus,
                    label: ADD_LABEL,
                    onclick: move |()| phone.update_form(|own, state, drafts| {
                        own.open_add_profile(state, drafts);
                    }),
                }
            }
            if has_menu {
                TapButton {
                    icon: IconKind::More,
                    label: "Menu",
                    onclick: move |()| phone.change_phone(|own| own.picker = Some(Picker::Profiles)),
                }
            }
        }
        if several_machines {
            div { class: "filters",
                div { class: "filter-row",
                    button {
                        class: "pill",
                        aria_haspopup: "dialog",
                        onclick: move |_| phone.change_phone(|own| own.picker = Some(Picker::ProfilesMachine)),
                        span { class: "pill-label", "Machine" }
                        span { class: "pill-value", "{name}" }
                        Icon { kind: IconKind::ChevronDown, size: 13 }
                    }
                }
            }
        }
        main { class: "page-scroll",
            if is_empty {
                Empty { icon: IconKind::Person, title: "No profiles here", text: OLDER_DAEMON }
            } else {
                // A key counts on the root of a loop alone: another machine's cards show at once.
                for machine in [machine] {
                    div { key: "{machine.get()}", class: "profile-cards",
                        for (program , ids) in groups.clone() {
                            section { key: "{program.name()}",
                                h2 { class: "program",
                                    HarnessLogo { program }
                                    "{program.name()}"
                                }
                                ProfileCards { machine, ids }
                            }
                        }
                        ServerList { machine }
                        p { class: "form-hint", "{LIST_INTRO}" }
                    }
                }
            }
        }
    }
}

#[component]
fn ProfileCards(machine: MachineId, ids: Vec<ProfileId>) -> Element {
    let (drawn, first) = use_rows(&ids);
    rsx! {
        for id in drawn {
            ProfileCardView {
                key: "{id.get()}",
                machine,
                profile: id,
                listed: ids.contains(&id),
                instant: first,
            }
        }
    }
}

/// A profile's card, which folds away once the profile is removed.
#[component]
fn ProfileCardView(machine: MachineId, profile: ProfileId, listed: bool, instant: bool) -> Element {
    let phone: Phone = use_context();
    let Clock(now) = use_context();
    let drawn = use_hook(|| instant);
    let card = use_memo(move || {
        let state = phone.state.read();
        let card = profile_cards::card(&state, machine, profile, now())?;
        let badge = agent_badge::of_profile(&state, machine, profile);
        let spend = card
            .shows_spend()
            .then(|| profile_cards::spend_words(&state, machine, profile, now()))
            .flatten();
        Some((card, badge, spend))
    });
    let Some(shown) = use_presence(card().filter(|_| listed)) else {
        return rsx! {};
    };
    let class = parts::fold_class(&shown, drawn);
    let leaving = shown.leaving;
    let (card, badge, spend) = shown.value;
    let state = card.state();
    let aside = spend.map_or_else(
        || format::count(card.agents, "agent", "agents"),
        |spend| spend.short,
    );
    rsx! {
        div { class, inert: leaving.then_some(true),
            div { class: "fold-clip",
                article { class: "machine-card",
                    button {
                        class: "profile-head",
                        r#type: "button",
                        onclick: move |_| phone.update(|state, own| own.open_profile(state, profile)),
                        if let Some(badge) = badge {
                            AgentBadgeView { badge, big: true }
                        }
                        span { class: "choice-text",
                            span { class: "choice-name",
                                "{card.label.name}"
                                if profile.is_default() {
                                    span { class: "tag", "Default" }
                                }
                            }
                            span { class: "choice-sub mono ellipsis", "{card.folder}" }
                        }
                        span { class: "profile-state",
                            CardStateView { state }
                            span { class: "choice-sub", "{aside}" }
                        }
                        Icon { kind: IconKind::ChevronRight, size: 16 }
                    }
                    PageFold { open: card.billing == Billing::Plan,
                        PlanLines { machine, profile, short: true }
                    }
                    PageFold { open: card.billing == Billing::NotSignedIn,
                        p { class: "mc-note", "{CANNOT_RUN}" }
                    }
                }
            }
        }
    }
}

#[component]
pub fn CardStateView(state: CardState) -> Element {
    rsx! {
        span {
            class: match state.tone {
                CardTone::Plain | CardTone::Key => "signin",
                CardTone::Good => "signin ok",
                CardTone::Bad => "signin missing",
            },
            span { class: "status-dot", aria_hidden: true }
            span { class: "ellipsis", "{state.words}" }
        }
    }
}

/// How full the windows of the profile's plan are. `short`: on a card, which has no room to say
/// that there are none yet.
#[component]
fn PlanLines(machine: MachineId, profile: ProfileId, short: bool) -> Element {
    let phone: Phone = use_context();
    let Clock(now) = use_context();
    let (windows, harness) = {
        let state = phone.state.read();
        (
            profile_cards::plan_windows(&state, machine, profile),
            profiles::harness(&state, machine, profile),
        )
    };
    let lines: Vec<_> = windows
        .into_iter()
        .filter(|(window, _)| !short || *window != UsageWindow::Overage)
        .map(|(window, usage)| (window, profile_cards::window_fill(&usage, now())))
        .collect();
    if lines.is_empty() {
        return rsx! {
            if !short {
                p { class: "form-hint", "{profile_cards::unreported_plan(harness)}" }
            }
        };
    }
    rsx! {
        div { class: if short { "mc-lines" } else { "limits" },
            for (window , fill) in lines {
                div {
                    key: "{format::window_label(window)}",
                    class: if fill.near_limit { "load-line plan busy" } else { "load-line plan" },
                    span { class: "load-label", "{format::window_short_label(window)}" }
                    span { class: "bar",
                        span {
                            class: "bar-fill",
                            style: "transform: scaleX({f32::from(fill.percent.unwrap_or_default().min(100)) / 100.0})",
                        }
                    }
                    span { class: "load-figure", "{fill.short}" }
                }
            }
        }
    }
}

/// A part of a page, under a line that divides it from the part before. It unfolds and folds away.
#[component]
pub fn Section(
    #[props(default = true)] open: bool,
    title: Option<&'static str>,
    children: Element,
) -> Element {
    rsx! {
        PageFold { open,
            section { class: "profile-section",
                if let Some(title) = title {
                    h2 { "{title}" }
                }
                {children}
            }
        }
    }
}

#[component]
pub fn ProfilePage(machine: MachineId, profile: ProfileId) -> Element {
    let phone: Phone = use_context();
    let Clock(now) = use_context();
    let card = use_memo(move || {
        let state = phone.state.read();
        let card = profile_cards::card(&state, machine, profile, now())?;
        Some((card, agent_badge::of_profile(&state, machine, profile)))
    });
    let open = use_memo(move || {
        let phone = phone.phone.read();
        phone.screens.contains(&Screen::Profile(machine, profile))
    });
    let gone = card.read().is_none() && open();
    let mut waited = use_hook(|| CopyValue::new(false));
    // A removed profile's page leaves as it was.
    let Some((card, badge)) = use_last(card()).filter(|_| !gone) else {
        return rsx! {
            AppBar { title: "Profile", lead: Lead::Back }
            main { class: "page-scroll",
                Empty {
                    icon: IconKind::Info,
                    title: "The profile is gone",
                    text: "It was removed from its machine.",
                }
            }
        };
    };
    // The sign-in keeps its place at the top once done, under the finger that checks it.
    if card.billing == Billing::NotSignedIn {
        waited.set(true);
    }
    let signs_in_first = waited();
    let blocked = card.blocked.is_some();
    rsx! {
        AppBar {
            title: "{card.label.name}",
            lead: Lead::Back,
            mark: badge.map(|badge| rsx! {
                AgentBadgeView { badge, big: true }
            }),
        }
        main { class: "page-scroll",
            div { class: "form sections",
                if signs_in_first {
                    SignInSection { machine, profile, card: card.clone(), first: true }
                }
                Section { open: card.billing == Billing::Plan, title: "Plan limits",
                    PlanLines { machine, profile, short: false }
                    PlanFoot { machine, profile }
                }
                Section { open: card.shows_spend(), title: "Usage",
                    Spend { machine, profile }
                }
                Section {
                    Names { machine, profile, card: card.clone() }
                }
                if !signs_in_first {
                    SignInSection { machine, profile, card: card.clone(), first: false }
                }
                Section { open: card.shows_server_part(),
                    ProfileServer { machine, profile, card: card.clone() }
                }
                Section {
                    Button {
                        kind: ButtonKind::Danger,
                        disabled: blocked,
                        onclick: move |()| phone.change_phone(|own| {
                            own.picker = Some(Picker::RemoveProfile(machine, profile));
                        }),
                        "{REMOVE_TITLE}"
                    }
                    p { class: "form-hint", "{card.remove_note()}" }
                }
            }
        }
    }
}

/// When the plan's numbers date from, and their refresh.
#[component]
fn PlanFoot(machine: MachineId, profile: ProfileId) -> Element {
    let phone: Phone = use_context();
    let Clock(now) = use_context();
    let refresh = profile_cards::plan_refresh(&phone.state.read(), machine, profile, now());
    let failure = use_last(refresh.failure.clone());
    rsx! {
        PageFold { open: refresh.failure.is_some(),
            p { class: "form-error", role: "alert", {failure.unwrap_or_default()} }
        }
        div { class: "limits-foot",
            span { class: "form-hint", "{refresh.updated}" }
            Button {
                kind: ButtonKind::Plain,
                busy: refresh.running,
                onclick: move |()| phone.change(|state, _| profile_usage::refresh(state, machine, profile)),
                if !refresh.running {
                    Icon { kind: IconKind::Reconnect, size: 17 }
                }
                "Refresh"
            }
        }
    }
}

/// What a Console login's agents spent on the machine, and its reset.
#[component]
fn Spend(machine: MachineId, profile: ProfileId) -> Element {
    let phone: Phone = use_context();
    let Clock(now) = use_context();
    let words = profile_cards::spend_words(&phone.state.read(), machine, profile, now());
    let Some(words) = use_last(words) else {
        return rsx! {};
    };
    rsx! {
        div { class: "spend",
            span { class: "form-hint", "{words.place}" }
            span { class: "sum", "{words.sum}" }
            Button {
                kind: ButtonKind::Plain,
                onclick: move |()| phone.change(|_, _| profile_usage::reset_spend(machine, profile)),
                "Reset"
            }
        }
        p { class: "form-hint", "{SPEND_HELP}" }
    }
}

/// The profile's name, letters and color, and the command of a program of the ACP.
#[component]
fn Names(machine: MachineId, profile: ProfileId, card: ProfileCard) -> Element {
    let phone: Phone = use_context();
    rsx! {
        div { class: "field-row",
            SavedField {
                label: "Name",
                value: card.label.name,
                onsave: move |typed: String| phone.change(|state, _| {
                    profiles::rename_profile(state, machine, profile, &typed)
                }),
            }
            SavedField {
                label: "Letters",
                value: card.label.letters.as_str().to_owned(),
                max_length: MAX_PROFILE_LETTERS,
                at_once: true,
                onsave: move |typed: String| phone.update(|state, _| {
                    profiles::set_letters(state, machine, profile, &typed);
                }),
            }
        }
        div { class: "fl",
            span { class: "l", "Color" }
            ColorDots {
                chosen: card.label.color,
                onpick: move |color| phone.update(|state, _| {
                    profiles::set_color(state, machine, profile, color);
                }),
            }
        }
        if let Some(command) = card.command {
            SavedField {
                label: "Command",
                value: command,
                mono: true,
                hint: COMMAND_NOTE,
                onsave: move |typed: String| phone.change(|state, _| {
                    profiles::change_command(state, machine, profile, &typed)
                }),
            }
        }
    }
}

/// Whether the profile is signed in, how to sign in, and its key. `first`: the profile waited for
/// its first sign-in as its page opened, so the steps come before the rest.
#[component]
fn SignInSection(
    machine: MachineId,
    profile: ProfileId,
    card: ProfileCard,
    first: bool,
) -> Element {
    let phone: Phone = use_context();
    let Clock(now) = use_context();
    let (status, picked, has_steps) = {
        let state = phone.state.read();
        let status = sign_in_card::status(&state, machine, profile, now()).map(|mut status| {
            if status.detail.is_empty()
                && let Some(login) = profile_cards::signed_in_to(&state, machine, profile)
            {
                status.detail = login.to_owned();
            }
            status
        });
        let picked = match state.ui.pages.profiles() {
            Some(ProfilesPage::List(ProfilesView { login, .. })) => *login,
            _ => None,
        };
        let sign_ins = state.machines.get(machine).map(|known| &known.sign_ins);
        let commands = profile_cards::sign_in_commands(sign_ins, profile);
        (status, picked, commands != SignInCommands::Unknown)
    };
    let waits =
        use_memo(move || code_sign_in::shown(&phone.state.read(), machine, profile).is_some());
    let mut again = use_signal(|| *waits.peek());
    // The steps of a code that waits show on a page opened again, and go once the sign-in ends.
    use_effect(move || again.set(waits()));
    let missing = card.billing == Billing::NotSignedIn;
    let steps = rsx! {
        PageFold { open: has_steps && (missing || again()),
            SignInSteps { machine, profile, picked }
        }
    };
    let uses_environment = card.uses_environment;
    rsx! {
        Section {
            open: !card.has_server(),
            title: Some(if first { "Sign in" } else { "Sign-in" }),
            PageFold { open: !uses_environment,
                div { class: "signin-part",
                    if first {
                        {steps.clone()}
                    }
                    if let Some(status) = status {
                        SignInStatusRow { machine, status }
                    }
                    if !first {
                        {steps}
                    }
                    if has_steps && !missing {
                        Button { kind: ButtonKind::Plain, onclick: move |()| again.toggle(),
                            if again() { "Keep this login" } else { "{SIGN_IN_AGAIN}" }
                        }
                    }
                }
            }
            KeyPart {
                machine,
                harness: card.harness(),
                uses: uses_environment,
                note: card.environment_note(),
                onchange: move |uses| phone.change(|_, _| {
                    profiles::set_environment_credentials(machine, profile, uses)
                }),
            }
        }
    }
}

/// Whether the profile takes its key from the daemon's environment, and once it does, whether the
/// environment has one.
#[component]
pub fn KeyPart(
    machine: MachineId,
    harness: HarnessKind,
    uses: bool,
    note: String,
    onchange: EventHandler<bool>,
) -> Element {
    let phone: Phone = use_context();
    let status = profile_cards::key_status(&phone.state.read(), machine, harness);
    rsx! {
        SwitchRow { label: KEY_LABEL, hint: note, on: uses, onclick: move |()| onchange.call(!uses) }
        PageFold { open: uses,
            if let Some(status) = status {
                div { class: if status.is_set { "signin-status signed" } else { "signin-status missing" },
                    span { class: "status-dot", aria_hidden: true }
                    span { class: "signin-words", span { class: "signin-state", "{status.words}" } }
                    CheckAgain { machine, checking: status.checking }
                }
                p { class: "form-hint", "{KEY_NOT_READ}" }
            } else {
                p { class: "form-hint", {profile_cards::set_the_key(harness)} }
            }
        }
    }
}

/// The model server of the profile.
#[component]
fn ProfileServer(machine: MachineId, profile: ProfileId, card: ProfileCard) -> Element {
    let phone: Phone = use_context();
    let switch = ServerSwitch::of_card(&phone.state.read(), machine, profile);
    rsx! {
        ServerPart {
            machine,
            harness: card.harness(),
            switch: card.servers_offered.then_some(switch),
            login: card.shows_login_choice().then_some(card.server_login),
            onswitch: move |()| phone.change(|state, own| {
                let sent = model_servers::turn_card_switch(state, machine, profile);
                own.follow_profiles(state);
                sent
            }),
            onlogin: move |login| phone.change(|_, _| model_servers::set_login(machine, profile, login)),
        }
    }
}

/// What the list's menu offers beside "Add a profile".
#[component]
pub fn ProfilesMenu() -> Element {
    let phone: Phone = use_context();
    let Some(machine) = use_machine(phone) else {
        return rsx! {};
    };
    let (orders, copies) = {
        let state = phone.state.read();
        (
            profile_order::can_order(&state, machine),
            profile_copy::is_offered(&state, machine),
        )
    };
    rsx! {
        if orders {
            MenuRow {
                icon: IconKind::Order,
                label: "Change the order",
                onclick: move |()| phone.open(Screen::ProfileOrder),
            }
        }
        if copies {
            MenuRow {
                icon: IconKind::Copy,
                label: profile_copy::OPEN_LABEL,
                onclick: move |()| phone.update(|state, own| own.open_copy_profiles(state)),
            }
        }
    }
}

/// The rows of the machine's menu.
#[component]
pub fn ProfilesMachines() -> Element {
    let phone: Phone = use_context();
    let shown = use_machine(phone);
    let options: Vec<_> = {
        let state = phone.state.read();
        let options = machine_picker::all_options(&state).into_iter();
        options
            .map(|option| {
                let known = state.machines.get(option.machine);
                let count = known.map_or(0, |known| known.profiles.len());
                let aside = option.blocked.or(option.note).map_or_else(
                    || format::count(count, "profile", "profiles"),
                    str::to_owned,
                );
                (option, aside)
            })
            .collect()
    };
    rsx! {
        for (option , aside) in options {
            ChoiceRow {
                key: "{option.machine.get()}",
                name: option.name.name,
                mark: Mark::Server,
                aside,
                disabled: option.blocked.is_some(),
                chosen: Some(option.machine) == shown,
                onclick: move |()| phone.update(|state, own| {
                    own.pick_profiles_machine(state, option.machine);
                }),
            }
        }
    }
}

#[component]
pub fn AskRemoveProfile(machine: MachineId, profile: ProfileId) -> Element {
    let phone: Phone = use_context();
    let Clock(now) = use_context();
    let question = use_memo(move || {
        let card = profile_cards::card(&phone.state.read(), machine, profile, now())?;
        Some(card.remove_question())
    });
    rsx! {
        Ask {
            title: REMOVE_TITLE,
            question: question(),
            does: "Remove",
            onconfirm: move |()| phone.change(|state, own| own.remove_profile(state, machine, profile)),
        }
    }
}
