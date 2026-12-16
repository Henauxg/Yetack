//! The windows popped out of the main window. Each shows a dock of tabs from any agents, under a
//! strip that names the agent whose tab shows. The main window opens a window for each pop-out
//! the state holds, and closes it once the state drops it. A window the user closes puts its tabs
//! back, and the main window takes its pop-outs with it as it closes.
//!
//! A pop-out's page is a VirtualDom of its own, which shares the app's signals: a change made in
//! one window shows in every window.
//!
//! A window also holds pages: the app pages in a group of their own, first, without a chip, and
//! each agent's pages after its files. A script of the window passes on the keys, presses and
//! pastes of its pages, which the main window's page script does for its own.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use cockpit_app::machine::MachineId;
use cockpit_app::state::docks::{self, Dock, PopoutId};
use cockpit_app::state::field_palette::Field as PaletteField;
use cockpit_app::state::machines::MachineName;
use cockpit_app::state::pages::{self, PageKey};
use cockpit_app::state::prompt_box::PromptField;
use cockpit_app::state::{AppState, KeyPress, Utf16Offset, actions, file_reread, find, handle_key};
use cockpit_app::{format, path_style};
use cockpit_protocol::{AgentId, Base64, Image};
use dioxus::desktop::DesktopContext;
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::connection::{Clock, Cockpit};
use crate::ui::app_update::ReleaseChecks;
use crate::ui::file_git::FileHistory;
use crate::ui::file_view::{CLOSE_TAB_KEY, DockTabRow, FileShown, close_by_key, focus_files};
use crate::ui::find::use_window_find;
use crate::ui::icons::{Icon, IconKind};
use crate::ui::pages::{PageShown, PageTabMenu, PageTabRow};
use crate::ui::tab_drag::use_tab_drag;
use crate::ui::tab_drag_relay::TabDragRelay;
use crate::ui::tab_menu::TabMenu;
use crate::ui::tooltip::use_tooltips;
use crate::ui::zoom::KeptZooms;
use crate::ui::{add_prompt_image, pasted_into};
use crate::voice_desk::VoiceDesk;
use crate::{APP_NAME, bridge};

/// The main window, which a pop-out's strip brings to the front.
#[derive(Clone)]
struct MainWindow(DesktopContext);

/// Brings `window` to the front. A minimized window takes no focus, so it is restored first.
fn bring_to_front(window: &DesktopContext) {
    if window.window.is_minimized() {
        window.window.set_minimized(false);
    }
    window.window.set_focus();
}

/// Says when the window comes back in front, as the main window's page script does.
const FOCUS_SCRIPT: &str = r#"
window.addEventListener("focus", () => dioxus.send(true));
await new Promise(() => {});
"#;

/// The open pop-out windows. A window being created has no context yet.
#[derive(Clone, Default)]
pub struct PopoutWindows {
    open: Rc<RefCell<BTreeMap<PopoutId, Option<DesktopContext>>>>,
    /// The main window closes: the pop-outs go with it, and leave the state alone.
    ending: Rc<Cell<bool>>,
}

impl PopoutWindows {
    /// Brings the window of `id` to the front.
    pub fn focus(&self, id: PopoutId) {
        if let Some(Some(window)) = self.open.borrow().get(&id) {
            bring_to_front(window);
        }
    }

    /// Whether one of the pop-out windows has the focus.
    fn any_focused(&self) -> bool {
        self.open
            .borrow()
            .values()
            .flatten()
            .any(|window| window.window.is_focused())
    }

    fn close_all(&self) {
        self.ending.set(true);
        for window in self.open.borrow_mut().values().flatten() {
            window.close();
        }
    }
}

