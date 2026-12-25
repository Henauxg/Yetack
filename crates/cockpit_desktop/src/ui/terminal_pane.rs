//! The terminals: their tabs, in the bottom dock or among the side dock's files, over a ghostty-web
//! terminal.
//!
//! The page owns the terminals. Its script keeps one ghostty-web terminal per shell, each in a box
//! of its own, and puts each dock's shown one's box in that dock's screen: moving a terminal to
//! the other dock keeps its screen and its scrollback. Output comes from the connections apart
//! from the state ([`crate::terminal_feed`]), and the keys typed go out as `terminal.input`.

use std::path::PathBuf;

use cockpit_app::keymap::{Chord, Command};
use cockpit_app::machine::MachineId;
use cockpit_app::path_style::PathStyle;
use cockpit_app::prefs::{DEFAULT_TERMINAL_HEIGHT, MAX_TERMINAL_SIZE, MIN_TERMINAL_SIZE};
use cockpit_app::render::{self, LineRef};
use cockpit_app::state::docks::{self, Dock, TabKey};
use cockpit_app::state::machines::MachineName;
use cockpit_app::state::terminal_menu::{self, MenuSpot, TerminalLink};
use cockpit_app::state::terminals::{
    self, AgentTerminals, DockedTerminal, LiveTerminal, SHARED_TOOLTIP,
};
use cockpit_app::state::{
    AppState, Popover, actions, grouping, machine_terminals, pages, terminal_tab_menu,
};
use cockpit_app::terminal_page::{FIT_SETTLE_MS, GHOSTTY_WEB, OutputPart, SCREEN_SCRIPT};
use cockpit_protocol::{AgentId, MAX_TITLE_CHARS, TerminalId, TerminalSize, TerminalSizeAt};
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::bridge;
use crate::connection::Cockpit;
use crate::terminal_feed::FeedReceiver;
use crate::ui::file_view::{self, DockTabRow, FileShown, close_by_key, close_dock, focus_files};
use crate::ui::icons::{Icon, IconKind};
use crate::ui::pages::{self as page_tabs, PageShown, PageTabRow};
use crate::ui::popout::AwayChip;
use crate::ui::shell_menu::ShellButton;
use crate::ui::splitter::BOTTOM_FILE_VIEW_ID;

// The elements that hold the terminal each dock shows: the bottom dock's, then the side dock's.
const SCREEN_ID: &str = "terminal-screen";
const SIDE_SCREEN_ID: &str = "terminal-screen-side";
/// The field that holds a terminal tab's title while it is renamed: one at a time.
pub const TERMINAL_NAME_FIELD_ID: &str = "terminal-name-field";

/// Runs after [`SCREEN_SCRIPT`]. Receives ghostty-web's source, then the pane's ids and the size
/// limits, then output and screens. Sends what the user types, the sizes, the titles, and which
/// terminals it needs the kept output of.
const SCRIPT: &str = include_str!("terminal_pane.js");

