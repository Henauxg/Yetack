//! The machine sources in the Machines page: a card per source, which holds its machines' rows
//! and folds, its ⋯ menu, the form that adds or edits a source with its Test, and the question
//! before a machine's stop.

use std::rc::Rc;
use std::time::Instant;

use cockpit_app::format;
use cockpit_app::machine::MachineId;
use cockpit_app::machine_config::{InstallChoice, UpdateChoice};
use cockpit_app::state::machine_sources::{
    self, EnvironmentRow, FailReason, ListFailure, SourceCard, SourceForm, SourceTest,
};
use cockpit_app::state::machines::{MachineChange, MachineName, MachineRow};
use cockpit_app::state::source_stop::{self, StopConfirmation};
use cockpit_app::state::{MachinesView, SourceMenu};
use dioxus::prelude::*;

use crate::connection::{Clock, Cockpit};
use crate::machine_line::LineAction;
use crate::source_runs;
use crate::ui::daemon_update::{BusyAgentList, busy_rows};
use crate::ui::field_help::FieldHelp;
use crate::ui::icons::{Icon, IconKind};
use crate::ui::machines::MachineRowView;
use crate::ui::menu::{FlatMenu, FlatRow};
use crate::ui::presence::use_presence;

const DETAIL_SEPARATOR: &str = " · ";
const FORM_NAME_ID: &str = "source-name";
const FORM_LIST_ID: &str = "source-list";
const FORM_HOST_ID: &str = "source-host";
const FORM_START_ID: &str = "source-start";
const FORM_STOP_ID: &str = "source-stop";
const FORM_CLAUDE_ID: &str = "source-claude";
const FORM_FOLDER_ID: &str = "source-folder";
/// How the failure messages name the list command.
const LIST_COMMAND: &str = "list command";
/// The width of a source's ⋯ menu, which opens under its button's right edge.
const MENU_WIDTH: f64 = 200.0;
const MENU_GAP: f64 = 4.0;

const LIST_HELP: &str = "A command run on this computer that prints the machines as a JSON array: [{\"name\": \"…\", \"host\": \"…\", \"state\": \"running\"}]. Only \"name\" is needed, and a machine without a state runs. It runs every minute, and when a machine of the source stops answering.";
const HOST_HELP: &str = "The host the app gives ssh for a machine whose entry has no \"host\". {name} becomes the machine's name. Empty, the name itself.";
const START_HELP: &str = "Starts a stopped machine, from its Start button. {name} becomes the machine's name, quoted for the shell.";
const STOP_HELP: &str = "Stops a running machine, from the Stop beside its state. {name} becomes the machine's name, quoted for the shell. The app asks first while its agents are busy. A stop also ends the scheduled jobs of the idle agents.";
const FOLDER_HELP: &str = "The folder the new agent page starts on for a machine of the source that has had no agent yet, as an absolute path on the machine.";
const CLAUDE_HELP: &str = "How the daemon runs claude on these machines, in the agent's folder: for example, direnv exec . claude, to load the folder's environment first. The app sets it on each machine when it connects.";
const ENVIRONMENT_HELP: &str = "Variables the app adds to the ssh it runs for these machines, which a ProxyCommand of your SSH config inherits.";
const UPDATE_HELP: &str = "What the app does on a machine of the source whose yetack is older than the app: offer an Update button, or update it by itself once its agents are idle.";
const INSTALL_HELP: &str = "What the app does on a machine of the source that has no yetack: offer an Install button, or install it at once.";
const NAME_HELP: &str =
    "What the app calls the source, and the tag its machines carry in the sidebar.";