/// Opens a window for each pop-out the state holds, closes the windows of the pop-outs it drops,
/// and closes them all when the main window closes. Run it in the main window.
pub fn use_popout_windows(cockpit: Cockpit) {
    let windows = use_context_provider(PopoutWindows::default);
    let clock: Clock = use_context();
    let zooms: KeptZooms = use_context();
    let relay: TabDragRelay = use_context();
    let voice: VoiceDesk = use_context();
    let checks: ReleaseChecks = use_context();
    let main = use_hook(|| MainWindow(dioxus::desktop::window()));
    let main_window = main.clone();
    let ids = use_memo(move || {
        cockpit
            .state
            .read()
            .ui
            .popouts
            .keys()
            .copied()
            .collect::<BTreeSet<PopoutId>>()
    });
    let follow = windows.clone();
    use_effect(move || {
        let ids = ids();
        let mut open = follow.open.borrow_mut();
        open.retain(|id, window| {
            let kept = ids.contains(id);
            if let (false, Some(window)) = (kept, window) {
                window.close();
            }
            kept
        });
        for id in ids {
            if open.contains_key(&id) {
                continue;
            }
            open.insert(id, None);
            let dom = VirtualDom::new_with_props(PopoutPage, PopoutPageProps { id })
                .with_root_context(cockpit)
                .with_root_context(clock)
                .with_root_context(zooms)
                .with_root_context(relay.clone())
                .with_root_context(voice)
                .with_root_context(checks)
                .with_root_context(main.clone())
                .with_root_context(follow.clone());
            let title = window_title(cockpit, id);
            let spot = cockpit
                .state
                .peek()
                .ui
                .popouts
                .get(&id)
                .and_then(|popout| popout.opens_at);
            let config = crate::popout_config(&title, spot);
            let pending = dioxus::desktop::window().new_window(dom, config);
            let created = follow.clone();
            spawn(async move {
                let window = pending.await;
                match created.open.borrow_mut().get_mut(&id) {
                    Some(slot) => *slot = Some(window),
                    // The pop-out went while its window was being created.
                    None => window.close(),
                }
            });
        }
    });
    // A file opened from the main window in a pop-out's tab brings the pop-out forward.
    let raise = use_memo(move || cockpit.state.read().ui.raise);
    let raising = windows.clone();
    use_effect(move || {
        if let Some(raise) = raise() {
            raising.focus(raise.window);
        }
    });
    // A dialog draws over the main window alone: one opened from a pop-out's page, such as a
    // machine's stop or update confirmation, brings the main window forward.
    let dialog = use_memo(move || {
        cockpit.state.read().ui.dialog.is_some() || cockpit.desktop.read().dialog.is_some()
    });
    let asking = windows.clone();
    use_effect(move || {
        if dialog() && asking.any_focused() {
            bring_to_front(&main_window.0);
        }
    });
    use_drop(move || windows.close_all());
}

/// The window's title: the title of the agent whose tab or page shows, or the app's name over
/// an app page.
fn window_title(cockpit: Cockpit, id: PopoutId) -> String {
    let state = cockpit.state.peek();
    shown_agent(&state, id)
        .and_then(|agent| state.agents.get(&agent))
        .map_or_else(|| APP_NAME.to_owned(), |entry| entry.summary.title.clone())
}

/// The agent whose tab or page the window `id` shows, `None` over an app page.
fn shown_agent(state: &AppState, id: PopoutId) -> Option<AgentId> {
    match pages::shown_page(state, Dock::Window(id)) {
        Some(page) => page.agent(),
        None => state.ui.popouts.get(&id)?.shown,
    }
}

/// A pop-out window's page: the agent's strip, the window's tabs and the file it shows.
#[component]
fn PopoutPage(id: PopoutId) -> Element {
    let cockpit: Cockpit = use_context();
    let windows: PopoutWindows = use_context();
    use_tooltips();
    let leaving = windows.clone();
    // The user closed the window: its tabs go back to the main window.
    use_drop(move || {
        if !leaving.ending.get() {
            cockpit.update(|state| actions::close_popout(state, id));
        }
    });
    // A window made as the main window closed has no state left to read.
    let ending = windows.ending.get();
    let title = if ending {
        String::new()
    } else {
        window_title(cockpit, id)
    };
    use_effect(use_reactive((&title,), |(title,)| {
        dioxus::desktop::window().set_title(&title);
    }));
    if ending {
        dioxus::desktop::window().close();
        return rsx! {};
    }
    let shown = {
        let state = cockpit.state.read();
        state
            .ui
            .popouts
            .get(&id)
            .map(|popout| (shown_agent(&state, id), popout.agents.clone()))
    };
    let Some((agent, agents)) = shown else {
        return rsx! {};
    };
    rsx! {
        PopoutBody { id, agent, agents }
    }
}

