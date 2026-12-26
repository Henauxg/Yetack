//! The model servers: their list under the profiles, a server's page, "Add a model server", and the
//! server that a profile picks.

use std::time::SystemTime;

use cockpit_app::format;
use cockpit_app::machine::MachineId;
use cockpit_app::state::model_servers::{
    self, ADD_LABEL, ADDRESS_EXAMPLE, ADDRESS_HINT, ANOTHER_COMPUTER_NOTE, AddServerForm,
    IDLE_LABEL, LOGIN_LABEL, LOGIN_OFF_NOTE, LOGIN_ON_NOTE, NAME_EXAMPLE, PICK_LABEL, SERVERS_HELP,
    START_EXAMPLE, START_HINT, STOP_EXAMPLE, STOP_HINT, SWITCH_LABEL, ServerChange, ServerSwitch,
    StateWords, Tone,
};
use cockpit_app::state::profile_cards::NO_SERVER_YET;
use cockpit_app::state::profiles::ProfilesPage;
use cockpit_app::state::{AppState, Outgoing};
use cockpit_protocol::{
    HarnessKind, ModelServerId, ModelServerLogin, ModelServerSettings, ModelServerState,
};
use dioxus::prelude::*;

use super::agent_menu::MenuRow;
use super::ask_sheet::Ask;
use super::fields::{DraftField, PickField, SavedField, SwitchRow};
use super::icons::{Icon, IconKind};
use super::parts::{self, AppBar, Button, ButtonKind, Callout, CalloutTone, Empty, Lead, PageFold};
use super::pickers::{ChoiceRow, Mark, MarkView};
use super::presence::{use_last, use_presence};
use super::rows::use_rows;
use crate::phone::{Clock, Phone};
use crate::phone_state::{Picker, Screen};

pub const TITLE: &str = "Model server";
pub const REMOVE_TITLE: &str = "Remove the server";
const NAME_FIELD_ID: &str = "add-server-name";

/// What a server's card and its page show.
#[derive(Debug, Clone, PartialEq)]
struct ServerView {
    settings: ModelServerSettings,
    words: StateWords,
    users: usize,
    blocked: Option<String>,
    can_start: bool,
    can_stop: bool,
    /// What the start command printed, once it failed.
    output: String,
}

impl ServerView {
    fn of(
        state: &AppState,
        machine: MachineId,
        server: ModelServerId,
        now: SystemTime,
    ) -> Option<Self> {
        let status = model_servers::server(state, machine, server)?;
        let users = model_servers::users(state, machine, server);
        Some(Self {
            settings: status.server.settings.clone(),
            words: model_servers::state_words(status, users, now),
            users,
            blocked: model_servers::remove_block(state, machine, status),
            can_start: model_servers::can_start(status),
            can_stop: model_servers::can_stop(status),
            output: match &status.state {
                ModelServerState::Failed(failure) => failure.output.clone(),
                _ => String::new(),
            },
        })
    }
}

fn open_add(phone: Phone) {
    phone.update_form(|own, state, drafts| own.open_add_model_server(state, drafts));
}

/// The machine's model servers, under its profiles.
#[component]
pub fn ServerList(machine: MachineId) -> Element {
    let phone: Phone = use_context();
    let ids: Option<Vec<ModelServerId>> = {
        let state = phone.state.read();
        let servers = model_servers::servers(&state, machine).iter();
        model_servers::offered(&state, machine)
            .then(|| servers.map(|status| status.server.id).collect())
    };
    let (drawn, first) = use_rows(ids.as_deref().unwrap_or_default());
    let Some(ids) = ids else {
        return rsx! {};
    };
    rsx! {
        section {
            div { class: "section-head",
                h2 { class: "program", "Model servers" }
                Button { kind: ButtonKind::Quiet, onclick: move |()| open_add(phone),
                    Icon { kind: IconKind::Plus, size: 16 }
                    "Add"
                }
            }
            PageFold { open: ids.is_empty(),
                p { class: "form-hint", "{NO_SERVER_YET}" }
            }
            for id in drawn {
                ServerCard {
                    key: "{id.get()}",
                    machine,
                    server: id,
                    listed: ids.contains(&id),
                    instant: first,
                }
            }
        }
    }
}