/// A source's card: its head, which folds it, and its machines' rows, or its form while it is
/// edited.
#[component]
pub fn SourceCardView(
    card: SourceCard,
    rows: Vec<MachineRow<LineAction>>,
    view: MachinesView,
) -> Element {
    let cockpit: Cockpit = use_context();
    let Clock(now) = use_context::<Clock>();
    // Reading the clock keeps "listed 12 s ago" counting.
    let _tick = now();
    let mut more = use_signal(|| None::<Rc<MountedData>>);
    let editing = view
        .source_form
        .clone()
        .filter(|form| form.editing.as_deref() == Some(card.name.as_str()))
        .map(|form| *form);
    let detail = card_detail(&card, Instant::now());
    let name = card.name.clone();
    let fold = {
        let name = name.clone();
        move |_| {
            let name = name.clone();
            cockpit.update(move |state| machine_sources::toggle_fold(state, &name));
        }
    };
    let refresh = {
        let name = name.clone();
        move |_| cockpit.change_machines(MachineChange::RefreshSource(name.clone()))
    };
    let toggle_menu = {
        let name = name.clone();
        move |event: MouseEvent| {
            // The page closes an open menu on the clicks it gets.
            event.stop_propagation();
            let Some(button) = more() else {
                return;
            };
            let name = name.clone();
            spawn(async move {
                let Ok(rect) = button.get_client_rect().await else {
                    return;
                };
                #[expect(
                    clippy::cast_possible_truncation,
                    reason = "a window's pixels fit in i32"
                )]
                let (x, y) = (
                    (rect.max_x() - MENU_WIDTH).round() as i32,
                    (rect.max_y() + MENU_GAP).round() as i32,
                );
                cockpit.update(move |state| machine_sources::toggle_menu(state, &name, x, y));
            });
        }
    };
    let folded = card.folded && editing.is_none();
    let menu_open = view
        .source_menu
        .as_ref()
        .is_some_and(|menu| menu.source == card.name);
    rsx! {
        div { class: "source-card", role: "group", aria_label: "Machines from {card.name}",
            div { class: "source-head",
                button {
                    class: "source-fold",
                    aria_expanded: !folded,
                    title: if folded { "Show the machines of {card.name}" } else { "Fold the machines of {card.name}" },
                    onclick: fold,
                    span { class: "chevron",
                        Icon { kind: if folded { IconKind::ChevronRight } else { IconKind::ChevronDown }, size: 14 }
                    }
                    span { class: "source-icon", Icon { kind: IconKind::List, size: 16 } }
                    span { class: "source-title",
                        span { class: "source-name", "{card.name}" }
                        span { class: "source-detail", "{detail}" }
                    }
                }
                if editing.is_none() {
                    button {
                        class: if card.listing { "icon-button small refresh listing" } else { "icon-button small refresh" },
                        title: "Run the list command now",
                        aria_label: "Refresh the machines of {card.name}",
                        disabled: card.listing,
                        onclick: refresh,
                        Icon { kind: IconKind::Reconnect, size: 13 }
                    }
                    button {
                        class: if menu_open { "icon-button small server-more active" } else { "icon-button small server-more" },
                        title: "More",
                        aria_label: "More for {card.name}",
                        aria_haspopup: "menu",
                        aria_expanded: menu_open,
                        onmounted: move |event| more.set(Some(event.data())),
                        onclick: toggle_menu,
                        Icon { kind: IconKind::Dots, size: 16 }
                    }
                }
            }
            if let Some(failure) = card.failure.clone().filter(|_| editing.is_none()) {
                ListFailureView { failure, command: LIST_COMMAND }
            }
            if let Some(form) = editing {
                SourceFormView { form }
            } else if !folded {
                for row in rows {
                    MachineRowView {
                        key: "{row.machine.get()}",
                        focused: view.focus == Some(row.machine),
                        row: row.clone(),
                    }
                }
            }
        }
    }
}

/// The line under a source's name: what it lists and when, or a count by state once folded.
fn card_detail(card: &SourceCard, now: Instant) -> String {
    let count = card.machines.len();
    let machines = format::count(count, "machine", "machines");
    let mut parts = Vec::new();
    if card.folded {
        let mut states = Vec::new();
        if card.connected > 0 {
            states.push(format!("{} connected", card.connected));
        }
        if card.not_running > 0 {
            states.push(format!("{} not running", card.not_running));
        }
        if card.setting_up > 0 {
            states.push(format!("{} being set up", card.setting_up));
        }
        if card.disconnected > 0 {
            states.push(format!("{} disconnected", card.disconnected));
        }
        if states.is_empty() {
            parts.push(machines);
        } else {
            parts.push(format!("{machines}: {}", states.join(", ")));
        }
    } else {
        parts.push("Machines from a command".to_owned());
        parts.push(machines);
    }
    let when = match (card.listing, card.listed_at, &card.failure) {
        (true, _, _) | (false, None, None) => "listing…".to_owned(),
        (false, Some(at), Some(_)) => format!(
            "from the list of {} ago",
            format::duration(now.saturating_duration_since(at))
        ),
        (false, Some(at), None) => format!(
            "listed {} ago",
            format::duration(now.saturating_duration_since(at))
        ),
        (false, None, Some(_)) => "no list yet".to_owned(),
    };
    parts.push(when);
    parts.join(DETAIL_SEPARATOR)
}

