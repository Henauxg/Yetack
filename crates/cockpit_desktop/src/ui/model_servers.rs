//! The model servers' views: the list and the page that adds one, in the Profiles page, a
//! profile's pick, and the card in the chat of an agent whose model did not start.

use cockpit_app::format;
use cockpit_app::machine::MachineId;
use cockpit_app::state::model_servers::{
    self, ADD_LABEL, ADDRESS_HINT, ANOTHER_COMPUTER_NOTE, AddServerForm, LOGIN_HELP, LOGIN_LABEL,
    LOGIN_OFF_NOTE, LOGIN_ON_NOTE, PICK_LABEL, SERVERS_HELP, START_HINT, STOP_HINT, SWITCH_LABEL,
    ServerChange, ServerSwitch, StateWords, Tone,
};
use cockpit_app::state::profiles::ProfilesView;
use cockpit_protocol::{
    AgentId, HarnessKind, ModelServerId, ModelServerLogin, ModelServerSettings, ModelServerState,
    ProfileId,
};
use dioxus::prelude::*;

use crate::bridge;
use crate::connection::{Clock, Cockpit};
use crate::ui::field_help::{FieldHelp, HelpMark};
use crate::ui::icons::{Icon, IconKind};
use crate::ui::presence::{Presence, use_presence, use_screen_presence};

const ADD_NAME_FIELD_ID: &str = "add-server-name";
const MENU_ID: &str = "server-menu";

/// The dot and the box of a state.
fn tone_class(tone: Tone) -> &'static str {
    match tone {
        Tone::Quiet => "",
        Tone::Working => " working",
        Tone::Good => " ok",
        Tone::Bad => " missing",
    }
}

/// Whether a profile uses a model server, and under the switch the one it picks.
#[component]
pub fn ServerPicker(
    machine: MachineId,
    harness: HarnessKind,
    switch: ServerSwitch,
    on_switch: EventHandler<()>,
    on_toggle: EventHandler<()>,
    on_pick: EventHandler<ModelServerId>,
    on_add: EventHandler<()>,
) -> Element {
    let cockpit: Cockpit = use_context();
    let ServerSwitch { picked, menu } = switch;
    let choices = model_servers::choices(&cockpit.state.read(), machine);
    // The button keeps its name while it folds away.
    let named = use_presence(picked).map(|shown| shown.value);
    let name = choices
        .iter()
        .find(|choice| Some(choice.id) == named)
        .map_or_else(|| PICK_LABEL.to_owned(), |choice| choice.name.clone());
    rsx! {
        div { class: "server-switch",
            label {
                class: "switch-row",
                title: SERVERS_HELP,
                // The page would close the list before the switch does.
                onclick: move |event| event.stop_propagation(),
                span { class: "check-text",
                    span { "{SWITCH_LABEL}" HelpMark {} }
                    span { class: "hint", {switch.note()} }
                }
                input {
                    class: "switch",
                    r#type: "checkbox",
                    role: "switch",
                    checked: switch.is_on(),
                    // It follows the daemon, as the login's box does. A click elsewhere closes the
                    // list, which this one opens.
                    onclick: move |event| {
                        event.prevent_default();
                        event.stop_propagation();
                        on_switch.call(());
                    },
                }
            }
            ServerFold { open: switch.is_on(),
                div { class: "menu-anchor program-anchor server-anchor",
                    button {
                        class: if menu { "menu-button acct-button open" } else { "menu-button acct-button" },
                        aria_haspopup: "menu",
                        aria_expanded: menu,
                        title: "Model server: {name}",
                        onclick: move |event| {
                            event.stop_propagation();
                            on_toggle.call(());
                        },
                        span { class: "menu-button-label", "{name}" }
                        Icon { kind: IconKind::ChevronDown, size: 12 }
                    }
                    Presence { open: menu,
                        div {
                            id: MENU_ID,
                            class: "popover menu form-menu profile-menu program-menu server-menu",
                            onclick: move |event| event.stop_propagation(),
                            // The end of the page may cut it.
                            onmounted: move |_| bridge::reveal_smoothly(MENU_ID),
                            for choice in choices {
                                ServerItem {
                                    key: "{choice.id.get()}",
                                    name: choice.name,
                                    detail: choice.detail,
                                    chosen: picked == Some(choice.id),
                                    onclick: move |()| on_pick.call(choice.id),
                                }
                            }
                            div { class: "menu-divider" }
                            button { class: "acct-item", onclick: move |_| on_add.call(()),
                                Icon { kind: IconKind::Plus, size: 14 }
                                span { class: "acct-item-text",
                                    span { class: "acct-item-name", "{ADD_LABEL}" }
                                }
                            }
                        }
                    }
                }
                ServerFold { open: picked.is_some(),
                    span { class: "hint", {model_servers::picker_hint(harness)} }
                }
            }
        }
    }
}