/// The page of a window that holds the tabs of `agents` and shows a tab of `agent`, or an app page
/// with `None`, with the file's find of its own. Back in front, the window reads its file again.
/// In the main window, the page script closes a menu on Esc. Here, the window's own script does.
#[component]
fn PopoutBody(id: PopoutId, agent: Option<AgentId>, agents: Vec<AgentId>) -> Element {
    let cockpit: Cockpit = use_context();
    let windows: PopoutWindows = use_context();
    use_window_find(cockpit, id);
    use_tab_drag(cockpit, Some(id));
    bridge::use_menu_fit();
    use_page_script(cockpit, id);
    use_hook(|| {
        let mut script = document::eval(FOCUS_SCRIPT);
        spawn(async move {
            while script.recv::<bool>().await.is_ok() {
                // The state goes with the main window.
                if !windows.ending.get() {
                    cockpit.update(|state| file_reread::popout_focused(state, id));
                }
            }
        });
    });
    let closes_on_click = cockpit.state.read().ui.popover_closes_on_click();
    rsx! {
        div { class: "popout",
            if let Some(agent) = agent {
                AgentStrip { agent }
            } else {
                AppStrip {}
            }
            WindowDock { id, agent, agents }
            if closes_on_click {
                div {
                    class: "popover-backdrop",
                    onclick: move |_| cockpit.update(|state| state.ui.close_popover()),
                    oncontextmenu: move |event: MouseEvent| {
                        event.prevent_default();
                        cockpit.update(|state| state.ui.close_popover());
                    },
                }
            }
            TabMenu { window: Some(id) }
            PageTabMenu { window: Some(id) }
            FileHistory { window: Some(id) }
        }
    }
}

/// Above the tabs: the agent, its machine and its folder, and a way back to the main window.
#[component]
fn AgentStrip(agent: AgentId) -> Element {
    let cockpit: Cockpit = use_context();
    let MainWindow(main) = use_context();
    let state = cockpit.state.read();
    let Some(entry) = state.agents.get(&agent) else {
        return rsx! {};
    };
    let status = format::agent_status_class(&entry.summary);
    let title = entry.summary.title.clone();
    let machine = MachineName::of(&state, MachineId::of(agent)).name;
    let folder = path_style::shown(&entry.summary.folder);
    drop(state);
    rsx! {
        div { class: "popout-strip {status}",
            span { class: "status-dot", aria_hidden: true }
            span { class: "popout-agent", title: "{title}", "{title}" }
            span { class: "popout-where mono", title: "{folder}",
                if !machine.is_empty() {
                    "{machine} · "
                }
                "{folder}"
            }
            span { class: "spacer" }
            button {
                class: "popout-show",
                title: "Show this agent in the main window",
                onclick: move |_| {
                    cockpit.update(|state| actions::select_agent(state, agent));
                    bring_to_front(&main);
                },
                "Show in the main window"
            }
        }
    }
}

/// Above the tabs while an app page shows, in the agent strip's place so that the tabs stay put:
/// the app's name, and a way back to the main window.
#[component]
fn AppStrip() -> Element {
    let MainWindow(main) = use_context();
    rsx! {
        div { class: "popout-strip",
            span { class: "popout-agent", "{APP_NAME}" }
            span { class: "spacer" }
            button {
                class: "popout-show",
                title: "Bring the main window to the front",
                onclick: move |_| bring_to_front(&main),
                "Show the main window"
            }
        }
    }
}