#[derive(Serialize)]
struct Settings {
    /// The screens of the bottom dock and of the side dock.
    screen_ids: [&'static str; 2],
    /// [`FIT_SETTLE_MS`].
    settle_ms: u32,
    min: u16,
    max: u16,
    /// [`cockpit_app::prefs::Scrollback::bytes`] as the script starts: the pane may open a terminal
    /// before the script reads its first message.
    scrollback_bytes: u32,
}

/// A [`Chord`] as the page's script reads it.
#[derive(Debug, Serialize)]
struct PageChord {
    ctrl: bool,
    alt: bool,
    shift: bool,
    key: String,
}

impl From<Chord> for PageChord {
    fn from(chord: Chord) -> Self {
        let Chord {
            ctrl,
            alt,
            shift,
            key,
        } = chord;
        Self {
            ctrl,
            alt,
            shift,
            key,
        }
    }
}

/// What the page's script says.
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum FromPage {
    /// A message from the app failed in the page.
    Problem {
        text: String,
    },
    Input {
        agent: AgentId,
        terminal: TerminalId,
        data: String,
    },
    /// What the terminal answered by itself to a query of the shell's.
    Answer {
        agent: AgentId,
        terminal: TerminalId,
        data: String,
    },
    Resize {
        agent: AgentId,
        terminal: TerminalId,
        cols: u16,
        rows: u16,
    },
    Title {
        agent: AgentId,
        terminal: TerminalId,
        title: String,
    },
    Attach {
        agent: AgentId,
        terminal: TerminalId,
    },
    Toggle,
    /// The shortcut for something new, pressed in `terminal`.
    New {
        agent: AgentId,
        terminal: TerminalId,
    },
    Size {
        size: u16,
    },
    /// A row of a terminal, one code point per cell, whose `path:line` references the page
    /// asks for.
    Links {
        id: u64,
        agent: AgentId,
        terminal: TerminalId,
        text: String,
    },
    /// A Ctrl+click on a `path:line` reference.
    OpenFile {
        agent: AgentId,
        path: String,
        line: u32,
    },
    /// A Ctrl+click on a web link, which a program may have marked with any address.
    OpenUrl {
        url: String,
    },
    /// Ctrl+Shift+C on a selection.
    Copy {
        text: String,
    },
    /// A right-click, at `x`, `y` in the window's pixels.
    Menu {
        agent: AgentId,
        terminal: TerminalId,
        x: i32,
        y: i32,
        selection: bool,
        link: Option<TerminalLink>,
    },
    /// The menu's Paste could not read the clipboard.
    PasteRefused {
        text: String,
    },
}

/// What the page's script receives.
#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ToPage {
    /// The shortcuts that also work inside a terminal: the one that shows and hides the terminals,
    /// and the one for something new, which opens another terminal there.
    Shortcuts {
        toggle: PageChord,
        new_terminal: PageChord,
    },
    /// The history the terminals opened from now on keep:
    /// [`cockpit_app::prefs::Scrollback::bytes`].
    Scrollback { bytes: u32 },
    Output {
        agent: AgentId,
        terminal: TerminalId,
        offset: u64,
        #[serde(flatten)]
        part: OutputPart,
    },
    /// The output a terminal keeps, the sizes it was written at, and whether it is all recent
    /// ([`terminals::Screen::fresh`]).
    Screen {
        agent: AgentId,
        terminal: TerminalId,
        offset: u64,
        data: String,
        sizes: Vec<TerminalSizeAt>,
        /// [`terminals::Screen::tells_sizes`].
        tells_sizes: bool,
        fresh: bool,
    },
    /// The terminals the page keeps a screen for.
    Live { terminals: Vec<LiveTerminal> },
    /// The answer to [`FromPage::Links`].
    Links { id: u64, links: Vec<PageLink> },
    /// A row of the right-click menu that only the page can run.
    Act {
        agent: AgentId,
        terminal: TerminalId,
        action: PageAction,
    },
    /// The text the right-click menu's Paste read from the clipboard.
    #[cfg(target_os = "linux")]
    Paste {
        agent: AgentId,
        terminal: TerminalId,
        text: String,
    },
}

/// What the right-click menu asks the page to do in a terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PageAction {
    Copy,
    /// The page reads the clipboard itself, where its web view lets it.
    #[cfg_attr(
        target_os = "linux",
        expect(
            dead_code,
            reason = "on Linux, the app reads the clipboard for the page"
        )
    )]
    Paste,
    SelectAll,
    /// Ctrl+L to the shell, which clears the screen, with the view at the bottom to show it.
    Clear,
}

/// The page's terminal script, for the right-click menu.
#[derive(Clone, Copy)]
pub struct TerminalScript(document::Eval);

impl TerminalScript {
    pub fn act(self, agent: AgentId, terminal: TerminalId, action: PageAction) {
        let message = ToPage::Act {
            agent,
            terminal,
            action,
        };
        if let Err(error) = self.0.send(message) {
            tracing::warn!("cannot ask the terminal to {action:?}: {error}");
        }
    }

    #[cfg(target_os = "linux")]
    pub fn paste(self, agent: AgentId, terminal: TerminalId, text: String) {
        let message = ToPage::Paste {
            agent,
            terminal,
            text,
        };
        if let Err(error) = self.0.send(message) {
            tracing::warn!("cannot paste in the terminal: {error}");
        }
    }
}

/// Opens a terminal's web link. Only a web address opens: the opener would run any other, such
/// as a `file:` one, which a program's output may hold.
pub fn open_web_link(cockpit: Cockpit, url: String) {
    if render::is_web_url(&url) {
        cockpit.open_in_browser(url);
    } else {
        tracing::warn!("a terminal link is no web address: {url}");
        cockpit.update(|state| {
            state
                .ui
                .report(format!("Cannot open {url}: only web addresses open"));
        });
    }
}

/// A `path:line` reference in a terminal's row, from column `start` to `end`, excluded.
#[derive(Debug, Serialize)]
struct PageLink {
    start: u16,
    end: u16,
    path: String,
    line: u32,
}

impl PageLink {
    /// `found` in `row`, a row's text with one character per cell: its bytes become columns.
    fn in_row(row: &str, found: LineRef) -> Option<Self> {
        let column = |byte: usize| {
            let cells = row.get(..byte)?.chars().count();
            u16::try_from(cells).ok()
        };
        Some(Self {
            start: column(found.start)?,
            end: column(found.end)?,
            path: found.path,
            line: found.line,
        })
    }
}