#[component]
fn ServerItem(
    #[props(into)] name: String,
    #[props(into)] detail: String,
    chosen: bool,
    onclick: EventHandler<()>,
) -> Element {
    rsx! {
        button {
            class: if chosen { "acct-item chosen" } else { "acct-item" },
            aria_pressed: chosen,
            onclick: move |_| onclick.call(()),
            span { class: "acct-item-text",
                span { class: "acct-item-name", title: "{name}", "{name}" }
                span { class: "acct-item-detail", title: "{detail}", "{detail}" }
            }
            if chosen {
                Icon { kind: IconKind::Check, size: 14 }
            }
        }
    }
}

/// What unfolds and folds away with a choice of a form. Open as its form shows, it is there at
/// once.
#[component]
pub fn ServerFold(open: bool, children: Element) -> Element {
    let open_at_mount = use_hook(|| open);
    let Some(shown) = use_presence(open.then_some(())) else {
        return rsx! {};
    };
    let class = if shown.leaving {
        "server-fold leaving"
    } else if open_at_mount && shown.opening == 1 {
        "server-fold instant"
    } else {
        "server-fold"
    };
    rsx! {
        div { class, inert: shown.leaving.then_some(true),
            div { class: "server-fold-clip", {children} }
        }
    }
}

/// Whether Claude Code sends the login of the profile's folder to its model server. What it does
/// stays under the box, and turning it on warns.
#[component]
pub fn LoginChoice(login: ModelServerLogin, onchange: EventHandler<ModelServerLogin>) -> Element {
    let sends = login == ModelServerLogin::Own;
    let other = if sends {
        ModelServerLogin::Placeholder
    } else {
        ModelServerLogin::Own
    };
    rsx! {
        div { class: "server-login",
            label { class: "check-row", title: LOGIN_HELP,
                input {
                    r#type: "checkbox",
                    checked: sends,
                    // The tick follows the daemon: the browser's own would stay after a refusal.
                    onclick: move |event| {
                        event.prevent_default();
                        onchange.call(other);
                    },
                }
                span { class: "check-text",
                    span { "{LOGIN_LABEL}" HelpMark {} }
                    ServerFold { open: !sends,
                        span { class: "hint", "{LOGIN_OFF_NOTE}" }
                    }
                }
            }
            ServerFold { open: sends,
                div { class: "program-warning", role: "note",
                    Icon { kind: IconKind::Warning, size: 16 }
                    span { "{LOGIN_ON_NOTE}" }
                }
            }
        }
    }
}

/// The machine's model servers, under its profiles.
#[component]
pub fn ServerList(machine: MachineId, view: ProfilesView) -> Element {
    let cockpit: Cockpit = use_context();
    let ids: Vec<ModelServerId> = {
        let state = cockpit.state.read();
        if !model_servers::offered(&state, machine) {
            return rsx! {};
        }
        let servers = model_servers::servers(&state, machine).iter();
        servers.map(|status| status.server.id).collect()
    };
    let is_empty = ids.is_empty();
    rsx! {
        div { class: "server-list",
            div { class: "server-list-head",
                div { class: "field-head",
                    span { class: "field-label", "Model servers" }
                    FieldHelp { field: "model servers", text: SERVERS_HELP }
                }
                span { class: "spacer" }
                button {
                    class: "button small",
                    onclick: move |_| cockpit.update_with_drafts(|state, drafts| model_servers::open_add(state, drafts, None)),
                    Icon { kind: IconKind::Plus, size: 12 }
                    "Add a model server"
                }
            }
            if is_empty {
                span { class: "page-note", "None yet. Add one to run a model of your own with a profile: Yetack starts it for the first message." }
            }
            for id in ids {
                ServerCard { key: "{id.get()}", machine, server: id, open: view.server == Some(id) }
            }
        }
    }
}

fn server_card_id(server: ModelServerId) -> String {
    format!("server-card-{}", server.get())
}

