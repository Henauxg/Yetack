//! The dialog that forks or moves a conversation: from where, to where, and what goes along.

use std::path::PathBuf;
use std::rc::Rc;

use cockpit_app::machine::MachineId;
use cockpit_app::path_style;
use cockpit_app::state::accounts::{self, AccountLabel};
use cockpit_app::state::actions::Direction;
use cockpit_app::state::machines::MachineName;
use cockpit_app::state::move_progress::{self, Phase, Run, StepLine, StepState};
use cockpit_app::state::relocate::{
    self, AccountChoice, Changed, Line, MachineChoice, WhatHappens,
};
use cockpit_app::state::{Dialog, RelocateAction, RelocateForm, RelocateMenu};
use cockpit_protocol::AccountId;
use dioxus::prelude::*;

use crate::bridge::{self, FOLDER_FIELD_ID, HIGHLIGHTED_CLASS, HighlightedList};
use crate::connection::Cockpit;
use crate::ui::accounts::AccountDot;
use crate::ui::dialogs::{self, FolderRows};
use crate::ui::icons::{Icon, IconKind};
use crate::ui::machines::machine_icon;
use crate::ui::presence::{Presence, use_presence};

/// The field that finds a machine in the dropdown.
const MACHINE_FIND_ID: &str = "relocate-machine-find";
const ACCOUNT_LIST_ID: &str = "relocate-accounts";
/// The space between a picker and its dropdown.
const MENU_GAP: f64 = 6.0;

/// What the dialog shows, read once per render.
struct Shown {
    title: String,
    from_machine: MachineName,
    to_machine: MachineName,
    from_account: Option<AccountLabel>,
    to_account: Option<AccountLabel>,
    from_folder: PathBuf,
    several_machines: bool,
    has_accounts: bool,
    changed: Changed,
    suggestion: Option<String>,
    what: WhatHappens,
    submit_blocked: Option<&'static str>,
    /// The fork or the move under way, or failed, once it has a step.
    run: Option<Run>,
    lines: Vec<StepLine>,
}

fn shown(cockpit: Cockpit, form: &RelocateForm) -> Option<Shown> {
    let state = cockpit.state.read();
    let summary = &state.agents.get(&form.agent)?.summary;
    let own = MachineId::of(form.agent);
    let run = move_progress::of_form(&state, form.id);
    let lines = run
        .as_ref()
        .map(|run| run.lines(&state))
        .unwrap_or_default();
    Some(Shown {
        title: summary.title.clone(),
        from_machine: MachineName::of(&state, own),
        to_machine: MachineName::of(&state, form.machine),
        from_account: accounts::label_of(&state, own, summary.account),
        to_account: form
            .account
            .and_then(|account| accounts::label_of(&state, form.machine, account)),
        from_folder: summary.folder.clone(),
        several_machines: state.machines.several(),
        has_accounts: accounts::shows_labels(&state, own)
            || accounts::shows_labels(&state, form.machine)
            // The machine's only account is signed out: its row says why the button waits.
            || form.account.is_none(),
        changed: relocate::changed(&state, form, &form.folder),
        suggestion: relocate::suggestion(&state, form),
        what: relocate::what_happens(&state, form, &form.folder),
        submit_blocked: relocate::submit_blocked(&state, form, &form.folder),
        run,
        lines,
    })
}

/// What the dialog's buttons do, from what it shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// The form, before the fork or the move is sent.
    Form,
    /// Under way: it can be hidden, and maybe given up.
    Running {
        can_give_up: bool,
        giving_up: bool,
    },
    Failed {
        unsure: bool,
    },
}

impl Mode {
    fn of(form: &RelocateForm, run: Option<&Run>) -> Self {
        match run.map(|run| &run.phase) {
            Some(Phase::Failed { unsure, .. }) => Self::Failed { unsure: *unsure },
            Some(Phase::GivingUp) => Self::Running {
                can_give_up: false,
                giving_up: true,
            },
            Some(Phase::Running { can_give_up }) => Self::Running {
                can_give_up: *can_give_up,
                giving_up: false,
            },
            None if form.sending => Self::Running {
                can_give_up: false,
                giving_up: false,
            },
            None => Self::Form,
        }
    }
}

