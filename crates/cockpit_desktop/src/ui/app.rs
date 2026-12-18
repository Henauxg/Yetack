//! The window: sidebar, center pane, file view, files pane and dialogs.

use std::time::{Duration, Instant};

use cockpit_app::perf;
use cockpit_app::prefs::Dock;
use cockpit_app::state::{
    NoteKind, actions, blocks_view, daemon_update, file_tree, pages, sending,
};
use cockpit_protocol::AgentId;
use dioxus::prelude::*;

use crate::bridge::use_bridge;
use crate::connection::{Cockpit, Startup, use_clock, use_cockpit, use_local};
use crate::perf_box::PerfBox;
use crate::ui::app_update::use_release_checks;
use crate::ui::blocks::{CHAT_STAGE_ID, FloatingBlocks, use_chat_room};
use crate::ui::branch_card::{BranchCardView, use_card_hover};
use crate::ui::chat_scroll::InView;
use crate::ui::composer::Composer;
use crate::ui::device_pixel::use_device_pixel;
use crate::ui::dialogs::Dialogs;
use crate::ui::file_git::FileHistory;
use crate::ui::file_view::{FileViewPanel, use_page_copies};
use crate::ui::files_pane::{FilesPane, TreeMenu};
use crate::ui::find::{ChatFindBar, FindPlace, use_find};
use crate::ui::header::Header;
use crate::ui::icons::{Icon, IconKind};
use crate::ui::kept_folds::use_kept_folds;
use crate::ui::no_daemon::NoDaemonScreen;
use crate::ui::pages::PageTabMenu;
use crate::ui::popout::use_popout_windows;
use crate::ui::prefs_saver::use_prefs_saver;
use crate::ui::presence::{Shown, use_presence};
use crate::ui::project_menu::ProjectMenu;
use crate::ui::quotes::{QuoteLayer, use_quotes};
use crate::ui::reorder::use_reorder;
use crate::ui::row_menu::RowMenu;
use crate::ui::shell_menu::ShellMenu;
use crate::ui::sidebar::Sidebar;
use crate::ui::splitter::{
    APP_ID, FILES_WIDTH_PROPERTY, FilesSplitter, SHARE_PROPERTY, SIDEBAR_WIDTH_PROPERTY,
    SidebarSplitter, Splitter, use_splitter,
};
use crate::ui::subagent_menu::BlockSubagentMenu;
use crate::ui::tab_drag::use_tab_drag;
use crate::ui::tab_drag_relay::TabDragRelay;
use crate::ui::tab_menu::TabMenu;
use crate::ui::terminal_menu::TerminalMenu;
use crate::ui::terminal_pane::{TerminalPane, use_terminal_script};
use crate::ui::terminal_tab_menu::TerminalTabMenu;
use crate::ui::tooltip::use_tooltips;
use crate::ui::transcript::{TranscriptView, use_call_detail, use_undrawn_rows};
use crate::ui::zoom::use_kept_zooms;
use crate::voice_desk::use_voice;
use crate::{local, machine_line};