/// A model server: what it does, and once open, its settings.
#[component]
fn ServerCard(machine: MachineId, server: ModelServerId, open: bool) -> Element {
    let cockpit: Cockpit = use_context();
    let Clock(now) = use_context::<Clock>();
    // The page opens on this card, which is under the profiles.
    let open_at_mount = use_hook(|| open);
    use_effect(move || {
        if open_at_mount {
            bridge::reveal_element(&server_card_id(server));
        }
    });
    let (settings, words, users, blocked, can_start, can_stop, output) = {
        let state = cockpit.state.read();
        let Some(status) = model_servers::server(&state, machine, server) else {
            return rsx! {};
        };
        let output = match &status.state {
            ModelServerState::Failed(failure) => failure.output.clone(),
            _ => String::new(),
        };
        let users = model_servers::users(&state, machine, server);
        (
            status.server.settings.clone(),
            model_servers::state_words(status, users, now()),
            users,
            model_servers::remove_block(&state, machine, status),
            model_servers::can_start(status),
            model_servers::can_stop(status),
            output,
        )
    };
    let StateWords { tone, word, detail } = words;
    let tone = tone_class(tone);
    let place = settings.ready_address.place();
    let used_by = format::count(users, "profile", "profiles");
    rsx! {
        div {
            id: server_card_id(server),
            class: if open { "acct-card server-card open" } else { "acct-card server-card" },
            button {
                class: "acct-card-head",
                aria_expanded: open,
                onclick: move |_| cockpit.update(|state| model_servers::toggle_card(state, server)),
                span { class: "acct-card-name",
                    b { title: "{settings.name}", "{settings.name}" }
                    span { class: "acct-card-folder", title: "{place}", "{place}" }
                }
                span { class: "acct-card-state{tone}", title: "{detail}",
                    span { class: "status-dot", aria_hidden: true }
                    "{word}"
                }
                span { class: "acct-card-agents", "{used_by}" }
                span { class: if open { "chevron open" } else { "chevron" },
                    Icon { kind: IconKind::ChevronRight, size: 14 }
                }
            }
            if open {
                div { class: "acct-card-body",
                    div { class: "signin-status server-state{tone}", role: "status",
                        span { class: "status-dot", aria_hidden: true }
                        span { class: "signin-state", "{word}" }
                        // The time of a start changes each second.
                        span { class: "signin-detail", aria_live: "off", "{detail}" }
                        span { class: "spacer" }
                        if can_start {
                            button {
                                class: "button small",
                                title: "Start the server without a message, for example to see whether its commands work",
                                onclick: move |_| cockpit.change(|_| model_servers::start(machine, server)),
                                "Start now"
                            }
                        }
                        if can_stop {
                            button {
                                class: "button small",
                                title: "Stop the server now. An agent that works with it fails, and the next message starts it again",
                                onclick: move |_| cockpit.change(|_| model_servers::stop(machine, server)),
                                "Stop now"
                            }
                        }
                    }
                    if !output.is_empty() {
                        pre { class: "server-output mono", "{output}" }
                    }
                    ServerFields { machine, server, settings: settings.clone() }
                    div { class: "acct-card-actions",
                        button {
                            class: "button danger small",
                            disabled: blocked.is_some(),
                            title: blocked,
                            onclick: move |_| cockpit.change(|state| model_servers::remove(state, machine, server)),
                            "Remove"
                        }
                    }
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
    let cockpit: Cockpit = use_context();
    let save = move |change: ServerChange| {
        cockpit.change(|state| model_servers::change(state, machine, server, change));
    };
    let start = settings.start.text().to_owned();
    let stop = settings
        .stop
        .as_ref()
        .map(|command| command.text().to_owned())
        .unwrap_or_default();
    let address = settings.ready_address.as_str().to_owned();
    let elsewhere = !settings.ready_address.is_local();
    rsx! {
        ServerField { label: "Name", value: settings.name.clone(), onchange: move |typed| save(ServerChange::Name(typed)) }
        ServerField { label: "Start command", mono: true, help: START_HINT, value: start, onchange: move |typed| save(ServerChange::Start(typed)) }
        ServerField { label: "Ready address", mono: true, help: ADDRESS_HINT, value: address, onchange: move |typed| save(ServerChange::ReadyAddress(typed)) }
        ServerFold { open: elsewhere,
            span { class: "server-elsewhere", "{ANOTHER_COMPUTER_NOTE}" }
        }
        ServerField { label: "Stop command", mono: true, help: STOP_HINT, placeholder: "None", value: stop, onchange: move |typed| save(ServerChange::Stop(typed)) }
        IdleChoice { picked: settings.idle_minutes, onpick: move |minutes| save(ServerChange::Idle(minutes)) }
    }
}

#[component]
fn ServerField(
    label: &'static str,
    value: String,
    #[props(default)] mono: bool,
    #[props(default)] help: Option<&'static str>,
    #[props(default)] placeholder: &'static str,
    onchange: EventHandler<String>,
) -> Element {
    rsx! {
        div { class: "field-group",
            div { class: "field-head",
                span { class: "field-label", "{label}" }
                if let Some(help) = help {
                    FieldHelp { field: label, text: help }
                }
            }
            input {
                // A change from elsewhere mounts the field afresh, with the new value.
                key: "{value}",
                class: if mono { "text-input mono" } else { "text-input" },
                r#type: "text",
                spellcheck: false,
                aria_label: "{label}",
                placeholder,
                initial_value: "{value}",
                onchange: move |event: FormEvent| onchange.call(event.value()),
            }
        }
    }
}

#[component]
fn IdleChoice(picked: Option<u32>, onpick: EventHandler<Option<u32>>) -> Element {
    rsx! {
        div { class: "field-group",
            div { class: "field-head",
                span { class: "field-label", "Stop after this long without use" }
                FieldHelp { field: "the time without use", text: "A message that waits for your answer counts as use, and so does a subagent or a command that still runs. Never: it stops with Yetack, or when you stop it." }
            }
            div { class: "segmented server-idle", role: "group", aria_label: "Stop after this long without use",
                for choice in model_servers::idle_choices(picked) {
                    button {
                        key: "{choice:?}",
                        class: if choice == picked { "segment chosen" } else { "segment" },
                        aria_pressed: choice == picked,
                        onclick: move |_| onpick.call(choice),
                        "{model_servers::idle_label(choice)}"
                    }
                }
            }
        }
    }
}

/// "Add a model server", a step of the Profiles page.
#[component]
pub fn AddServerPage(form: AddServerForm) -> Element {
    let cockpit: Cockpit = use_context();
    let (draft, can_add) = {
        let drafts = cockpit.drafts.read();
        let draft = drafts.add_server.clone();
        let can_add = model_servers::can_add(&form, &draft);
        (draft, can_add)
    };
    // The fields start from the drafts, then follow the keyboard alone.
    let seed = use_hook(|| draft.clone());
    let elsewhere = model_servers::is_elsewhere(&draft.ready_address);
    let add = move || cockpit.change_with_drafts(|state, drafts| model_servers::add(state, drafts));
    let add_on_command_enter = move |event: KeyboardEvent| {
        let held = event.modifiers().ctrl() || event.modifiers().meta();
        if held && event.key() == Key::Enter {
            add();
        }
    };
    rsx! {
        div {
            class: "page-form add-profile",
            role: "region",
            aria_label: "Add a model server",
            onkeydown: add_on_command_enter,
            div { class: "page-head", h2 { "Add a model server" } }
            div { class: "page-body",
                span { class: "page-note", "{SERVERS_HELP}" }
                div { class: "field-group",
                    label { class: "field-label", r#for: ADD_NAME_FIELD_ID, "Name" }
                    input {
                        id: ADD_NAME_FIELD_ID,
                        class: "text-input",
                        r#type: "text",
                        spellcheck: false,
                        placeholder: "Coder Large",
                        initial_value: "{seed.name}",
                        onmounted: move |event| async move {
                            // The page may have closed already: nothing to focus then.
                            let _ = event.data().set_focus(true).await;
                        },
                        oninput: move |event: FormEvent| cockpit.with_drafts(|_, drafts| drafts.add_server.name = event.value()),
                    }
                }
                TypedField {
                    label: "Start command",
                    seed: seed.start.clone(),
                    placeholder: "/home/me/models/coder.sh start",
                    hint: START_HINT,
                    oninput: move |typed| cockpit.with_drafts(|_, drafts| drafts.add_server.start = typed),
                }
                TypedField {
                    label: "Ready address",
                    seed: seed.ready_address.clone(),
                    placeholder: "http://127.0.0.1:8080/health",
                    hint: ADDRESS_HINT,
                    oninput: move |typed| cockpit.with_drafts(|_, drafts| drafts.add_server.ready_address = typed),
                }
                ServerFold { open: elsewhere,
                    span { class: "server-elsewhere", "{ANOTHER_COMPUTER_NOTE}" }
                }
                TypedField {
                    label: "Stop command",
                    seed: seed.stop.clone(),
                    placeholder: "/home/me/models/coder.sh stop",
                    hint: STOP_HINT,
                    oninput: move |typed| cockpit.with_drafts(|_, drafts| drafts.add_server.stop = typed),
                }
                IdleChoice {
                    picked: form.idle_minutes,
                    onpick: move |minutes| cockpit.update(|state| model_servers::with_add_form(state, |form| form.idle_minutes = minutes)),
                }
                if let Some(error) = &form.error {
                    span { class: "form-error", role: "alert", "{error}" }
                }
            }
            div { class: "page-footer row",
                span { class: "hint" }
                div { class: "page-actions",
                    button { class: "button", onclick: move |_| cockpit.update(model_servers::close_add), "Cancel" }
                    button {
                        class: if can_add { "button primary" } else { "button disabled" },
                        disabled: !can_add,
                        onclick: move |_| add(),
                        if form.adding {
                            span { class: "spinner", aria_hidden: true }
                            "Adding"
                        } else {
                            "Add the server"
                        }
                        span { class: "key-hint", "Ctrl Enter" }
                    }
                }
            }
        }
    }
}

#[component]
fn TypedField(
    label: &'static str,
    seed: String,
    placeholder: &'static str,
    hint: &'static str,
    oninput: EventHandler<String>,
) -> Element {
    rsx! {
        div { class: "field-group",
            label { class: "field-label", "{label}" }
            input {
                class: "text-input mono",
                r#type: "text",
                spellcheck: false,
                aria_label: "{label}",
                placeholder,
                initial_value: "{seed}",
                oninput: move |event: FormEvent| oninput.call(event.value()),
            }
            span { class: "hint", "{hint}" }
        }
    }
}

/// The card that ends the chat of an agent whose model did not start.
#[component]
pub fn ModelFailedCard(agent: AgentId) -> Element {
    let cockpit: Cockpit = use_context();
    let card = model_servers::failure_card(&cockpit.state.read(), agent);
    let Some(shown) = use_screen_presence(Some(agent), card) else {
        return rsx! {};
    };
    let fold = match (shown.leaving, shown.instant) {
        (true, _) => "server-fold leaving",
        (false, true) => "server-fold instant",
        (false, false) => "server-fold",
    };
    let card = shown.value;
    let taking_back = card.taking_back;
    let (machine, server) = (card.machine, card.server);
    rsx! {
        div {
            class: fold,
            inert: shown.leaving.then_some(true),
            div { class: "server-fold-clip",
                div { class: "card server-failed", role: "alert",
                    div { class: "card-head",
                        Icon { kind: IconKind::Warning, size: 16 }
                        span { "{card.heading}" }
                    }
                    span { class: "card-note", "{card.reason}" }
                    if !card.output.is_empty() {
                        pre { class: "server-output mono", "{card.output}" }
                    }
                    if let Some(waiting) = &card.waiting {
                        span { class: "card-note", "{waiting}" }
                    }
                    div { class: "card-actions",
                        button {
                            class: "button primary",
                            onclick: move |_| cockpit.change(|_| model_servers::start(machine, server)),
                            "Try again"
                        }
                        if card.can_take_back {
                            button {
                                class: "button",
                                title: "Put what waits back in the message box",
                                aria_busy: taking_back,
                                aria_disabled: taking_back,
                                onclick: move |_| cockpit.change(|state| model_servers::take_back(state, agent)),
                                "Edit the message"
                            }
                        }
                        button {
                            class: "button",
                            onclick: move |_| {
                                cockpit.update(|state| model_servers::open_card(state, machine, server));
                                bridge::reveal_element(&server_card_id(server));
                            },
                            "Server settings"
                        }
                    }
                }
            }
        }
    }
}

/// The model server of the profile's card, with its pick.
#[component]
pub fn ProfileServer(machine: MachineId, profile: ProfileId, harness: HarnessKind) -> Element {
    let cockpit: Cockpit = use_context();
    let switch = ServerSwitch::of_card(&cockpit.state.read(), machine, profile);
    rsx! {
        ServerPicker {
            machine,
            harness,
            switch,
            on_switch: move |()| cockpit.change(|state| model_servers::turn_card_switch(state, machine, profile)),
            on_toggle: move |()| cockpit.update(model_servers::toggle_menu),
            on_pick: move |server| cockpit.change(|state| model_servers::pick(state, machine, profile, Some(server))),
            on_add: move |()| cockpit.update_with_drafts(|state, drafts| model_servers::open_add(state, drafts, Some(profile))),
        }
    }
}