#[component]
fn ServerCard(machine: MachineId, server: ModelServerId, listed: bool, instant: bool) -> Element {
    let phone: Phone = use_context();
    let Clock(now) = use_context();
    let drawn = use_hook(|| instant);
    let view = use_memo(move || ServerView::of(&phone.state.read(), machine, server, now()));
    let Some(shown) = use_presence(view().filter(|_| listed)) else {
        return rsx! {};
    };
    let class = parts::fold_class(&shown, drawn);
    let leaving = shown.leaving;
    let view = shown.value;
    let place = view.settings.ready_address.place();
    let failed = view.words.tone == Tone::Bad;
    let detail = view.words.detail.clone();
    rsx! {
        div { class, inert: leaving.then_some(true),
            div { class: "fold-clip",
                article { class: "machine-card",
                    button {
                        class: "profile-head",
                        r#type: "button",
                        onclick: move |_| phone.update(|state, own| own.open_listed_server(state, server)),
                        span { class: "server-mark", Icon { kind: IconKind::Server, size: 15 } }
                        span { class: "choice-text",
                            span { class: "choice-name", "{view.settings.name}" }
                            span { class: "choice-sub mono ellipsis", "{place}" }
                        }
                        span { class: "profile-state",
                            span {
                                class: match view.words.tone {
                                    Tone::Quiet => "signin",
                                    Tone::Working => "signin working",
                                    Tone::Good => "signin ok",
                                    Tone::Bad => "signin missing",
                                },
                                span { class: "status-dot", aria_hidden: true }
                                "{view.words.word}"
                            }
                            span { class: "choice-sub", {format::count(view.users, "profile", "profiles")} }
                        }
                        Icon { kind: IconKind::ChevronRight, size: 16 }
                    }
                    PageFold { open: failed,
                        p { class: "mc-note", "{detail}" }
                    }
                }
            }
        }
    }
}

#[component]
pub fn ModelServerPage(machine: MachineId, server: ModelServerId) -> Element {
    let phone: Phone = use_context();
    let Clock(now) = use_context();
    let view = use_memo(move || ServerView::of(&phone.state.read(), machine, server, now()));
    let open = use_memo(move || {
        let phone = phone.phone.read();
        phone
            .screens
            .contains(&Screen::ModelServer(machine, server))
    });
    let gone = view.read().is_none() && open();
    // A removed server's page leaves as it was.
    let Some(view) = use_last(view()).filter(|_| !gone) else {
        return rsx! {
            AppBar { title: TITLE, lead: Lead::Back }
            main { class: "page-scroll",
                Empty {
                    icon: IconKind::Info,
                    title: "The model server is gone",
                    text: "It was removed from its machine.",
                }
            }
        };
    };
    rsx! {
        AppBar { title: "{view.settings.name}", lead: Lead::Back }
        main { class: "page-scroll",
            div { class: "form",
                ServerState { machine, server, view: view.clone() }
                PageFold { open: !view.output.is_empty(),
                    pre { class: "model-output mono", "{view.output}" }
                }
                ServerFields { machine, server, settings: view.settings.clone() }
                Button {
                    kind: ButtonKind::Danger,
                    disabled: view.blocked.is_some(),
                    onclick: move |()| phone.change_phone(|own| {
                        own.picker = Some(Picker::RemoveModelServer(machine, server));
                    }),
                    "{REMOVE_TITLE}"
                }
                if let Some(blocked) = &view.blocked {
                    p { class: "form-hint", "{blocked}" }
                }
            }
        }
    }
}

/// What the server does, and its start or its stop.
#[component]
fn ServerState(machine: MachineId, server: ModelServerId, view: ServerView) -> Element {
    let phone: Phone = use_context();
    let StateWords { tone, word, detail } = view.words;
    let act = move |act: fn(MachineId, ModelServerId) -> Vec<Outgoing>| {
        // A command typed counts for the start that follows it.
        phone.save_field();
        phone.change(|_, _| act(machine, server));
    };
    rsx! {
        div {
            class: match tone {
                Tone::Quiet => "signin-status",
                Tone::Working => "signin-status working",
                Tone::Good => "signin-status signed",
                Tone::Bad => "signin-status missing",
            },
            span { class: "status-dot", aria_hidden: true }
            span { class: "signin-words",
                span { class: "signin-state", role: "status", "{word}" }
                if !detail.is_empty() {
                    span { class: "signin-detail", "{detail}" }
                }
            }
            if view.can_start {
                Button { kind: ButtonKind::Plain, onclick: move |()| act(model_servers::start),
                    Icon { kind: IconKind::Power, size: 17 }
                    "Start now"
                }
            }
            if view.can_stop {
                Button { kind: ButtonKind::Plain, onclick: move |()| act(model_servers::stop),
                    Icon { kind: IconKind::Power, size: 17 }
                    "Stop now"
                }
            }
        }
    }
}