/// Starts the page's terminal script for the window's life, and carries output to it.
pub fn use_terminal_script(cockpit: Cockpit) {
    let feed: FeedReceiver = use_context();
    let script = use_hook(|| {
        let mut script = document::eval(&[SCREEN_SCRIPT, SCRIPT].concat());
        let settings = Settings {
            screen_ids: [SCREEN_ID, SIDE_SCREEN_ID],
            settle_ms: FIT_SETTLE_MS,
            min: MIN_TERMINAL_SIZE,
            max: MAX_TERMINAL_SIZE,
            scrollback_bytes: cockpit.state.peek().prefs.terminal.scrollback.bytes(),
        };
        if let Err(error) = script
            .send(GHOSTTY_WEB)
            .and_then(|()| script.send(settings))
        {
            tracing::warn!("cannot start the terminal script: {error}");
        }
        spawn(async move {
            loop {
                match script.recv::<FromPage>().await {
                    Ok(message) => receive(cockpit, script, message),
                    Err(error) => {
                        tracing::warn!("the terminal script stopped: {error}");
                        return;
                    }
                }
            }
        });
        if let Some(mut outputs) = feed.take() {
            spawn(async move {
                while let Some(output) = outputs.recv().await {
                    let message = ToPage::Output {
                        agent: output.agent,
                        terminal: output.terminal,
                        offset: output.offset,
                        part: output.part,
                    };
                    if script.send(message).is_err() {
                        return;
                    }
                }
            });
        }
        script
    });
    use_context_provider(|| TerminalScript(script));
    // A closed terminal's screen goes, and so do those of a daemon that restarted, whose new
    // terminals take the same ids.
    let live = use_memo(move || terminals::live(&cockpit.state.read()));
    use_effect(move || {
        let terminals = live();
        if let Err(error) = script.send(ToPage::Live { terminals }) {
            tracing::warn!("cannot drop the closed terminals: {error}");
        }
    });
    let shortcuts = use_memo(move || {
        let keys = &cockpit.state.read().prefs.keys;
        (keys.chord(Command::Terminal), keys.chord(Command::NewAgent))
    });
    use_effect(move || {
        let (toggle, new_terminal) = shortcuts();
        let message = ToPage::Shortcuts {
            toggle: toggle.into(),
            new_terminal: new_terminal.into(),
        };
        if let Err(error) = script.send(message) {
            tracing::warn!("cannot give the terminal script its shortcuts: {error}");
        }
    });
    let scrollback = use_memo(move || cockpit.state.read().prefs.terminal.scrollback);
    use_effect(move || {
        let bytes = scrollback().bytes();
        if let Err(error) = script.send(ToPage::Scrollback { bytes }) {
            tracing::warn!("cannot give the terminal script its scrollback: {error}");
        }
    });
    // The output a terminal kept goes to the page once, as it comes.
    use_effect(move || {
        if cockpit.state.read().ui.terminal_screens.is_empty() {
            return;
        }
        let mut state = cockpit.state;
        let screens = std::mem::take(&mut state.write().ui.terminal_screens);
        for screen in screens {
            let message = ToPage::Screen {
                agent: screen.agent,
                terminal: screen.terminal,
                offset: screen.offset,
                data: screen.data,
                sizes: screen.sizes,
                tells_sizes: screen.tells_sizes,
                fresh: screen.fresh,
            };
            if let Err(error) = script.send(message) {
                tracing::warn!("cannot show a terminal's output: {error}");
            }
        }
    });
}

fn receive(cockpit: Cockpit, script: document::Eval, message: FromPage) {
    match message {
        FromPage::Links {
            id,
            agent,
            terminal,
            text,
        } => {
            let style = cockpit
                .state
                .read()
                .agents
                .get(&agent)
                .map_or(PathStyle::Unix, |entry| {
                    PathStyle::of(&entry.summary.folder)
                });
            // The file view reads the agent's machine: a path of another machine names no file
            // there.
            let links = if machine_terminals::elsewhere(agent, terminal) {
                Vec::new()
            } else {
                render::line_refs(&text, style)
                    .into_iter()
                    .filter_map(|found| PageLink::in_row(&text, found))
                    .collect()
            };
            if let Err(error) = script.send(ToPage::Links { id, links }) {
                tracing::warn!("cannot give the terminal its links: {error}");
            }
        }
        FromPage::OpenFile { agent, path, line } => cockpit.update(|state| {
            actions::open_file(state, agent, PathBuf::from(path), Some(line));
        }),
        FromPage::OpenUrl { url } => open_web_link(cockpit, url),
        FromPage::Copy { text } => bridge::copy_to_clipboard(text),
        FromPage::Menu {
            agent,
            terminal,
            x,
            y,
            selection,
            link,
        } => cockpit.update(|state| {
            terminal_menu::open(
                state,
                MenuSpot {
                    agent,
                    terminal,
                    x,
                    y,
                    selection,
                    link,
                },
            );
        }),
        FromPage::PasteRefused { text } => {
            tracing::warn!("the terminal cannot read the clipboard: {text}");
            let keys = if cfg!(target_os = "macos") {
                "Cmd+V"
            } else {
                "Ctrl+V or Ctrl+Shift+V"
            };
            cockpit.update(|state| {
                state.ui.report(format!(
                    "The menu cannot read the clipboard here: paste with {keys}."
                ));
            });
        }
        FromPage::Input {
            agent,
            terminal,
            data,
        } => cockpit.send_terminal_keys(terminals::input(agent, terminal, data)),
        FromPage::Answer {
            agent,
            terminal,
            data,
        } => cockpit.send_terminal_keys(terminals::answer(agent, terminal, data)),
        FromPage::Resize {
            agent,
            terminal,
            cols,
            rows,
        } => cockpit.send_terminal_keys(terminals::resize(
            agent,
            terminal,
            TerminalSize { cols, rows },
        )),
        FromPage::Title {
            agent,
            terminal,
            title,
        } => cockpit.update(|state| terminals::set_title(state, agent, terminal, title)),
        FromPage::Attach { agent, terminal } => {
            cockpit.change(|_| vec![terminals::attach(agent, terminal)]);
        }
        FromPage::Problem { text } => tracing::warn!("the terminal script failed on {text}"),
        FromPage::Toggle => cockpit.change(terminals::toggle_pane),
        FromPage::New { agent, terminal } => {
            cockpit.change(|state| terminals::open_beside(state, agent, terminal));
        }
        // The grip is on the bottom dock: the file view's splitter sizes the side dock.
        FromPage::Size { size } => cockpit.update(|state| {
            state.prefs.terminal.height = Some(size.clamp(MIN_TERMINAL_SIZE, MAX_TERMINAL_SIZE));
        }),
    }
}