/// The window's dock: its app pages' tabs, then each agent's tabs after the agent's chip, and the
/// page or the file of `agent` it shows. Ctrl+W closes the shown tab.
#[component]
fn WindowDock(id: PopoutId, agent: Option<AgentId>, agents: Vec<AgentId>) -> Element {
    let cockpit: Cockpit = use_context();
    let dock = Dock::Window(id);
    let state = cockpit.state.read();
    let page = pages::shown_page(&state, dock);
    let app_pages = !state.ui.pages.app_tabs(dock).is_empty();
    let active = agent.is_some_and(|agent| state.ui.active_files_dock(agent) == dock);
    let shown = agent
        .and_then(|agent| state.ui.file_view_in(agent, dock))
        .filter(|_| page.is_none())
        .map(|view| view.path.clone());
    drop(state);
    rsx! {
        section {
            class: "file-view",
            aria_label: "File view",
            "data-file-view": "",
            "data-active": active.then_some(""),
            // Focusable, so that a click in the view lets Ctrl+W close its tab.
            tabindex: -1,
            onpointerdown: move |_| {
                if let Some(agent) = agent {
                    focus_files(cockpit, agent, dock, active);
                }
            },
            onkeydown: move |event: KeyboardEvent| {
                let command = event.modifiers().ctrl() || event.modifiers().meta();
                // A page shows: Ctrl+W on its tab closes it, as in the page, and Ctrl+F finds
                // nothing, as in the main window.
                if let Some(page) = page {
                    if command && event.key() == Key::Character(CLOSE_TAB_KEY.to_owned()) {
                        event.prevent_default();
                        cockpit.update(|state| pages::close(state, page));
                    }
                    return;
                }
                let Some(agent) = agent else {
                    return;
                };
                if command && event.key() == Key::Character("f".to_owned()) {
                    event.prevent_default();
                    cockpit.update(|state| find::open_in_dock(state, agent, dock));
                    return;
                }
                close_by_key(cockpit, agent, shown.clone(), &event);
            },
            div { class: "file-tabs",
                div {
                    class: "window-tabs scroll-x",
                    // A press on a tab sets the dock of that tab's agent, not of the shown one.
                    onpointerdown: move |event| event.stop_propagation(),
                    if app_pages {
                        div { class: "tab-group app-group",
                            PageTabRow { dock, agent_tabs: false }
                        }
                    }
                    for group in agents {
                        div { key: "{group.get()}", class: "tab-group",
                            AgentChip { agent: group }
                            DockTabRow { agent: group, dock }
                        }
                    }
                }
                button {
                    class: "icon-button",
                    aria_label: "Close the window",
                    title: "Close the window: its tabs go back to the main window",
                    onclick: move |_| cockpit.update(|state| actions::close_popout(state, id)),
                    Icon { kind: IconKind::Close, size: 16 }
                }
            }
            if let Some(page) = page {
                PageShown { page }
            } else if let Some(agent) = agent {
                FileShown { agent, dock }
            }
        }
    }
}

/// Before an agent's tabs in a window: its status and its name. A click shows the agent in the
/// main window.
#[component]
fn AgentChip(agent: AgentId) -> Element {
    let cockpit: Cockpit = use_context();
    let MainWindow(main) = use_context();
    let state = cockpit.state.read();
    let Some(entry) = state.agents.get(&agent) else {
        return rsx! {};
    };
    let status = format::agent_status_class(&entry.summary);
    let title = entry.summary.title.clone();
    drop(state);
    rsx! {
        button {
            class: "agent-chip {status}",
            title: "{title}: show it in the main window",
            onclick: move |_| {
                cockpit.update(|state| actions::select_agent(state, agent));
                bring_to_front(&main);
            },
            span { class: "status-dot", aria_hidden: true }
            span { class: "agent-chip-name", "{title}" }
        }
    }
}