#[component]
pub fn RelocateDialog(form: RelocateForm) -> Element {
    let cockpit: Cockpit = use_context();
    // The field starts from the draft, then follows the keyboard alone.
    let seed = use_hook(|| cockpit.drafts.peek().new_agent.folder.clone());
    let Some(shown) = shown(cockpit, &form) else {
        return rsx! {};
    };
    let mode = Mode::of(&form, shown.run.as_ref());
    let confirm = match form.action {
        RelocateAction::Fork => "Fork",
        RelocateAction::Move => "Move",
    };
    let doing = move_progress::doing_word(form.action);
    let heading = heading(form.action, mode);
    let submit = move || {
        cockpit.change_with_drafts(|state, drafts| relocate::submit(state, drafts));
    };
    let menu_open = form.menu.is_some();
    let cancel = move |_| cockpit.change(relocate::cancel);
    let hide = move |_| cockpit.update(relocate::hide);
    let dismiss = move |_| cockpit.update(relocate::dismiss_failure);
    // A refusal gives the field back, which the request took: Enter tries again.
    let sending = form.sending;
    let mut was_sending = use_hook(|| CopyValue::new(sending));
    use_effect(use_reactive!(|(sending,)| {
        if !sending && *was_sending.peek() {
            bridge::focus_field_at_end(FOLDER_FIELD_ID);
        }
        was_sending.set(sending);
    }));
    let blocked = form.sending || shown.submit_blocked.is_some();
    // A click in the field or its list leaves the list open.
    let keep_list = move |event: MouseEvent| {
        event.stop_propagation();
        cockpit.update(relocate::close_menu);
    };
    let folder_tooltip = path_style::shown(&shown.from_folder);
    let folder_short = relocate::short_folder(&shown.from_folder);
    let steps_open = shown.run.is_some();
    // The folder list takes its place: both would outgrow a small window.
    let facts_open = !steps_open && form.folders.is_none();
    rsx! {
        div {
            class: "dialog relocate",
            role: "dialog",
            aria_label: heading,
            // A click beside a dropdown, or beside the list of folders, closes it.
            onclick: move |event| {
                event.stop_propagation();
                cockpit.update(relocate::close_lists);
            },
            div { class: "dialog-head",
                h2 { "{heading}" }
                button {
                    class: "icon-button small",
                    aria_label: match mode {
                        Mode::Running { .. } => "Hide",
                        Mode::Form | Mode::Failed { .. } => "Close",
                    },
                    title: match mode {
                        Mode::Running { .. } => "Hide: the conversation goes on its way",
                        Mode::Form | Mode::Failed { .. } => "",
                    },
                    onclick: move |event| match mode {
                        Mode::Form => cancel(event),
                        Mode::Running { .. } => hide(event),
                        Mode::Failed { .. } => dismiss(event),
                    },
                    Icon { kind: IconKind::Close, size: 14 }
                }
            }
            div {
                class: "dialog-body",
                // An open dropdown would stay behind.
                onscroll: move |_| {
                    if menu_open {
                        cockpit.update(relocate::close_menu);
                    }
                },
                section { class: "relocate-step",
                    h3 { class: "relocate-label", "Conversation" }
                    div { class: "relocate-title", title: "{shown.title}", "{shown.title}" }
                }
                section { class: "relocate-step",
                    h3 { class: "relocate-label", "{confirm}" }
                    div { class: "relocate-grid",
                        span {}
                        span { class: "relocate-head", "From" }
                        span {}
                        span { class: "relocate-head", "To" }
                        if shown.several_machines {
                            span { class: "relocate-row", "Machine" }
                            MachineBadge { name: shown.from_machine.clone() }
                            Arrow { on: shown.changed.machine }
                            MachinePicker {
                                form: form.clone(),
                                name: shown.to_machine.clone(),
                            }
                        }
                        if shown.has_accounts {
                            span { class: "relocate-row", "Account" }
                            if let Some(label) = shown.from_account.clone() {
                                span { class: "name-badge", title: "{label.name}",
                                    AccountDot { color: label.color }
                                    span { class: "name-badge-text", "{label.name}" }
                                }
                            } else {
                                span {}
                            }
                            Arrow { on: shown.changed.account }
                            RelocateAccount { form: form.clone(), label: shown.to_account.clone() }
                        }
                        label { class: "relocate-row", r#for: FOLDER_FIELD_ID, "Folder" }
                        span { class: "relocate-path mono", title: "{folder_tooltip}", "{folder_short}" }
                        Arrow { on: shown.changed.folder }
                        div { class: "relocate-to",
                            div { class: "folder-field", onclick: keep_list,
                                Icon { kind: IconKind::Folder, size: 14 }
                                input {
                                    id: FOLDER_FIELD_ID,
                                    class: "folder-input mono",
                                    r#type: "text",
                                    spellcheck: false,
                                    disabled: form.sending,
                                    initial_value: "{seed}",
                                    onmounted: move |_| bridge::focus_field_at_end(FOLDER_FIELD_ID),
                                    oninput: move |event: FormEvent| dialogs::type_folder(cockpit, event.value()),
                                    onkeydown: move |event: KeyboardEvent| {
                                        dialogs::folder_key(cockpit, &event, submit);
                                    },
                                }
                            }
                            if let Some(suggestion) = &shown.suggestion {
                                span { class: "relocate-hint", "{suggestion}" }
                            }
                        }
                    }
                }
                if let Some(list) = form.folders.clone() {
                    div { onclick: keep_list,
                        FolderRows { list, escape: "Esc to close the list" }
                    }
                }
                if facts_open {
                    section { class: "relocate-step",
                        h3 { class: "relocate-label", "What happens" }
                        Facts { what: shown.what.clone(), action: form.action }
                        if let Some(note) = shown.what.note {
                            p { class: "relocate-note", "{note}" }
                        }
                        if let Some(about) = shown.what.memory {
                            label { class: "relocate-check",
                                input {
                                    r#type: "checkbox",
                                    checked: form.memory,
                                    disabled: form.sending,
                                    onchange: move |_| cockpit.update(relocate::toggle_memory),
                                    onkeydown: move |event: KeyboardEvent| {
                                        if event.key() == Key::Enter {
                                            event.prevent_default();
                                            submit();
                                        }
                                    },
                                }
                                span { "Copy the project’s memory too" }
                                span { class: "relocate-about", "{about}" }
                            }
                        }
                    }
                }
                // The dialog's height follows from one list to the other (`dialog_height`).
                if steps_open {
                    section { class: "relocate-step relocate-progress",
                        h3 { class: "relocate-label", "Progress" }
                        Steps { lines: shown.lines.clone() }
                    }
                }
                if let Some(error) = &form.error {
                    span { class: "form-error", role: "alert", "{error}" }
                }
            }
            div { class: "dialog-actions",
                match mode {
                    Mode::Form => rsx! {
                        button { class: "button", onclick: cancel, "Cancel" }
                        button {
                            class: if blocked { "button primary disabled" } else { "button primary" },
                            disabled: blocked,
                            title: shown.submit_blocked.unwrap_or_default(),
                            onclick: move |_| submit(),
                            "{confirm}"
                            span { class: "key-hint", "Enter" }
                        }
                    },
                    Mode::Running { can_give_up, giving_up } => rsx! {
                        GiveUpHint { open: can_give_up, action: form.action }
                        button {
                            class: "button",
                            title: "The conversation goes on its way, and its agent’s row shows how far",
                            onclick: hide,
                            "Hide"
                        }
                        GiveUp { open: can_give_up, onclick: cancel }
                        button { class: "button primary disabled", disabled: true,
                            if !steps_open || giving_up {
                                span { class: "spinner", aria_hidden: true }
                            }
                            if giving_up { "Giving up…" } else { "{doing}…" }
                        }
                    },
                    Mode::Failed { .. } => rsx! {
                        button {
                            class: "button primary",
                            onmounted: move |event| async move {
                                // The dialog may have closed already: nothing to focus then.
                                let _ = event.data().set_focus(true).await;
                            },
                            onclick: dismiss,
                            "Close"
                        }
                    },
                }
            }
        }
    }
}

/// The dialog's title: what it asks, what it does, or how it ended.
fn heading(action: RelocateAction, mode: Mode) -> &'static str {
    match (mode, action) {
        (Mode::Form, RelocateAction::Fork) => "Fork a conversation",
        (Mode::Form, RelocateAction::Move) => "Move a conversation",
        (Mode::Running { .. }, RelocateAction::Fork) => "Forking the conversation",
        (Mode::Running { .. }, RelocateAction::Move) => "Moving the conversation",
        (Mode::Failed { unsure }, _) => relocate::not_done_words(action, unsure),
    }
}

