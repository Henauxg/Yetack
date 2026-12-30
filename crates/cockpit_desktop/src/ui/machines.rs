//! The "Machines" page: a row per machine, Local first, with its status, its daemon's version and
//! what to do about it, and the form that adds a server. A row opens the machine's own page (module
//! `machine_page`), whose ⋯ menu edits, copies or removes a server.

use std::cmp::Ordering;
use std::rc::Rc;
use std::time::Instant;

use cockpit_app::format;
use cockpit_app::machine::MachineId;
use cockpit_app::state::daemon_probe::{APP_BIN_FOLDER, LinuxCpu, UNIT_FILE};
use cockpit_app::state::harnesses::HarnessNote;
use cockpit_app::state::machine_status::{StatusAction, StripAction};
use cockpit_app::state::machines::{
    self, MachineChange, MachineRow, RowNote, RowVersion, ServerRow, UpdateLine, VersionCell,
};
use cockpit_app::state::server_setup::{
    self, BootStart, InstallReport, InstallStep, ServerSetup, SetupStage, Starter,
};
use cockpit_app::state::update_offer::ProgramBuild;
use cockpit_app::state::update_plan::SendProgress;
use cockpit_app::state::{
    MachineEdit, MachineMenu, MachinesView, claude_command, daemon_update, machine_sources,
    source_stop,
};
use cockpit_protocol::PROGRAM;
use dioxus::html::ScrollBehavior;
use dioxus::prelude::*;

use crate::bridge;
use crate::connection::{Clock, Cockpit};
use crate::desktop_state::DesktopDialog;
use crate::machine_line::{self, LineAction};
use crate::ui::field_help::FieldHelp;
use crate::ui::icons::{Icon, IconKind};
use crate::ui::machine_page::{MachineBody, MachineHead};
use crate::ui::machine_sources::{AddSource, SourceCardView, SourceMenuView};
use crate::ui::menu::{FlatMenu, FlatRow};
use crate::ui::presence::use_presence;
use crate::ui::profiles::CommandBox;

/// Between the parts of a machine row's detail line.
const DETAIL_SEPARATOR: &str = " · ";

// The ids that tie the server forms' labels to their inputs.
const ADD_HOST_ID: &str = "add-server-host";
const ADD_NAME_ID: &str = "add-server-name";
const ADD_PATH_ID: &str = "add-server-path";
const EDIT_HOST_ID: &str = "edit-server-host";
const EDIT_NAME_ID: &str = "edit-server-name";
const EDIT_PATH_ID: &str = "edit-server-path";
const EDIT_SOURCE_ID: &str = "edit-server-source";
const ADD_CLAUDE_ID: &str = "add-server-claude";
const EDIT_CLAUDE_ID: &str = "edit-server-claude";

/// What the Claude command field takes, in both server forms.
const CLAUDE_HELP: &str = "How the daemon runs claude on this server, in the agent's folder: for example, direnv exec . claude, to load the folder's environment first.";

/// What the SSH host field takes, in both server forms.
const HOST_HELP: &str = "The server as you name it to ssh: a host from your SSH config, or user@host. The app connects with your SSH keys.";

/// What the name field does, in both server forms.
const NAME_HELP: &str =
    "What the app calls this server in the sidebar and the lists. Leave it empty to use the host.";

/// The class of the releases in the version cell when the commits show under them.
const RELEASE_LINE: &str = "version-release";

/// The width of a server's menu in the style sheet (`.server-menu`): the menu opens with its right
/// edge under its button's.
const MENU_WIDTH: f64 = 220.0;
/// The room between the ⋯ button and the menu under it.
const MENU_GAP: f64 = 4.0;

/// A laptop for this computer, a server otherwise.
pub fn machine_icon(local: bool) -> IconKind {
    if local {
        IconKind::Laptop
    } else {
        IconKind::Server
    }
}

/// What a row's button, or a link of a machine's line in the sidebar, does.
pub fn run_action(cockpit: Cockpit, machine: MachineId, action: LineAction) {
    let action = match action {
        LineAction::Shared(action) => action,
        LineAction::ChooseDaemon => {
            cockpit.change_desktop(|desktop| desktop.dialog = Some(DesktopDialog::NoDaemon));
            return;
        }
    };
    match action {
        StatusAction::Update(_) => cockpit.update(|state| daemon_update::open(state, machine)),
        StatusAction::Retry => cockpit.retry_machine(machine),
        StatusAction::Disconnect => cockpit.disconnect_machine(machine),
        StatusAction::Connect => cockpit.connect_machine(machine),
        StatusAction::StartDaemon => cockpit.start_daemon(machine),
        StatusAction::StartMachine => {
            cockpit.change_machines(MachineChange::StartSourceMachine(machine));
        }
        StatusAction::InstallDaemon => {
            cockpit.change_machines(MachineChange::SourceInstall(machine))
        }
    }
}

/// What a link of a line in the sidebar's strip does, on the machines the line speaks for.
pub fn run_strip_action(cockpit: Cockpit, machines: &[MachineId], action: StripAction<LineAction>) {
    match action {
        StripAction::Machine(action) => {
            if let Some(&machine) = machines.first() {
                run_action(cockpit, machine, action);
            }
        }
        StripAction::UpdateAll => cockpit.update_all(machines),
        StripAction::RetryAll => {
            for &machine in machines {
                cockpit.retry_machine(machine);
            }
        }
        StripAction::DisconnectAll => {
            for &machine in machines {
                cockpit.disconnect_machine(machine);
            }
        }
        StripAction::Details => cockpit.update(machines::open_list),
    }
}