/// A failed run: Yetack's sentence apart from the command's own output, which shows as it wrote
/// it.
#[component]
fn ListFailureView(failure: ListFailure, command: &'static str) -> Element {
    let Clock(now) = use_context::<Clock>();
    let _tick = now();
    let ago = format::duration(Instant::now().saturating_duration_since(failure.at));
    let sentence = failure.reason.sentence(command);
    let kept = match failure.reason {
        FailReason::NotAList(_) | FailReason::Exited(_) | FailReason::TimedOut => {
            " The machines below are from the last list that worked. The app runs the command again every minute."
        }
        FailReason::NotStarted(_) => "",
    };
    rsx! {
        div { class: "source-error", role: "status",
            span { class: "source-error-text", "{sentence} {ago} ago.{kept}" }
            if !failure.output.is_empty() {
                span { class: "source-output-label", "The command's output:" }
                pre { class: "source-output mono", "{failure.output}" }
            }
        }
    }
}

/// The form of a source, new or edited, with its Test.
#[component]
pub fn SourceFormView(form: SourceForm) -> Element {
    let cockpit: Cockpit = use_context();
    let new = form.editing.is_none();
    let type_into = move |field: fn(&mut SourceForm) -> &mut String| {
        move |event: FormEvent| {
            let typed = event.value();
            cockpit.update(|state| machine_sources::edit_form(state, |form| *field(form) = typed));
        }
    };
    let set_update = move |update: UpdateChoice| {
        move |_| {
            cockpit
                .update(move |state| machine_sources::edit_form(state, |form| form.update = update))
        }
    };
    let set_install = move |install: InstallChoice| {
        move |_| {
            cockpit.update(move |state| {
                machine_sources::edit_form(state, |form| form.install = install)
            })
        }
    };
    let save = move |_| {
        let change = {
            let mut signal = cockpit.state;
            machine_sources::save_form(&mut signal.write())
        };
        if let Some(change) = change {
            cockpit.change_machines(change);
        }
    };
    let test = move |_| {
        let mut signal = cockpit.state;
        let Some(config) = machine_sources::start_test(&mut signal.write()) else {
            return;
        };
        spawn(async move {
            let result = source_runs::list(&config).await;
            cockpit.update(move |state| machine_sources::tested(state, &config, result));
        });
    };
    let add_variable = move |_| {
        cockpit.update(|state| {
            machine_sources::edit_form(state, |form| {
                form.environment.push(EnvironmentRow::default())
            });
        });
    };
    let testing = form.test == SourceTest::Running;
    rsx! {
        div {
            class: "machine-add source-form",
            role: "group",
            aria_label: if new { "Add a machine source" } else { "Edit the machine source" },
            div { class: "form-row three-up",
                div { class: "field-group",
                    div { class: "field-head", label { class: "field-label", r#for: FORM_NAME_ID, "Name" } FieldHelp { field: "the name", text: NAME_HELP } }
                    input {
                        id: FORM_NAME_ID,
                        class: "text-input",
                        r#type: "text",
                        spellcheck: false,
                        placeholder: "Cloud",
                        value: "{form.name}",
                        onmounted: move |event| async move {
                            if new {
                                let _ = event.data().set_focus(true).await;
                            }
                        },
                        oninput: type_into(|form| &mut form.name),
                    }
                }
                div { class: "field-group",
                    div { class: "field-head", span { class: "field-label", "Install yetack" } FieldHelp { field: "the install", text: INSTALL_HELP } }
                    div { class: "segmented", role: "group", aria_label: "Install yetack",
                        button {
                            class: if form.install == InstallChoice::Ask { "segment chosen" } else { "segment" },
                            aria_pressed: form.install == InstallChoice::Ask,
                            onclick: set_install(InstallChoice::Ask),
                            "Ask"
                        }
                        button {
                            class: if form.install == InstallChoice::Auto { "segment chosen" } else { "segment" },
                            aria_pressed: form.install == InstallChoice::Auto,
                            onclick: set_install(InstallChoice::Auto),
                            "Automatically"
                        }
                    }
                }
                div { class: "field-group",
                    div { class: "field-head", span { class: "field-label", "Update yetack" } FieldHelp { field: "the update", text: UPDATE_HELP } }
                    div { class: "segmented", role: "group", aria_label: "Update yetack",
                        button {
                            class: if form.update == UpdateChoice::Ask { "segment chosen" } else { "segment" },
                            aria_pressed: form.update == UpdateChoice::Ask,
                            onclick: set_update(UpdateChoice::Ask),
                            "Ask"
                        }
                        button {
                            class: if form.update == UpdateChoice::Auto { "segment chosen" } else { "segment" },
                            aria_pressed: form.update == UpdateChoice::Auto,
                            onclick: set_update(UpdateChoice::Auto),
                            "Automatically"
                        }
                    }
                }
            }
            div { class: "field-group",
                div { class: "field-head", label { class: "field-label", r#for: FORM_LIST_ID, "List command" } FieldHelp { field: "the list command", text: LIST_HELP } }
                textarea {
                    id: FORM_LIST_ID,
                    class: "text-input mono field-textarea",
                    spellcheck: false,
                    placeholder: "cloud list --json",
                    value: "{form.list}",
                    oninput: type_into(|form| &mut form.list),
                }
            }
            div { class: "form-row halves",
                div { class: "field-group",
                    div { class: "field-head", label { class: "field-label", r#for: FORM_START_ID, "Start command" span { class: "optional", "optional" } } FieldHelp { field: "the start command", text: START_HELP } }
                    input {
                        id: FORM_START_ID,
                        class: "text-input mono",
                        r#type: "text",
                        spellcheck: false,
                        placeholder: "cloud start {{name}}",
                        value: "{form.start}",
                        oninput: type_into(|form| &mut form.start),
                    }
                }
                div { class: "field-group",
                    div { class: "field-head", label { class: "field-label", r#for: FORM_STOP_ID, "Stop command" span { class: "optional", "optional" } } FieldHelp { field: "the stop command", text: STOP_HELP } }
                    input {
                        id: FORM_STOP_ID,
                        class: "text-input mono",
                        r#type: "text",
                        spellcheck: false,
                        placeholder: "cloud stop {{name}}",
                        value: "{form.stop}",
                        oninput: type_into(|form| &mut form.stop),
                    }
                }
            }
            div { class: "form-row halves",
                div { class: "field-group",
                    div { class: "field-head", label { class: "field-label", r#for: FORM_HOST_ID, "SSH host" span { class: "optional", "optional" } } FieldHelp { field: "the SSH host", text: HOST_HELP } }
                    input {
                        id: FORM_HOST_ID,
                        class: "text-input mono",
                        r#type: "text",
                        spellcheck: false,
                        placeholder: "{{name}}",
                        value: "{form.host}",
                        oninput: type_into(|form| &mut form.host),
                    }
                }
                div { class: "field-group",
                    div { class: "field-head", label { class: "field-label", r#for: FORM_FOLDER_ID, "Default folder" span { class: "optional", "optional" } } FieldHelp { field: "the default folder", text: FOLDER_HELP } }
                    input {
                        id: FORM_FOLDER_ID,
                        class: "text-input mono",
                        r#type: "text",
                        spellcheck: false,
                        placeholder: "/home/me/work/app",
                        value: "{form.default_folder}",
                        oninput: type_into(|form| &mut form.default_folder),
                    }
                }
            }
            div { class: "field-group",
                div { class: "field-head", label { class: "field-label", r#for: FORM_CLAUDE_ID, "Claude command" span { class: "optional", "optional" } } FieldHelp { field: "the Claude command", text: CLAUDE_HELP } }
                input {
                    id: FORM_CLAUDE_ID,
                    class: "text-input mono",
                    r#type: "text",
                    spellcheck: false,
                    placeholder: "claude",
                    value: "{form.claude_command}",
                    oninput: type_into(|form| &mut form.claude_command),
                }
            }
            div { class: "field-group",
                div { class: "field-head", span { class: "field-label", "Environment of ssh" span { class: "optional", "optional" } } FieldHelp { field: "the environment of ssh", text: ENVIRONMENT_HELP } }
                div { class: "env-rows",
                    for (index, row) in form.environment.iter().cloned().enumerate() {
                        div { key: "{index}", class: "env-row",
                            input {
                                class: "text-input mono",
                                r#type: "text",
                                spellcheck: false,
                                aria_label: "Variable",
                                placeholder: "NAME",
                                value: "{row.variable}",
                                oninput: move |event: FormEvent| {
                                    let typed = event.value();
                                    cockpit.update(move |state| machine_sources::edit_form(state, |form| {
                                        if let Some(row) = form.environment.get_mut(index) {
                                            row.variable = typed;
                                        }
                                    }));
                                },
                            }
                            input {
                                class: "text-input mono",
                                r#type: "text",
                                spellcheck: false,
                                aria_label: "Value",
                                placeholder: "value",
                                value: "{row.value}",
                                oninput: move |event: FormEvent| {
                                    let typed = event.value();
                                    cockpit.update(move |state| machine_sources::edit_form(state, |form| {
                                        if let Some(row) = form.environment.get_mut(index) {
                                            row.value = typed;
                                        }
                                    }));
                                },
                            }
                            button {
                                class: "icon-button small",
                                title: "Remove the variable",
                                aria_label: "Remove the variable",
                                onclick: move |_| cockpit.update(move |state| machine_sources::edit_form(state, |form| {
                                    if index < form.environment.len() {
                                        form.environment.remove(index);
                                    }
                                })),
                                Icon { kind: IconKind::Close, size: 12 }
                            }
                        }
                    }
                    button { class: "add-machine env-add", onclick: add_variable,
                        Icon { kind: IconKind::Plus, size: 14 }
                        "Add a variable"
                    }
                }
            }
            div { class: "test-box",
                div { class: "test-head",
                    button {
                        class: "button small",
                        disabled: testing,
                        title: "Run the list command now, and show what it lists",
                        onclick: test,
                        if testing {
                            span { class: "spinner", aria_hidden: true }
                        }
                        "Test"
                    }
                    span { class: "test-summary",
                        match &form.test {
                            SourceTest::NotRun => "Runs the list command once, without saving.".to_owned(),
                            SourceTest::Running => "Running the list command…".to_owned(),
                            SourceTest::Listed(machines) => format!("The list command gave {}.", format::count(machines.len(), "machine", "machines")),
                            SourceTest::Failed(_) => String::new(),
                        }
                    }
                }
                match form.test.clone() {
                    SourceTest::Listed(machines) => rsx! {
                        div { class: "test-rows",
                            for machine in machines {
                                span { key: "name-{machine.name}", class: "mono", title: "{machine.name}", "{machine.name}" }
                                span { class: "mono", title: "{machine.host}", "{machine.host}" }
                                span { class: "dim", "{machine.shown_state()}" }
                            }
                        }
                    },
                    SourceTest::Failed(failure) => rsx! {
                        ListFailureView { failure, command: LIST_COMMAND }
                    },
                    SourceTest::NotRun | SourceTest::Running => rsx! {},
                }
            }
            if let Some(error) = &form.error {
                span { class: "form-error", role: "alert", "{error}" }
            }
            div { class: "machine-add-actions",
                span { class: "hint", "Saved in config.toml, under [[machine_sources]]." }
                div { class: "machine-edit-actions",
                    button { class: "button small", onclick: move |_| cockpit.update(machine_sources::close_form), "Cancel" }
                    button { class: "button primary small", onclick: save, if new { "Add the source" } else { "Save the source" } }
                }
            }
        }
    }
}

/// "Add a source", which opens the form for a new source in its place.
#[component]
pub fn AddSource(view: MachinesView) -> Element {
    let cockpit: Cockpit = use_context();
    let adding = view
        .source_form
        .filter(|form| form.editing.is_none())
        .map(|form| *form);
    let Some(shown) = use_presence(adding) else {
        return rsx! {
            button {
                class: "add-machine",
                onclick: move |_| cockpit.update(|state| machine_sources::open_form(state, None)),
                Icon { kind: IconKind::Plus, size: 14 }
                "Add a source"
            }
        };
    };
    rsx! {
        div {
            key: "{shown.opening}",
            class: if shown.leaving { "presence leaving" } else { "presence" },
            inert: shown.leaving.then_some(true),
            SourceFormView { form: shown.value }
        }
    }
}

/// The rows of a source's ⋯ menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SourceItem {
    Edit,
    Remove,
}

const SOURCE_ITEMS: [SourceItem; 2] = [SourceItem::Edit, SourceItem::Remove];

impl SourceItem {
    fn row(self) -> FlatRow {
        let (label, key, title) = match self {
            Self::Edit => (
                "Edit the source",
                'e',
                "Change its command, its machines' host or how they run claude",
            ),
            Self::Remove => (
                "Remove from the app",
                'r',
                "Forget the source and its machines. They keep running.",
            ),
        };
        FlatRow {
            label: label.into(),
            key,
            enabled: true,
            title: title.to_owned(),
            divided: self == Self::Remove,
            danger: self == Self::Remove,
        }
    }
}

#[component]
pub fn SourceMenuView(open: Option<SourceMenu>) -> Element {
    let cockpit: Cockpit = use_context();
    let Some(shown) = use_presence(open) else {
        return rsx! {};
    };
    let menu = shown.value;
    let key = format!("{}-{}", shown.opening, menu.source);
    let rows: Vec<FlatRow> = SOURCE_ITEMS.iter().map(|item| item.row()).collect();
    rsx! {
        div {
            class: if shown.leaving { "presence leaving" } else { "presence" },
            inert: shown.leaving.then_some(true),
            onclick: move |event| event.stop_propagation(),
            for key in [key] {
                FlatMenu {
                    key: "{key}",
                    x: menu.x,
                    y: menu.y,
                    rows: rows.clone(),
                    focus_back: None,
                    class: "server-menu",
                    on_pick: {
                        let source = menu.source.clone();
                        move |index: usize| match SOURCE_ITEMS.get(index) {
                            Some(SourceItem::Edit) => {
                                let source = source.clone();
                                cockpit.update(move |state| machine_sources::open_form(state, Some(&source)));
                            }
                            Some(SourceItem::Remove) => {
                                let change = {
                                    let mut signal = cockpit.state;
                                    machine_sources::remove(&mut signal.write(), &source)
                                };
                                cockpit.change_machines(change);
                            }
                            None => {}
                        }
                    },
                }
            }
        }
    }
}

/// Names a source machine's busy agents before its stop command ends them, or the stop that waits
/// for them. Each answer gives the Machines page back.
#[component]
pub fn ConfirmStopDialog(machine: MachineId) -> Element {
    let cockpit: Cockpit = use_context();
    let (confirmation, agents) = {
        let state = cockpit.state.read();
        let Some(known) = state.machines.get(machine) else {
            return rsx! {};
        };
        let name = MachineName::new(known).name;
        let Some(confirmation) = source_stop::confirmation(&state, machine, &name) else {
            return rsx! {};
        };
        let agents = busy_rows(&state, &confirmation.agents);
        (confirmation, agents)
    };
    let StopConfirmation {
        title,
        text,
        list_note,
        waiting,
        offers_wait,
        ..
    } = confirmation;
    let close = move |_| cockpit.update(|state| state.ui.close_dialog());
    let stop_now = move |_| cockpit.stop_source_machine(machine, source_stop::stop_now);
    let focus = move |event: MountedEvent| async move {
        // The dialog may have closed already: nothing to focus then.
        let _ = event.data().set_focus(true).await;
    };
    rsx! {
        div {
            class: "dialog confirm-update",
            role: "alertdialog",
            aria_label: "{title}",
            onclick: move |event| event.stop_propagation(),
            div { class: "dialog-head",
                h2 { "{title}" }
                button { class: "icon-button small", aria_label: "Close", onclick: close,
                    Icon { kind: IconKind::Close, size: 14 }
                }
            }
            p { class: "dialog-text", "{text}" }
            if let Some(note) = list_note {
                p { class: "dialog-text list-note", "{note}" }
            }
            if !agents.is_empty() {
                BusyAgentList { agents }
            }
            div { class: "dialog-actions",
                if waiting {
                    button {
                        class: "button",
                        onclick: move |_| cockpit.update(|state| source_stop::cancel_wait(state, machine)),
                        "Keep it running"
                    }
                    button { class: "button primary", onmounted: focus, onclick: stop_now, "Stop now" }
                } else if offers_wait {
                    button { class: "button", onclick: close, "Cancel" }
                    button { class: "button", onclick: stop_now, "Stop now" }
                    button {
                        class: "button primary",
                        onmounted: focus,
                        onclick: move |_| cockpit.stop_source_machine(machine, source_stop::stop_when_idle),
                        "Stop when idle"
                    }
                } else {
                    button { class: "button", onclick: close, "Cancel" }
                    button { class: "button primary", onmounted: focus, onclick: stop_now, "Stop now" }
                }
            }
        }
    }
}