/// The bottom dock: the tabs of the terminals that sit there, and the shown one's screen.
/// `leaving` while it folds away.
#[component]
pub fn TerminalPane(leaving: bool) -> Element {
    let cockpit: Cockpit = use_context();
    let state = cockpit.state.read();
    let agent = terminals::selected(&state).map(|(agent, _)| agent);
    let page = pages::shown_page(&state, Dock::Bottom);
    if agent.is_none() && page.is_none() {
        return rsx! {};
    }
    let agent_tabs = agent.is_some_and(|agent| {
        !docks::tabs(&state, agent, Dock::Bottom).is_empty()
            || page_tabs::agent_has_pages(&state, agent, Dock::Bottom)
    });
    let height = state.prefs.terminal.height;
    let class = if leaving {
        "terminal-pane bottom leaving"
    } else {
        "terminal-pane bottom"
    };
    let style = format!("height: {}px", height.unwrap_or(DEFAULT_TERMINAL_HEIGHT));
    let shown = agent.and_then(|agent| terminals::bottom_terminal(&state, agent));
    let shows_file = agent.is_some_and(|agent| terminals::bottom_shows_file(&state, agent));
    // The machine of the terminal on screen, which may be another than the agent's.
    let machine = match (agent, shown) {
        _ if page.is_some() => String::new(),
        (Some(agent), Some(terminal)) if machine_terminals::elsewhere(agent, terminal) => {
            MachineName::of(&state, MachineId::of_terminal(terminal)).name
        }
        (Some(agent), _) => state
            .machines
            .get(MachineId::of(agent))
            .map(|machine| machine.daemon.machine.clone())
            .unwrap_or_default(),
        (None, _) => String::new(),
    };
    let shown_file = agent
        .and_then(|agent| state.ui.file_view_in(agent, Dock::Bottom))
        .filter(|_| shows_file)
        .map(|view| view.path.clone());
    let active = agent.is_some_and(|agent| state.ui.active_files_dock(agent) == Dock::Bottom);
    drop(state);
    rsx! {
        section {
            class,
            style,
            aria_label: "Bottom dock",
            inert: leaving.then_some(true),
            div { class: "terminal-grip", "data-terminal-grip": "bottom", aria_hidden: true }
            div { class: "terminal-bar",
                PageTabRow { dock: Dock::Bottom, agent_tabs }
                if let Some(agent) = agent {
                    DockTabRow { agent, dock: Dock::Bottom }
                    AwayChip { agent, dock: Dock::Bottom }
                    NewTerminal { agent, dock: Dock::Bottom }
                }
                div { class: "terminal-controls",
                    if !machine.is_empty() {
                        span { class: "terminal-machine", title: "The shell runs on {machine}", "{machine}" }
                    }
                    button {
                        class: "icon-button",
                        aria_label: "Close the bottom panel",
                        title: "Close the pages and files here, and hide the terminals: their shells keep running",
                        onclick: move |_| cockpit.update(|state| close_dock(state, Dock::Bottom)),
                        Icon { kind: IconKind::Close, size: 13 }
                    }
                }
            }
            if let Some(page) = page {
                PageShown { page }
            } else if let Some(agent) = agent.filter(|_| shows_file) {
                section {
                    id: (!leaving).then_some(BOTTOM_FILE_VIEW_ID),
                    class: "file-view in-bottom",
                    aria_label: "File view",
                    "data-file-view": "",
                    "data-active": active.then_some(""),
                    tabindex: -1,
                    onpointerdown: move |_| focus_files(cockpit, agent, Dock::Bottom, active),
                    onkeydown: move |event| close_by_key(cockpit, agent, shown_file.clone(), &event),
                    FileShown { agent, dock: Dock::Bottom }
                }
            } else if let Some(agent) = agent {
                TerminalScreen { agent, terminal: shown, dock: Dock::Bottom, leaving }
            }
        }
    }
}