#[component]
pub fn App() -> Element {
    let startup: Startup = use_hook(consume_context);
    #[cfg(target_os = "linux")]
    use_hook(crate::webview_settings::turn_off_smooth_scrolling);
    let prefs_file = startup.prefs_file.clone();
    let cockpit = use_cockpit(startup);
    use_prefs_saver(cockpit, prefs_file);
    use_release_checks(cockpit);
    use_clock();
    let voice = use_voice(cockpit);
    use_bridge(cockpit, voice);
    use_tooltips();
    use_device_pixel();
    use_terminal_script(cockpit);
    use_quotes(cockpit);
    use_find(cockpit, FindPlace::Main);
    use_call_detail(cockpit);
    use_kept_folds();
    use_kept_zooms(cockpit);
    use_context_provider(TabDragRelay::default);
    use_popout_windows(cockpit);
    use_splitter(cockpit);
    use_reorder(cockpit);
    use_tab_drag(cockpit, None);
    use_held_release(cockpit);
    use_page_copies(cockpit);
    use_undrawn_rows();
    use_card_hover();
    use_chat_room(cockpit);
    // The entries in the chat's view: the bubble and the Messages block follow them.
    let in_view = use_signal(|| None::<InView>);
    let perf_info = use_memo(move || cockpit.state.read().ui.perf_info);
    let local = use_local(cockpit);
    use_effect(move || perf::set_on(perf_info()));
    let state = cockpit.state.read();
    let selected = state.ui.selected;
    let switching = use_switching(cockpit, selected);
    // A dock shows while it holds a page tab or the shown agent's files or terminals. It slides
    // with its agent, or with no agent while it holds pages alone.
    let file_view_open = pages::dock_open(&state, Dock::Side);
    let file_view_key = file_view_open.then_some(selected);
    // The chat keeps the cards' column on its right, or only the badges' strip.
    let blocks_folded = selected.is_some_and(|agent| blocks_view::shows_badges(&state, agent));
    let center_class = match (file_view_open, blocks_folded) {
        (true, _) => "center narrow-chat blocks-folded",
        (false, true) => "center blocks-folded",
        (false, false) => "center",
    };
    let file_view = use_presence(file_view_key);
    // Each agent keeps its pane open or closed. As the file view, the pane leaves with a slide
    // only for the agent that closed it, and opens at once when a switch shows it.
    let files_agent = selected.filter(|agent| file_tree::pane_open(&state, *agent));
    let files_open = files_agent.is_some();
    let files_pane = use_presence(files_agent);
    // The bottom dock folds away as it closes. As the files pane, it leaves with a fold only for
    // the agent that closed it.
    let terminal_open = pages::dock_open(&state, Dock::Bottom);
    let terminal_pane = use_presence(terminal_open.then_some(selected));
    // The dock's agent and opening tell what the window drew last.
    let mut last_terminal = use_hook(|| CopyValue::new(TerminalShown::default()));
    last_terminal.with_mut(|last| last.follow(terminal_pane.as_ref(), switching));
    let files_leaving = files_pane
        .as_ref()
        .is_some_and(|shown| shown.leaving && Some(shown.value) == selected);
    let mut last_files_opening = use_hook(|| CopyValue::new(PaneOpening::default()));
    if let Some(shown) = &files_pane
        && !shown.leaving
        && last_files_opening().opening != shown.opening
    {
        last_files_opening.set(PaneOpening {
            opening: shown.opening,
            by_switch: switching,
        });
    }
    // A switch shows the next agent's layout at once: only the agent that closed its file view
    // sees it leave, and a file view that opens with its agent does not slide in.
    let file_view_leaving = file_view
        .as_ref()
        .is_some_and(|shown| shown.leaving && shown.value == selected);
    let mut last_opening = use_hook(|| CopyValue::new(PaneOpening::default()));
    if let Some(shown) = &file_view
        && !shown.leaving
        && last_opening().opening != shown.opening
    {
        last_opening.set(PaneOpening {
            opening: shown.opening,
            by_switch: switching,
        });
    }
    let mut app_classes = vec!["app"];
    if switching {
        app_classes.push(SWITCHING_CLASS);
    }
    if file_view_open && last_opening().by_switch {
        app_classes.push("file-view-instant");
    }
    if files_open && last_files_opening().by_switch {
        app_classes.push("files-pane-instant");
    }
    if terminal_open && last_terminal().by_switch {
        app_classes.push("terminal-instant");
    }
    let app_class = app_classes.join(" ");
    // With servers, the question shows from this computer's panel, and the servers stay in use.
    let no_daemon =
        local.read().screen.is_some() || daemon_update::takes_the_window(local::this(&state));
    if no_daemon && !state.machines.several() {
        return rsx! {
            NoDaemonScreen {}
        };
    }
    let closes_on_click = state.ui.popover_closes_on_click();
    let disconnected = state
        .selected_machine_state()
        .is_some_and(machine_line::lost_connection);
    let share = state.prefs.file_view.share();
    let sidebar_width = state.prefs.sidebar.width();
    let files_width = state.prefs.files_pane.width();
    let terminal_bottom = terminal_pane
        .as_ref()
        .filter(|shown| !shown.leaving || shown.value == selected)
        .map(|shown| shown.leaving);
    rsx! {
        div { id: APP_ID, class: app_class, style: "{SHARE_PROPERTY}: {share}; {SIDEBAR_WIDTH_PROPERTY}: {sidebar_width}px; {FILES_WIDTH_PROPERTY}: {files_width}px",
            if perf_info() {
                PerfBox {}
            }
            Sidebar {}
            SidebarSplitter { width: sidebar_width }
            main { class: center_class,
                Header {}
                if disconnected {
                    div { class: "connection-banner",
                        "Not connected to the daemon. The app retries on its own; what you see may be out of date."
                    }
                }
                ChatFindBar {}
                div { id: CHAT_STAGE_ID, class: "chat-stage",
                    div { class: "chat-area",
                        TranscriptView { in_view }
                        ErrorNotes {}
                    }
                    QuoteLayer {}
                    FloatingBlocks { in_view }
                    Composer {}
                    if terminal_bottom.is_none() {
                        DockZone { dock: Dock::Bottom }
                    }
                    if !file_view_open {
                        DockZone { dock: Dock::Side }
                    }
                }
                if let Some(leaving) = terminal_bottom {
                    TerminalPane { leaving }
                }
            }
            if file_view_open {
                Splitter { share }
                FileViewPanel {}
            } else if file_view_leaving {
                // Its content went with its state: the empty panel closes in its place.
                div { class: "file-view leaving", aria_hidden: true }
            }
            if files_open {
                FilesSplitter { width: files_width }
                FilesPane {}
            } else if files_leaving {
                div { class: "files-pane leaving", aria_hidden: true }
            }
            if closes_on_click {
                div {
                    class: "popover-backdrop",
                    onclick: move |_| cockpit.update(|state| state.ui.close_popover()),
                    // A right-click on another row closes the open row menu, so the next one
                    // opens that row's.
                    oncontextmenu: move |event: MouseEvent| {
                        event.prevent_default();
                        cockpit.update(|state| state.ui.close_popover());
                    },
                }
            }
            RowMenu {}
            ProjectMenu {}
            TreeMenu {}
            TabMenu { window: None }
            TerminalTabMenu {}
            PageTabMenu { window: None }
            TerminalMenu {}
            ShellMenu {}
            BlockSubagentMenu {}
            FileHistory { window: None }
            BranchCardView {}
            Dialogs {}
        }
    }
}