/// In a dock of the main window, the tabs that left it for windows of their own: a click brings
/// the last window to the front.
#[component]
pub fn AwayChip(agent: AgentId, dock: Dock) -> Element {
    let cockpit: Cockpit = use_context();
    let windows: PopoutWindows = use_context();
    let away = docks::away_tabs(&cockpit.state.read(), agent, dock);
    let tabs: usize = away.iter().map(|(_, tabs)| tabs).sum();
    let Some(&(last, _)) = away.last() else {
        return rsx! {};
    };
    let label = match away.len() {
        1 => format!("{tabs} in a window"),
        count => format!("{tabs} in {count} windows"),
    };
    rsx! {
        button {
            class: "away-chip",
            title: "Tabs in windows of their own: a click shows the last one",
            onclick: move |_| windows.focus(last),
            Icon { kind: IconKind::External, size: 12 }
            "{label}"
        }
    }
}

/// Passes on the keys, presses, pastes and typing of the window's pages, as the main window's page
/// script does: Esc anywhere, the agent map's keys in its page, a press that may close a page's
/// menu, an image pasted into a page's prompt, and the text of a page's prompt. Field names are
/// serde's for `PageSettings` and `FromPage`.
const PAGE_SCRIPT: &str = r#"
const settings = await dioxus.recv();
const pageOf = (element) => {
  const page = element instanceof Element ? element.closest(`[${settings.page_attribute}]`) : null;
  return page === null ? null : page.getAttribute(settings.page_attribute);
};
const isField = (element) => element instanceof HTMLInputElement || element instanceof HTMLTextAreaElement
  || element instanceof HTMLSelectElement || (element instanceof HTMLElement && element.isContentEditable);
// Backspace in a path field goes up a folder only from the end of its text, with nothing
// selected. Anywhere else it deletes, and the app's handler does not see it.
document.addEventListener("keydown", (event) => {
  const target = event.target;
  if (event.key === "Backspace" && target instanceof HTMLInputElement && target.hasAttribute(settings.path_field_attribute)
    && (target.selectionStart !== target.value.length || target.selectionEnd !== target.value.length)) {
    event.stopPropagation();
  }
}, true);
document.addEventListener("keydown", (event) => {
  const target = event.target;
  const key = event.key;
  // The key that would reload the page never does.
  if (key === settings.page_reload_key) {
    event.preventDefault();
    return;
  }
  // A menu takes its own keys, but Esc, which closes it. A shortcut being recorded takes them all.
  const ownKeys = target instanceof Element && target.closest(`[${settings.own_keys_attribute}]`) !== null;
  const records = target instanceof Element && target.closest(`[${settings.records_keys_attribute}]`) !== null;
  if (event.isComposing || records || (ownKeys && key !== "Escape")) {
    return;
  }
  const page = pageOf(target);
  const field = isField(target);
  const plain = !event.ctrlKey && !event.metaKey && !event.altKey && !event.shiftKey;
  const button = target instanceof Element && target.matches('button, [role="button"]');
  const map = page !== null && page.startsWith(settings.map_page_prefix) && !field && plain
    && !(key === "Enter" && button)
    && (settings.map_keys.includes(key) || settings.answer_keys.includes(key.toLowerCase()));
  // An element that Esc closes by itself, such as the first message's palette, takes Esc alone.
  const escape = key === "Escape" && document.querySelector(`[${settings.takes_escape_attribute}]`) === null;
  if (!escape && !map) {
    return;
  }
  if (map) {
    event.preventDefault();
  }
  dioxus.send({ type: "key", key, ctrl: event.ctrlKey, shift: event.shiftKey, alt: event.altKey, meta: event.metaKey, target: field ? "field" : "page", page });
});
// A page's prompt goes to the app with the caret, which tells the "/" word being typed, and its
// page.
document.addEventListener("input", (event) => {
  const target = event.target;
  const page = pageOf(target);
  if (target instanceof HTMLTextAreaElement && target.hasAttribute(settings.prompt_attribute) && page !== null) {
    dioxus.send({ type: "prompt_input", page, text: target.value, caret: target.selectionStart ?? target.value.length });
  }
});
document.addEventListener("pointerdown", (event) => {
  dioxus.send({ type: "press", page: pageOf(event.target) });
}, true);
document.addEventListener("paste", (event) => {
  const page = pageOf(event.target);
  if (page === null) {
    return;
  }
  const items = event.clipboardData ? Array.from(event.clipboardData.items) : [];
  for (const item of items) {
    const file = item.kind === "file" && item.type.startsWith("image/") ? item.getAsFile() : null;
    if (file === null) {
      continue;
    }
    const reader = new FileReader();
    reader.onload = () => {
      const url = String(reader.result);
      dioxus.send({ type: "image", media_type: file.type, data: url.slice(url.indexOf(",") + 1), page });
    };
    reader.readAsDataURL(file);
  }
});
await new Promise(() => {});
"#;