/// "Esc gives the move up until Claude Code starts.", while it can.
#[component]
fn GiveUpHint(open: bool, action: RelocateAction) -> Element {
    let Some(shown) = use_presence(open.then_some(())) else {
        return rsx! {};
    };
    let noun = move_progress::noun(action);
    rsx! {
        span { class: if shown.leaving { "relocate-esc leaving" } else { "relocate-esc" },
            "Esc gives the {noun} up until Claude Code starts."
        }
    }
}

/// Give up, while the conversation does not run on the other machine yet. It folds shut by its
/// width, and what stands beside it moves with it.
#[component]
pub(super) fn GiveUp(
    open: bool,
    #[props(default)] small: bool,
    onclick: EventHandler<MouseEvent>,
) -> Element {
    let Some(shown) = use_presence(open.then_some(())) else {
        return rsx! {};
    };
    rsx! {
        span {
            class: if shown.leaving { "give-up-fold leaving" } else { "give-up-fold" },
            inert: shown.leaving.then_some(true),
            span { class: "give-up-clip",
                button {
                    class: if small { "button small" } else { "button" },
                    onclick: move |event| onclick.call(event),
                    "Give up"
                }
            }
        }
    }
}

/// The steps of the fork or the move, each with its state.
#[component]
fn Steps(lines: Vec<StepLine>) -> Element {
    rsx! {
        ol { class: "relocate-steps",
            for (index, line) in lines.into_iter().enumerate() {
                StepRow { key: "{index}", line }
            }
        }
    }
}