#[component]
pub fn MachinesPage(view: MachinesView) -> Element {
    let cockpit: Cockpit = use_context();
    let (rows, cards) = {
        let state = cockpit.state.read();
        let local = &cockpit.desktop.read().local;
        (
            machine_line::rows(&state, local),
            machine_sources::cards(&state),
        )
    };
    let opened = view
        .opened
        .and_then(|machine| rows.iter().find(|row| row.machine == machine).cloned());
    let (servers, sourced): (Vec<_>, Vec<_>) =
        rows.iter().cloned().partition(|row| row.source.is_none());
    let menu_open = view.menu.is_some() || view.source_menu.is_some();
    let menu = view.menu.and_then(|menu| {
        let row = rows.iter().find(|row| row.machine == menu.machine)?;
        Some(OpenMenu {
            menu,
            server: row.server.clone()?,
        })
    });
    rsx! {
        div {
            class: "page-form profiles machines",
            role: "region",
            aria_label: "Machines",
            onclick: move |_| {
                if menu_open {
                    cockpit.update(|state| {
                        machines::close_menu(state);
                        machine_sources::close_menu(state);
                    });
                }
            },
            match opened {
                Some(row) => rsx! {
                    MachineHead {
                        menu_open: view.menu.is_some_and(|menu| menu.machine == row.machine),
                        row: row.clone(),
                    }
                    div { class: "page-body machine-page",
                        MachineBody { key: "{row.machine.get()}", row, view: view.clone() }
                    }
                },
                None => rsx! {
                    div { class: "page-head",
                        h2 { "Machines" }
                    }
                    div { class: "page-body",
                        div { class: "machine-table",
                            div { class: "machine-columns",
                                span {}
                                span { "Machine" }
                                span { "Status" }
                                span { "Yetack" }
                                span {}
                                span {}
                            }
                            for row in servers {
                                MachineRowView {
                                    key: "{row.machine.get()}",
                                    focused: view.focus == Some(row.machine),
                                    row: row.clone(),
                                }
                                if let Some(report) = row.boot_offer.clone() {
                                    BootOffer {
                                        key: "boot-{row.machine.get()}",
                                        machine: row.machine,
                                        name: row.name.name.clone(),
                                        report,
                                    }
                                }
                            }
                        }
                        for card in cards {
                            SourceCardView {
                                key: "{card.name}",
                                rows: sourced.iter().filter(|row| card.machines.contains(&row.machine)).cloned().collect::<Vec<_>>(),
                                card: card.clone(),
                                view: view.clone(),
                            }
                        }
                        div { class: "machine-foot",
                            AddServer { view: view.clone() }
                            AddSource { view: view.clone() }
                        }
                    }
                },
            }
            ServerMenu { open: menu }
            SourceMenuView { open: view.source_menu.clone() }
        }
    }
}

/// Opens the ⋯ menu of `machine` under its `button`, or closes it.
pub fn open_menu_under(
    cockpit: Cockpit,
    machine: MachineId,
    button: Option<Rc<MountedData>>,
    event: &MouseEvent,
) {
    // The page closes an open menu on the clicks it gets.
    event.stop_propagation();
    let Some(button) = button else {
        return;
    };
    spawn(async move {
        // The page may have gone meanwhile: no menu then.
        let Ok(rect) = button.get_client_rect().await else {
            return;
        };
        // Whole pixels are enough to place a menu.
        #[expect(
            clippy::cast_possible_truncation,
            reason = "a window's pixels fit in i32"
        )]
        let (x, y) = (
            (rect.max_x() - MENU_WIDTH).round() as i32,
            (rect.max_y() + MENU_GAP).round() as i32,
        );
        cockpit.update(|state| machines::toggle_menu(state, machine, x, y));
    });
}

/// A machine in the list. A click anywhere on it opens the machine's page, and the arrow at its
/// end is the button the keys reach.
#[component]
pub fn MachineRowView(row: MachineRow<LineAction>, focused: bool) -> Element {
    let cockpit: Cockpit = use_context();
    let MachineRow {
        machine,
        name,
        place,
        agents,
        note,
        tone,
        chip,
        error,
        detail,
        version,
        action,
        harness_note,
        harness_update,
        // The machine's page has its menu.
        server: _,
        // The page shows it under the row.
        boot_offer: _,
        source: _,
        offers_stop,
    } = row;
    let agents_text = format::count(agents, "agent", "agents");
    let words = error
        .clone()
        .map(UnderRow::Error)
        .or(detail.map(UnderRow::Detail));
    // The machine's page has the lines that always hold, such as where its agents stop.
    let note = note.filter(|note| !matches!(note, RowNote::Text(_)));
    rsx! {
        div {
            class: "machine-grid-row opens",
            // The page opened on this machine, from the error under its line.
            onmounted: move |event| async move {
                if focused {
                    // The page may have closed before the scroll: nothing to do then.
                    let _ = event.data().scroll_to(ScrollBehavior::Smooth).await;
                    // Once: the row mounts again as the list comes back, which leaves it be.
                    cockpit.update(machines::focus_shown);
                }
            },
            onclick: move |_| cockpit.update(|state| machines::open_machine(state, machine)),
            span { class: "machine-cell-icon", Icon { kind: machine_icon(name.local), size: 18 } }
            div { class: "machine-cell-main",
                span { class: "machine-cell-name", "{name.name}" }
                span { class: "machine-cell-detail", "{place}{DETAIL_SEPARATOR}{agents_text}" }
                if let Some(note) = note {
                    RowNoteView { note }
                }
                HarnessNoteView { note: harness_note }
            }
            span { class: "machine-cell-state",
                span { class: "machine-chip {tone.class()}", title: error.unwrap_or_default(),
                    span { class: "chip-dot", aria_hidden: true }
                    "{chip}"
                }
                StopLink { machine, name: name.name.clone(), offered: offers_stop }
            }
            span { class: "machine-cell-version mono",
                if let Some(version) = version {
                    VersionCellView { version }
                }
            }
            span { class: "machine-cell-action",
                if let Some(action) = action {
                    button {
                        class: if matches!(action, LineAction::Shared(StatusAction::Update(_))) { "button small line-button primary" } else { "button small line-button" },
                        onclick: move |event| {
                            event.stop_propagation();
                            run_action(cockpit, machine, action);
                        },
                        "{action.button_label()}"
                    }
                }
            }
            span { class: "machine-cell-open",
                HarnessMark { update: harness_update }
                button {
                    class: "icon-button tiny",
                    title: "Open {name.name}",
                    aria_label: "Open {name.name}",
                    onclick: move |event| {
                        event.stop_propagation();
                        cockpit.update(|state| machines::open_machine(state, machine));
                    },
                    Icon { kind: IconKind::ChevronRight, size: 16 }
                }
            }
            RowWords { words }
        }
    }
}