/// The area a closed dock shows while a tab is dragged: a tab dropped on it opens the dock.
#[component]
fn DockZone(dock: Dock) -> Element {
    let name: &str = dock.into();
    let label = match dock {
        Dock::Bottom => "Drop here to open it below the chat",
        Dock::Side => "Drop here to open it beside the chat",
        Dock::Window(_) => "Drop here to open it in its window",
    };
    rsx! {
        div { class: "dock-zone {name}", "data-dock": name, "data-dock-zone": "", aria_hidden: true,
            span { "{label}" }
        }
    }
}

/// The root's class in the frame that draws another agent: the style sheet draws its layout at
/// once.
pub const SWITCHING_CLASS: &str = "switching";

/// The agent and the opening of the bottom dock the window drew last, and whether an agent switch
/// showed it. A dock of pages alone has no agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct TerminalShown {
    pane: Option<Option<AgentId>>,
    opening: u32,
    by_switch: bool,
}

impl TerminalShown {
    /// Follows a render that shows `shown`, in the frame of an agent switch when `switching`.
    fn follow(&mut self, shown: Option<&Shown<Option<AgentId>>>, switching: bool) {
        if let Some(shown) = shown
            && !shown.leaving
            && (self.pane != Some(shown.value) || self.opening != shown.opening)
        {
            *self = Self {
                pane: Some(shown.value),
                opening: shown.opening,
                by_switch: switching,
            };
        }
    }
}

/// A side panel's last opening, and whether an agent switch opened it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct PaneOpening {
    opening: u32,
    by_switch: bool,
}