#[component]
fn StepRow(line: StepLine) -> Element {
    let (class, said) = match line.state {
        StepState::Done => ("relocate-step-row done", "done"),
        StepState::Current => ("relocate-step-row current", "under way"),
        StepState::Next => ("relocate-step-row next", "next"),
        StepState::Failed => ("relocate-step-row failed", "failed"),
    };
    rsx! {
        li { class,
            span { class: "relocate-step-mark", aria_hidden: true,
                match line.state {
                    StepState::Done => rsx! { Icon { kind: IconKind::Check, size: 13 } },
                    StepState::Current => rsx! { span { class: "spinner" } },
                    StepState::Next => rsx! { span { class: "relocate-step-dot" } },
                    StepState::Failed => rsx! { Icon { kind: IconKind::Close, size: 12 } },
                }
            }
            span { class: "relocate-step-text",
                "{line.text}"
                span { class: "visually-hidden", ", {said}" }
            }
            span { class: "relocate-step-amount mono", {line.amount.clone().unwrap_or_default()} }
            if let Some(percent) = line.percent {
                div {
                    class: "relocate-bar relocate-step-bar",
                    role: "progressbar",
                    aria_valuenow: i64::from(percent),
                    aria_valuemin: 0,
                    aria_valuemax: 100,
                    div { style: "width: {percent}%" }
                }
            }
            if let Some(error) = &line.error {
                p { class: "relocate-step-error", role: "alert", "{error}" }
            }
        }
    }
}

#[component]
fn MachineBadge(name: MachineName) -> Element {
    rsx! {
        span { class: "name-badge", title: "{name.name}",
            Icon { kind: machine_icon(name.local), size: 12 }
            span { class: "name-badge-text", "{name.name}" }
        }
    }
}

#[component]
fn Arrow(on: bool) -> Element {
    rsx! {
        span { class: if on { "relocate-arrow on" } else { "relocate-arrow" }, aria_hidden: true,
            Icon { kind: IconKind::ArrowRight, size: 14 }
        }
    }
}