#[derive(Debug, Serialize)]
struct PageSettings {
    page_attribute: &'static str,
    map_page_prefix: &'static str,
    map_keys: [&'static str; 5],
    answer_keys: [&'static str; 2],
    path_field_attribute: &'static str,
    records_keys_attribute: &'static str,
    own_keys_attribute: &'static str,
    takes_escape_attribute: &'static str,
    prompt_attribute: &'static str,
    page_reload_key: &'static str,
}

impl PageSettings {
    fn new() -> Self {
        Self {
            page_attribute: bridge::PAGE_ATTRIBUTE,
            map_page_prefix: pages::MAP_PAGE_PREFIX,
            map_keys: cockpit_app::state::agent_map::MAP_KEYS,
            answer_keys: cockpit_app::state::ANSWER_KEYS,
            path_field_attribute: bridge::PATH_FIELD_ATTRIBUTE,
            records_keys_attribute: bridge::RECORDS_KEYS_ATTRIBUTE,
            own_keys_attribute: bridge::OWN_KEYS_ATTRIBUTE,
            takes_escape_attribute: bridge::TAKES_ESCAPE_ATTRIBUTE,
            prompt_attribute: bridge::PROMPT_ATTRIBUTE,
            page_reload_key: cockpit_app::state::PAGE_RELOAD_KEY,
        }
    }
}

/// What the window's page script says.
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum FromPage {
    Key(KeyPress),
    Press {
        page: Option<String>,
    },
    /// A page's prompt, with the caret.
    PromptInput {
        page: PromptField,
        text: String,
        caret: Utf16Offset,
    },
    Image {
        media_type: String,
        data: String,
        page: Option<String>,
    },
}

/// Runs the window's page script for the window's life.
fn use_page_script(cockpit: Cockpit, id: PopoutId) {
    use_hook(move || {
        let mut script = document::eval(PAGE_SCRIPT);
        if let Err(error) = script.send(PageSettings::new()) {
            tracing::warn!("cannot start a window's page script: {error}");
        }
        spawn(async move {
            while let Ok(message) = script.recv::<FromPage>().await {
                heard(cockpit, id, message);
            }
        });
    });
}

fn heard(cockpit: Cockpit, id: PopoutId, message: FromPage) {
    match message {
        FromPage::Key(press) if press.page.is_some() => {
            cockpit.change_with_drafts(|state, drafts| handle_key(state, drafts, &press));
        }
        FromPage::Key(press) => {
            if press.is_escape() && cockpit.state.peek().ui.popover.is_some() {
                cockpit.update(|state| escape_outside_pages(state, id));
            }
        }
        FromPage::Press { page } => {
            let inside = page.as_deref().and_then(PageKey::from_page);
            if cockpit.state.peek().ui.pages.menus_open(inside) {
                cockpit.update(|state| state.ui.pages.close_menus(inside));
            }
        }
        FromPage::PromptInput { page, text, caret } => {
            cockpit.type_in_field(PaletteField::Prompt(page), &text, caret);
        }
        FromPage::Image {
            media_type,
            data,
            page,
        } => {
            let Some(target) = page.as_deref().and_then(pasted_into) else {
                return;
            };
            let Some(media_type) = bridge::image_media_type(&media_type) else {
                return;
            };
            let image = Image {
                media_type,
                data: Base64::new(data),
            };
            if let Err(too_large) = add_prompt_image(cockpit, target, image) {
                cockpit.update(|state| state.ui.report(too_large.note(bridge::PASTED_IMAGE)));
            }
        }
    }
}

/// Esc in the window `id`, outside its pages, closes the menu that window draws. A menu of another
/// window stays.
fn escape_outside_pages(state: &mut AppState, id: PopoutId) {
    if state.ui.popover_window() == Some(id) {
        state.ui.close_popover();
    }
}

#[cfg(test)]
mod tests {
    use cockpit_app::state::pages::Page;
    use cockpit_app::state::{Popover, SettingsView};
    use serde_json::json;

    use super::*;

    /// Esc in a window closes the menu that window draws. A menu of the main window stays: the
    /// user pressed Esc in another window.
    #[test]
    fn esc_in_a_window_closes_its_own_menu_alone() {
        let mut state = AppState::new();
        state.ui.pages.open(Page::Settings(SettingsView::default()));
        let window = pages::move_to_window(&mut state, PageKey::Settings, None, None).unwrap();
        let other = PopoutId::new(window.get().wrapping_add(1));
        let menu = Popover::PageTabMenu {
            page: PageKey::Settings,
            x: 10,
            y: 10,
        };

        state.ui.popover = Some(Popover::Usage);
        escape_outside_pages(&mut state, window);
        let main_menu = state.ui.popover;
        state.ui.popover = Some(menu);
        escape_outside_pages(&mut state, other);
        let elsewhere = state.ui.popover;
        escape_outside_pages(&mut state, window);

        assert_eq!(main_menu, Some(Popover::Usage));
        assert_eq!(elsewhere, Some(menu));
        assert_eq!(state.ui.popover, None);
    }

    /// The window's page script reads these fields and sends these messages by name.
    #[test]
    fn the_page_scripts_fields_and_messages_are_pinned() {
        assert_eq!(
            serde_json::to_value(PageSettings::new()).unwrap(),
            json!({
                "page_attribute": "data-page",
                "map_page_prefix": "page:map:",
                "map_keys": cockpit_app::state::agent_map::MAP_KEYS,
                "answer_keys": ["y", "n"],
                "path_field_attribute": "data-path-field",
                "records_keys_attribute": "data-records-keys",
                "own_keys_attribute": "data-own-keys",
                "takes_escape_attribute": "data-takes-escape",
                "prompt_attribute": "data-prompt",
                "page_reload_key": "F5",
            })
        );
        let typed: FromPage = serde_json::from_value(json!({
            "type": "prompt_input", "page": "page:new-agent", "text": "/rev", "caret": 4,
        }))
        .unwrap();
        assert!(
            matches!(typed, FromPage::PromptInput { page: PromptField::NewAgent, text, caret } if text == "/rev" && caret == Utf16Offset::new(4))
        );
        let key: FromPage = serde_json::from_value(json!({
            "type": "key", "key": "Escape", "ctrl": false, "shift": false, "alt": false,
            "meta": false, "target": "page", "page": "page:settings",
        }))
        .unwrap();
        let press: FromPage =
            serde_json::from_value(json!({ "type": "press", "page": null })).unwrap();
        let image: FromPage = serde_json::from_value(json!({
            "type": "image", "media_type": "image/png", "data": "iVBORw0KGgo=",
            "page": "page:task-new",
        }))
        .unwrap();

        assert!(
            matches!(key, FromPage::Key(press) if press.page.as_deref() == Some("page:settings"))
        );
        assert!(matches!(press, FromPage::Press { page: None }));
        assert!(
            matches!(image, FromPage::Image { page: Some(page), .. } if page == "page:task-new")
        );
    }
}