/// The settings of a server that exists: each is saved as its field is left.
#[component]
fn ServerFields(
    machine: MachineId,
    server: ModelServerId,
    settings: ModelServerSettings,
) -> Element {
    let phone: Phone = use_context();
    let save = move |change: ServerChange| {
        phone.change(|state, _| model_servers::change(state, machine, server, change));
    };
    let stop = settings.stop.as_ref();
    let stop = stop.map_or_else(String::new, |command| command.text().to_owned());
    rsx! {
        SavedField {
            label: "Name",
            value: settings.name.clone(),
            onsave: move |typed| save(ServerChange::Name(typed)),
        }
        SavedField {
            label: "Start command",
            mono: true,
            value: settings.start.text().to_owned(),
            hint: START_HINT,
            onsave: move |typed| save(ServerChange::Start(typed)),
        }
        SavedField {
            label: "Ready address",
            mono: true,
            value: settings.ready_address.as_str().to_owned(),
            hint: ADDRESS_HINT,
            onsave: move |typed| save(ServerChange::ReadyAddress(typed)),
        }
        PageFold { open: !settings.ready_address.is_local(),
            p { class: "form-hint", "{ANOTHER_COMPUTER_NOTE}" }
        }
        SavedField {
            label: "Stop command",
            mono: true,
            value: stop,
            placeholder: "None",
            hint: STOP_HINT,
            onsave: move |typed| save(ServerChange::Stop(typed)),
        }
        IdleChoice {
            picked: settings.idle_minutes,
            onpick: move |minutes| save(ServerChange::Idle(minutes)),
        }
    }
}

#[component]
fn IdleChoice(picked: Option<u32>, onpick: EventHandler<Option<u32>>) -> Element {
    rsx! {
        div { class: "fl",
            span { class: "l", "{IDLE_LABEL}" }
            div { class: "segmented idle-choice", role: "group", aria_label: IDLE_LABEL,
                for choice in model_servers::idle_choices(picked) {
                    button {
                        key: "{choice:?}",
                        class: if choice == picked { "segment chosen" } else { "segment" },
                        r#type: "button",
                        aria_pressed: choice == picked,
                        onclick: move |_| onpick.call(choice),
                        {model_servers::idle_label(choice)}
                    }
                }
            }
        }
    }
}

#[component]
pub fn AddModelServer() -> Element {
    let phone: Phone = use_context();
    let form = use_memo(move || match phone.state.read().ui.pages.profiles() {
        Some(ProfilesPage::Server(form)) => Some(form.clone()),
        _ => None,
    });
    // The form closes once the server is added, and the screen shows it as it leaves.
    let Some(form) = use_last(form()) else {
        return rsx! {};
    };
    rsx! {
        AddServerFields { form }
    }
}

#[component]
fn AddServerFields(form: AddServerForm) -> Element {
    let phone: Phone = use_context();
    let seed = use_hook(|| phone.drafts.peek().add_server.clone());
    let (can_add, elsewhere) = {
        let draft = &phone.drafts.read().add_server;
        (
            model_servers::can_add(&form, draft),
            model_servers::is_elsewhere(&draft.ready_address),
        )
    };
    let mut drafts = phone.drafts;
    rsx! {
        AppBar { title: "Add a model server", lead: Lead::Close }
        main { class: "page-scroll",
            div {
                class: if form.adding { "form resting" } else { "form" },
                inert: form.adding.then_some(true),
                p { class: "form-hint", "{SERVERS_HELP}" }
                DraftField {
                    label: "Name",
                    id: NAME_FIELD_ID,
                    seed: seed.name.clone(),
                    placeholder: NAME_EXAMPLE,
                    focus: true,
                    oninput: move |typed| drafts.write().add_server.name = typed,
                }
                DraftField {
                    label: "Start command",
                    seed: seed.start.clone(),
                    mono: true,
                    placeholder: START_EXAMPLE,
                    oninput: move |typed| drafts.write().add_server.start = typed,
                }
                p { class: "form-hint", "{START_HINT}" }
                DraftField {
                    label: "Ready address",
                    seed: seed.ready_address.clone(),
                    mono: true,
                    placeholder: ADDRESS_EXAMPLE,
                    oninput: move |typed| drafts.write().add_server.ready_address = typed,
                }
                p { class: "form-hint", "{ADDRESS_HINT}" }
                PageFold { open: elsewhere,
                    p { class: "form-hint", "{ANOTHER_COMPUTER_NOTE}" }
                }
                DraftField {
                    label: "Stop command",
                    seed: seed.stop.clone(),
                    mono: true,
                    placeholder: STOP_EXAMPLE,
                    oninput: move |typed| drafts.write().add_server.stop = typed,
                }
                p { class: "form-hint", "{STOP_HINT}" }
                IdleChoice {
                    picked: form.idle_minutes,
                    onpick: move |minutes| phone.update(|state, _| {
                        model_servers::with_add_form(state, |form| form.idle_minutes = minutes);
                    }),
                }
                if let Some(error) = &form.error {
                    p { class: "form-error", role: "alert", "{error}" }
                }
            }
        }
        footer { class: "page-foot",
            Button { kind: ButtonKind::Plain, onclick: move |()| phone.back(), "Cancel" }
            Button {
                kind: ButtonKind::Primary,
                grow: true,
                busy: form.adding,
                disabled: !can_add,
                onclick: move |()| phone.change_with_drafts(|state, drafts| model_servers::add(state, drafts)),
                if form.adding { "Adding" } else { "Add the server" }
            }
        }
    }
}