/// "Updating Claude Code…" or "Claude Code update failed", under the machine's detail.
#[component]
fn HarnessNoteView(note: Option<HarnessNote>) -> Element {
    let Some(shown) = use_presence(note) else {
        return rsx! {};
    };
    let (text, class) = match shown.value {
        HarnessNote::Updating(text) => (text, "machine-cell-note"),
        HarnessNote::Failed(text) => (text, "machine-cell-note failed"),
    };
    rsx! {
        div { class: if shown.leaving { "machine-error-fold leaving" } else { "machine-error-fold" },
            div { class: "machine-error-clip",
                span { class, "{text}" }
            }
        }
    }
}

/// The mark of a machine with a program to update, which names it.
#[component]
fn HarnessMark(update: Option<String>) -> Element {
    let Some(shown) = use_presence(update) else {
        return rsx! {};
    };
    rsx! {
        span {
            class: if shown.leaving { "machine-newer presence-fade leaving" } else { "machine-newer presence-fade" },
            role: "img",
            title: "{shown.value}",
            aria_label: "{shown.value}",
            Icon { kind: IconKind::Newer, size: 15 }
        }
    }
}

/// What a machine's row in the page has under it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnderRow {
    /// What failed, in the red box.
    Error(String),
    /// Words that are no failure, dim.
    Detail(String),
}

/// The whole error under the row, across its width: wrapped, and selectable to copy. Words that
/// are no failure show there dim. They fold open and shut as they come and go.
#[component]
pub fn RowWords(words: Option<UnderRow>) -> Element {
    let Some(shown) = use_presence(words) else {
        return rsx! {};
    };
    let (words, class) = match shown.value {
        UnderRow::Error(error) => (error, "machine-cell-error"),
        UnderRow::Detail(detail) => (detail, "machine-cell-error quiet"),
    };
    rsx! {
        div {
            class: if shown.leaving { "machine-error-fold leaving" } else { "machine-error-fold" },
            // A click that selects the words opens nothing.
            onclick: move |event| event.stop_propagation(),
            div { class: "machine-error-clip",
                p { class, "{words}" }
            }
        }
    }
}

/// The Stop of a running source machine, beside its chip. It fades out once the stop command
/// runs or the machine stops.
#[component]
pub fn StopLink(machine: MachineId, name: String, offered: bool) -> Element {
    let cockpit: Cockpit = use_context();
    let Some(shown) = use_presence(offered.then_some(())) else {
        return rsx! {};
    };
    rsx! {
        button {
            key: "{shown.opening}",
            class: if shown.leaving { "link-button machine-stop leaving" } else { "link-button machine-stop" },
            inert: shown.leaving.then_some(true),
            title: "Runs the source's stop command, which ends the machine's agents",
            aria_label: "Stop {name}",
            onclick: move |event: MouseEvent| {
                event.stop_propagation();
                cockpit.stop_source_machine(machine, source_stop::stop);
            },
            "Stop"
        }
    }
}

/// The releases over the commits, in a grid whose columns line up. A screen reader reads the
/// builds as one text instead.
#[component]
pub fn VersionCellView(version: RowVersion) -> Element {
    let grid = match version.cell() {
        VersionCell::Runs { release, commit } => rsx! {
            span { class: "version-grid runs", aria_hidden: true,
                span { class: if commit.is_some() { RELEASE_LINE }, "{release}" }
                if let Some(commit) = &commit {
                    span { class: "version-commit", "{commit}" }
                }
            }
        },
        VersionCell::Update { releases, commits } => rsx! {
            span { class: "version-grid", aria_hidden: true,
                UpdateLineView { line: releases, small: commits.is_some() }
                if let Some(commits) = commits {
                    UpdateLineView { line: commits, small: false }
                }
            }
        },
    };
    rsx! {
        span { class: "visually-hidden", "{version}" }
        {grid}
    }
}

/// The three cells of a line of an update: the daemon's side, an arrow, then this app's. `small`
/// is for the releases above the commits.
#[component]
fn UpdateLineView(line: UpdateLine, small: bool) -> Element {
    let UpdateLine { from, to } = line;
    let (line_class, arrow) = if small { (RELEASE_LINE, 10) } else { ("", 12) };
    rsx! {
        span { class: "version-from {line_class}", if let Some(from) = from { "{from}" } }
        Icon { kind: IconKind::ArrowRight, size: arrow }
        span { class: "version-to {line_class}", if let Some(to) = to { "{to}" } }
    }
}

/// The only part of a row that reads the clock, so its tick renders this text alone.
#[component]
pub fn RowNoteView(note: RowNote) -> Element {
    let Clock(now) = use_context::<Clock>();
    // Reading the clock counts down to the next try every second.
    let _tick = now();
    rsx! {
        span { class: "machine-cell-note", "{note.text(Instant::now())}" }
    }
}

/// A server's open menu, and what it acts on.
#[derive(Debug, Clone, PartialEq)]
struct OpenMenu {
    menu: MachineMenu,
    server: ServerRow,
}

/// The rows of a server's menu, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ServerItem {
    /// Disconnect, or Connect for a server the user disconnected.
    Connection,
    Edit,
    CopyHost,
    Remove,
}

const SERVER_ITEMS: [ServerItem; 4] = [
    ServerItem::Connection,
    ServerItem::Edit,
    ServerItem::CopyHost,
    ServerItem::Remove,
];

impl ServerItem {
    fn row(self, server: &ServerRow) -> FlatRow {
        let (label, key) = match self {
            Self::Connection if server.off => (StatusAction::Connect.label(), 'n'),
            Self::Connection => (StatusAction::Disconnect.label(), 'd'),
            Self::Edit => ("Edit the server", 'e'),
            Self::CopyHost => ("Copy the SSH host", 'c'),
            Self::Remove => ("Remove from the app", 'r'),
        };
        let title = match self {
            Self::Connection if server.off => "Try to reach the server again",
            Self::Connection if server.editable => {
                "Stop trying to reach the server. Its agents keep running there."
            }
            Self::Connection => "The app follows the server's update: disconnect once it ends",
            Self::Edit if server.editable => "Change how the app reaches the server, or its name",
            Self::Edit => "Its update runs with the server's config: edit it once the update ends",
            Self::CopyHost => server.host.as_str(),
            Self::Remove => "Forget the server. Its agents keep running there.",
        };
        FlatRow {
            label: label.into(),
            key,
            enabled: match self {
                Self::Connection => server.off || server.editable,
                Self::Edit => server.editable,
                Self::CopyHost | Self::Remove => true,
            },
            title: title.to_owned(),
            divided: self == Self::Remove,
            danger: self == Self::Remove,
        }
    }
}

