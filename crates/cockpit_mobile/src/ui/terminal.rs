//! An agent's terminal, which fills the screen over a row of the keys a phone's keyboard lacks.
//!
//! The page draws it with ghostty-web, as the desktop app does: `terminal.js` runs while the
//! terminal's screen is open, and frees it at its end. The terminal's output comes apart from the
//! state ([`crate::terminal_feed`]), and what is typed goes out as `terminal.input`.

use std::cell::Cell;
use std::rc::Rc;

use cockpit_app::format;
use cockpit_app::machine::MachineId;
use cockpit_app::state::terminal_menu::TerminalItem;
use cockpit_app::state::terminals::{self, DockedTerminal};
use cockpit_app::terminal_page::{FIT_SETTLE_MS, GHOSTTY_WEB, OutputPart, SCREEN_SCRIPT};
use cockpit_protocol::{AgentId, TerminalId, TerminalSize, TerminalSizeAt};
use dioxus::dioxus_core;
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use super::icons::{Icon, IconKind};
use super::parts::{AgentGone, AppBar, Button, ButtonKind, Empty, Lead, TapButton};
use super::presence::{use_last, use_presence};
use super::tabs::TabsButton;
use crate::phone::Phone;
use crate::phone_state::{Picker, Screen};
use crate::platform::Platform;
use crate::tabs_view::PREVIEW_LINES;
use crate::terminal_feed::Output;
use crate::terminal_view::{self, Place, TerminalView};

/// Runs after [`SCREEN_SCRIPT`]. Its logic that needs no page comes first, in a file of its own
/// that `deno test` can load.
const SCRIPT: &str = concat!(
    include_str!("terminal_keys.js"),
    include_str!("terminal.js")
);

/// The mockups' text, in pixels.
const FONT_SIZE: u8 = 12;
/// The height of a line over the size of its text. Past it, the lines a program draws around its
/// text would show gaps.
const LINE_HEIGHT: f32 = 1.3;
/// The strip at the right that the text leaves to the scrollbar, in pixels.
const SCROLLBAR_PX: u8 = 4;
/// How long the output rests, in milliseconds, before its last lines go to the terminal's card.
const LINES_REST_MS: u32 = 400;
/// How much output, in base64, the page takes before it says so: a small part of what may wait.
const TAKEN_STEP: usize = 32 * 1024;

#[derive(Serialize)]
struct Settings {
    /// The element the terminal draws in.
    screen: String,
    /// The row of keys.
    keys: String,
    /// The menu over a long press.
    menu: String,
    /// The menu over a web address.
    link_menu: String,
    /// What says that the terminal waits for the output to rest.
    behind: String,
    font_size: u8,
    line_height: f32,
    scrollbar_px: u8,
    scrollback_bytes: u32,
    settle_ms: u32,
    lines_rest_ms: u32,
    card_lines: usize,
    taken_step: usize,
}

/// What the page's script says.
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum FromPage {
    /// The page has not loaded ghostty-web yet.
    Library,
    /// The terminal is open at its size, and waits for the output the daemon kept.
    Attach,
    Input {
        data: String,
    },
    /// What the terminal answered by itself to a query of the shell's.
    Answer {
        data: String,
    },
    Resize {
        cols: u16,
        rows: u16,
    },
    /// The last lines with text, once the output rests.
    Lines {
        lines: Vec<String>,
    },
    /// The page took this much of the output, in base64.
    Taken {
        length: usize,
    },
    /// Open in the menu of a web address, which a program may have printed.
    OpenUrl {
        url: String,
    },
    /// Copy in the menu over a long press.
    Copy {
        text: String,
    },
    /// Paste in the menu over a long press.
    Paste,
    /// A pasted text with line ends, which the shell would run as it comes.
    AskPaste {
        text: String,
    },
    /// ghostty-web did not start.
    Failed {
        text: String,
    },
    /// A message from the app failed in the page.
    Problem {
        text: String,
    },
}

/// What the page's script receives.
#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ToPage {
    Library {
        source: &'static str,
    },
    Output {
        offset: u64,
        #[serde(flatten)]
        part: OutputPart,
    },
    /// The output the daemon kept, the sizes it was written at, and whether it is all recent
    /// ([`terminals::Screen::fresh`]).
    Screen {
        offset: u64,
        data: String,
        sizes: Vec<TerminalSizeAt>,
        /// [`terminals::Screen::tells_sizes`].
        tells_sizes: bool,
        fresh: bool,
    },
    Paste {
        text: String,
    },
    /// A pasted text with line ends, once the user agreed.
    PasteLines {
        text: String,
    },
    /// A command for the first prompt of a new terminal.
    Command {
        text: String,
    },
}