/// Whether a profile uses a model server, which one, and whether that one gets the profile's
/// login. Without a `switch`, its daemon has no servers to offer. Without a `login`, there is none
/// to ask about.
#[component]
pub fn ServerPart(
    machine: MachineId,
    harness: HarnessKind,
    switch: Option<ServerSwitch>,
    login: Option<ModelServerLogin>,
    onswitch: EventHandler<()>,
    onlogin: EventHandler<ModelServerLogin>,
) -> Element {
    let phone: Phone = use_context();
    let picked = switch.and_then(|switch| switch.picked);
    // What folds away keeps its words.
    let named = use_last(picked);
    let choices = model_servers::choices(&phone.state.read(), machine);
    let name = choices
        .into_iter()
        .find(|choice| Some(choice.id) == named)
        .map_or_else(|| PICK_LABEL.to_owned(), |choice| choice.name);
    let sends = use_last(login) == Some(ModelServerLogin::Own);
    let other = if sends {
        ModelServerLogin::Placeholder
    } else {
        ModelServerLogin::Own
    };
    rsx! {
        if let Some(switch) = switch {
            SwitchRow {
                label: SWITCH_LABEL,
                hint: switch.note(),
                on: switch.is_on(),
                onclick: move |()| onswitch.call(()),
            }
            PageFold { open: picked.is_some(),
                div { class: "signin-part",
                    PickField {
                        label: TITLE,
                        onclick: move |()| phone.update(|state, own| {
                            model_servers::toggle_menu(state);
                            own.follow_profiles(state);
                        }),
                        MarkView { mark: Mark::Server }
                        span { class: "pick-text", "{name}" }
                    }
                    p { class: "form-hint", {model_servers::picker_hint(harness)} }
                }
            }
        }
        PageFold { open: login.is_some(),
            SwitchRow {
                label: LOGIN_LABEL,
                hint: if sends { "" } else { LOGIN_OFF_NOTE },
                on: sends,
                onclick: move |()| onlogin.call(other),
            }
            PageFold { open: sends,
                Callout { icon: IconKind::Warning, tone: CalloutTone::Plain, "{LOGIN_ON_NOTE}" }
            }
        }
    }
}

/// The servers that the profile can pick, and "Add a server".
#[component]
pub fn ServerRows() -> Element {
    let phone: Phone = use_context();
    let shown = {
        let state = phone.state.read();
        match state.ui.pages.profiles() {
            Some(ProfilesPage::List(view)) => view.expanded.map(|profile| {
                let switch = ServerSwitch::of_card(&state, view.machine, profile);
                (view.machine, switch.picked)
            }),
            Some(ProfilesPage::Add(form)) => Some((form.machine, form.model_server)),
            Some(ProfilesPage::Server(_) | ProfilesPage::Copy(_)) | None => None,
        }
    };
    let Some((machine, picked)) = use_last(shown) else {
        return rsx! {};
    };
    let choices = model_servers::choices(&phone.state.read(), machine);
    rsx! {
        for choice in choices {
            ChoiceRow {
                key: "{choice.id.get()}",
                name: choice.name,
                sub: choice.detail,
                mark: Mark::Server,
                chosen: picked == Some(choice.id),
                onclick: move |()| phone.change(|state, own| own.pick_model_server(state, choice.id)),
            }
        }
        div { class: "sheet-divider" }
        MenuRow { icon: IconKind::Plus, label: ADD_LABEL, onclick: move |()| open_add(phone) }
    }
}

#[component]
pub fn AskRemoveServer(machine: MachineId, server: ModelServerId) -> Element {
    let phone: Phone = use_context();
    let question =
        use_memo(move || model_servers::remove_question(&phone.state.read(), machine, server));
    rsx! {
        Ask {
            title: REMOVE_TITLE,
            question: question(),
            does: "Remove",
            onconfirm: move |()| phone.change(|state, own| {
                own.remove_model_server(state, machine, server)
            }),
        }
    }
}