#[component]
fn ServerMenu(open: Option<OpenMenu>) -> Element {
    let cockpit: Cockpit = use_context();
    let Some(shown) = use_presence(open) else {
        return rsx! {};
    };
    let OpenMenu { menu, server } = shown.value;
    let machine = menu.machine;
    // A menu opened on another server starts with nothing highlighted.
    let key = format!("{}-{}", shown.opening, machine.get());
    let rows: Vec<FlatRow> = SERVER_ITEMS.iter().map(|item| item.row(&server)).collect();
    rsx! {
        div {
            class: if shown.leaving { "presence leaving" } else { "presence" },
            inert: shown.leaving.then_some(true),
            // A click in the menu stays in it: the page closes the menu on the clicks it gets.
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
                        let (host, off) = (server.host.clone(), server.off);
                        move |index: usize| match SERVER_ITEMS.get(index) {
                            Some(ServerItem::Connection) => {
                                cockpit.update(machines::close_menu);
                                if off {
                                    cockpit.connect_machine(machine);
                                } else {
                                    cockpit.disconnect_machine(machine);
                                }
                            }
                            Some(ServerItem::Edit) => {
                                cockpit.update(|state| machines::start_edit(state, machine));
                            }
                            Some(ServerItem::CopyHost) => {
                                bridge::copy_to_clipboard(host.clone());
                                cockpit.update(machines::close_menu);
                            }
                            Some(ServerItem::Remove) => {
                                cockpit.update(machines::close_menu);
                                cockpit.change_machines(MachineChange::Remove(machine));
                            }
                            None => {}
                        }
                    },
                }
            }
        }
    }
}