/// The machine's dropdown, with a field that finds one by its name.
#[component]
fn MachinePicker(form: RelocateForm, name: MachineName) -> Element {
    let cockpit: Cockpit = use_context();
    let open = form.menu == Some(RelocateMenu::Machine);
    let mut picker = use_signal(|| None::<Rc<MountedData>>);
    let spot = use_signal(MenuSpot::default);
    rsx! {
        div { class: "relocate-to",
            button {
                class: if open { "menu-button relocate-picker open" } else { "menu-button relocate-picker" },
                aria_haspopup: "listbox",
                aria_expanded: open,
                aria_label: "Machine",
                disabled: form.sending,
                onmounted: move |event| picker.set(Some(event.data())),
                onclick: move |event| {
                    event.stop_propagation();
                    toggle_menu(cockpit, RelocateMenu::Machine, picker(), spot);
                },
                Icon { kind: machine_icon(name.local), size: 13 }
                span { class: "name-badge-text", "{name.name}" }
                Icon { kind: IconKind::ChevronDown, size: 12 }
            }
            Presence { open, MachineList { form: form.clone(), spot: spot() } }
        }
    }
}

/// Where a dropdown opens, in the window's pixels: the body that scrolls would clip it otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct MenuSpot {
    x: f64,
    y: f64,
}

/// Opens or closes a dropdown under its picker.
fn toggle_menu(
    cockpit: Cockpit,
    menu: RelocateMenu,
    picker: Option<Rc<MountedData>>,
    mut spot: Signal<MenuSpot>,
) {
    let Some(picker) = picker else {
        return;
    };
    spawn(async move {
        // The dialog may have closed meanwhile: no dropdown then.
        let Ok(rect) = picker.get_client_rect().await else {
            return;
        };
        spot.set(MenuSpot {
            x: rect.min_x().round(),
            y: (rect.max_y() + MENU_GAP).round(),
        });
        cockpit.update(|state| relocate::toggle_menu(state, menu));
    });
}

#[component]
fn MachineList(form: RelocateForm, spot: MenuSpot) -> Element {
    let cockpit: Cockpit = use_context();
    let mut find = use_signal(String::new);
    let mut lit = use_signal(|| None::<MachineId>);
    let query = find().to_lowercase();
    let found: Vec<MachineChoice> = relocate::machines(&cockpit.state.read(), form.agent)
        .into_iter()
        .filter(|choice| query.is_empty() || choice.name.name.to_lowercase().contains(&query))
        .collect();
    let pickable: Vec<MachineId> = found
        .iter()
        .filter(|choice| choice.blocked.is_none())
        .map(|choice| choice.machine)
        .collect();
    // The first match is lit, and the machine chosen while nothing is typed.
    let current = lit()
        .filter(|machine| pickable.contains(machine))
        .or_else(|| {
            let chosen = pickable.contains(&form.machine) && query.is_empty();
            chosen.then_some(form.machine)
        })
        .or_else(|| pickable.first().copied());
    let step = {
        let pickable = pickable.clone();
        move |direction: Direction| {
            let at =
                current.and_then(|machine| pickable.iter().position(|other| *other == machine));
            let next = match (at, direction) {
                (Some(at), Direction::Down) => at + 1,
                (Some(at), Direction::Up) => at.saturating_sub(1),
                (None, _) => 0,
            };
            if let Some(machine) = pickable.get(next.min(pickable.len().saturating_sub(1))) {
                lit.set(Some(*machine));
                bridge::scroll_to_highlighted(HighlightedList::Dialog);
            }
        }
    };
    rsx! {
        div {
            class: "popover menu relocate-menu",
            style: "--menu-x: {spot.x}px; --menu-y: {spot.y}px",
            onclick: move |event| event.stop_propagation(),
            input {
                id: MACHINE_FIND_ID,
                class: "machine-find",
                r#type: "text",
                placeholder: "Find a machine",
                aria_label: "Find a machine",
                spellcheck: false,
                // It follows the keyboard alone: a render that lags behind would put an older text
                // back.
                initial_value: "",
                onmounted: move |_| bridge::focus_field_at_end(MACHINE_FIND_ID),
                oninput: move |event: FormEvent| {
                    find.set(event.value());
                    lit.set(None);
                },
                onkeydown: {
                    let mut step = step.clone();
                    move |event: KeyboardEvent| {
                        if event.is_composing() {
                            return;
                        }
                        match event.key() {
                            Key::ArrowDown => {
                                event.prevent_default();
                                step(Direction::Down);
                            }
                            Key::ArrowUp => {
                                event.prevent_default();
                                step(Direction::Up);
                            }
                            Key::Enter => {
                                event.prevent_default();
                                event.stop_propagation();
                                if let Some(machine) = current {
                                    choose_machine(cockpit, machine);
                                }
                            }
                            Key::Tab => event.prevent_default(),
                            Key::Escape => bridge::focus_field_at_end(FOLDER_FIELD_ID),
                            _ => {}
                        }
                    }
                },
            }
            div { class: "relocate-rows scroll", role: "listbox", aria_label: "Machines",
                for choice in found.iter().cloned() {
                    {
                        let machine = choice.machine;
                        let class = row_class(current == Some(machine));
                        rsx! {
                            button {
                                key: "{machine.get()}",
                                class,
                                role: "option",
                                tabindex: -1,
                                aria_selected: machine == form.machine,
                                disabled: choice.blocked.is_some(),
                                onmousemove: move |_| {
                                    if choice.blocked.is_none() && *lit.peek() != Some(machine) {
                                        lit.set(Some(machine));
                                    }
                                },
                                onclick: move |_| choose_machine(cockpit, machine),
                                Icon { kind: machine_icon(choice.name.local), size: 13 }
                                span { class: "menu-label", "{choice.name.name}" }
                                span { class: "menu-value", "{row_note(choice.own, choice.blocked)}" }
                            }
                        }
                    }
                }
                if found.is_empty() {
                    span { class: "dialog-empty", "No machine holds \"{find}\"." }
                }
            }
        }
    }
}