#[component]
pub fn TerminalPage(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    // A screen that leaves with its terminal goes on showing it.
    let view = use_memo(move || {
        let open = phone
            .phone
            .read()
            .screens
            .contains(&Screen::Terminal(agent));
        open.then(|| terminal_view::view(&phone.state.read(), agent))
    });
    let connection = use_memo(move || {
        let phone = phone.phone.read();
        phone.connections.get(&MachineId::of(agent)).copied()
    });
    let Some(view) = use_last(view()).flatten() else {
        return rsx! {
            AgentGone { lead: Lead::Back }
        };
    };
    let TerminalView {
        title,
        machine,
        agent_title,
        away,
        exited,
        place,
    } = view;
    let state_word = if away {
        Some(ShellState::Away)
    } else {
        exited.map(ShellState::Exited)
    };
    rsx! {
        AppBar {
            title,
            lead: Lead::Back,
            sub: rsx! {
                span { class: "terminal-machine ellipsis", title: "{machine}", "{machine}" }
                span { class: "ellipsis", title: "{agent_title}", "{agent_title}" }
                StateWord { word: state_word }
            },
            TabsButton { agent }
            if let Place::Shown(terminal) = place {
                TapButton {
                    icon: IconKind::More,
                    label: "Terminal menu",
                    onclick: move |()| {
                        let shown = DockedTerminal { agent, terminal };
                        phone.change_phone(|own| own.picker = Some(Picker::Terminal(shown)));
                    },
                }
            }
        }
        match place {
            // A key counts on the root of a loop alone: another terminal mounts afresh. So does the
            // same one after a new connection, which sends its output only once it attaches: the
            // terminals can be listed again before the page draws without them.
            Place::Shown(terminal) => rsx! {
                for (terminal , connection) in [(terminal, connection().unwrap_or_default())] {
                    TerminalScreen { key: "{terminal.get()}-{connection}", agent, terminal }
                }
            },
            Place::Opening => rsx! {
                main { class: "page-scroll",
                    div { class: "terminal-opening appear", role: "status",
                        span { class: "spinner", aria_hidden: true }
                        "Opening the terminal…"
                    }
                }
            },
            Place::Failed => rsx! {
                NoTerminal { agent, title: "The terminal did not open", text: "The server started no shell." }
            },
            Place::Closed => rsx! {
                NoTerminal { agent, title: "The terminal is closed", text: "Its shell ended with it." }
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum ShellState {
    Away,
    /// "exit 0".
    Exited(String),
}

/// What is wrong with the shell, after the names: it comes and goes without moving them.
#[component]
fn StateWord(word: Option<ShellState>) -> Element {
    let Some(shown) = use_presence(word) else {
        return rsx! {};
    };
    let (class, word) = match shown.value {
        ShellState::Away => ("terminal-away", "Not connected".to_owned()),
        ShellState::Exited(exit) => ("terminal-exited", exit),
    };
    let motion = if shown.leaving { "leaving" } else { "appear" };
    rsx! {
        span { class: "terminal-state {class} {motion}", "{word}" }
    }
}

#[component]
fn NoTerminal(agent: AgentId, title: String, text: String) -> Element {
    let phone: Phone = use_context();
    rsx! {
        main { class: "page-scroll",
            Empty { icon: IconKind::Terminal, title, text,
                Button {
                    kind: ButtonKind::Plain,
                    onclick: move |()| phone.change(|state, own| own.new_terminal(state, agent)),
                    "New terminal"
                }
            }
        }
    }
}

/// The keys of the row under the terminal, by their `KeyboardEvent.key`.
const KEYS: [(&str, KeyFace); 7] = [
    ("Escape", KeyFace::Word("Esc")),
    ("Tab", KeyFace::Word("Tab")),
    ("Control", KeyFace::Word("Ctrl")),
    ("ArrowLeft", KeyFace::Icon(IconKind::ArrowLeft, "Left")),
    ("ArrowDown", KeyFace::Icon(IconKind::ArrowDown, "Down")),
    ("ArrowUp", KeyFace::Icon(IconKind::ArrowUp, "Up")),
    ("ArrowRight", KeyFace::Icon(IconKind::ArrowRight, "Right")),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyFace {
    Word(&'static str),
    /// With the name a screen reader says.
    Icon(IconKind, &'static str),
}

/// The terminal itself, with its keys. Everything it holds in the page goes with it.
#[component]
fn TerminalScreen(agent: AgentId, terminal: TerminalId) -> Element {
    let phone: Phone = use_context();
    let platform: Platform = use_context();
    let shown = DockedTerminal { agent, terminal };
    let scope = use_hook(dioxus_core::current_scope_id);
    // A terminal that leaves is still in the page as it comes back.
    let id = use_hook(|| format!("terminal-{}", scope.0));
    let part = |name: &str| format!("{id}-{name}");
    let [keys, menu, link_menu, behind] = ["keys", "menu", "link", "behind"].map(part);
    let script = use_hook(|| Rc::new(Cell::new(None::<document::Eval>)));
    let closing = Rc::clone(&script);
    use_drop(move || {
        // A script that waits for a message keeps its page's elements until the app ends.
        if let Some(eval) = closing.take()
            && let Err(error) = eval.send(None::<ToPage>)
        {
            tracing::warn!("cannot end the terminal's script: {error}");
        }
        if phone.feed.peek().close(scope, shown) {
            phone.send_terminal_keys(terminals::detach(agent, terminal));
        }
    });
    let settings = Rc::new(Settings {
        screen: id.clone(),
        keys: keys.clone(),
        menu: menu.clone(),
        link_menu: link_menu.clone(),
        behind: behind.clone(),
        font_size: FONT_SIZE,
        line_height: LINE_HEIGHT,
        scrollbar_px: SCROLLBAR_PX,
        scrollback_bytes: phone.state.peek().prefs.terminal.scrollback.bytes(),
        settle_ms: FIT_SETTLE_MS,
        lines_rest_ms: LINES_REST_MS,
        card_lines: PREVIEW_LINES,
        taken_step: TAKEN_STEP,
    });
    // A pasted text that waits for the user to agree.
    let mut asked = use_signal(|| None::<String>);
    let started = Rc::clone(&script);
    use_effect(move || {
        let mut eval = document::eval(&[SCREEN_SCRIPT, SCRIPT].concat());
        if let Err(error) = eval.send(&*settings) {
            tracing::warn!("cannot start the terminal's script: {error}");
        }
        started.set(Some(eval));
        let platform = platform.clone();
        spawn(async move {
            loop {
                match eval.recv::<FromPage>().await {
                    Ok(FromPage::AskPaste { text }) => asked.set(Some(text)),
                    Ok(message) => receive(phone, &platform, scope, shown, eval, message).await,
                    Err(document::EvalError::Serialization(error)) => {
                        tracing::warn!("cannot read a message of the terminal's script: {error}");
                    }
                    Err(_) => return,
                }
            }
        });
    });
    let answer = Rc::clone(&script);
    // The output the daemon kept goes to the page once, as it comes. The answer to another
    // terminal's screen stays for that screen: one that leaves is still here as the next one comes.
    use_effect(move || {
        let is_own =
            |screen: &terminals::Screen| (screen.agent, screen.terminal) == (agent, terminal);
        if !phone.state.read().ui.terminal_screens.iter().any(is_own) {
            return;
        }
        let mut state = phone.state;
        let screens = std::mem::take(&mut state.write().ui.terminal_screens);
        let (own, others): (Vec<_>, Vec<_>) = screens.into_iter().partition(is_own);
        state.write().ui.terminal_screens = others;
        for screen in own {
            let message = ToPage::Screen {
                offset: screen.offset,
                data: screen.data,
                sizes: screen.sizes,
                tells_sizes: screen.tells_sizes,
                fresh: screen.fresh,
            };
            if let Some(eval) = script.get() {
                say(eval, message);
            }
        }
    });
    let covered = asked.read().is_some().then_some(true);
    rsx! {
        main { id: "{id}", class: "terminal-screen", inert: covered,
            div {
                id: "{menu}",
                class: "selection-menu",
                role: "toolbar",
                aria_label: "Terminal text",
                inert: Some(true),
                button { r#type: "button", value: "copy", {TerminalItem::Copy.label(None)} }
                button { r#type: "button", value: "paste", {TerminalItem::Paste.label(None)} }
                button { r#type: "button", value: "all", {TerminalItem::SelectAll.label(None)} }
                // What the phone's back presses.
                button { class: "back-target", r#type: "button", "data-back": true, value: "close" }
            }
            div {
                id: "{link_menu}",
                class: "selection-menu link-menu",
                role: "toolbar",
                aria_label: "Web address",
                inert: Some(true),
                p { class: "menu-address" }
                button { r#type: "button", value: "open", "Open" }
                button { r#type: "button", value: "copy_link", {TerminalItem::CopyLink.label(None)} }
                button { class: "back-target", r#type: "button", "data-back": true, value: "close" }
            }
            button { id: "{behind}", class: "terminal-behind", r#type: "button", inert: Some(true),
                span { "The latest output is missing here. It shows once the shell rests." }
                b { "Show now" }
            }
        }
        div {
            id: "{keys}",
            class: "terminal-keys",
            role: "toolbar",
            aria_label: "Terminal keys",
            inert: covered,
            for (key , face) in KEYS {
                button {
                    key: "{key}",
                    class: "terminal-key",
                    r#type: "button",
                    value: key,
                    aria_label: if let KeyFace::Icon(_, name) = face { name },
                    match face {
                        KeyFace::Word(word) => rsx! { "{word}" },
                        KeyFace::Icon(kind, _) => rsx! { Icon { kind, size: 17 } },
                    }
                }
            }
        }
        PasteSheet {
            text: asked(),
            onanswer: move |pastes| {
                let text = asked.take();
                if pastes
                    && let Some(text) = text
                    && let Some(eval) = answer.get()
                {
                    say(eval, ToPage::PasteLines { text });
                }
            },
        }
    }
}

/// The most of a pasted text that the question shows.
const SHOWN_OF_PASTE: usize = 2000;

/// Asks before a pasted text whose lines the shell would run at once.
#[component]
fn PasteSheet(text: Option<String>, onanswer: EventHandler<bool>) -> Element {
    let Some(shown) = use_presence(text) else {
        return rsx! {};
    };
    let lines = shown.value.lines().count();
    let ask = match lines {
        1 => "The shell runs this line as soon as it is pasted.".to_owned(),
        count => format!("The shell runs these {count} lines one by one as they are pasted."),
    };
    let start: String = shown.value.chars().take(SHOWN_OF_PASTE).collect();
    let more = shown.value.chars().count().saturating_sub(SHOWN_OF_PASTE);
    rsx! {
        div {
            key: "{shown.opening}",
            class: if shown.leaving { "sheet-layer leaving" } else { "sheet-layer" },
            inert: shown.leaving.then_some(true),
            button {
                class: "scrim",
                r#type: "button",
                "data-back": true,
                aria_label: "Do not paste",
                onclick: move |_| onanswer.call(false),
            }
            div { class: "sheet", role: "dialog", aria_label: "Paste and run",
                div { class: "sheet-grip", aria_hidden: true }
                div { class: "sheet-form",
                    p { "{ask}" }
                    pre { class: "paste-text", "{start}" }
                    if more > 0 {
                        p { "{format::count(more, \"more character is\", \"more characters are\")} not shown." }
                    }
                    div { class: "form-buttons",
                        Button {
                            kind: ButtonKind::Plain,
                            grow: true,
                            onclick: move |()| onanswer.call(false),
                            "Cancel"
                        }
                        Button {
                            kind: ButtonKind::Primary,
                            grow: true,
                            onclick: move |()| onanswer.call(true),
                            "Paste and run"
                        }
                    }
                }
            }
        }
    }
}

fn say(eval: document::Eval, message: ToPage) {
    if let Err(error) = eval.send(Some(message)) {
        tracing::warn!("cannot tell the terminal's script: {error}");
    }
}

async fn receive(
    phone: Phone,
    platform: &Platform,
    scope: ScopeId,
    shown: DockedTerminal,
    eval: document::Eval,
    message: FromPage,
) {
    let DockedTerminal { agent, terminal } = shown;
    match message {
        FromPage::Library => say(
            eval,
            ToPage::Library {
                source: GHOSTTY_WEB,
            },
        ),
        FromPage::Attach => {
            // A terminal that starts again keeps the output it gets already.
            if let Some(mut outputs) = phone.feed.peek().open(scope, shown) {
                spawn(async move {
                    while let Some(Output { offset, part }) = outputs.recv().await {
                        say(eval, ToPage::Output { offset, part });
                    }
                });
            }
            let mut command = None;
            if phone
                .phone
                .peek()
                .has_command_for(&phone.state.peek(), shown)
            {
                phone.change_phone(|own| command = own.commands.remove(&agent));
            }
            if let Some(command) = command {
                say(eval, ToPage::Command { text: command.text });
            }
            phone.change(|state, _| {
                // The answers to a screen closed before they came.
                state.ui.terminal_screens.clear();
                vec![terminals::attach(agent, terminal)]
            });
        }
        FromPage::Input { data } => {
            phone.send_terminal_keys(terminals::input(agent, terminal, data));
        }
        FromPage::Answer { data } => {
            phone.send_terminal_keys(terminals::answer(agent, terminal, data));
        }
        FromPage::Resize { cols, rows } => {
            let size = TerminalSize { cols, rows };
            phone.send_terminal_keys(terminals::resize(agent, terminal, size));
        }
        FromPage::Lines { lines } => {
            phone.feed.peek().keep_lines(terminal, lines);
        }
        FromPage::Taken { length } => phone.feed.peek().taken(scope, length),
        // The screen asks: it has the sheet.
        FromPage::AskPaste { .. } => {}
        FromPage::OpenUrl { url } => {
            if let Err(error) = platform.open_url(&url) {
                tracing::warn!("cannot open a terminal's link: {error}");
                phone.update(|state, _| state.ui.report(format!("Cannot open {url}: {error}")));
            }
        }
        FromPage::Copy { text } => {
            platform.copy(text);
        }
        FromPage::Paste => match platform.clipboard_text().await {
            Some(text) => say(eval, ToPage::Paste { text }),
            None => phone.update(|state, _| {
                state.ui.report("There is no text to paste.".to_owned());
            }),
        },
        FromPage::Failed { text } => {
            tracing::warn!("the terminal does not draw: {text}");
            phone.update(|state, _| {
                state
                    .ui
                    .report(format!("The terminal cannot be drawn: {text}"));
            });
        }
        FromPage::Problem { text } => tracing::warn!("the terminal's script failed on {text}"),
    }
}

#[cfg(test)]
mod tests {
    use dioxus::dioxus_core::{AttributeValue, Mutation};
    use serde_json::json;
    use tokio::sync::mpsc::error::TryRecvError;

    use super::*;

    /// The script reads and writes these names.
    #[test]
    fn the_messages_to_and_from_the_page_are_pinned() {
        let settings = Settings {
            screen: "terminal-1".to_owned(),
            keys: "terminal-1-keys".to_owned(),
            menu: "terminal-1-menu".to_owned(),
            link_menu: "terminal-1-link".to_owned(),
            behind: "terminal-1-behind".to_owned(),
            font_size: 12,
            line_height: 1.5,
            scrollbar_px: 4,
            scrollback_bytes: 10_000_000,
            settle_ms: 180,
            lines_rest_ms: 400,
            card_lines: 5,
            taken_step: 32_768,
        };
        let to_page = [
            Some(ToPage::Library {
                source: "export {}",
            }),
            Some(ToPage::Output {
                offset: 4,
                part: OutputPart::Data("bHMK".to_owned()),
            }),
            Some(ToPage::Output {
                offset: 7,
                part: OutputPart::Size(TerminalSize { cols: 50, rows: 30 }),
            }),
            Some(ToPage::Screen {
                offset: 0,
                data: "bHMK".to_owned(),
                sizes: vec![TerminalSizeAt {
                    offset: 0,
                    size: TerminalSize { cols: 80, rows: 24 },
                }],
                tells_sizes: true,
                fresh: true,
            }),
            Some(ToPage::Paste {
                text: "ls".to_owned(),
            }),
            Some(ToPage::PasteLines {
                text: "ls\n".to_owned(),
            }),
            Some(ToPage::Command {
                text: "ls".to_owned(),
            }),
            None,
        ];
        let from_page = [
            json!({ "type": "library" }),
            json!({ "type": "attach" }),
            json!({ "type": "input", "data": "ls\r" }),
            json!({ "type": "answer", "data": "\u{1b}[1;1R" }),
            json!({ "type": "resize", "cols": 53, "rows": 40 }),
            json!({ "type": "lines", "lines": ["$ ls"] }),
            json!({ "type": "taken", "length": 40_000 }),
            json!({ "type": "ask_paste", "text": "ls\n" }),
            json!({ "type": "open_url", "url": "https://example.org" }),
            json!({ "type": "copy", "text": "ls" }),
            json!({ "type": "paste" }),
            json!({ "type": "failed", "text": "no WebAssembly" }),
            json!({ "type": "problem", "text": "output: Error" }),
        ];

        let read = from_page.map(serde_json::from_value::<FromPage>);

        assert_eq!(
            serde_json::to_value(settings).unwrap(),
            json!({
                "screen": "terminal-1", "keys": "terminal-1-keys", "menu": "terminal-1-menu",
                "link_menu": "terminal-1-link", "behind": "terminal-1-behind",
                "font_size": 12, "line_height": 1.5, "scrollbar_px": 4, "scrollback_bytes": 10_000_000,
                "settle_ms": 180, "lines_rest_ms": 400, "card_lines": 5,
                "taken_step": 32_768,
            })
        );
        assert_eq!(
            serde_json::to_value(to_page).unwrap(),
            json!([
                { "type": "library", "source": "export {}" },
                { "type": "output", "offset": 4, "data": "bHMK" },
                { "type": "output", "offset": 7, "size": { "cols": 50, "rows": 30 } },
                {
                    "type": "screen", "offset": 0, "data": "bHMK",
                    "sizes": [{ "offset": 0, "size": { "cols": 80, "rows": 24 } }],
                    "tells_sizes": true,
                    "fresh": true,
                },
                { "type": "paste", "text": "ls" },
                { "type": "paste_lines", "text": "ls\n" },
                { "type": "command", "text": "ls" },
                null,
            ])
        );
        assert!(read.iter().all(Result::is_ok), "{read:?}");
    }

    /// The number of the scope of a terminal's screen that `edits` draw.
    fn screen_drawn(edits: &[Mutation]) -> Option<ScopeId> {
        edits.iter().find_map(|edit| match edit {
            Mutation::SetAttribute {
                name: "id",
                value: AttributeValue::Text(id),
                ..
            } => id.strip_prefix("terminal-")?.parse().ok().map(ScopeId),
            _ => None,
        })
    }

    /// A new connection is attached to no terminal, so the open screen starts again. It does so
    /// even when the terminals never left the state in between.
    #[tokio::test]
    async fn a_new_connection_draws_the_open_terminal_afresh() {
        use std::time::Duration;

        use crate::demo;
        use crate::phone::testing;

        #[component]
        fn Page() -> Element {
            let phone: Phone = use_context();
            let agent = phone.state.peek().ui.selected.unwrap();
            rsx! {
                TerminalPage { agent }
            }
        }

        let (mut state, own) = demo::scene(demo::Scene::Terminal);
        demo::settle(&mut state);
        let agent = state.ui.selected.unwrap();
        let terminal = state.ui.side_terminal[&agent];
        let mut dom = testing::dom(state, own, Page);
        let first = screen_drawn(&dom.rebuild_to_vec().edits).unwrap();
        let phone = testing::phone(&dom);
        let feed = dom.in_scope(ScopeId::APP, || phone.feed.peek().clone());
        let mut output = feed
            .open(first, DockedTerminal { agent, terminal })
            .unwrap();

        dom.in_scope(ScopeId::APP, || {
            phone.change_phone(|own| own.connected(MachineId::of(agent)));
        });
        let drawn = async {
            loop {
                dom.wait_for_work().await;
                if let Some(screen) = screen_drawn(&dom.render_immediate_to_vec().edits) {
                    return screen;
                }
            }
        };
        let next = tokio::time::timeout(Duration::from_secs(10), drawn)
            .await
            .expect("drawn within 10 seconds");

        assert_ne!(next, first);
        assert_eq!(
            output.try_recv(),
            Err(TryRecvError::Disconnected),
            "the old screen left the feed"
        );
    }

    /// The script finds Ctrl by this name.
    #[test]
    fn the_row_has_ctrl_under_its_key_name() {
        assert!(KEYS.contains(&("Control", KeyFace::Word("Ctrl"))));
        assert!(SCRIPT.contains(r#"[value="Control"]"#));
    }
}