/// "Add a server", which opens the form for a new server in its place.
#[component]
fn AddServer(view: MachinesView) -> Element {
    let cockpit: Cockpit = use_context();
    let Some(shown) = use_presence(view.adding.then_some(view)) else {
        return rsx! {
            button { class: "add-machine", onclick: move |_| cockpit.update(machines::open_add_form),
                Icon { kind: IconKind::Plus, size: 14 }
                "Add a server"
            }
        };
    };
    let view = shown.value;
    let setup = cockpit.state.read().machines.setup.clone();
    if let Some(setup) = setup {
        return rsx! {
            div {
                key: "{shown.opening}",
                class: if shown.leaving { "machine-add setup leaving" } else { "machine-add setup" },
                inert: shown.leaving.then_some(true),
                role: "group",
                aria_label: "Set up the server",
                SetupPanel { setup }
            }
        };
    }
    let add = move |_| cockpit.add_server();
    let type_into = move |field: fn(&mut MachinesView) -> &mut String| {
        move |event: FormEvent| {
            let typed = event.value();
            cockpit.update(|state| machines::with_view(state, |view| *field(view) = typed));
        }
    };
    rsx! {
        div {
            key: "{shown.opening}",
            class: if shown.leaving { "machine-add leaving" } else { "machine-add" },
            inert: shown.leaving.then_some(true),
            role: "group",
            aria_label: "Add a server",
            div { class: "form-row",
                div { class: "field-group",
                    div { class: "field-head", label { class: "field-label", r#for: ADD_HOST_ID, "SSH host" } FieldHelp { field: "the SSH host", text: HOST_HELP } }
                    input {
                        id: ADD_HOST_ID,
                        class: "text-input mono",
                        r#type: "text",
                        spellcheck: false,
                        placeholder: "devbox, or dev@devbox",
                        value: "{view.host}",
                        onmounted: move |event| async move {
                            // The form may have closed already: nothing to focus then.
                            let _ = event.data().set_focus(true).await;
                        },
                        oninput: type_into(|view| &mut view.host),
                    }
                }
                div { class: "field-group",
                    div { class: "field-head", label { class: "field-label", r#for: ADD_NAME_ID, "Name in the app" } FieldHelp { field: "the name in the app", text: NAME_HELP } }
                    input {
                        id: ADD_NAME_ID,
                        class: "text-input",
                        r#type: "text",
                        spellcheck: false,
                        placeholder: "The host",
                        value: "{view.name}",
                        oninput: type_into(|view| &mut view.name),
                    }
                }
            }
            div { class: "field-group",
                div { class: "field-head",
                    label { class: "field-label", r#for: ADD_PATH_ID,
                        "Path of {PROGRAM} on the server"
                        span { class: "optional", "optional" }
                    }
                    FieldHelp {
                        field: "the path of {PROGRAM}",
                        text: "Where {PROGRAM} is on the server, as an absolute path. Leave it empty and the app looks for it on the server's PATH and in the usual folders, such as ~/.local/bin. When it finds none, it offers to install the daemon it has for the server's system.",
                    }
                }
                input {
                    id: ADD_PATH_ID,
                    class: "text-input mono",
                    r#type: "text",
                    spellcheck: false,
                    placeholder: "Found, or installed by the app",
                    value: "{view.remote_command}",
                    oninput: type_into(|view| &mut view.remote_command),
                }
            }
            div { class: "field-group",
                div { class: "field-head",
                    label { class: "field-label", r#for: ADD_CLAUDE_ID,
                        "Claude command"
                        span { class: "optional", "optional" }
                    }
                    FieldHelp { field: "the Claude command", text: CLAUDE_HELP }
                }
                input {
                    id: ADD_CLAUDE_ID,
                    class: "text-input mono",
                    r#type: "text",
                    spellcheck: false,
                    placeholder: claude_command::PLACEHOLDER,
                    value: "{view.claude_command}",
                    oninput: type_into(|view| &mut view.claude_command),
                }
            }
            if let Some(error) = &view.error {
                span { class: "form-error", role: "alert", "{error}" }
            }
            div { class: "machine-add-actions",
                span { class: "hint",
                    "The app connects with your SSH keys, as ssh does. When the server has no {PROGRAM}, the app offers to install it."
                }
                div { class: "machine-edit-actions",
                    button { class: "button small", onclick: move |_| cockpit.update(machines::close_add_form), "Cancel" }
                    button { class: "button primary small", onclick: add, "Add the server" }
                }
            }
        }
    }
}

/// One step of a setup: done, under way, failed, waiting for the user, or still to come.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mark {
    Done,
    Now,
    Failed,
    Warn,
    Later,
}

#[component]
fn SetupStepRow(mark: Mark, title: String, detail: Option<String>) -> Element {
    let (class, icon) = match mark {
        Mark::Done => ("done", rsx! { Icon { kind: IconKind::Check, size: 14 } }),
        Mark::Now => (
            "now",
            rsx! { span { class: "spinner", role: "status", aria_label: "In progress" } },
        ),
        Mark::Failed => ("failed", rsx! { Icon { kind: IconKind::Close, size: 14 } }),
        Mark::Warn => ("warn", rsx! { Icon { kind: IconKind::Warning, size: 14 } }),
        Mark::Later => ("", rsx! { Icon { kind: IconKind::Circle, size: 12 } }),
    };
    rsx! {
        li { class,
            span { class: "update-mark", {icon} }
            span { class: "step-text",
                "{title}"
                if let Some(detail) = detail {
                    span { class: "step-detail",
                        span { "{detail}" }
                    }
                }
            }
        }
    }
}

/// How the setup's current step stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CurrentStep {
    Runs,
    Failed,
}

/// The mark of `step` while `current` stands as `standing` says.
fn mark_of(step: InstallStep, current: InstallStep, standing: CurrentStep) -> Mark {
    match (step.cmp(&current), standing) {
        (Ordering::Less, _) => Mark::Done,
        (Ordering::Equal, CurrentStep::Runs) => Mark::Now,
        (Ordering::Equal, CurrentStep::Failed) => Mark::Failed,
        (Ordering::Greater, _) => Mark::Later,
    }
}

/// A new server's setup, in the form's place: what the app found, its offer to install, the
/// install's steps, then what the daemon still needs.
#[component]
fn SetupPanel(setup: ServerSetup) -> Element {
    let cockpit: Cockpit = use_context();
    let name = setup.server.config.name.clone();
    let host = setup.server.config.host.clone();
    let release = ProgramBuild::this_program().version.to_string();
    let close = move |_| cockpit.update(server_setup::close);
    let done = move |_| {
        cockpit.update(|state| {
            server_setup::close(state);
            machines::close_add_form(state);
        });
    };
    let stage: &'static str = (&setup.stage).into();
    let content = match setup.stage {
        SetupStage::Looking => rsx! {
            SetupHead { title: format!("Set up {name}"), lead: format!("SSH {host}") }
            ol { class: "update-steps",
                SetupStepRow { mark: Mark::Now, title: format!("Reach {name}"), detail: None }
                SetupStepRow { mark: Mark::Later, title: format!("Look for {PROGRAM}"), detail: None }
            }
            div { class: "machine-add-actions",
                span {}
                div { class: "machine-edit-actions",
                    button { class: "button small", onclick: close, "Cancel" }
                }
            }
        },
        SetupStage::Offer { system } => rsx! {
            SetupHead { title: format!("Set up {name}"), lead: format!("SSH {host}") }
            ol { class: "update-steps",
                SetupStepRow { mark: Mark::Done, title: format!("Reach {name}"), detail: Some(system) }
                SetupStepRow { mark: Mark::Done, title: format!("Look for {PROGRAM}"), detail: Some("None installed".to_owned()) }
            }
            div { class: "setup-offer",
                p {
                    b { "Install {PROGRAM} {release} on {name}?" }
                    " The app writes these files on {name}, and never runs "
                    code { "sudo" }
                    ":"
                }
                ul { class: "setup-files mono",
                    li { "{APP_BIN_FOLDER}/{PROGRAM}" }
                    li { "{UNIT_FILE}" }
                }
            }
            div { class: "machine-add-actions",
                span {}
                div { class: "machine-edit-actions",
                    button { class: "button small", onclick: close, "Cancel" }
                    button {
                        class: "button primary small",
                        onclick: move |_| cockpit.install_server(),
                        "Install on {name}"
                    }
                }
            }
        },
        SetupStage::CannotInstall { system } => {
            let why = if LinuxCpu::of_system(&system).is_some() {
                format!("This app carries no daemon for {system} to install.")
            } else {
                use strum::VariantArray;

                let cpus: Vec<&str> = LinuxCpu::VARIANTS.iter().map(|cpu| cpu.word()).collect();
                format!(
                    "{system}: the release builds the daemon for Linux on {} only.",
                    cpus.join(" and ")
                )
            };
            rsx! {
                SetupHead { title: format!("{name} needs a build from source"), lead: format!("SSH {host}") }
                ol { class: "update-steps",
                    SetupStepRow { mark: Mark::Failed, title: format!("Reach {name}"), detail: Some(why) }
                }
                p { class: "setup-note",
                    "Build {PROGRAM} on {name} as the README says, then give its path in the form."
                }
                div { class: "machine-add-actions",
                    span {}
                    div { class: "machine-edit-actions",
                        button { class: "button primary small", onclick: close, "Back to the form" }
                    }
                }
            }
        }
        SetupStage::Installing { step, sent } => {
            let sent_detail = sent.map(SendProgress::detail);
            rsx! {
                SetupHead {
                    title: format!("Installing on {name}"),
                    lead: "Closing this page does not stop the install: the server joins the app once its daemon runs.".to_owned(),
                }
                ol { class: "update-steps",
                    SetupStepRow { mark: Mark::Done, title: format!("Reach {name}"), detail: None }
                    SetupStepRow {
                        mark: mark_of(InstallStep::Send, step, CurrentStep::Runs),
                        title: format!("Send {release} to {name}"),
                        detail: sent_detail,
                    }
                    SetupStepRow { mark: mark_of(InstallStep::Check, step, CurrentStep::Runs), title: format!("Check it on {name}"), detail: None }
                    SetupStepRow { mark: mark_of(InstallStep::Start, step, CurrentStep::Runs), title: "Start the service", detail: None }
                    SetupStepRow { mark: Mark::Later, title: "Keep it running after you log out", detail: None }
                    SetupStepRow { mark: Mark::Later, title: "Find Claude Code", detail: None }
                }
            }
        }
        SetupStage::Installed(report) => rsx! {
            InstalledReport { name, release, report: report.clone() }
            div { class: "machine-add-actions",
                match &report.failure {
                    Some(failure) => rsx! {
                        span { key: "{failure}", class: "form-error setup-failure", role: "alert", "{failure}" }
                    },
                    None => rsx! { span {} },
                }
                div { class: "machine-edit-actions",
                    button {
                        class: "button small",
                        disabled: report.checking,
                        onclick: move |_| cockpit.check_server_again(),
                        if report.checking { "Checking…" } else { "Check again" }
                    }
                    button { class: "button primary small", onclick: done, "Done" }
                }
            }
        },
        SetupStage::Failed { step, message } => rsx! {
            SetupHead { title: format!("The setup of {name} failed"), lead: format!("SSH {host}") }
            ol { class: "update-steps",
                SetupStepRow {
                    mark: mark_of(InstallStep::Reach, step, CurrentStep::Failed),
                    title: format!("Reach {name}"),
                    detail: (step == InstallStep::Reach).then(|| message.clone()),
                }
                if step > InstallStep::Reach {
                    SetupStepRow {
                        mark: mark_of(InstallStep::Send, step, CurrentStep::Failed),
                        title: format!("Send {release} to {name}"),
                        detail: (step == InstallStep::Send).then(|| message.clone()),
                    }
                    SetupStepRow {
                        mark: mark_of(InstallStep::Check, step, CurrentStep::Failed),
                        title: format!("Check it on {name}"),
                        detail: (step == InstallStep::Check).then(|| message.clone()),
                    }
                    SetupStepRow {
                        mark: mark_of(InstallStep::Start, step, CurrentStep::Failed),
                        title: "Start the service",
                        detail: (step == InstallStep::Start).then(|| message.clone()),
                    }
                }
            }
            div { class: "machine-add-actions",
                span {}
                div { class: "machine-edit-actions",
                    button { class: "button small", onclick: close, "Back to the form" }
                    button {
                        class: "button primary small",
                        onclick: move |_| cockpit.retry_server_setup(),
                        "Try again"
                    }
                }
            }
        },
    };
    // A list of one, keyed by the stage: each stage's content comes in new, and fades in.
    let keyed = std::iter::once(rsx! {
        div { key: "{stage}", class: "setup-stage", {content} }
    });
    rsx! {
        {keyed}
    }
}

#[component]
fn SetupHead(title: String, lead: String) -> Element {
    rsx! {
        div { class: "setup-head",
            span { class: "setup-title", "{title}" }
            span { class: "setup-lead", "{lead}" }
        }
    }
}

/// The daemon runs: what else it needs, with the command that fixes each need on the server.
#[component]
fn InstalledReport(name: String, release: String, report: InstallReport) -> Element {
    let cockpit: Cockpit = use_context();
    let left = report.left_to_do();
    let title = match left {
        0 => format!("{name} is set up"),
        1 => format!("{name} is set up, with one thing left to do"),
        2 => format!("{name} is set up, with two things left to do"),
        _ => format!("{name} is set up, with three things left to do"),
    };
    let lead = match (left, report.left_on_server()) {
        (0, _) => format!("{name}'s agents work now."),
        (_, 0) => format!(
            "{name}'s agents work now. Add the start at boot, so that they work again after {name} restarts."
        ),
        _ => format!("{name}'s agents work now. Fix these on {name}, then check again."),
    };
    rsx! {
        SetupHead { title, lead }
        ol { class: "update-steps",
            SetupStepRow { mark: Mark::Done, title: format!("Send and check {release}"), detail: None }
            match report.starter {
                Starter::Systemd => rsx! {
                    SetupStepRow { mark: Mark::Done, title: "Start the service", detail: Some("Running".to_owned()) }
                    if report.linger == Some(true) {
                        SetupStepRow { mark: Mark::Done, title: "Keep it running after you log out", detail: Some("Linger is on".to_owned()) }
                    } else {
                        SetupStepRow {
                            mark: Mark::Warn,
                            title: "Keep it running after you log out",
                            detail: Some(format!("Linger is off: systemd stops {name}'s daemon, and its agents, when you log out of {name}. Run this on {name} (some servers need sudo before it):")),
                        }
                    }
                },
                Starter::Alone => rsx! {
                    SetupStepRow {
                        mark: Mark::Done,
                        title: "Start the daemon",
                        detail: Some(format!("{name} runs no systemd user session, so the daemon runs on its own, apart from your SSH session: it keeps running after you log out.")),
                    }
                    BootStartRow { name: name.clone(), report: report.clone() }
                },
            }
        }
        if report.starter == Starter::Systemd && report.linger != Some(true) {
            div { class: "step-command",
                CommandBox { command: "loginctl enable-linger".to_owned() }
            }
        }
        if report.starter == Starter::Alone {
            BootStartAction { report: report.clone(), on_add: move |()| cockpit.add_boot_start_on_server() }
        }
        ol { class: "update-steps",
            match &report.claude {
                Some(path) => rsx! {
                    SetupStepRow { mark: Mark::Done, title: "Find Claude Code", detail: Some(path.clone()) }
                },
                None => rsx! {
                    SetupStepRow {
                        mark: Mark::Warn,
                        title: "Find Claude Code",
                        detail: Some(format!("The daemon finds no claude on its PATH. Install Claude Code on {name} and sign in with claude.")),
                    }
                },
            }
        }
    }
}

/// Without systemd: whether something starts the daemon again when the server restarts.
#[component]
fn BootStartRow(name: String, report: InstallReport) -> Element {
    let title = format!("Start it again when {name} restarts");
    let (mark, detail) = match report.boot {
        Some(BootStart::Yes) if report.cron_stopped() => (
            Mark::Warn,
            format!(
                "Your crontab starts it, but no cron daemon runs on {name}, so nothing reads the crontab. Start your cron service on {name}, and have it start at boot (on Gentoo with OpenRC, it is cronie: sudo rc-update add cronie default, then sudo rc-service cronie start)."
            ),
        ),
        Some(BootStart::Yes) => (Mark::Done, "Your crontab starts it".to_owned()),
        Some(BootStart::Unavailable) => (
            Mark::Warn,
            format!(
                "{name} has no crontab, so nothing starts the daemon after a restart. Run this command when {name} starts, from its init system:"
            ),
        ),
        Some(BootStart::No) | None => {
            let cron = if report.cron_stopped() {
                format!(
                    " No cron daemon runs on {name} now: start it too, and have it start at boot."
                )
            } else {
                String::new()
            };
            (
                Mark::Warn,
                format!(
                    "Nothing starts the daemon after {name} restarts. The app can add this line to your crontab on {name}, which cron runs at each start.{cron}"
                ),
            )
        }
    };
    rsx! {
        SetupStepRow { mark, title, detail: Some(detail) }
    }
}

/// Under a server's row in the Machines page, after a start without systemd: the start at boot,
/// as the setup offers it.
#[component]
fn BootOffer(machine: MachineId, name: String, report: InstallReport) -> Element {
    let cockpit: Cockpit = use_context();
    rsx! {
        div { class: "machine-boot-fold",
            div { class: "machine-boot-clip",
                div { class: "machine-boot-offer",
                    ol { class: "update-steps",
                        BootStartRow { name, report: report.clone() }
                    }
                    BootStartAction {
                        report: report.clone(),
                        on_add: move |()| cockpit.add_boot_start_on_machine(machine),
                    }
                    FailureFold { failure: report.failure.clone() }
                }
            }
        }
    }
}

/// The row's failure, which folds in and out by its height, so the block grows and shrinks with
/// it. A new "Add it to my crontab" clears it.
#[component]
fn FailureFold(failure: Option<String>) -> Element {
    let Some(shown) = use_presence(failure) else {
        return rsx! {};
    };
    rsx! {
        div {
            key: "{shown.opening}",
            class: if shown.leaving { "failure-fold leaving" } else { "failure-fold" },
            inert: shown.leaving.then_some(true),
            div { class: "machine-boot-clip",
                span { class: "form-error failure-fold-text", role: "alert", "{shown.value}" }
            }
        }
    }
}

/// The command `BootStartRow` names, and the button that adds the crontab line. The app adds it
/// only on that click, which `on_add` runs: the setup's, or a server's row in the page.
#[component]
fn BootStartAction(report: InstallReport, on_add: EventHandler<()>) -> Element {
    match report.boot {
        Some(BootStart::Yes) => rsx! {},
        Some(BootStart::Unavailable) => rsx! {
            if let Some(command) = report.start_command.clone() {
                div { class: "step-command",
                    CommandBox { command }
                }
            }
        },
        Some(BootStart::No) | None => rsx! {
            if let Some(line) = report.cron_line.clone() {
                div { class: "step-command",
                    CommandBox { command: line }
                    button {
                        class: "button small",
                        disabled: report.checking,
                        onclick: move |_| on_add.call(()),
                        if report.checking { "Adding…" } else { "Add it to my crontab" }
                    }
                }
            }
        },
    }
}

/// A server's form in its page, filled from its config. Save checks it as Add does and reconnects
/// to the server, Cancel leaves it as it was.
#[component]
pub fn MachineEditView(name: String, agents: usize, edit: MachineEdit) -> Element {
    let cockpit: Cockpit = use_context();
    let type_into = move |field: fn(&mut MachineEdit) -> &mut String| {
        move |event: FormEvent| {
            let typed = event.value();
            cockpit.update(|state| {
                machines::with_view(state, |view| {
                    if let Some(edit) = &mut view.editing {
                        *field(edit) = typed;
                    }
                });
            });
        }
    };
    let save = move |_| {
        let mut change = None;
        cockpit.update(|state| change = machines::save_edit(state));
        if let Some(change) = change {
            cockpit.change_machines(change);
        }
    };
    let agents_text = format::count(agents, "agent", "agents");
    rsx! {
        div { class: "machine-edit", role: "group", aria_label: "Edit {name}",
            div { class: "machine-edit-head",
                span { class: "machine-cell-name", "{name}" }
                span { class: "machine-cell-detail", "Over SSH{DETAIL_SEPARATOR}{agents_text}" }
            }
            div { class: "form-row",
                div { class: "field-group",
                    div { class: "field-head", label { class: "field-label", r#for: EDIT_HOST_ID, "SSH host" } FieldHelp { field: "the SSH host", text: HOST_HELP } }
                    input {
                        id: EDIT_HOST_ID,
                        class: "text-input mono",
                        r#type: "text",
                        spellcheck: false,
                        placeholder: "devbox, or dev@devbox",
                        initial_value: "{edit.host}",
                        onmounted: move |event| async move {
                            // The form may have closed already: nothing to focus then.
                            let _ = event.data().set_focus(true).await;
                        },
                        oninput: type_into(|edit| &mut edit.host),
                    }
                }
                div { class: "field-group",
                    div { class: "field-head", label { class: "field-label", r#for: EDIT_NAME_ID, "Name in the app" } FieldHelp { field: "the name in the app", text: NAME_HELP } }
                    input {
                        id: EDIT_NAME_ID,
                        class: "text-input",
                        r#type: "text",
                        spellcheck: false,
                        placeholder: "The host",
                        initial_value: "{edit.name}",
                        oninput: type_into(|edit| &mut edit.name),
                    }
                }
            }
            div { class: "field-group",
                div { class: "field-head",
                    label { class: "field-label", r#for: EDIT_PATH_ID,
                        "Path of {PROGRAM} on the server"
                    }
                    FieldHelp {
                        field: "the path of {PROGRAM}",
                        text: "The {PROGRAM} the app starts on the server, as an absolute path. An update from the app replaces this file when it is in ~/.local/share/{PROGRAM}/bin or ~/.local/bin. Elsewhere, such as from a package or Nix, update it the way it was installed.",
                    }
                }
                input {
                    id: EDIT_PATH_ID,
                    class: "text-input mono",
                    r#type: "text",
                    spellcheck: false,
                    placeholder: "/home/you/.local/bin/{PROGRAM}",
                    initial_value: "{edit.remote_command}",
                    oninput: type_into(|edit| &mut edit.remote_command),
                }
            }
            div { class: "field-group",
                div { class: "field-head",
                    label { class: "field-label", r#for: EDIT_SOURCE_ID,
                        "Source checkout for updates "
                        span { class: "field-optional", "(optional)" }
                    }
                    FieldHelp {
                        field: "the source checkout",
                        text: "A git checkout of the {PROGRAM} repository on the server. An update uses it only when the app has no daemon to send for the server's system: it fetches the app's commit there and builds the daemon from it. The checkout itself stays as it is. Leave it empty to use ~/{PROGRAM}.",
                    }
                }
                input {
                    id: EDIT_SOURCE_ID,
                    class: "text-input mono",
                    r#type: "text",
                    spellcheck: false,
                    placeholder: "The update script's default",
                    initial_value: "{edit.source_dir}",
                    oninput: type_into(|edit| &mut edit.source_dir),
                }
            }
            div { class: "field-group",
                div { class: "field-head",
                    label { class: "field-label", r#for: EDIT_CLAUDE_ID,
                        "Claude command "
                        span { class: "field-optional", "(optional)" }
                    }
                    FieldHelp { field: "the Claude command", text: CLAUDE_HELP }
                }
                input {
                    id: EDIT_CLAUDE_ID,
                    class: "text-input mono",
                    r#type: "text",
                    spellcheck: false,
                    placeholder: claude_command::PLACEHOLDER,
                    initial_value: "{edit.claude_command}",
                    oninput: type_into(|edit| &mut edit.claude_command),
                }
            }
            if let Some(error) = &edit.error {
                span { class: "form-error", role: "alert", "{error}" }
            }
            div { class: "machine-add-actions",
                span { class: "hint", "Saving reconnects to the server. Its agents keep running there, and keep their colors and notifications under a new name." }
                div { class: "machine-edit-actions",
                    button { class: "button small", onclick: move |_| cockpit.update(machines::cancel_edit), "Cancel" }
                    button { class: "button primary small", onclick: save, "Save" }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use cockpit_app::daemon_label::DaemonLabel;
    use cockpit_app::state::{MachineState, machine_picker};

    use super::*;
    use crate::local;
    use crate::local::THIS_COMPUTER;
    use crate::reach_label::ReachLabel;

    #[test]
    fn a_machine_button_shows_a_laptop_for_this_computer_and_a_server_otherwise() {
        let choices = |this: ReachLabel| -> Vec<(String, IconKind)> {
            let mut state = local::new_state(&this);
            state.machines.insert(
                MachineId::new(1),
                MachineState::new(DaemonLabel::ssh("devbox".to_owned())),
            );
            machine_picker::all_options(&state)
                .into_iter()
                .map(|option| (option.name.name, machine_icon(option.name.local)))
                .collect()
        };

        assert_eq!(
            choices(ReachLabel::in_app()),
            [
                (THIS_COMPUTER.to_owned(), IconKind::Laptop),
                ("devbox".to_owned(), IconKind::Server),
            ]
        );
        assert_eq!(
            choices(ReachLabel::ssh("build-box".to_owned())),
            [
                ("build-box".to_owned(), IconKind::Server),
                ("devbox".to_owned(), IconKind::Server),
            ]
        );
    }

    #[test]
    fn the_server_menu_keeps_its_right_edge_under_its_button_near_the_window_edge() {
        use crate::style::STYLESHEET;
        // The window keeps this much room on the menu's right, at most.
        const MARGIN: f64 = 16.0;

        let rule: Vec<&str> = STYLESHEET
            .split_once(".popover.row-menu.server-menu {")
            .and_then(|(_, rest)| rest.split_once('}'))
            .map(|(body, _)| body.lines().map(str::trim).collect())
            .unwrap_or_default();
        let clamp: Option<f64> = rule.iter().find_map(|line| {
            line.strip_prefix("left: min(var(--menu-x), calc(100vw - ")
                .and_then(|rest| rest.strip_suffix("px));"))
                .and_then(|px| px.parse().ok())
        });

        assert!(
            rule.contains(&format!("width: {MENU_WIDTH}px;").as_str()),
            "the server menu's rule is {rule:?}"
        );
        assert!(
            clamp.is_some_and(|px| (MENU_WIDTH..=MENU_WIDTH + MARGIN).contains(&px)),
            "the server menu's left edge stops at {clamp:?} px from the window's right edge"
        );
    }

    #[test]
    fn only_the_menu_of_a_server_whose_update_runs_cannot_disconnect_or_edit_it() {
        let server = |editable| ServerRow {
            host: "dev@devbox".to_owned(),
            editable,
            off: false,
        };
        let enabled = |server: &ServerRow| -> Vec<bool> {
            SERVER_ITEMS
                .iter()
                .map(|item| item.row(server).enabled)
                .collect()
        };

        assert_eq!(enabled(&server(true)), [true, true, true, true]);
        assert_eq!(enabled(&server(false)), [false, false, true, true]);
    }

    #[test]
    fn the_menu_of_a_disconnected_server_connects_it_and_each_row_has_its_own_key() {
        let rows = |off| {
            let server = ServerRow {
                host: "dev@devbox".to_owned(),
                editable: true,
                off,
            };
            SERVER_ITEMS.map(|item| item.row(&server))
        };

        for (off, label) in [(false, "Disconnect"), (true, "Connect")] {
            let rows = rows(off);
            let keys: BTreeSet<char> = rows.iter().map(|row| row.key).collect();
            assert_eq!(rows.first().map(|row| row.label.as_ref()), Some(label));
            assert_eq!(keys.len(), rows.len());
        }
    }
}