fn row_class(lit: bool) -> String {
    if lit {
        format!("menu-item {HIGHLIGHTED_CLASS}")
    } else {
        "menu-item".to_owned()
    }
}

fn row_note(own: bool, blocked: Option<&'static str>) -> &'static str {
    match (blocked, own) {
        (Some(reason), _) => reason,
        (None, true) => "this agent’s",
        (None, false) => "",
    }
}

/// Picks the machine, and shows the folder the dialog then holds.
fn choose_machine(cockpit: Cockpit, machine: MachineId) {
    let mut text = None;
    cockpit.update_with_drafts(|state, drafts| {
        text = relocate::pick_machine(state, drafts, machine);
    });
    if let Some(text) = text {
        bridge::set_field_text(FOLDER_FIELD_ID, text);
    }
    focus_after_pick(cockpit);
}

fn choose_account(cockpit: Cockpit, account: AccountId) {
    cockpit.update(|state| relocate::pick_account(state, account));
    focus_after_pick(cockpit);
}

/// The dropdown closed with the focus in it: the field takes it, whose Enter forks or moves.
fn focus_after_pick(cockpit: Cockpit) {
    let closed = matches!(
        &cockpit.state.peek().ui.dialog,
        Some(Dialog::Relocate(form)) if form.menu.is_none()
    );
    if closed {
        bridge::focus_field_at_end(FOLDER_FIELD_ID);
    }
}

#[component]
fn RelocateAccount(form: RelocateForm, label: Option<AccountLabel>) -> Element {
    let cockpit: Cockpit = use_context();
    let open = form.menu == Some(RelocateMenu::Account);
    let mut picker = use_signal(|| None::<Rc<MountedData>>);
    let spot = use_signal(MenuSpot::default);
    rsx! {
        div { class: "relocate-to",
            button {
                class: if open { "menu-button relocate-picker open" } else { "menu-button relocate-picker" },
                aria_haspopup: "listbox",
                aria_expanded: open,
                aria_label: "Account",
                disabled: form.sending,
                onmounted: move |event| picker.set(Some(event.data())),
                onclick: move |event| {
                    event.stop_propagation();
                    toggle_menu(cockpit, RelocateMenu::Account, picker(), spot);
                },
                if let Some(label) = &label {
                    AccountDot { color: label.color }
                    span { class: "name-badge-text", "{label.name}" }
                } else {
                    "Pick an account"
                }
                Icon { kind: IconKind::ChevronDown, size: 12 }
            }
            Presence { open, AccountList { form: form.clone(), spot: spot() } }
        }
    }
}

#[component]
fn AccountList(form: RelocateForm, spot: MenuSpot) -> Element {
    let cockpit: Cockpit = use_context();
    let mut lit = use_signal(|| None::<usize>);
    let choices: Vec<AccountChoice> = relocate::account_choices(&cockpit.state.read(), &form);
    let current = lit().or_else(|| {
        choices
            .iter()
            .position(|choice| Some(choice.label.id) == form.account)
    });
    let for_keys = choices.clone();
    rsx! {
        div {
            id: ACCOUNT_LIST_ID,
            class: "popover menu relocate-menu scroll",
            style: "--menu-x: {spot.x}px; --menu-y: {spot.y}px",
            role: "listbox",
            aria_label: "Accounts",
            tabindex: -1,
            onclick: move |event| event.stop_propagation(),
            onmounted: move |event| async move {
                // The menu may have closed already: nothing to focus then.
                let _ = event.data().set_focus(true).await;
            },
            onkeydown: move |event: KeyboardEvent| {
                let step = |direction: Direction| {
                    let order: Vec<usize> = (0..for_keys.len())
                        .filter(|at| for_keys.get(*at).is_some_and(|choice| choice.blocked.is_none()))
                        .collect();
                    let next = match (current, direction) {
                        (Some(now), Direction::Down) => order.iter().find(|at| **at > now),
                        (Some(now), Direction::Up) => order.iter().rev().find(|at| **at < now),
                        (None, _) => order.first(),
                    };
                    next.copied()
                };
                match event.key() {
                    key @ (Key::ArrowDown | Key::ArrowUp) => {
                        event.prevent_default();
                        let direction = if key == Key::ArrowDown {
                            Direction::Down
                        } else {
                            Direction::Up
                        };
                        if let Some(at) = step(direction) {
                            lit.set(Some(at));
                            bridge::scroll_to_highlighted(HighlightedList::Dialog);
                        }
                    }
                    Key::Enter => {
                        event.prevent_default();
                        event.stop_propagation();
                        if let Some(choice) = current.and_then(|at| for_keys.get(at)) {
                            choose_account(cockpit, choice.label.id);
                        }
                    }
                    Key::Tab => event.prevent_default(),
                    Key::Escape => bridge::focus_field_at_end(FOLDER_FIELD_ID),
                    _ => {}
                }
            },
            for (index, choice) in choices.into_iter().enumerate() {
                button {
                    key: "{choice.label.id.get()}",
                    class: row_class(current == Some(index)),
                    role: "option",
                    tabindex: -1,
                    aria_selected: Some(choice.label.id) == form.account,
                    disabled: choice.blocked.is_some(),
                    onmousemove: move |_| {
                        if choice.blocked.is_none() && *lit.peek() != Some(index) {
                            lit.set(Some(index));
                        }
                    },
                    onclick: move |_| choose_account(cockpit, choice.label.id),
                    AccountDot { color: choice.label.color }
                    span { class: "menu-label", "{choice.label.name}" }
                    span { class: "menu-value", "{row_note(choice.own, choice.blocked)}" }
                }
            }
        }
    }
}

#[component]
fn Facts(what: WhatHappens, action: RelocateAction) -> Element {
    let (goes, stays) = match action {
        RelocateAction::Fork => ("Copied", "Not copied"),
        RelocateAction::Move => ("Moves", "Does not move"),
    };
    rsx! {
        div { class: "relocate-facts",
            FactGroup { class: "goes", title: goes, icon: IconKind::Check, lines: what.goes }
            FactGroup { class: "stays", title: stays, icon: IconKind::Minus, lines: what.stays }
        }
    }
}

#[component]
fn FactGroup(
    class: &'static str,
    title: &'static str,
    icon: IconKind,
    lines: Vec<Line>,
) -> Element {
    rsx! {
        section { class,
            h4 { "{title}" }
            ul {
                for line in lines {
                    li { key: "{line.text}",
                        Icon { kind: icon, size: 13 }
                        span {
                            "{line.text}"
                            if let Some(warning) = &line.warning {
                                " "
                                b { "{warning}" }
                            }
                        }
                    }
                }
            }
        }
    }
}
