//! The agent switcher (Ctrl+K), the new agent dialog (Ctrl+N), the question before closing an
//! agent, the frame of the "Open file" dialog (Ctrl+O), and the full view of an image.

use std::path::{Path, PathBuf};

use cockpit_app::daemon_label::DaemonPlace;
use cockpit_app::format::{self, MODE_CHOICES, MODEL_CHOICES};
use cockpit_app::keymap::Command;
use cockpit_app::machine::MachineId;
use cockpit_app::path_style::{self, PathStyle};
use cockpit_app::prefs::{AccountColor, EscStop};
use cockpit_app::state::accounts::{self, AccountLabel};
use cockpit_app::state::actions::{self, Direction, StartField};
use cockpit_app::state::claude_defaults::{self, DialogDefaults, Lookup};
use cockpit_app::state::folder_field::{self, FolderRow};
use cockpit_app::state::machines::MachineName;
use cockpit_app::state::new_agent_palette::{self, KeyResult, PaletteKey, Written};
use cockpit_app::state::projects::{self, ProjectKey};
use cockpit_app::state::{
    AppState, Dialog, FolderList, FormMenu, ImageView, Loadable, NewAgentForm, NewAgentTab,
    TerminalFolderForm, Utf16Offset, machine_picker, relocate, terminal_folder,
};
use cockpit_protocol::{
    AgentId, AgentStatus, Completeness, Effort, MAX_TITLE_CHARS, PastSession, PermissionMode,
    Timestamp,
};
use dioxus::html::geometry::ScreenPoint;
use dioxus::html::input_data::MouseButton;
use dioxus::html::point_interaction::InteractionLocation;
use dioxus::prelude::*;
use rfd::AsyncFileDialog;

use crate::bridge::{
    self, COMPOSER_ID, FOLDER_FIELD_ID, HIGHLIGHTED_CLASS, HighlightedList, NEW_AGENT_PROMPT_ID,
};
use crate::connection::{Clock, Cockpit};
use crate::desktop_state::DesktopDialog;
use crate::local;
use crate::ui::accounts::{self as accounts_view, AccountMini, AccountPicker};
use crate::ui::agent_map::AgentMapDialog;
use crate::ui::app_update::AppUpdateCard;
use crate::ui::composer::mode_icon;
use crate::ui::daemon_update::{ConfirmUpdateDialog, DaemonUpdateScreens};
use crate::ui::icons::{Icon, IconKind};
use crate::ui::machine_picker::MachinePicker;
use crate::ui::machine_sources::ConfirmStopDialog;
use crate::ui::machines::MachinesDialog;
use crate::ui::no_daemon::NoDaemonCard;
use crate::ui::open_file::{self as open_file_view, OpenFileDialog, UP_ROW};
use crate::ui::palette::NewAgentPalette;
use crate::ui::presence::{Presence, Shown, use_presence};
use crate::ui::relocate_dialog::RelocateDialog;
use crate::ui::settings::SettingsDialog;
use crate::ui::stop_session::{StopIdleDialog, StopSessionDialog};
use crate::ui::task_dialog::TaskDialog;
use crate::ui::voice::{FieldMic, FieldWordsRow, stop_dictation_first};
use crate::ui::zoom::ZoomImage;
use crate::ui::{dialog_height, projects_tab};
use crate::voice_desk::VoiceDesk;
use crate::voice_state::Destination;

/// The class of the box over the window that holds the open dialog. `dialog_height` finds the
/// dialogs in it.
pub const OVERLAY_CLASS: &str = "overlay";

/// Recent folders the new agent dialog offers.
const RECENT_FOLDERS: usize = 6;

/// The clip of a dictation's words under the first message.
const NEW_AGENT_VOICE_ID: &str = "new-agent-voice";

/// The widths of the rows that stand for folders and sessions on their way.
const PLACEHOLDER_WIDTHS: [&str; RECENT_FOLDERS] = ["72%", "58%", "66%", "50%", "62%", "54%"];

/// The widths of the rows that stand for the folder field's folders on their way.
const FOLDER_LOADING_ROWS: [&str; 4] = ["34%", "22%", "46%", "28%"];

/// The project choice that lets the app pick the project from the folder.
const AUTOMATIC: &str = "Automatic";

const NAME_FIELD_ID: &str = "new-agent-name";
const NEW_AGENT_MACHINE_ID: &str = "new-agent-machine";

/// The "Resume a session" tab's search field.
const SESSION_SEARCH_ID: &str = "new-agent-session-search";

/// What the menu buttons say when the form keeps Claude Code's default.
pub(super) const DEFAULT_MODEL: &str = "Default model";
pub(super) const DEFAULT_MODE: &str = "Default mode";

/// Where the pointer last was, for a list whose highlight both the keys and the pointer move.
/// WebKit also sends a mousemove when the list scrolls under a pointer that stays still. Only a
/// pointer that moved takes the highlight, or the keys could not scroll past it.
#[derive(Clone, Copy)]
pub struct PointerMoves(Signal<Option<ScreenPoint>>);

pub fn use_pointer_moves() -> PointerMoves {
    PointerMoves(use_signal(|| None))
}

impl PointerMoves {
    pub fn moved(mut self, event: &MouseEvent) -> bool {
        let at = Some(event.screen_coordinates());
        if *self.0.peek() == at {
            return false;
        }
        self.0.set(at);
        true
    }
}

/// The dialog the window shows: the shared state's, or one of the desktop's own.
#[derive(Debug, Clone, PartialEq)]
enum WindowDialog {
    Shared(Box<Dialog>),
    Desktop(DesktopDialog),
}

#[component]
pub fn Dialogs() -> Element {
    let cockpit: Cockpit = use_context();
    use_hook(dialog_height::start);
    // A click beside the dialog closes it only when its press reached the overlay. The full view
    // of an image stops its presses, since a drag of the image may end beside it.
    let mut pressed_beside = use_signal(|| false);
    // The window shows one dialog at a time (`Cockpit::change` and `Cockpit::change_desktop`):
    // should both be open for a moment, the shared one shows.
    let dialog = match (
        cockpit.state.read().ui.dialog.clone(),
        cockpit.desktop.read().dialog,
    ) {
        (Some(dialog), _) => Some(WindowDialog::Shared(Box::new(dialog))),
        (None, Some(dialog)) => Some(WindowDialog::Desktop(dialog)),
        (None, None) => None,
    };
    let Some(Shown {
        value: dialog,
        leaving,
        opening,
    }) = use_presence(dialog)
    else {
        return rsx! {};
    };
    let mut overlay_class = vec![OVERLAY_CLASS];
    let tall = match &dialog {
        WindowDialog::Shared(shared) => {
            matches!(shared.as_ref(), Dialog::AgentMap(_) | Dialog::ImageView(_))
        }
        WindowDialog::Desktop(_) => false,
    };
    if tall {
        overlay_class.push("tall-overlay");
    }
    if leaving {
        overlay_class.push("leaving");
    }
    let overlay_class = overlay_class.join(" ");
    rsx! {
        // Keyed by opening: a dialog reopened while the last one leaves mounts afresh, its fields
        // empty.
        for opening in [opening] {
            div {
                key: "{opening}",
                class: "{overlay_class}",
                inert: leaving.then_some(true),
                onmousedown: move |event| {
                    pressed_beside.set(event.trigger_button() == Some(MouseButton::Primary));
                },
                onclick: move |_| {
                    if pressed_beside.take() {
                        cockpit.update(|state| {
                            if !relocate::click_beside(state) {
                                state.ui.close_dialog();
                            }
                        });
                        cockpit.change_desktop(|desktop| desktop.dialog = None);
                    }
                },
                match dialog.clone() {
                    WindowDialog::Desktop(DesktopDialog::AppUpdate) => rsx! {
                        AppUpdateCard {}
                    },
                    WindowDialog::Shared(dialog) => shared_dialog(*dialog),
                }
            }
        }
    }
}