/// What the tab of `terminal` shows, in `dock`.
pub fn tab_view(
    state: &AppState,
    agent: AgentId,
    dock: Dock,
    terminals: &AgentTerminals,
    terminal: TerminalId,
    shown: Option<TerminalId>,
) -> Option<TerminalTabViewProps> {
    let tab = terminals.tab(terminal)?;
    Some(TerminalTabViewProps {
        agent,
        dock,
        terminal,
        title: tab.label().to_owned(),
        machine: TabMachine::of(state, agent, terminal),
        exited: tab.exit_label(),
        selected: shown == Some(terminal),
        pinned: docks::is_pinned(state, agent, &TabKey::Terminal(terminal)),
        // The eye would promise a read that a daemon without terminal tools cannot do.
        shared: tab.shared && state.agent_reads_terminals(agent),
        renaming: state.ui.terminal_rename == Some(DockedTerminal { agent, terminal }),
    })
}

/// The machine a terminal runs on, which its tab shows before its title when it is not its agent's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabMachine {
    /// The start of its name, as the sidebar's rows show it.
    tag: String,
    name: String,
    local: bool,
}

impl TabMachine {
    fn of(state: &AppState, agent: AgentId, terminal: TerminalId) -> Option<Self> {
        if !machine_terminals::elsewhere(agent, terminal) {
            return None;
        }
        let machine = MachineId::of_terminal(terminal);
        let MachineName { name, local } = MachineName::of(state, machine);
        let tag = if local {
            name.clone()
        } else {
            grouping::machine_tag(state, machine)?
        };
        Some(Self { tag, name, local })
    }
}

/// The chip of a terminal of another machine than its agent's.
#[component]
fn TabMachineChip(machine: TabMachine) -> Element {
    let icon = if machine.local {
        IconKind::Laptop
    } else {
        IconKind::Server
    };
    rsx! {
        span { class: "tab-machine", title: "The shell runs on {machine.name}",
            Icon { kind: icon, size: 11 }
            span { class: "machine-tag-text", "{machine.tag}" }
        }
    }
}

/// A terminal's tab, which looks as a file's: its "×" ends the shell, and a pinned tab shows a
/// pin, which unpins it, in its place. A terminal of another machine than its agent's shows that
/// machine's chip before its title. Its tooltip and its menu's title give the terminal's id,
/// which the user and the agent name it by. A teal eye after the title says the agent may read it.
/// A double-click on the title, or the menu's Rename, puts the title in a field.
#[component]
pub fn TerminalTabView(
    agent: AgentId,
    dock: Dock,
    terminal: TerminalId,
    title: String,
    machine: Option<TabMachine>,
    exited: Option<String>,
    selected: bool,
    pinned: bool,
    shared: bool,
    renaming: bool,
) -> Element {
    let cockpit: Cockpit = use_context();
    let key = TabKey::Terminal(terminal);
    let page_key = key.to_page();
    let tooltip = terminal_tab_menu::tooltip(&cockpit.state.read(), agent, terminal);
    // A terminal opened past the end of a full tab bar would show with its tab out of sight.
    use_effect(use_reactive!(|selected, dock| {
        if selected {
            bridge::reveal(file_view::shown_tab_id(dock));
        }
    }));
    rsx! {
        div {
            id: selected.then(|| file_view::shown_tab_id(dock)),
            class: if selected { "file-tab terminal-tab selected" } else { "file-tab terminal-tab" },
            role: "tab",
            aria_selected: selected,
            title: "{tooltip}",
            "data-tab": "{page_key}",
            "data-pinned": pinned.then_some(""),
            oncontextmenu: move |event: MouseEvent| {
                event.prevent_default();
                let point = event.client_coordinates();
                // Whole pixels are enough to place a menu.
                #[expect(clippy::cast_possible_truncation, reason = "a window's pixels fit in i32")]
                let (x, y) = (point.x.round() as i32, point.y.round() as i32);
                cockpit.update(|state| terminal_tab_menu::open(state, agent, terminal, x, y));
            },
            if renaming {
                // A div: a button would take the field's Space and Enter.
                div { class: "file-tab-name",
                    span { class: "terminal-tab-icon", Icon { kind: IconKind::Terminal, size: 12 } }
                    if let Some(machine) = machine.clone() {
                        TabMachineChip { machine }
                    }
                    TerminalNameField { agent, terminal, title: title.clone() }
                    SharedMarker { shared }
                    if let Some(exited) = exited.clone() {
                        span { class: "terminal-exited", "{exited}" }
                    }
                }
            } else {
                button {
                    class: "file-tab-name",
                    onclick: move |_| cockpit.update(|state| terminals::show(state, agent, terminal)),
                    ondoubleclick: move |_| {
                        cockpit.update(|state| terminals::start_rename(state, agent, terminal));
                    },
                    span { class: "terminal-tab-icon", Icon { kind: IconKind::Terminal, size: 12 } }
                    if let Some(machine) = machine {
                        TabMachineChip { machine }
                    }
                    span { class: "terminal-title", "{title}" }
                    SharedMarker { shared }
                    if let Some(exited) = exited {
                        span { class: "terminal-exited", "{exited}" }
                    }
                }
            }
            if pinned {
                button {
                    class: "file-tab-close file-tab-pin",
                    aria_label: "Unpin {title}",
                    title: "Unpin",
                    onclick: move |_| {
                        let key = key.clone();
                        cockpit.update(|state| docks::toggle_pin(state, agent, &key));
                    },
                    Icon { kind: IconKind::Pin, size: 12 }
                }
            } else {
                button {
                    class: "file-tab-close",
                    aria_label: "Close this terminal",
                    title: "Close this terminal: ends its shell",
                    onclick: move |_| cockpit.change(|state| terminals::close(state, agent, terminal)),
                    Icon { kind: IconKind::Close, size: 12 }
                }
            }
        }
    }
}