/// True in the frame that draws another agent than the frame before. Effects run once the
/// frame's changes are on the page, so the next frame clears it.
fn use_switching(cockpit: Cockpit, selected: Option<AgentId>) -> bool {
    let shown = use_memo(move || cockpit.state.read().ui.selected);
    let mut drawn = use_signal(|| selected);
    use_effect(move || drawn.set(shown()));
    drawn() != selected
}

/// How often the app looks for a held message that is due.
const HELD_CHECK: Duration = Duration::from_millis(200);

/// Sends each held message once its hold ends, for the window's life: a message leaves whichever
/// agent shows. A look costs a read of the state, and no render.
fn use_held_release(cockpit: Cockpit) {
    use_future(move || async move {
        loop {
            tokio::time::sleep(HELD_CHECK).await;
            let due = sending::next_release(&cockpit.state.peek())
                .is_some_and(|due| due <= Instant::now());
            if due {
                cockpit.change(|state| sending::release_due(state, Instant::now()));
            }
        }
    });
}

/// How long the note of a closed agent offers it back.
const UNDO_CLOSE: Duration = Duration::from_secs(8);

#[component]
fn ErrorNotes() -> Element {
    let cockpit: Cockpit = use_context();
    let notes = cockpit.state.read().ui.errors.clone();
    rsx! {
        div { class: "error-notes", aria_live: "polite",
            ClosedNote {}
            for note in notes {
                div { key: "{note.id}", class: if note.kind == NoteKind::Info { "error-note info" } else { "error-note" },
                    span { "{note.text}" }
                    button {
                        class: "icon-button tiny",
                        aria_label: "Dismiss",
                        onclick: move |_| cockpit.update(|state| state.ui.dismiss(note.id)),
                        Icon { kind: IconKind::Close, size: 12 }
                    }
                }
            }
        }
    }
}

/// "Closed <title>", with Undo while `UNDO_CLOSE` runs. A later close replaces it.
#[component]
fn ClosedNote() -> Element {
    let cockpit: Cockpit = use_context();
    let closed = cockpit.state.read().ui.closed.clone();
    let mut timed = use_hook(|| CopyValue::new(None::<u32>));
    let Some(closed) = closed else {
        return rsx! {};
    };
    let serial = closed.serial;
    if timed() != Some(serial) {
        timed.set(Some(serial));
        spawn(async move {
            tokio::time::sleep(UNDO_CLOSE).await;
            cockpit.update(|state| state.ui.expire_closed(serial));
        });
    }
    rsx! {
        div { key: "closed-{serial}", class: "error-note info closed-note",
            span { "Closed {closed.title}." }
            if closed.session.is_some() {
                button {
                    class: "link-button undo-button",
                    onclick: move |_| cockpit.change(actions::undo_close),
                    "Undo"
                }
            }
            button {
                class: "icon-button tiny",
                aria_label: "Dismiss",
                onclick: move |_| cockpit.update(|state| state.ui.expire_closed(serial)),
                Icon { kind: IconKind::Close, size: 12 }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(agent: u32, leaving: bool, opening: u32) -> Shown<Option<AgentId>> {
        Shown {
            value: Some(AgentId::new(agent)),
            leaving,
            opening,
        }
    }

    /// Agent 1's terminal shows at the bottom, agent 2's is closed. Each time agent 1 comes back
    /// on screen, its terminal draws at once, and it plays its animation when the user opens it
    /// again.
    #[test]
    fn a_terminal_draws_at_once_each_time_it_shows_with_its_agent() {
        let mut last = TerminalShown::default();
        let mut by_switch = |shown: Option<&Shown<_>>, switching| {
            last.follow(shown, switching);
            last.by_switch
        };

        let opened = by_switch(Some(&shown(1, false, 1)), false);
        by_switch(Some(&shown(1, true, 1)), true);
        by_switch(None, false);
        let back = by_switch(Some(&shown(1, false, 2)), true);
        let after = by_switch(Some(&shown(1, false, 2)), false);
        by_switch(Some(&shown(1, true, 2)), false);
        let reopened = by_switch(Some(&shown(1, false, 3)), false);

        assert!(!opened);
        assert!(back, "it came back with its agent");
        assert!(after, "it stays so while it is open");
        assert!(!reopened, "the user opened it again");
    }
}