/// A dialog of the shared state, as the window shows it.
fn shared_dialog(dialog: Dialog) -> Element {
    match dialog {
        Dialog::Switcher => rsx! {
            SwitcherDialog {}
        },
        Dialog::NewAgent(form) => rsx! {
            NewAgentDialog { form }
        },
        Dialog::OpenFile(view) => rsx! {
            OpenFileDialog { view }
        },
        Dialog::CloseAgent(agent) => rsx! {
            CloseAgentDialog { agent }
        },
        Dialog::StopAgent(agent) => rsx! {
            StopAgentDialog { agent }
        },
        Dialog::StopSession(agent) => rsx! {
            StopSessionDialog { agent }
        },
        Dialog::StopIdle(view) => rsx! {
            StopIdleDialog { view }
        },
        Dialog::AgentMap(view) => rsx! {
            AgentMapDialog { view }
        },
        dialog @ (Dialog::Accounts(_) | Dialog::AddAccount(_) | Dialog::CopyAccounts(_)) => {
            accounts_view::dialog(dialog)
        }
        Dialog::Machines(view) => rsx! {
            MachinesDialog { view }
        },
        Dialog::NoDaemon => rsx! {
            NoDaemonCard {}
        },
        Dialog::DaemonUpdate(machine) => rsx! {
            DaemonUpdateScreens { machine }
        },
        Dialog::ConfirmUpdate(machine) => rsx! {
            ConfirmUpdateDialog { machine }
        },
        Dialog::ConfirmStop(question) => rsx! {
            ConfirmStopDialog { machine: question.machine }
        },
        Dialog::ImageView(view) => rsx! {
            ImageViewDialog { view }
        },
        Dialog::Relocate(form) => rsx! {
            RelocateDialog { form }
        },
        Dialog::TerminalFolder(form) => rsx! {
            TerminalFolderDialog { form }
        },
        Dialog::Task(form) => rsx! {
            TaskDialog { form: *form }
        },
        Dialog::Settings(view) => rsx! {
            SettingsDialog { view }
        },
    }
}

/// Says what closing the agent would lose, before it closes.
#[component]
fn CloseAgentDialog(agent: AgentId) -> Element {
    let cockpit: Cockpit = use_context();
    let question = {
        let state = cockpit.state.read();
        let drafts = cockpit.drafts.read();
        let Some(entry) = state.agents.get(&agent) else {
            return rsx! {};
        };
        match actions::close_warning(entry, &drafts) {
            Some(warning) => format!("{warning} Close it?"),
            None => format!("Close {}?", entry.summary.title),
        }
    };
    // The shortcut that asked confirms too.
    let close_keys = cockpit
        .state
        .read()
        .prefs
        .keys
        .chord(Command::CloseAgent)
        .caps()
        .join(" ");
    rsx! {
        div {
            class: "dialog close-agent",
            role: "alertdialog",
            aria_label: "Close the agent",
            onclick: move |event| event.stop_propagation(),
            div { class: "dialog-head",
                h2 { "Close the agent" }
                span { class: "key-hint", "{close_keys}" }
            }
            p { class: "dialog-text",
                "{question} "
                "Its session stays in Resume a session."
            }
            div { class: "dialog-actions",
                button {
                    class: "button",
                    onclick: move |_| cockpit.update(|state| state.ui.dialog = None),
                    "Cancel"
                }
                button {
                    class: "button danger",
                    onmounted: move |event| async move {
                        // The dialog may have closed already: nothing to focus then.
                        let _ = event.data().set_focus(true).await;
                    },
                    onclick: move |_| cockpit.change_with_drafts(|state, drafts| actions::close_agent(state, drafts, agent)),
                    "Close agent"
                }
            }
        }
    }
}

/// The keys a control of the stop dialog keeps from the dialog: the ones that press or tick it.
fn keeps_own_key(key: &Key) -> bool {
    match key {
        Key::Enter => true,
        Key::Character(typed) => typed == " ",
        _ => false,
    }
}