/// The eye of a terminal the agent may read. It stays in the tab while hidden, so that it grows in
/// and shrinks out.
#[component]
fn SharedMarker(shared: bool) -> Element {
    rsx! {
        span {
            class: if shared { "terminal-shared on" } else { "terminal-shared" },
            title: shared.then_some(SHARED_TOOLTIP),
            aria_label: shared.then_some(SHARED_TOOLTIP),
            aria_hidden: (!shared).then_some(true),
            Icon { kind: IconKind::Eye, size: 12 }
        }
    }
}

/// The field that takes a tab's title while it is renamed, as wide as the text in it: the tab
/// keeps its width. Enter or a blur saves the name, Esc keeps the old one.
#[component]
fn TerminalNameField(agent: AgentId, terminal: TerminalId, title: String) -> Element {
    let cockpit: Cockpit = use_context();
    let opened_with = use_signal(|| title.clone());
    let mut typed = use_signal(|| title.clone());
    let save = move || {
        let text = typed.peek().clone();
        let opened_with = opened_with.peek().clone();
        cockpit
            .change(|state| terminals::finish_rename(state, agent, terminal, &opened_with, &text));
    };
    let chars = typed.read().chars().count();
    rsx! {
        input {
            id: TERMINAL_NAME_FIELD_ID,
            class: "terminal-name-field",
            r#type: "text",
            aria_label: "Terminal name",
            style: "--chars: {chars}",
            initial_value: "{title}",
            maxlength: "{MAX_TITLE_CHARS}",
            // The page's Esc would also close an open comment and drop its text.
            "data-takes-escape": "",
            onmounted: move |_| bridge::focus_title_field(TERMINAL_NAME_FIELD_ID, true),
            oninput: move |event: FormEvent| typed.set(event.value()),
            onkeydown: move |event: KeyboardEvent| match event.key() {
                Key::Enter => save(),
                Key::Escape => cockpit.update(terminals::cancel_rename),
                _ => {}
            },
            onblur: move |_| bridge::save_on_blur(save, || {}),
        }
    }
}

/// A dock's "+" and the button beside it that picks the shell: the new terminal opens in `dock`.
#[component]
pub fn NewTerminal(agent: AgentId, dock: Dock) -> Element {
    let cockpit: Cockpit = use_context();
    let state = cockpit.state.read();
    let Some(entry) = state.agents.get(&agent) else {
        return rsx! {};
    };
    let terminals = &entry.terminals;
    let opening = terminals.opening;
    let offers_shells = terminals::offers_menu(&state, agent);
    let add_title = terminals.default_shell().map_or_else(
        || "New terminal".to_owned(),
        |shell| format!("New {} terminal", shell.name),
    );
    let shortcut = state.prefs.keys.shown(Command::NewAgent);
    let shell_menu_open = matches!(
        state.ui.popover,
        Some(Popover::ShellMenu { agent: shown, dock: from, .. }) if shown == agent && from == dock
    );
    drop(state);
    rsx! {
        div { class: "terminal-new",
            button {
                class: "terminal-add",
                aria_label: "New terminal",
                title: "{add_title} ({shortcut} in a terminal)",
                disabled: opening,
                onclick: move |_| cockpit.change(|state| terminals::open(state, agent, None, dock)),
                Icon { kind: IconKind::Plus, size: 12 }
            }
            ShellButton { agent, dock, offers: offers_shells, open: shell_menu_open, disabled: opening }
        }
    }
}

