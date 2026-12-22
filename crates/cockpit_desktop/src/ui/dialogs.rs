//! The modal dialogs over the window: the agent switcher (Ctrl+K), the questions before closing
//! or stopping an agent, the frame of the "Open file" dialog (Ctrl+O) and the terminal folder
//! dialog.

use cockpit_app::keymap::Command;
use cockpit_app::prefs::EscStop;
use cockpit_app::state::actions::{self, Direction};
use cockpit_app::state::folder_field::FieldOwner;
use cockpit_app::state::machines::MachineName;
use cockpit_app::state::{Dialog, TerminalFolderForm, harnesses, terminal_folder};
use cockpit_app::{format, path_style};
use cockpit_protocol::{AgentId, AgentStatus};
use dioxus::html::geometry::ScreenPoint;
use dioxus::html::input_data::MouseButton;
use dioxus::html::point_interaction::InteractionLocation;
use dioxus::prelude::*;

use crate::bridge::{self, COMPOSER_ID, HIGHLIGHTED_CLASS, HighlightedList, TERMINAL_FOLDER_ID};
use crate::connection::Cockpit;
use crate::desktop_state::DesktopDialog;
use crate::ui::app_update::AppUpdateCard;
use crate::ui::daemon_update::ConfirmUpdateDialog;
use crate::ui::dialog_height;
use crate::ui::icons::{Icon, IconKind};
use crate::ui::machine_sources::ConfirmStopDialog;
use crate::ui::no_daemon::NoDaemonCard;
use crate::ui::open_file::OpenFileDialog;
use crate::ui::presence::{Shown, use_presence};
use crate::ui::stop_session::{StopIdleDialog, StopSessionDialog};
use crate::ui::task_page::RunTaskNowDialog;

use crate::ui::folder_field::{FolderRows, folder_key, show_resolved, type_folder};

/// The class of the box over the window that holds the open dialog. `dialog_height` finds the
/// dialogs in it.
pub const OVERLAY_CLASS: &str = "overlay";

/// Where the pointer last was, for a list whose highlight both the keys and the pointer move.
/// WebKit also sends a mousemove when the list scrolls under a pointer that stays still. Only a
/// pointer that moved takes the highlight, or the keys could not scroll past it.
#[derive(Clone, Copy, PartialEq)]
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
    rsx! {
        // Keyed by opening: a dialog reopened while the last one leaves mounts afresh, its fields
        // empty.
        for opening in [opening] {
            Overlay {
                key: "{opening}",
                leaving,
                on_close: move |()| {
                    cockpit.update(|state| state.ui.close_dialog());
                    cockpit.change_desktop(|desktop| desktop.dialog = None);
                },
                match dialog.clone() {
                    WindowDialog::Desktop(DesktopDialog::AppUpdate) => rsx! {
                        AppUpdateCard {}
                    },
                    WindowDialog::Desktop(DesktopDialog::NoDaemon) => rsx! {
                        NoDaemonCard {}
                    },
                    WindowDialog::Shared(dialog) => shared_dialog(*dialog),
                }
            }
        }
    }
}