/// Asks before Esc stops a busy agent. Its box turns the question off until Settings turns it back
/// on.
#[component]
fn StopAgentDialog(agent: AgentId) -> Element {
    let cockpit: Cockpit = use_context();
    let mut never_ask = use_signal(|| false);
    let title = {
        let state = cockpit.state.read();
        let Some(entry) = state.agents.get(&agent) else {
            return rsx! {};
        };
        entry.summary.title.clone()
    };
    let written = cockpit
        .drafts
        .read()
        .draft(agent)
        .is_some_and(|draft| !draft.is_empty());
    let stop = move || {
        let esc_stop = if never_ask() {
            EscStop::AtOnce
        } else {
            EscStop::Ask
        };
        cockpit.change(|state| actions::stop_from_dialog(state, agent, esc_stop));
    };
    rsx! {
        div {
            class: "dialog stop-agent",
            role: "alertdialog",
            aria_label: "Stop the agent",
            // The dialog, not its Stop, takes the focus: a user who goes on typing after a stray Esc
            // presses Space, which would press a focused button.
            tabindex: "-1",
            onmounted: move |event| async move {
                // The dialog may have closed already: nothing to focus then.
                let _ = event.data().set_focus(true).await;
            },
            onkeydown: move |event| {
                let modifiers = event.modifiers();
                // Alt too: a shortcut may take Alt and a letter, and the page's script runs it.
                let chord = modifiers.intersects(Modifiers::CONTROL | Modifiers::META | Modifiers::ALT);
                match event.key() {
                    Key::Enter if modifiers.is_empty() && !event.is_auto_repeating() => stop(),
                    // A typed character means the user goes on typing: the agent keeps working, and
                    // the character goes into the message. Without it, the message may stay empty,
                    // and there Y or N answers an approval.
                    Key::Character(typed) if !chord => {
                        cockpit.update(|state| state.ui.dialog = None);
                        bridge::type_at_end(COMPOSER_ID, typed);
                    }
                    // The page's script closes the dialog on Esc.
                    Key::Escape => bridge::focus_field(COMPOSER_ID),
                    _ => {}
                }
            },
            onclick: move |event| event.stop_propagation(),
            div { class: "dialog-head",
                h2 { "Stop the agent" }
                span { class: "key-hint", "Enter" }
            }
            p { class: "dialog-text",
                "Stop \u{201c}{title}\u{201d}? Claude stops its current turn."
                if written {
                    " Your message stays in the composer."
                }
            }
            // The box and the buttons keep Enter and Space: Enter on Keep working keeps the agent.
            label { class: "dialog-tick",
                onkeydown: move |event| {
                    if keeps_own_key(&event.key()) {
                        event.stop_propagation();
                    }
                },
                input {
                    r#type: "checkbox",
                    checked: never_ask(),
                    onchange: move |_| never_ask.toggle(),
                }
                span { "Stop without asking next time" }
            }
            div { class: "dialog-actions",
                onkeydown: move |event| {
                    if keeps_own_key(&event.key()) {
                        event.stop_propagation();
                    }
                },
                button {
                    class: "button",
                    onclick: move |_| {
                        cockpit.update(|state| state.ui.dialog = None);
                        bridge::focus_field(COMPOSER_ID);
                    },
                    "Keep working"
                }
                button {
                    class: "button danger",
                    title: "Enter",
                    onclick: move |_| stop(),
                    "Stop"
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct SwitcherRow {
    id: AgentId,
    title: String,
    status: AgentStatus,
    /// Its dot's classes, which say the background work of an idle agent too.
    status_class: String,
    folder: String,
    unread: bool,
}

#[component]
fn SwitcherDialog() -> Element {
    let cockpit: Cockpit = use_context();
    let (query, highlighted) = {
        let drafts = cockpit.drafts.read();
        (drafts.switcher.query.clone(), drafts.switcher.highlighted)
    };
    // Follows the keyboard alone: a render that lags behind typing would put an older query back.
    let query_seed = use_hook(|| query.clone());
    let pointer = use_pointer_moves();
    let rows: Vec<SwitcherRow> = {
        let state = cockpit.state.read();
        actions::filtered_agents(&state, &query)
            .into_iter()
            .map(|entry| SwitcherRow {
                id: entry.id(),
                title: entry.summary.title.clone(),
                status: entry.summary.status,
                status_class: format::agent_status_class(&entry.summary),
                folder: path_style::shown(&entry.summary.folder),
                unread: state.is_unread(entry.id()),
            })
            .collect()
    };
    let new_keys = cockpit.state.read().prefs.keys.shown(Command::NewAgent);
    rsx! {
        div {
            class: "dialog switcher",
            role: "dialog",
            aria_label: "Switch to an agent",
            onclick: move |event| event.stop_propagation(),
            div { class: "dialog-search",
                Icon { kind: IconKind::Search, size: 16 }
                input {
                    class: "search-input",
                    r#type: "text",
                    aria_label: "Find an agent",
                    placeholder: "Type to find an agent by title or folder",
                    initial_value: "{query_seed}",
                    onmounted: move |event| async move {
                        // The dialog may have closed already: nothing to focus then.
                        let _ = event.data().set_focus(true).await;
                    },
                    oninput: move |event: FormEvent| cockpit.with_drafts(|_, drafts| actions::switcher_query(drafts, event.value())),
                    onkeydown: move |event: KeyboardEvent| match event.key() {
                        Key::ArrowDown => {
                            cockpit.with_drafts(|state, drafts| actions::switcher_move(state, drafts, Direction::Down));
                            bridge::scroll_to_highlighted(HighlightedList::Dialog);
                        }
                        Key::ArrowUp => {
                            cockpit.with_drafts(|state, drafts| actions::switcher_move(state, drafts, Direction::Up));
                            bridge::scroll_to_highlighted(HighlightedList::Dialog);
                        }
                        Key::Enter => cockpit.update_with_drafts(|state, drafts| actions::switcher_pick(state, drafts, None)),
                        _ => {}
                    },
                }
                span { class: "key-hint", "{cockpit.state.read().prefs.keys.chord(Command::Switcher).caps().join(\" \")}" }
                button {
                    class: "icon-button",
                    aria_label: "Close",
                    onclick: move |_| cockpit.update(|state| state.ui.dialog = None),
                    Icon { kind: IconKind::Close, size: 14 }
                }
            }
            div { class: "dialog-list scroll",
                if rows.is_empty() {
                    span { class: "dialog-empty", "No agent matches. {new_keys} starts a new one." }
                }
                for (index, row) in rows.into_iter().enumerate() {
                    button {
                        key: "{row.id.get()}",
                        class: if index == highlighted { "switcher-row {HIGHLIGHTED_CLASS} {row.status_class}" } else { "switcher-row {row.status_class}" },
                        onmousemove: move |event: MouseEvent| {
                            // Writing the drafts renders their readers: only a new row does.
                            if pointer.moved(&event) && cockpit.drafts.peek().switcher.highlighted != index {
                                cockpit.with_drafts(|state, drafts| actions::switcher_point(state, drafts, index));
                            }
                        },
                        onclick: move |_| cockpit.update_with_drafts(|state, drafts| actions::switcher_pick(state, drafts, Some(index))),
                        span { class: "status-dot", aria_hidden: true }
                        span {
                            class: if row.unread { "switcher-title unread" } else { "switcher-title" },
                            title: "{row.title}",
                            "{row.title}"
                        }
                        span { class: "switcher-status", "{format::status_label(row.status)}" }
                        span { class: "spacer" }
                        span { class: "mono switcher-folder", title: "{row.folder}",
                            span { class: "folder-path-text", "{row.folder}" }
                        }
                    }
                }
            }
            span { class: "dialog-foot", "Up and Down to move, Enter to open, Esc to close" }
        }
    }
}

#[component]
fn NewAgentDialog(form: NewAgentForm) -> Element {
    let cockpit: Cockpit = use_context();
    let start = form.tab == NewAgentTab::Start;
    let menu_open = form.menu.is_some();
    rsx! {
        div {
            class: "dialog new-agent",
            role: "dialog",
            aria_label: "New agent",
            onclick: move |event| {
                event.stop_propagation();
                if menu_open {
                    change_form(cockpit, |form| form.menu = None);
                }
            },
            div { class: "dialog-head",
                h2 { "New agent" }
                span { class: "key-hint", "{cockpit.state.read().prefs.keys.chord(Command::NewAgent).caps().join(\" \")}" }
                button {
                    class: "icon-button small",
                    aria_label: "Close",
                    onclick: move |_| cockpit.update(|state| state.ui.dialog = None),
                    Icon { kind: IconKind::Close, size: 14 }
                }
            }
            NewAgentTarget { form: form.clone() }
            div { class: "dialog-tabs", role: "tablist", aria_label: "How to start",
                button {
                    class: if start { "dialog-tab selected" } else { "dialog-tab" },
                    role: "tab",
                    aria_selected: start,
                    onclick: move |_| change_form(cockpit, |form| form.tab = NewAgentTab::Start),
                    Icon { kind: IconKind::Folder, size: 14 }
                    "Start in a folder"
                }
                button {
                    class: if start { "dialog-tab" } else { "dialog-tab selected" },
                    role: "tab",
                    aria_selected: !start,
                    onclick: move |_| change_form(cockpit, |form| form.tab = NewAgentTab::Resume),
                    Icon { kind: IconKind::Clock, size: 14 }
                    "Resume a session"
                }
            }
            if start {
                StartForm { form }
            } else {
                ResumeList { starting: form.starting }
            }
        }
    }
}

/// The machine, the account and the project, which both tabs use. Each shows once there is a
/// choice.
#[component]
fn NewAgentTarget(form: NewAgentForm) -> Element {
    let cockpit: Cockpit = use_context();
    // A resumed session's own folder gives its project, not the folder field.
    let typed_folder = if form.tab == NewAgentTab::Start {
        cockpit.drafts.read().new_agent.folder.clone()
    } else {
        String::new()
    };
    let (machines, account, account_title, projects) = {
        let state = cockpit.state.read();
        let account = accounts::shows_labels(&state, form.machine)
            .then(|| accounts::new_agent_account(&state, &form));
        let projects = FormProjects::new(&state, &form, typed_folder.trim());
        (
            machine_picker::all_options(&state),
            account,
            accounts::picker_title(&state, &form),
            projects,
        )
    };
    let has_projects = !projects.targets.is_empty();
    if machines.is_empty() && account.is_none() && !has_projects {
        return rsx! {};
    }
    let machine_open = form.menu == Some(FormMenu::Machine);
    let account_open = form.menu == Some(FormMenu::Account);
    let project_open = form.menu == Some(FormMenu::Project);
    let project_button = projects.button();
    let project_shown = match (&projects.picked, &projects.automatic) {
        (Some(picked), _) => picked.name.clone(),
        (None, Some(automatic)) => format!("{AUTOMATIC} {}", automatic.name),
        (None, None) => AUTOMATIC.to_owned(),
    };
    let toggle_project = move |event: MouseEvent| {
        event.stop_propagation();
        change_form(cockpit, |form| {
            form.menu = (form.menu != Some(FormMenu::Project)).then_some(FormMenu::Project);
        });
    };
    rsx! {
        div { class: "new-agent-target",
            if !machines.is_empty() {
                div { class: "field-group",
                    span { class: "field-label", "Machine" }
                    MachinePicker {
                        id: NEW_AGENT_MACHINE_ID,
                        options: machines,
                        picked: Some(form.machine),
                        open: machine_open,
                        on_toggle: move |()| {
                            change_form(cockpit, |form| {
                                form.menu = (form.menu != Some(FormMenu::Machine)).then_some(FormMenu::Machine);
                            });
                        },
                        on_pick: move |machine| pick_machine(cockpit, machine),
                    }
                }
            }
            if let Some(account) = account {
                div { class: "field-group",
                    span { class: "field-label", "Account" }
                    AccountPicker {
                        machine: form.machine,
                        account,
                        open: account_open,
                        title: account_title.clone(),
                        manage: true,
                        on_toggle: move |()| change_form(cockpit, |form| {
                            form.menu = (form.menu != Some(FormMenu::Account)).then_some(FormMenu::Account);
                        }),
                        on_pick: move |id| cockpit.update_with_drafts(|state, drafts| {
                            accounts::pick_new_agent_account(state, drafts, id);
                        }),
                    }
                }
            }
            if has_projects {
                div { class: "field-group",
                    span { class: "field-label", "Project" }
                    div { class: "menu-anchor",
                        button {
                            class: if project_open { "menu-button project-button open" } else { "menu-button project-button" },
                            aria_haspopup: "menu",
                            aria_expanded: project_open,
                            title: if project_open { String::new() } else { format!("{project_shown}: the project the sidebar shows the agent under. Picking one lists its folders.") },
                            onclick: toggle_project,
                            if projects.picked.is_some() {
                                ProjectSwatch { project: project_button.clone() }
                                span { class: "menu-button-label", "{project_button.name}" }
                            } else {
                                "{AUTOMATIC}"
                                if let Some(automatic) = &projects.automatic {
                                    span { class: "menu-button-label muted", "{automatic.name}" }
                                }
                            }
                            Icon { kind: IconKind::ChevronDown, size: 12 }
                        }
                        Presence { open: project_open,
                            FormProjectMenu { projects: projects.clone() }
                        }
                    }
                }
            }
        }
    }
}

/// Opens the system's folder picker at `from` when it is a folder, and puts the folder picked in
/// the field.
async fn browse_folder(cockpit: Cockpit, from: String) {
    let mut picker = AsyncFileDialog::new().set_title("Folder for the new agent");
    let from = PathBuf::from(from.trim());
    if from.is_absolute() && from.is_dir() {
        picker = picker.set_directory(&from);
    }
    let Some(folder) = picker.pick_folder().await else {
        return;
    };
    let picked = path_style::shown(folder.path());
    let mut taken = false;
    cockpit.update_with_drafts(|state, drafts| {
        taken = folder_field::pick(state, drafts, picked.clone());
    });
    if taken {
        bridge::set_field_text(FOLDER_FIELD_ID, picked);
    }
}

fn change_form(cockpit: Cockpit, change: impl FnOnce(&mut NewAgentForm)) {
    cockpit.update(|state| actions::with_new_agent_form(state, change));
}

/// A folder's parent, with its separator at the end, and its own name: "/work/" and "parser".
fn folder_parts(folder: &Path) -> (String, String) {
    let style = PathStyle::of(folder);
    let folder = folder.to_string_lossy();
    match (style.parent(&folder), style.file_name(&folder)) {
        (Some(parent), Some(name)) => (style.folder_text(parent), name.to_owned()),
        _ => (String::new(), style.shown(&folder).into_owned()),
    }
}

/// A path on one line, cut at its start since its end tells folders apart: the parent dim, the
/// folder's own name bright.
#[component]
fn FolderPath(folder: PathBuf) -> Element {
    let (parent, name) = folder_parts(&folder);
    rsx! {
        span { class: "mono folder-path", title: "{path_style::shown(&folder)}",
            span { class: "folder-path-text",
                span { class: "folder-parent", "{parent}" }
                span { class: "folder-name", "{name}" }
            }
        }
    }
}

#[component]
fn StartForm(form: NewAgentForm) -> Element {
    let cockpit: Cockpit = use_context();
    let Clock(now) = use_context::<Clock>();
    let (typed_folder, typed_prompt, palette_open) = {
        let drafts = cockpit.drafts.read();
        (
            drafts.new_agent.folder.clone(),
            drafts.new_agent.prompt.clone(),
            drafts.new_agent.palette.is_some(),
        )
    };
    // The folder and the first message start from the drafts, then follow the keyboard alone: a
    // render that lags behind typing would put an older text back.
    let folder_seed = use_hook(|| typed_folder.clone());
    let prompt_seed = use_hook(|| typed_prompt.clone());
    let name_seed = use_hook(|| cockpit.drafts.peek().new_agent.name.clone());
    // Without a name, the daemon names the agent after its first message, else its folder.
    let typed_folder_path = typed_folder.trim();
    let default_name = if typed_folder_path.is_empty() && typed_prompt.trim().is_empty() {
        "Its first message's first line, or its folder's name".to_owned()
    } else {
        cockpit_protocol::default_title(Some(&typed_prompt), Path::new(typed_folder_path))
    };
    let focus = use_hook(|| actions::start_focus(&cockpit.drafts.peek().new_agent));
    // The recent folder under the pointer, the one row lit. The field's folder is only marked.
    let mut pointed = use_signal(|| None::<PathBuf>);
    let (folders, machine, local, sessions_loading, folders_unknown, picked_project) = {
        let state = cockpit.state.read();
        let picked = form.project.as_ref();
        let chosen = state.machines.get(form.machine);
        let mut folders: Vec<RecentRow> = projects::recent_folders(&state, form.machine, picked)
            .into_iter()
            .map(|folder| RecentRow {
                account: accounts::label(&state, form.machine, folder.recent.account),
                // Once a project is picked, every row is its own.
                project: (picked.is_none() && folder.project != ProjectKey::None)
                    .then(|| FormProject::new(&state, folder.project)),
                folder: folder.recent.folder,
                used: folder.recent.used,
            })
            .collect();
        folders.truncate(RECENT_FOLDERS);
        let loading = chosen.is_none_or(|known| {
            matches!(known.sessions, Loadable::NotRequested | Loadable::Loading)
        });
        // The system's picker shows this computer's folders, which a daemon over SSH cannot use.
        let local = form.machine == MachineId::THIS
            && chosen.is_some_and(|known| known.daemon.place != DaemonPlace::Ssh);
        let machine = chosen.map_or_else(String::new, |known| known.daemon.machine.clone());
        (
            folders,
            machine,
            local,
            loading,
            chosen.is_some_and(|known| known.folders_unknown),
            // "No project" lists every folder, under the usual label.
            picked
                .filter(|key| **key != ProjectKey::None)
                .map(|key| projects::look(&state, key).name),
        )
    };
    // The past sessions bring more recent folders: rows stand for them until they arrive, so the
    // list does not grow under the pointer.
    let placeholders = if sessions_loading {
        RECENT_FOLDERS.saturating_sub(folders.len())
    } else {
        0
    };
    let now = now();
    let can_start = !typed_folder.trim().is_empty() && !form.starting;
    let voice: VoiceDesk = use_context();
    let start = move || {
        if stop_dictation_first(voice, |to| to == Destination::NewAgent) {
            return;
        }
        cockpit.change_with_drafts(|state, drafts| actions::start_agent(state, drafts));
    };
    // A held Enter's repeats start nothing: the press may have stopped a dictation, whose words
    // come in while the key is still down.
    let start_by_key = move |event: &KeyboardEvent| {
        if !event.is_auto_repeating() {
            start();
        }
    };
    let start_on_command_enter = move |event: KeyboardEvent| {
        let command = event.modifiers().ctrl() || event.modifiers().meta();
        if command && event.key() == Key::Enter {
            start_by_key(&event);
        }
    };
    // As in the composer: Enter starts, and Shift+Enter adds a line.
    let start_on_enter = move |event: KeyboardEvent| {
        let modifiers = event.modifiers();
        let plain_enter = event.key() == Key::Enter && !modifiers.shift() && !modifiers.alt();
        if plain_enter && !event.is_composing() {
            event.prevent_default();
            start_by_key(&event);
        }
    };
    // While the "/" palette is open, the keys move in it, Enter and Tab insert its command, and Esc
    // closes it alone.
    let prompt_key = move |event: KeyboardEvent| {
        let modifiers = event.modifiers();
        let plain = !(modifiers.ctrl() || modifiers.alt() || modifiers.meta() || modifiers.shift());
        let key = match event.key() {
            Key::ArrowUp if plain => PaletteKey::Up,
            Key::ArrowDown if plain => PaletteKey::Down,
            Key::Enter if plain => PaletteKey::Enter,
            Key::Tab if plain => PaletteKey::Tab,
            Key::Escape => PaletteKey::Escape,
            _ => return start_on_enter(event),
        };
        if event.is_composing() {
            return;
        }
        // A "/" word typed just before the key opens the palette now: the page script's message
        // for it may come after the key. Esc never opens it.
        let opened = cockpit.with_drafts(|state, drafts| {
            if drafts.new_agent.palette.is_some() || key == PaletteKey::Escape {
                return None;
            }
            let text = drafts.new_agent.prompt.clone();
            new_agent_palette::typed(state, drafts, &text, Utf16Offset::end_of(&text))
        });
        if let Some(agent) = opened {
            cockpit.change(|state| new_agent_palette::ask_commands(state, agent));
        }
        if cockpit.drafts.peek().new_agent.palette.is_none() {
            return start_on_enter(event);
        }
        event.prevent_default();
        let result =
            cockpit.with_drafts(|state, drafts| new_agent_palette::press(state, drafts, key));
        match result {
            KeyResult::Taken => {}
            KeyResult::Written(Written { text, caret }) => {
                bridge::set_field_text_at(NEW_AGENT_PROMPT_ID, text, Some(caret));
            }
            KeyResult::Start => start(),
        }
    };
    let toggle_menu = move |menu: FormMenu| {
        move |event: MouseEvent| {
            event.stop_propagation();
            cockpit.update(|state| {
                actions::toggle_new_agent_menu(state, &cockpit.drafts.peek(), menu);
            });
        }
    };
    let defaults = claude_defaults::shown(&cockpit.state.read(), &form);
    let model_label = form
        .model
        .as_deref()
        .and_then(|alias| MODEL_CHOICES.iter().find(|choice| choice.alias == alias))
        .map_or(DEFAULT_MODEL, |choice| choice.label);
    // Left to Claude Code, the effort shows as a chosen one does once the daemon said it.
    let default_effort = match &defaults.effort {
        Lookup::Known(known) => Some(known.effort),
        Lookup::Asking | Lookup::Nothing => None,
    };
    let effort_label = use_presence(form.effort.or(default_effort).map(format::effort_label));
    let mode_label = form.mode.map_or(DEFAULT_MODE, format::mode_label);
    let mode_icon = mode_icon(form.mode.unwrap_or_default());
    let model_open = form.menu == Some(FormMenu::Model);
    let mode_open = form.menu == Some(FormMenu::Mode);
    rsx! {
        div { class: "dialog-body",
            div { class: "field-group",
                label { class: "field-label", r#for: FOLDER_FIELD_ID, "Folder on {machine}" }
                // Above the recent folders, which arrive after the dialog opens: the field stays
                // where the first click aims.
                div { class: "folder-field",
                    Icon { kind: IconKind::Folder, size: 16 }
                    input {
                        id: FOLDER_FIELD_ID,
                        class: "folder-input mono",
                        r#type: "text",
                        spellcheck: false,
                        placeholder: "Type the folder's path, or pick a recent folder below",
                        initial_value: "{folder_seed}",
                        onmounted: move |_| {
                            if focus == StartField::Folder {
                                bridge::focus_field_at_end(FOLDER_FIELD_ID);
                            }
                        },
                        oninput: move |event: FormEvent| type_folder(cockpit, event.value()),
                        onkeydown: move |event: KeyboardEvent| {
                            if event.modifiers().ctrl() || event.modifiers().meta() {
                                start_on_command_enter(event);
                            } else {
                                folder_key(cockpit, &event, || start_by_key(&event));
                            }
                        },
                    }
                    if local {
                        button {
                            class: "folder-browse-button",
                            title: "Pick the folder in the system's folder dialog",
                            onclick: move |_| {
                                let from = cockpit.drafts.peek().new_agent.folder.clone();
                                spawn(browse_folder(cockpit, from));
                            },
                            "Browse…"
                        }
                    }
                }
                if folders_unknown {
                    span { class: "dialog-note",
                        "The daemon is older than this app and does not list folders as you type. Update the daemon to get them."
                    }
                }
            }
            if let Some(list) = form.folders.clone() {
                FolderRows { list, escape: "Esc for the recent folders" }
            } else if !folders.is_empty() || placeholders > 0 {
                div { class: "field-group",
                    span { class: "field-label loading-note",
                        if let Some(name) = &picked_project {
                            "Recent folders in {name}"
                        } else {
                            "Recent folders"
                        }
                        if sessions_loading {
                            span { class: "spinner", role: "status", aria_label: "Loading the recent folders" }
                        }
                    }
                    div {
                        class: "folder-list",
                        role: "radiogroup",
                        aria_label: "Recent folders",
                        onmouseleave: move |_| pointed.set(None),
                        for RecentRow { folder, used, account, project } in folders {
                            {
                                let shown = path_style::shown(&folder);
                                let checked = typed_folder == shown;
                                let lit = pointed.read().as_ref() == Some(&folder);
                                let used = format::ago(used, now);
                                let picked = shown.clone();
                                let hovered = folder.clone();
                                let mut class = vec!["folder-option"];
                                if checked {
                                    class.push("checked");
                                }
                                if lit {
                                    class.push(HIGHLIGHTED_CLASS);
                                }
                                rsx! {
                                    button {
                                        key: "{shown}",
                                        class: class.join(" "),
                                        role: "radio",
                                        aria_checked: checked,
                                        title: "{shown}",
                                        // Writing the signal renders the form: only a new row does.
                                        onmousemove: move |_| {
                                            if pointed.peek().as_ref() != Some(&hovered) {
                                                pointed.set(Some(hovered.clone()));
                                            }
                                        },
                                        onclick: move |_| {
                                            let picked = picked.clone();
                                            bridge::set_field_text(FOLDER_FIELD_ID, picked.clone());
                                            cockpit.update_with_drafts(|state, drafts| {
                                                folder_field::pick_recent(state, drafts, picked);
                                            });
                                        },
                                        span { class: "folder-icon", Icon { kind: IconKind::Folder, size: 14 } }
                                        FolderPath { folder }
                                        if let Some(project) = project {
                                            span { class: "folder-project", title: "An agent started here joins {project.name}",
                                                ProjectSwatch { project: project.clone() }
                                                span { class: "folder-project-name", "{project.name}" }
                                            }
                                        }
                                        if let Some(label) = account {
                                            AccountMini { label }
                                        }
                                        span { class: "folder-used", "{used}" }
                                    }
                                }
                            }
                        }
                        for (index, width) in PLACEHOLDER_WIDTHS.iter().take(placeholders).enumerate() {
                            div { key: "placeholder-{index}", class: "folder-option placeholder", aria_hidden: true,
                                span { class: "skeleton", style: "width: 14px; height: 12px" }
                                span { class: "skeleton skeleton-line", style: "width: {width}" }
                                span { class: "spacer" }
                                span { class: "skeleton skeleton-line", style: "width: 56px" }
                            }
                        }
                    }
                }
            } else if let Some(name) = picked_project {
                div { class: "field-group",
                    span { class: "field-label", "Recent folders in {name}" }
                    span { class: "dialog-note", "No recent folder of {name} on {machine}. Type its folder above." }
                }
            }
        }
        div { class: "dialog-footer",
            // The label sits inside the field: the footer stays short, and the folders above it
            // keep their room on a small window.
            label { class: "folder-field name-field", r#for: NAME_FIELD_ID,
                span { class: "name-field-label", "Name" }
                input {
                    id: NAME_FIELD_ID,
                    class: "folder-input",
                    r#type: "text",
                    aria_label: "Name, optional",
                    maxlength: "{MAX_TITLE_CHARS}",
                    placeholder: "{default_name}",
                    initial_value: "{name_seed}",
                    oninput: move |event: FormEvent| cockpit.with_drafts(|_, drafts| drafts.new_agent.name = event.value()),
                    onkeydown: start_on_enter,
                }
                span { class: "field-note", "optional" }
            }
            div { class: "prompt-box",
                textarea {
                    id: NEW_AGENT_PROMPT_ID,
                    class: "prompt-input",
                    rows: "3",
                    aria_label: "First message",
                    placeholder: "What should the agent do? Optional: it can wait for your first message.",
                    initial_value: "{prompt_seed}",
                    onmounted: move |_| {
                        if focus == StartField::Message {
                            bridge::focus_field_at_end(NEW_AGENT_PROMPT_ID);
                        }
                    },
                    oninput: move |event: FormEvent| cockpit.with_drafts(|_, drafts| drafts.new_agent.prompt = event.value()),
                    onkeydown: prompt_key,
                    onblur: move |_| cockpit.with_drafts(|_, drafts| new_agent_palette::close(drafts)),
                }
                // After the field, so that Shift+Tab goes back to the name rather than to a row.
                if palette_open {
                    NewAgentPalette {}
                }
                FieldWordsRow { to: Destination::NewAgent, clip_id: NEW_AGENT_VOICE_ID.to_owned() }
                div { class: "prompt-tools",
                    div { class: "menu-anchor",
                        button {
                            class: if model_open { "menu-button raised open" } else { "menu-button raised" },
                            aria_haspopup: "menu",
                            aria_expanded: model_open,
                            title: "Model and effort",
                            onclick: toggle_menu(FormMenu::Model),
                            "{model_label}"
                            if let Some(effort) = effort_label {
                                span {
                                    class: if effort.leaving { "muted button-level leaving" } else { "muted button-level" },
                                    "{effort.value}"
                                }
                            }
                            Icon { kind: IconKind::ChevronDown, size: 12 }
                        }
                        Presence { open: model_open,
                            FormModelMenu {
                                model: form.model.clone(),
                                effort: form.effort,
                                defaults,
                                on_model: move |model| cockpit.update(|state| {
                                    actions::pick_new_agent_model(state, &cockpit.drafts.peek(), model);
                                }),
                                on_effort: move |effort| change_form(cockpit, |form| form.effort = effort),
                            }
                        }
                    }
                    span { class: "spacer" }
                    div { class: "menu-anchor",
                        button {
                            class: if mode_open { "menu-button open" } else { "menu-button" },
                            aria_haspopup: "menu",
                            aria_expanded: mode_open,
                            title: "Permission mode",
                            onclick: toggle_menu(FormMenu::Mode),
                            Icon { kind: mode_icon, size: 14 }
                            "{mode_label}"
                            Icon { kind: IconKind::ChevronDown, size: 12 }
                        }
                        Presence { open: mode_open,
                            FormModeMenu {
                                mode: form.mode,
                                on_mode: move |mode| change_form(cockpit, |form| {
                                    form.mode = mode;
                                    form.menu = None;
                                }),
                            }
                        }
                    }
                    FieldMic { to: Destination::NewAgent }
                }
            }
            div { class: "dialog-actions",
                button {
                    class: "button",
                    onclick: move |_| cockpit.update(|state| state.ui.dialog = None),
                    "Cancel"
                }
                button {
                    class: if can_start { "button primary" } else { "button disabled" },
                    disabled: !can_start,
                    onclick: move |_| start(),
                    if form.starting {
                        span { class: "spinner", aria_hidden: true }
                        "Starting"
                    } else {
                        "Start the agent"
                    }
                    span { class: "key-hint", "Ctrl Enter" }
                }
            }
        }
    }
}

/// The folder a terminal of another machine starts in, from the shell menu's "Change…". The
/// terminal shows in the agent's dock, and runs the machine's default shell.
#[component]
fn TerminalFolderDialog(form: TerminalFolderForm) -> Element {
    let cockpit: Cockpit = use_context();
    let (title, machine) = {
        let state = cockpit.state.read();
        let Some(entry) = state.agents.get(&form.agent) else {
            return rsx! {};
        };
        (
            entry.summary.title.clone(),
            MachineName::of(&state, form.machine).name,
        )
    };
    // The field starts from the draft, then follows the keyboard alone.
    let seed = use_hook(|| cockpit.drafts.peek().new_agent.folder.clone());
    let heading = format!("Open a terminal on {machine}");
    let text = format!(
        "Its shell starts in the folder you pick, and its tab shows beside {title}'s terminals."
    );
    let submit = move || {
        cockpit.change_with_drafts(|state, drafts| terminal_folder::submit(state, drafts));
    };
    rsx! {
        div {
            class: "dialog working-folder",
            role: "dialog",
            aria_label: "{heading}",
            onclick: move |event| event.stop_propagation(),
            div { class: "dialog-head",
                h2 { "{heading}" }
            }
            p { class: "dialog-text", "{text}" }
            div { class: "dialog-body",
                div { class: "field-group",
                    label { class: "field-label", r#for: FOLDER_FIELD_ID, "Folder" }
                    div { class: "folder-field",
                        Icon { kind: IconKind::Folder, size: 16 }
                        input {
                            id: FOLDER_FIELD_ID,
                            class: "folder-input mono",
                            r#type: "text",
                            spellcheck: false,
                            initial_value: "{seed}",
                            onmounted: move |_| bridge::focus_field_at_end(FOLDER_FIELD_ID),
                            oninput: move |event: FormEvent| type_folder(cockpit, event.value()),
                            onkeydown: move |event: KeyboardEvent| {
                                folder_key(cockpit, &event, || {
                                    cockpit.change_with_drafts(|state, drafts| terminal_folder::submit(state, drafts));
                                });
                            },
                        }
                    }
                    if let Some(error) = &form.error {
                        span { class: "form-error", role: "alert", "{error}" }
                    }
                }
                if let Some(list) = form.folders.clone() {
                    FolderRows { list, escape: "Esc to cancel" }
                }
            }
            div { class: "dialog-actions",
                button {
                    class: "button",
                    onclick: move |_| cockpit.update(|state| state.ui.dialog = None),
                    "Cancel"
                }
                button {
                    class: "button primary",
                    onclick: move |_| submit(),
                    "Open"
                    span { class: "key-hint", "Enter" }
                }
            }
        }
    }
}

/// The folders of the folder the field names, in the recent folders' place. `escape` says what Esc
/// does in the dialog.
#[component]
pub(super) fn FolderRows(list: FolderList, escape: &'static str) -> Element {
    let cockpit: Cockpit = use_context();
    let pointer = use_pointer_moves();
    let (text, highlighted) = {
        let drafts = cockpit.drafts.read();
        (
            drafts.new_agent.folder.clone(),
            drafts.new_agent.folder_highlighted,
        )
    };
    let style = folder_field::style(&cockpit.state.peek());
    let rows = folder_field::rows(style, &list, &text);
    let (_, segment) = style.split(&text);
    let segment = segment.to_owned();
    let folder_rows = rows
        .iter()
        .filter(|row| matches!(row, FolderRow::Folder(_)))
        .count();
    rsx! {
        div { class: "field-group",
            span { class: "field-label", "Folders" }
            div { class: "dialog-list folder-browse scroll", role: "listbox", aria_label: "Folders",
                for (index, row) in rows.iter().enumerate() {
                    {folder_row(cockpit, pointer, *row, index, highlighted == Some(index))}
                }
                match &list.listing {
                    Loadable::NotRequested | Loadable::Loading => rsx! {
                        for width in FOLDER_LOADING_ROWS {
                            div { class: "open-file-row placeholder", aria_hidden: true,
                                span { class: "skeleton", style: "width: 14px; height: 14px" }
                                span { class: "skeleton skeleton-line", style: "width: {width}" }
                            }
                        }
                    },
                    Loadable::Failed(error) => rsx! {
                        span { class: "dialog-empty", "{format::sentence(error)}" }
                    },
                    Loadable::Loaded(listing) => rsx! {
                        if folder_rows == 0 {
                            span { class: "dialog-empty",
                                if segment.is_empty() {
                                    "This folder holds no folder."
                                } else {
                                    "No folder here holds \"{segment}\"."
                                }
                            }
                        }
                        if listing.completeness == Completeness::Truncated {
                            span { class: "dialog-empty",
                                "This folder holds too many entries: some folders are left out."
                            }
                        }
                    },
                }
            }
            span { class: "dialog-note",
                "Tab to complete, Backspace to go up, {escape}"
            }
        }
    }
}

fn folder_row(
    cockpit: Cockpit,
    pointer: PointerMoves,
    row: FolderRow<'_>,
    index: usize,
    highlighted: bool,
) -> Element {
    let class = if highlighted {
        format!("switcher-row open-file-row {HIGHLIGHTED_CLASS}")
    } else {
        "switcher-row open-file-row".to_owned()
    };
    let point = move |event: MouseEvent| {
        // Writing the drafts renders their readers: only a new row does.
        if pointer.moved(&event)
            && cockpit.drafts.peek().new_agent.folder_highlighted != Some(index)
        {
            cockpit.with_drafts(|state, drafts| folder_field::point(state, drafts, index));
        }
    };
    let click = move |_| {
        take_folder(cockpit, Some(index));
    };
    match row {
        FolderRow::Up => rsx! {
            button { key: "{UP_ROW}", class, onmousemove: point, onclick: click,
                Icon { kind: IconKind::Folder, size: 14 }
                span { class: "open-file-name mono", "{UP_ROW}" }
            }
        },
        FolderRow::Folder(entry) => rsx! {
            button { key: "{entry.name}", class, onmousemove: point, onclick: click,
                {open_file_view::entry_parts(entry)}
            }
        },
    }
}

/// Keeps the typed folder, and lists the folder it names when that changes.
pub(super) fn type_folder(cockpit: Cockpit, text: String) {
    let follow =
        cockpit.with_drafts(|state, drafts| folder_field::type_folder(state, drafts, text));
    if follow {
        cockpit.update_with_drafts(|state, drafts| folder_field::follow(state, drafts));
    }
    folder_changed(cockpit);
}

/// The dialog that forks or moves a conversation follows its field's text.
fn folder_changed(cockpit: Cockpit) {
    let relocates = matches!(cockpit.state.peek().ui.dialog, Some(Dialog::Relocate(_)));
    if relocates {
        cockpit.update_with_drafts(|state, drafts| relocate::folder_changed(state, drafts));
    }
}

/// The folder field's keys, as the "Open file" dialog's path field has them. Enter takes the
/// highlighted folder, or with none highlighted, runs `submit`: it starts the agent, or forks or
/// moves its conversation.
pub(super) fn folder_key(cockpit: Cockpit, event: &KeyboardEvent, submit: impl FnOnce()) {
    if event.modifiers().alt() || event.is_composing() {
        return;
    }
    let direction = match event.key() {
        Key::ArrowDown => Direction::Down,
        Key::ArrowUp => Direction::Up,
        Key::Tab if !event.modifiers().shift() => {
            // With no row to take, Tab moves the focus as usual.
            if take_folder(cockpit, None) {
                event.prevent_default();
            }
            return;
        }
        Key::Enter => {
            event.prevent_default();
            if !take_folder(cockpit, None) {
                submit();
            }
            return;
        }
        // The page's script passes Backspace on only with the caret at the end and nothing
        // selected.
        Key::Backspace => {
            if let Some(text) =
                cockpit.with_drafts(|state, drafts| folder_field::text_above(state, drafts))
            {
                event.prevent_default();
                cockpit.update_with_drafts(|state, drafts| {
                    folder_field::set_text(state, drafts, text.clone())
                });
                folder_changed(cockpit);
                bridge::set_field_text(FOLDER_FIELD_ID, text);
            }
            return;
        }
        _ => return,
    };
    // The keys move the highlight, and the field's caret stays. The first opens the list.
    event.prevent_default();
    if cockpit.with_drafts(|state, _| folder_field::list(state).is_none()) {
        cockpit.update_with_drafts(|state, drafts| folder_field::follow(state, drafts));
    } else {
        cockpit.with_drafts(|state, drafts| folder_field::move_highlight(state, drafts, direction));
        bridge::scroll_to_highlighted(HighlightedList::Dialog);
    }
}

/// Picks the machine, and shows the folder the dialog then holds.
fn pick_machine(cockpit: Cockpit, machine: MachineId) {
    let mut new_text = None;
    cockpit.update_with_drafts(|state, drafts| {
        new_text = actions::pick_new_agent_machine(state, drafts, machine);
    });
    if let Some(text) = new_text {
        bridge::set_field_text(FOLDER_FIELD_ID, text);
    }
}

/// Takes a row, or the highlighted one, and puts the field's new text in it. A click took the
/// focus from the field: it goes back there. Returns whether a row was taken.
fn take_folder(cockpit: Cockpit, index: Option<usize>) -> bool {
    let mut new_text = None;
    cockpit.update_with_drafts(|state, drafts| {
        new_text = folder_field::take(state, drafts, index);
    });
    let Some(text) = new_text else {
        return false;
    };
    folder_changed(cockpit);
    bridge::set_field_text(FOLDER_FIELD_ID, text);
    bridge::focus_field_at_end(FOLDER_FIELD_ID);
    true
}

/// The composer's model menu, for the form: with "Default", and without a running agent.
/// `defaults` names what "Default" gives, once the daemon said it.
#[component]
pub(super) fn FormModelMenu(
    model: Option<String>,
    effort: Option<Effort>,
    defaults: DialogDefaults,
    on_model: EventHandler<Option<String>>,
    on_effort: EventHandler<Option<Effort>>,
) -> Element {
    use strum::VariantArray;

    let default_model = model.is_none();
    let default_effort = effort.is_none();
    let default_source = match &defaults.model {
        Some(name) => format!(" {name}, from your settings"),
        None => " from your Claude Code settings".to_owned(),
    };
    let pick_model = move |model: Option<String>| on_model.call(model);
    rsx! {
        // A click in the menu stays in it: the dialog closes its menus on the clicks it gets.
        div {
            class: "popover menu model-menu form-menu",
            onclick: move |event| event.stop_propagation(),
            span { class: "menu-title", "Model" }
            button {
                class: if default_model { "menu-item chosen" } else { "menu-item" },
                aria_pressed: default_model,
                onclick: move |_| pick_model(None),
                span { "Default" span { class: "muted", "{default_source}" } }
                if default_model {
                    Icon { kind: IconKind::Check, size: 14 }
                }
            }
            for choice in MODEL_CHOICES {
                {
                    let chosen = model.as_deref() == Some(choice.alias);
                    rsx! {
                        button {
                            key: "{choice.alias}",
                            class: if chosen { "menu-item chosen" } else { "menu-item" },
                            aria_pressed: chosen,
                            onclick: move |_| pick_model(Some(choice.alias.to_owned())),
                            "{choice.label}"
                            if chosen {
                                Icon { kind: IconKind::Check, size: 14 }
                            }
                        }
                    }
                }
            }
            div { class: "menu-divider" }
            div { class: "menu-title-row",
                span { class: "menu-title", "Effort" }
                match &defaults.effort {
                    Lookup::Known(known) => rsx! {
                        span { class: "menu-title default-note",
                            "Default is "
                            strong { "{format::effort_label(known.effort)}" }
                            if let Some(model) = &known.model {
                                " for {model}"
                            }
                        }
                    },
                    Lookup::Asking => rsx! {
                        span { class: "menu-title default-note", "Default is …" }
                    },
                    Lookup::Nothing => rsx! {},
                }
            }
            div { class: "effort-row with-default", role: "group", aria_label: "Effort",
                button {
                    class: if default_effort { "effort chosen" } else { "effort" },
                    aria_pressed: default_effort,
                    title: "The effort your Claude Code settings choose",
                    onclick: move |_| on_effort.call(None),
                    "Default"
                }
                for level in Effort::VARIANTS.iter().copied() {
                    button {
                        key: "{format::effort_short_label(level)}",
                        class: if effort == Some(level) { "effort chosen" } else { "effort" },
                        aria_pressed: effort == Some(level),
                        title: format::effort_label(level),
                        onclick: move |_| on_effort.call(Some(level)),
                        "{format::effort_short_label(level)}"
                    }
                }
            }
        }
    }
}

/// A recent folder of the new agent dialog. Its project shows only while none is picked.
struct RecentRow {
    folder: PathBuf,
    used: Timestamp,
    account: Option<AccountLabel>,
    project: Option<FormProject>,
}

/// A project as the new agent dialog shows it.
#[derive(Debug, Clone, PartialEq)]
struct FormProject {
    key: ProjectKey,
    name: String,
    /// The color's CSS value, `None` for "No project".
    color: Option<&'static str>,
    temporary: bool,
}

impl FormProject {
    fn new(state: &AppState, key: ProjectKey) -> Self {
        let look = projects::look(state, &key);
        Self {
            key,
            name: look.name,
            color: look.color.map(AccountColor::css),
            temporary: look.temporary,
        }
    }
}

/// The new agent dialog's project menu: the project picked, the one the folder would give, and
/// every project the agent can join.
#[derive(Debug, Clone, PartialEq)]
struct FormProjects {
    picked: Option<FormProject>,
    /// What "Automatic" gives, when the app can tell before the agent starts.
    automatic: Option<FormProject>,
    targets: Vec<FormProject>,
}

impl FormProjects {
    fn new(state: &AppState, form: &NewAgentForm, folder: &str) -> Self {
        let automatic = (!folder.is_empty())
            .then(|| projects::for_new_agent(state, form.machine, Path::new(folder)))
            .flatten()
            .map(|key| FormProject::new(state, key));
        Self {
            picked: form.project.clone().map(|key| FormProject::new(state, key)),
            automatic,
            targets: projects::move_targets(state)
                .into_iter()
                .map(|key| FormProject::new(state, key))
                .collect(),
        }
    }

    /// What the menu's button shows: the project picked, else the automatic one.
    fn button(&self) -> FormProject {
        self.picked
            .clone()
            .or_else(|| self.automatic.clone())
            .unwrap_or_else(|| FormProject {
                key: ProjectKey::None,
                name: "Project".to_owned(),
                color: None,
                temporary: true,
            })
    }
}

/// A project's color square: dashed for a temporary project, gray for "No project".
#[component]
fn ProjectSwatch(project: FormProject) -> Element {
    let class = match (project.color, project.temporary) {
        (None, _) => "menu-swatch none",
        (Some(_), true) => "menu-swatch temporary",
        (Some(_), false) => "menu-swatch",
    };
    let style = projects_tab::swatch_style(project.color);
    rsx! {
        span { class, style, aria_hidden: true }
    }
}

/// The form's project menu: "Automatic", then the projects the agent can join.
#[component]
fn FormProjectMenu(projects: FormProjects) -> Element {
    let cockpit: Cockpit = use_context();
    let automatic = projects.picked.is_none();
    let automatic_note = projects.automatic.as_ref().map_or_else(
        || "From the folder's rules and repository".to_owned(),
        |project| format!("{}, from the folder", project.name),
    );
    let picked = projects.picked.map(|project| project.key);
    rsx! {
        div {
            class: "popover menu project-menu form-menu",
            onclick: move |event| event.stop_propagation(),
            button {
                class: if automatic { "menu-item two-lines chosen" } else { "menu-item two-lines" },
                aria_pressed: automatic,
                onclick: move |_| change_form(cockpit, |form| {
                    form.project = None;
                    form.menu = None;
                }),
                span { "{AUTOMATIC}" }
                span { class: "muted small", "{automatic_note}" }
            }
            div { class: "menu-divider" }
            for project in projects.targets {
                {
                    let chosen = picked.as_ref() == Some(&project.key);
                    let key = project.key.clone();
                    rsx! {
                        button {
                            key: "{project.key}",
                            class: if chosen { "menu-item chosen" } else { "menu-item" },
                            aria_pressed: chosen,
                            title: "{project.name}",
                            onclick: move |_| {
                                let mut new_text = None;
                                cockpit.update_with_drafts(|state, drafts| {
                                    new_text = actions::pick_new_agent_project(state, drafts, key.clone());
                                });
                                if let Some(text) = new_text {
                                    bridge::set_field_text(FOLDER_FIELD_ID, text);
                                }
                            },
                            ProjectSwatch { project: project.clone() }
                            span { class: "menu-label", "{project.name}" }
                            if project.temporary {
                                span { class: "menu-tag", "temporary" }
                            }
                            if chosen {
                                Icon { kind: IconKind::Check, size: 14 }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The composer's mode menu, for the form, with "Default".
#[component]
pub(super) fn FormModeMenu(
    mode: Option<PermissionMode>,
    on_mode: EventHandler<Option<PermissionMode>>,
) -> Element {
    let mut modes: Vec<PermissionMode> = MODE_CHOICES.to_vec();
    if let Some(mode) = mode
        && !modes.contains(&mode)
    {
        modes.push(mode);
    }
    rsx! {
        div {
            class: "popover menu mode-menu form-menu",
            onclick: move |event| event.stop_propagation(),
            button {
                class: if mode.is_none() { "menu-item two-lines chosen" } else { "menu-item two-lines" },
                aria_pressed: mode.is_none(),
                onclick: move |_| on_mode.call(None),
                span { "Default" }
                span { class: "muted small", "The mode your Claude Code settings choose" }
            }
            for choice in modes {
                button {
                    key: "{format::mode_label(choice)}",
                    class: if mode == Some(choice) { "menu-item two-lines chosen" } else { "menu-item two-lines" },
                    aria_pressed: mode == Some(choice),
                    onclick: move |_| on_mode.call(Some(choice)),
                    span { "{format::mode_label(choice)}" }
                    span { class: "muted small", "{format::mode_description(choice)}" }
                }
            }
        }
    }
}

#[component]
fn ResumeList(starting: bool) -> Element {
    let cockpit: Cockpit = use_context();
    let Clock(now) = use_context::<Clock>();
    let (query, highlighted) = {
        let drafts = cockpit.drafts.read();
        (
            drafts.new_agent.session_query.clone(),
            drafts.new_agent.session_highlighted,
        )
    };
    // Follows the keyboard alone, as the other fields.
    let query_seed = use_hook(|| query.clone());
    let pointer = use_pointer_moves();
    let (sessions, machine, of_one_account) = {
        let drafts = cockpit.drafts.read();
        let state = cockpit.state.read();
        let form_machine = match &state.ui.dialog {
            Some(Dialog::NewAgent(form)) => form.machine,
            _ => MachineId::THIS,
        };
        let known = state
            .machines
            .get(form_machine)
            .unwrap_or(local::this(&state));
        let sessions = match &known.sessions {
            Loadable::Loaded(_) => Loadable::Loaded(
                actions::listed_sessions(&state, &drafts)
                    .into_iter()
                    .cloned()
                    .collect::<Vec<PastSession>>(),
            ),
            Loadable::NotRequested => Loadable::NotRequested,
            Loadable::Loading => Loadable::Loading,
            Loadable::Failed(error) => Loadable::Failed(error.clone()),
        };
        let of_one_account = accounts::resume_account(&state).is_some();
        (sessions, known.daemon.machine.clone(), of_one_account)
    };
    let now = now();
    let searching = !query.trim().is_empty();
    rsx! {
        div { class: "dialog-body",
            div { class: "resume-tools",
                div { class: "folder-field session-search",
                    Icon { kind: IconKind::Search, size: 16 }
                    input {
                        id: SESSION_SEARCH_ID,
                        class: "folder-input",
                        r#type: "text",
                        spellcheck: false,
                        aria_label: "Find a session",
                        placeholder: "Find a session by its title or folder",
                        initial_value: "{query_seed}",
                        onmounted: move |_| bridge::focus_field_at_end(SESSION_SEARCH_ID),
                        oninput: move |event: FormEvent| cockpit.with_drafts(|_, drafts| actions::session_query(drafts, event.value())),
                        onkeydown: move |event: KeyboardEvent| match event.key() {
                            Key::ArrowDown => {
                                cockpit.with_drafts(|state, drafts| actions::session_move(state, drafts, Direction::Down));
                                bridge::scroll_to_highlighted(HighlightedList::Dialog);
                            }
                            Key::ArrowUp => {
                                cockpit.with_drafts(|state, drafts| actions::session_move(state, drafts, Direction::Up));
                                bridge::scroll_to_highlighted(HighlightedList::Dialog);
                            }
                            Key::Enter => cockpit.change_with_drafts(|state, drafts| actions::session_pick(state, drafts, None)),
                            _ => {}
                        },
                    }
                    span { class: "key-hint", "Enter" }
                }
            }
            if of_one_account {
                span { class: "dialog-note", "This account's Claude sessions on {machine} that no agent runs now, newest first." }
            } else {
                span { class: "dialog-note", "Claude sessions on {machine} that no agent runs now, newest first." }
            }
            match sessions {
                Loadable::NotRequested | Loadable::Loading => rsx! {
                    div { class: "session-list", role: "status", aria_label: "Loading the sessions",
                        for (index, width) in PLACEHOLDER_WIDTHS.iter().enumerate() {
                            div { key: "{index}", class: "session-row placeholder", aria_hidden: true,
                                span { class: "session-text",
                                    span { class: "skeleton skeleton-line", style: "width: 38%" }
                                    span { class: "skeleton skeleton-line", style: "width: {width}" }
                                }
                                span { class: "skeleton skeleton-line", style: "width: 64px" }
                            }
                        }
                    }
                },
                Loadable::Failed(error) => rsx! {
                    span { class: "dialog-note", "The sessions did not load: {error}" }
                },
                Loadable::Loaded(sessions) => rsx! {
                    if sessions.is_empty() {
                        span { class: "dialog-note",
                            if searching {
                                "No session matches."
                            } else if of_one_account {
                                "No past session of this account."
                            } else {
                                "No past session."
                            }
                        }
                    }
                    div { class: "session-list", role: "listbox", aria_label: "Sessions",
                        // Keyed by position: the daemon's list does not promise one entry per
                        // session.
                        for (index, session) in sessions.into_iter().enumerate() {
                            {
                                let turns = format::count(usize::try_from(session.turns).unwrap_or(usize::MAX), "turn", "turns");
                                let chosen = index == highlighted;
                                rsx! {
                                    button {
                                        key: "{index}",
                                        class: if chosen { "session-row {HIGHLIGHTED_CLASS}" } else { "session-row" },
                                        role: "option",
                                        aria_selected: chosen,
                                        disabled: starting,
                                        onmousemove: move |event: MouseEvent| {
                                            // Writing the drafts renders their readers: only a new row does.
                                            if pointer.moved(&event) && !starting && cockpit.drafts.peek().new_agent.session_highlighted != index {
                                                cockpit.with_drafts(|state, drafts| actions::session_point(state, drafts, index));
                                            }
                                        },
                                        onclick: move |_| cockpit.change_with_drafts(|state, drafts| actions::session_pick(state, drafts, Some(index))),
                                        span { class: "session-text",
                                            span { class: "session-title-line",
                                                span { class: "session-title", title: "{session.title}", "{session.title}" }
                                            }
                                            FolderPath { folder: session.folder.clone() }
                                        }
                                        span { class: "session-meta",
                                            span { "{format::ago(session.last_activity, now)}" }
                                            span { "{turns}" }
                                        }
                                        span { class: "session-resume", "Resume" }
                                    }
                                }
                            }
                        }
                    }
                },
            }
        }
    }
}

/// The full view's frame, which takes the focus so that Ctrl+0 and Ctrl+= reach it.
const IMAGE_VIEW_FRAME_ID: &str = "image-view-frame";

/// What the full view calls an image attached to a message, which has no file.
const ATTACHED_IMAGE: &str = "Attached image";

/// An image over the whole window. Esc, the close button or a click beside it closes it. An
/// image file also opens in the file view from there.
#[component]
fn ImageViewDialog(view: ImageView) -> Element {
    let cockpit: Cockpit = use_context();
    let ImageView { agent, path, image } = view;
    let (full, name) = match &path {
        Some(path) => {
            let full = path.to_string_lossy().into_owned();
            let name = PathStyle::of(path)
                .file_name(&full)
                .unwrap_or(&full)
                .to_owned();
            (Some(full), name)
        }
        None => (None, ATTACHED_IMAGE.to_owned()),
    };
    rsx! {
        div {
            class: "dialog image-view",
            role: "dialog",
            aria_label: "{name}",
            onclick: move |event| event.stop_propagation(),
            onmousedown: move |event| event.stop_propagation(),
            onmounted: move |_| bridge::focus_field(IMAGE_VIEW_FRAME_ID),
            div { class: "dialog-head",
                h2 { class: "image-view-name", title: full, "{name}" }
                span { class: "key-hint", "Ctrl+wheel zooms" }
                if let Some(path) = path {
                    button {
                        class: "button",
                        onclick: move |_| {
                            let path = path.clone();
                            cockpit.update(|state| {
                                state.ui.close_dialog();
                                actions::open_file(state, agent, path, None);
                            });
                        },
                        "Open in the file view"
                    }
                }
                button {
                    class: "icon-button",
                    aria_label: "Close",
                    title: "Close (Esc)",
                    onclick: move |_| cockpit.update(|state| state.ui.close_dialog()),
                    Icon { kind: IconKind::Close, size: 16 }
                }
            }
            ZoomImage {
                image,
                alt: name.clone(),
                id: IMAGE_VIEW_FRAME_ID.to_owned(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_splits_into_its_parent_and_its_name() {
        assert_eq!(
            folder_parts(Path::new("/work/tools/parser")),
            ("/work/tools/".to_owned(), "parser".to_owned())
        );
        assert_eq!(
            folder_parts(Path::new("/work")),
            ("/".to_owned(), "work".to_owned())
        );
        assert_eq!(
            folder_parts(Path::new("/")),
            (String::new(), "/".to_owned())
        );
        assert_eq!(
            folder_parts(Path::new("C:/work/parser")),
            (r"C:\work\".to_owned(), "parser".to_owned())
        );
        assert_eq!(
            folder_parts(Path::new(r"C:\work")),
            (r"C:\".to_owned(), "work".to_owned())
        );
        assert_eq!(
            folder_parts(Path::new("C:/")),
            (String::new(), r"C:\".to_owned())
        );
    }

    #[test]
    fn the_stop_dialogs_controls_keep_enter_and_space_and_let_the_rest_through() {
        let kept = |key: Key| keeps_own_key(&key);

        assert!(kept(Key::Enter));
        assert!(kept(Key::Character(" ".to_owned())));
        assert!(!kept(Key::Character("a".to_owned())));
        assert!(!kept(Key::Escape));
        assert!(!kept(Key::Tab));
    }
}