/// Where `dock` shows `terminal`: the page's script puts the terminal's box in it. A dock that
/// leaves gives the terminal to the one that opens.
#[component]
pub fn TerminalScreen(
    agent: AgentId,
    terminal: Option<TerminalId>,
    dock: Dock,
    #[props(default)] leaving: bool,
) -> Element {
    // A pop-out window has a page of its own, without a side dock.
    let id = match dock {
        Dock::Bottom => SCREEN_ID,
        Dock::Side | Dock::Window(_) => SIDE_SCREEN_ID,
    };
    let shown = terminal.map_or(0, TerminalId::get);
    rsx! {
        div {
            id: (!leaving).then_some(id),
            class: "terminal-screen",
            // The page's script leaves the keys typed here to the terminal.
            "data-records-keys": "",
            "data-agent": "{agent.get()}",
            "data-terminal": "{shown}",
        }
    }
}

#[cfg(test)]
mod tests {
    use cockpit_app::keymap::Keymap;
    use serde_json::json;

    use super::*;
    use crate::local;

    /// The browser's caret would blink at the box's left edge, beside ghostty-web's own cursor.
    #[test]
    fn the_terminal_shows_no_browser_caret() {
        use crate::style::STYLESHEET;

        let rule = STYLESHEET
            .split_once("\n.terminal-box {")
            .and_then(|(_, rest)| rest.split_once('}'))
            .map(|(body, _)| body);

        assert!(
            rule.is_some_and(|body| body.contains("caret-color: transparent;")),
            "the terminal box's rule is {rule:?}"
        );
    }

    #[test]
    fn a_reference_after_characters_past_ascii_keeps_its_columns() {
        // Several bytes each, one cell each. The page repeats the wide "界" in its second cell.
        let row = "é 界界 src/a.rs:3 项目/src/b.rs:4";

        let links: Vec<(u16, u16)> = render::line_refs(row, PathStyle::Unix)
            .into_iter()
            .filter_map(|found| PageLink::in_row(row, found))
            .map(|link| (link.start, link.end))
            .collect();

        assert_eq!(links, [(5, 15)]);
    }