/// The dimmed window behind a dialog. A click on it closes the dialog when both its press and its
/// release were on it: a drag that selects the dialog's text may start or end beside it, and the
/// web view then sends its click to the overlay.
#[component]
fn Overlay(leaving: bool, on_close: EventHandler, children: Element) -> Element {
    let mut pressed_beside = use_signal(|| false);
    rsx! {
        div {
            class: if leaving { "{OVERLAY_CLASS} leaving" } else { "{OVERLAY_CLASS}" },
            inert: leaving.then_some(true),
            onmousedown: move |event| {
                pressed_beside.set(event.trigger_button() == Some(MouseButton::Primary));
            },
            onclick: move |_| {
                if pressed_beside.take() {
                    on_close.call(());
                }
            },
            // Without a box of its own, it keeps the dialog's presses from the overlay, and a
            // release in the dialog cancels a press beside it.
            div {
                class: "dialog-frame",
                onmousedown: move |event| {
                    event.stop_propagation();
                    pressed_beside.set(false);
                },
                onmouseup: move |_| pressed_beside.set(false),
                {children}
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
        Dialog::ConfirmUpdate(machine) => rsx! {
            ConfirmUpdateDialog { machine }
        },
        Dialog::ConfirmStop(machine) => rsx! {
            ConfirmStopDialog { machine }
        },
        Dialog::TerminalFolder(form) => rsx! {
            TerminalFolderDialog { form }
        },
        Dialog::RunTaskNow(task) => rsx! {
            RunTaskNowDialog { task }
        },
    }
}

/// Says what closing the agent would lose, before it closes.
#[component]
fn CloseAgentDialog(agent: AgentId) -> Element {
    let cockpit: Cockpit = use_context();
    let (question, can_reopen) = {
        let state = cockpit.state.read();
        let drafts = cockpit.drafts.read();
        let Some(entry) = state.agents.get(&agent) else {
            return rsx! {};
        };
        let question = match actions::close_warning(&state, entry, &drafts) {
            Some(warning) => format!("{warning} Close it?"),
            None => format!("Close {}?", entry.summary.title),
        };
        (question, actions::can_reopen(&state, &entry.summary))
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
                "{question}"
                if can_reopen {
                    " Its session stays in Resume a session."
                }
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
    let speaker = harnesses::speaker(cockpit.harness(agent));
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
                "Stop \u{201c}{title}\u{201d}? {speaker} stops its current turn."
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
                            bridge::scroll_to_highlighted(HighlightedList::DialogOrPage);
                        }
                        Key::ArrowUp => {
                            cockpit.with_drafts(|state, drafts| actions::switcher_move(state, drafts, Direction::Up));
                            bridge::scroll_to_highlighted(HighlightedList::DialogOrPage);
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
    let seed = use_hook(|| {
        cockpit
            .drafts
            .peek()
            .folder(FieldOwner::TerminalFolder)
            .to_owned()
    });
    let heading = format!("Open a terminal on {machine}");
    let text = format!(
        "Its shell starts in the folder you pick, and its tab shows beside {title}'s terminals."
    );
    let submit = move || {
        show_resolved(cockpit, FieldOwner::TerminalFolder);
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
                    label { class: "field-label", r#for: TERMINAL_FOLDER_ID, "Folder" }
                    div { class: "folder-field",
                        Icon { kind: IconKind::Folder, size: 16 }
                        input {
                            id: TERMINAL_FOLDER_ID,
                            "data-path-field": "",
                            class: "folder-input mono",
                            r#type: "text",
                            spellcheck: false,
                            initial_value: "{seed}",
                            onmounted: move |_| bridge::focus_field_at_end(TERMINAL_FOLDER_ID),
                            oninput: move |event: FormEvent| {
                                type_folder(cockpit, FieldOwner::TerminalFolder, event.value());
                            },
                            onkeydown: move |event: KeyboardEvent| {
                                folder_key(cockpit, FieldOwner::TerminalFolder, &event, || {
                                    show_resolved(cockpit, FieldOwner::TerminalFolder);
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
                    FolderRows { list, owner: FieldOwner::TerminalFolder, escape: "Esc to cancel" }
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

#[cfg(test)]
mod tests {
    use std::any::Any;
    use std::cell::Cell;
    use std::rc::Rc;

    use dioxus::dioxus_core::{ElementId, Mutation};
    use dioxus::html::{PlatformEventData, SerializedHtmlEventConverter, SerializedMouseData};

    use super::*;

    thread_local! {
        static CLOSED: Cell<u32> = const { Cell::new(0) };
    }

    /// A dialog in its overlay, which stops its own clicks as the dialogs do.
    #[component]
    fn DialogInOverlay() -> Element {
        rsx! {
            Overlay {
                leaving: false,
                on_close: move |()| CLOSED.with(|closed| closed.set(closed.get() + 1)),
                div { class: "dialog", onclick: move |event| event.stop_propagation(), "Close it?" }
            }
        }
    }

    /// A primary press or click on `element`, which bubbles as the web view's does.
    fn primary(dom: &VirtualDom, name: &str, element: ElementId) {
        let data: Rc<dyn Any> = Rc::new(PlatformEventData::new(Box::new(
            SerializedMouseData::default(),
        )));
        dom.runtime()
            .handle_event(name, Event::new(data, true), element);
    }

    /// A drag between the dialog and the overlay, either way, as when it selects the dialog's
    /// text, leaves the dialog open. A press and a click on the overlay close it.
    #[test]
    fn only_a_press_on_the_overlay_lets_its_click_close_the_dialog() {
        dioxus::html::set_event_converter(Box::new(SerializedHtmlEventConverter));
        let mut dom = VirtualDom::new(DialogInOverlay);
        let listeners: Vec<(String, ElementId)> = dom
            .rebuild_to_vec()
            .edits
            .into_iter()
            .filter_map(|edit| match edit {
                Mutation::NewEventListener { name, id } => Some((name, id)),
                _ => None,
            })
            .collect();
        let with = |wanted: &str| -> Vec<ElementId> {
            listeners
                .iter()
                .filter(|(name, _)| name == wanted)
                .map(|(_, id)| *id)
                .collect()
        };
        let (clicked, pressed) = (with("click"), with("mousedown"));
        let overlay = *clicked
            .iter()
            .find(|id| pressed.contains(id))
            .expect("the overlay listens to presses and clicks");
        let dialog = *clicked
            .iter()
            .find(|id| **id != overlay)
            .expect("the dialog listens to clicks");

        primary(&dom, "mousedown", dialog);
        primary(&dom, "click", overlay);
        assert_eq!(
            CLOSED.with(Cell::get),
            0,
            "a press in the dialog that ends on the overlay leaves the dialog open"
        );

        primary(&dom, "mousedown", overlay);
        primary(&dom, "mouseup", dialog);
        primary(&dom, "click", overlay);
        assert_eq!(
            CLOSED.with(Cell::get),
            0,
            "a press on the overlay that ends in the dialog leaves the dialog open"
        );

        primary(&dom, "mousedown", overlay);
        primary(&dom, "click", overlay);
        assert_eq!(
            CLOSED.with(Cell::get),
            1,
            "a press and a click on the overlay close the dialog"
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