    /// The page's script spells these words.
    #[test]
    fn the_messages_to_and_from_the_page_are_pinned() {
        let settings = Settings {
            screen_ids: [SCREEN_ID, SIDE_SCREEN_ID],
            settle_ms: FIT_SETTLE_MS,
            min: 120,
            max: 2000,
            scrollback_bytes: 10_000_000,
        };
        let agent = AgentId::new(3);
        let terminal = TerminalId::new(2);
        let keys = Keymap::default();
        let to_page = [
            ToPage::Shortcuts {
                toggle: keys.chord(Command::FileBack).into(),
                new_terminal: keys.chord(Command::NewAgent).into(),
            },
            ToPage::Output {
                agent,
                terminal,
                offset: 4,
                part: OutputPart::Data("bHMK".to_owned()),
            },
            ToPage::Output {
                agent,
                terminal,
                offset: 7,
                part: OutputPart::Size(TerminalSize { cols: 50, rows: 30 }),
            },
            ToPage::Screen {
                agent,
                terminal,
                offset: 0,
                data: "bHMK".to_owned(),
                sizes: vec![TerminalSizeAt {
                    offset: 0,
                    size: TerminalSize { cols: 80, rows: 24 },
                }],
                tells_sizes: true,
                fresh: true,
            },
            ToPage::Live {
                terminals: vec![LiveTerminal {
                    docked: DockedTerminal { agent, terminal },
                    connection: 1,
                }],
            },
            ToPage::Links {
                id: 5,
                links: vec![PageLink {
                    start: 0,
                    end: 6,
                    path: "a.rs".to_owned(),
                    line: 2,
                }],
            },
            ToPage::Act {
                agent,
                terminal,
                action: PageAction::Clear,
            },
            ToPage::Scrollback { bytes: 25_000_000 },
        ];
        let from_page = [
            r#"{"type":"input","agent":3,"terminal":2,"data":"ls\r"}"#,
            r#"{"type":"answer","agent":3,"terminal":2,"data":"\u001b[1;1R"}"#,
            r#"{"type":"resize","agent":3,"terminal":2,"cols":100,"rows":30}"#,
            r#"{"type":"title","agent":3,"terminal":2,"title":"vim"}"#,
            r#"{"type":"attach","agent":3,"terminal":2}"#,
            r#"{"type":"toggle"}"#,
            r#"{"type":"new","agent":3,"terminal":2}"#,
            r#"{"type":"size","size":300}"#,
            r#"{"type":"links","id":5,"agent":3,"terminal":2,"text":"a.rs:2"}"#,
            r#"{"type":"open_file","agent":3,"path":"a.rs","line":2}"#,
            r#"{"type":"open_url","url":"https://example.org/login"}"#,
            r#"{"type":"copy","text":"ls"}"#,
            r#"{"type":"menu","agent":3,"terminal":2,"x":40,"y":60,"selection":false,"link":{"file":{"path":"a.rs","line":2}}}"#,
            r#"{"type":"menu","agent":3,"terminal":2,"x":40,"y":60,"selection":true,"link":{"web":"https://example.org"}}"#,
            r#"{"type":"menu","agent":3,"terminal":2,"x":40,"y":60,"selection":true,"link":null}"#,
            r#"{"type":"paste_refused","text":"NotAllowedError"}"#,
        ];

        let parsed: Vec<FromPage> = from_page
            .iter()
            .map(|message| serde_json::from_str(message).unwrap())
            .collect();

        assert_eq!(
            serde_json::to_value(settings).unwrap(),
            json!({
                "screen_ids": ["terminal-screen", "terminal-screen-side"], "settle_ms": 180,
                "min": 120, "max": 2000,
                "scrollback_bytes": 10_000_000,
            })
        );
        assert_eq!(
            serde_json::to_value(to_page).unwrap(),
            json!([
                {
                    "type": "shortcuts",
                    "toggle": { "ctrl": false, "alt": true, "shift": false, "key": "ArrowLeft" },
                    "new_terminal": { "ctrl": true, "alt": false, "shift": false, "key": "n" },
                },
                { "type": "output", "agent": 3, "terminal": 2, "offset": 4, "data": "bHMK" },
                {
                    "type": "output", "agent": 3, "terminal": 2, "offset": 7,
                    "size": { "cols": 50, "rows": 30 },
                },
                {
                    "type": "screen", "agent": 3, "terminal": 2, "offset": 0, "data": "bHMK",
                    "sizes": [{ "offset": 0, "size": { "cols": 80, "rows": 24 } }],
                    "tells_sizes": true,
                    "fresh": true,
                },
                { "type": "live", "terminals": [{ "agent": 3, "terminal": 2, "connection": 1 }] },
                { "type": "links", "id": 5, "links": [{ "start": 0, "end": 6, "path": "a.rs", "line": 2 }] },
                { "type": "act", "agent": 3, "terminal": 2, "action": "clear" },
                { "type": "scrollback", "bytes": 25_000_000 },
            ])
        );
        assert!(
            matches!(
                parsed.as_slice(),
                [
                    FromPage::Input { .. },
                    FromPage::Answer { .. },
                    FromPage::Resize {
                        cols: 100,
                        rows: 30,
                        ..
                    },
                    FromPage::Title { .. },
                    FromPage::Attach { .. },
                    FromPage::Toggle,
                    FromPage::New { .. },
                    FromPage::Size { size: 300 },
                    FromPage::Links { id: 5, .. },
                    FromPage::OpenFile { line: 2, .. },
                    FromPage::OpenUrl { .. },
                    FromPage::Copy { .. },
                    FromPage::Menu {
                        link: Some(TerminalLink::File { line: 2, .. }),
                        ..
                    },
                    FromPage::Menu {
                        link: Some(TerminalLink::Web(_)),
                        selection: true,
                        ..
                    },
                    FromPage::Menu { link: None, .. },
                    FromPage::PasteRefused { .. },
                ]
            ),
            "{parsed:?}"
        );
    }

    /// The tab's eye and its field follow the state: the daemon's flag, and the rename under way.
    #[test]
    fn the_tab_shows_the_marker_from_the_flag_and_the_users_name() {
        use cockpit_app::state::{state_with, summary};
        use cockpit_protocol::{AgentStatus, TerminalChange, TerminalInfo, TerminalUpdate};

        let agent = AgentId::new(1);
        let terminal = TerminalId::new(7);
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        local::this_mut(&mut state).agent_tools = true;
        let info = TerminalInfo {
            terminal,
            title: "zsh".to_owned(),
            exited: None,
            shared: false,
            name: None,
        };
        terminals::listed(&mut state, agent, Some(vec![info]), Vec::new());
        let view = |state: &AppState| {
            let terminals = &state.agents[&agent].terminals;
            tab_view(state, agent, Dock::Bottom, terminals, terminal, None).unwrap()
        };

        let before = view(&state);
        for change in [
            TerminalChange::Shared { shared: true },
            TerminalChange::Renamed {
                name: Some("tests".to_owned()),
            },
        ] {
            terminals::apply_update(
                &mut state,
                TerminalUpdate {
                    agent: Some(agent),
                    terminal,
                    change,
                },
            );
        }
        terminals::start_rename(&mut state, agent, terminal);
        let after = view(&state);
        local::this_mut(&mut state).agent_tools = false;
        let without_tools = view(&state);

        assert!(!before.shared && !before.renaming);
        assert_eq!(before.title, "zsh");
        assert!(after.shared && after.renaming);
        assert_eq!(after.title, "tests");
        assert!(
            !without_tools.shared,
            "no eye where the daemon gives its agents no terminal tools"
        );
    }
}
