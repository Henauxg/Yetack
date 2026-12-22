//! An agent's tabs: its chat, its open files and its terminals, as cards.

use std::collections::HashMap;
use std::path::PathBuf;

use cockpit_app::render::LineKind;
use cockpit_app::state::docks::{self, Dock, TabKey};
use cockpit_app::state::terminals::SHARED_TOOLTIP;
use cockpit_protocol::{AgentId, TerminalId};
use dioxus::dioxus_core;
use dioxus::prelude::*;

use super::growing::use_growing;
use super::icons::{Icon, IconKind};
use super::parts::{AgentGone, AppBar, Button, ButtonKind, Fold, Lead, LineCountsView};
use super::presence::use_presence;
use crate::left_keys::keep_left;
use crate::phone::Phone;
use crate::phone_state::Screen;
use crate::tabs_view::{
    self, CountWatch, FileCard, PreviewLine, TabsView, TabsWatch, TerminalCard,
};

/// Slides the cards to their new places when one leaves.
const PLACES_SCRIPT: &str = include_str!("tabs.js");

/// The cards drawn at once, about two screens of a phone, and those each pause adds.
const FIRST_CARDS: usize = 16;
const MORE_CARDS: usize = 16;

/// The highest count the button shows: its square has room for two digits.
const MOST_COUNTED: usize = 99;

/// Opens the agent's tabs, and shows how many files and terminals are open.
#[component]
pub fn TabsButton(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    let mut watch = use_hook(|| CopyValue::new(CountWatch::default()));
    let count = use_memo(move || watch.write().follow(&phone.state.read(), agent));
    let count = count();
    let label = match count {
        0 => "Tabs".to_owned(),
        count => format!("Tabs, {count} open"),
    };
    rsx! {
        button {
            class: "tap",
            r#type: "button",
            aria_label: "{label}",
            onclick: move |_| phone.update(|state, own| own.open_tabs(state, agent)),
            span { class: "tabs-icon", aria_hidden: true,
                if count > 0 {
                    "{count.min(MOST_COUNTED)}"
                }
            }
        }
    }
}

#[component]
pub fn TabsPage(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    let mut watch = use_hook(|| CopyValue::new(TabsWatch::default()));
    let version = use_memo(move || watch.write().follow(&phone.state.read(), agent));
    let view = use_memo(move || {
        version();
        tabs_view::view(&phone.state.peek(), agent)
    });
    // The place under the tabs, whose card is marked.
    let under = use_memo(move || {
        let phone = phone.phone.read();
        let mut below = None;
        for screen in &phone.screens {
            if *screen == Screen::Tabs(agent) {
                break;
            }
            below = Some(*screen);
        }
        below
    });
    let shown_file = use_memo(move || {
        let state = phone.state.read();
        let view = state.ui.file_view_in(agent, Dock::Side)?;
        let from_file = under() == Some(Screen::File(agent)) && !phone.phone.read().tab_closed;
        from_file.then(|| view.path.clone())
    });
    let shown_terminal = use_memo(move || {
        let from_terminal =
            under() == Some(Screen::Terminal(agent)) && !phone.phone.read().tab_closed;
        let state = phone.state.read();
        let shown = state.ui.side_terminal.get(&agent).copied();
        shown.filter(|_| from_terminal)
    });
    let mut drawn = use_hook(|| CopyValue::new(Vec::new()));
    let view = view();
    let total = view.as_ref().map_or(0, |view| view.files.len());
    let cards = use_growing(total, FIRST_CARDS, MORE_CARDS);
    let Some(view) = view else {
        return rsx! {
            AgentGone { lead: Lead::Close }
        };
    };
    let TabsView {
        title,
        words,
        activity,
        waits,
        files,
        terminals,
    } = view;
    let now: Vec<_> = files.iter().map(|card| card.path.clone()).collect();
    let paths = keep_left(&drawn.peek(), &now);
    drawn.set(paths.clone());
    let sections = use_presence((!files.is_empty() || !terminals.is_empty()).then_some(()));
    let has_files = !files.is_empty();
    let mut files: HashMap<PathBuf, FileCard> = files
        .into_iter()
        .map(|card| (card.path.clone(), card))
        .collect();
    let slots: Vec<(PathBuf, Option<FileCard>)> = paths
        .into_iter()
        .take(cards)
        .map(|path| {
            let card = files.remove(&path);
            (path, card)
        })
        .collect();
    let chat_class = if matches!(under(), Some(Screen::Agent(_))) {
        "tab-card chat-card current"
    } else {
        "tab-card chat-card"
    };
    rsx! {
        AppBar {
            title: "Tabs",
            lead: Lead::Close,
            sub: rsx! {
                span { class: "ellipsis", title: "{title}", "{title}" }
            },
        }
        main { class: "page-scroll tabs-page",
            button {
                class: chat_class,
                r#type: "button",
                onclick: move |_| phone.update(|state, own| own.back_to_chat(state, agent)),
                span { class: "tab-card-head",
                    Icon { kind: IconKind::Message, size: 15 }
                    span { class: "ellipsis", "Chat" }
                }
                span { class: "tab-card-body",
                    if !words.is_empty() {
                        span { class: "chat-words", "{words}" }
                    }
                    if let Some(activity) = activity {
                        span {
                            class: if waits { "chat-activity waits ellipsis" } else { "chat-activity ellipsis" },
                            title: "{activity}",
                            "{activity}"
                        }
                    }
                }
            }
            if sections.is_none() {
                p { class: "tabs-empty",
                    "No file or terminal is open for this agent. A path in the chat opens its file here too."
                }
            }
            // A section folds away with its last card, which fades meanwhile.
            Fold { open: has_files, instant: true,
                Cards { label: "Files",
                    for (path , card) in slots {
                        TabCard {
                            key: "{path.display()}",
                            agent,
                            current: shown_file().as_ref() == Some(&path),
                            card,
                        }
                    }
                }
            }
            Fold { open: !terminals.is_empty(), instant: true,
                TerminalCards { agent, cards: terminals, current: shown_terminal() }
            }
        }
        footer { class: "page-foot",
            Button {
                kind: ButtonKind::Plain,
                grow: true,
                onclick: move |()| phone.update(|state, own| own.open_files(state, agent)),
                Icon { kind: IconKind::Folder, size: 16 }
                "Browse files"
            }
            Button {
                kind: ButtonKind::Plain,
                grow: true,
                onclick: move |()| phone.change(|state, own| own.new_terminal(state, agent)),
                Icon { kind: IconKind::Terminal, size: 16 }
                "New terminal"
            }
        }
    }
}

/// A file's card, which fades away once its tab closed.
#[component]
fn TabCard(agent: AgentId, card: Option<FileCard>, current: bool) -> Element {
    let Some(shown) = use_presence(card) else {
        return rsx! {};
    };
    rsx! {
        CardView { agent, card: shown.value, current, leaving: shown.leaving }
    }
}

#[component]
fn CardView(agent: AgentId, card: FileCard, current: bool, leaving: bool) -> Element {
    let phone: Phone = use_context();
    let lines = use_memo(use_reactive!(|card| tabs_view::preview(
        &phone.state.peek(),
        agent,
        &card
    )));
    let FileCard {
        path,
        name,
        full,
        folder,
        counts,
        ..
    } = card;
    let mut class = "tab-card file-card".to_owned();
    if current {
        class.push_str(" current");
    }
    if leaving {
        class.push_str(" leaving");
    }
    let open = path.clone();
    rsx! {
        div { class, inert: leaving.then_some(true),
            button {
                class: "tab-card-open",
                r#type: "button",
                title: "{full}",
                onclick: move |_| {
                    let path = open.clone();
                    phone.update(|state, own| own.show_tab(state, agent, path));
                },
                span { class: "tab-card-head",
                    Icon { kind: IconKind::File, size: 15 }
                    span { class: "ellipsis", "{name}" }
                    if let Some(counts) = counts {
                        LineCountsView { counts }
                    }
                }
                span { class: "tab-card-body mono",
                    if lines.read().is_empty() {
                        span { class: "tab-card-folder", "{folder}" }
                    }
                    for (at , line) in lines().into_iter().enumerate() {
                        PreviewLineView { key: "{at}", line }
                    }
                }
            }
            button {
                class: "tap",
                r#type: "button",
                aria_label: "Close {name}",
                onclick: move |_| phone.update(|state, own| own.close_tab(state, agent, &path)),
                Icon { kind: IconKind::Close, size: 15 }
            }
        }
    }
}

/// A section of cards under its label. The others slide to their new places when one leaves.
#[component]
fn Cards(label: &'static str, children: Element) -> Element {
    let id = use_hook(|| format!("cards-{}", dioxus_core::current_scope_id().0));
    let named = id.clone();
    rsx! {
        div { class: "tabs-section",
            h2 { class: "tabs-label", "{label}" }
            div {
                id: "{id}",
                class: "tab-cards",
                onmounted: move |_| {
                    if let Err(error) = document::eval(PLACES_SCRIPT).send(&named) {
                        tracing::warn!("cannot follow the places of the cards: {error}");
                    }
                },
                {children}
            }
        }
    }
}

/// The agent's terminals. One that closes fades in its place.
#[component]
fn TerminalCards(agent: AgentId, cards: Vec<TerminalCard>, current: Option<TerminalId>) -> Element {
    let mut drawn = use_hook(|| CopyValue::new(Vec::new()));
    let now: Vec<TerminalId> = cards.iter().map(|card| card.terminal).collect();
    let terminals = keep_left(&drawn.peek(), &now);
    drawn.set(terminals.clone());
    rsx! {
        Cards { label: "Terminals",
            for terminal in terminals {
                TerminalSlot {
                    key: "{terminal.get()}",
                    agent,
                    current: current == Some(terminal),
                    card: cards.iter().find(|card| card.terminal == terminal).cloned(),
                }
            }
        }
    }
}

/// A terminal's card, which fades away once it closed.
#[component]
fn TerminalSlot(agent: AgentId, card: Option<TerminalCard>, current: bool) -> Element {
    let phone: Phone = use_context();
    let Some(shown) = use_presence(card) else {
        return rsx! {};
    };
    let TerminalCard {
        terminal,
        name,
        shared,
        pinned,
        exited,
    } = shown.value;
    let lines = tabs_view::terminal_lines(phone.feed.peek().lines(terminal));
    let mut class = "tab-card file-card".to_owned();
    if current {
        class.push_str(" current");
    }
    if shown.leaving {
        class.push_str(" leaving");
    }
    rsx! {
        div { class, inert: shown.leaving.then_some(true),
            button {
                class: "tab-card-open",
                r#type: "button",
                title: "{name}",
                onclick: move |_| phone.update(|state, own| own.show_terminal(state, agent, terminal)),
                span { class: "tab-card-head",
                    Icon { kind: IconKind::Terminal, size: 15 }
                    span { class: "ellipsis", "{name}" }
                    if let Some(exited) = exited {
                        span { class: "terminal-exited", "{exited}" }
                    }
                    // Always there, so that it grows in and shrinks out.
                    span {
                        class: if shared { "shared-eye on" } else { "shared-eye" },
                        title: shared.then_some(SHARED_TOOLTIP),
                        aria_label: shared.then_some(SHARED_TOOLTIP),
                        aria_hidden: (!shared).then_some(true),
                        Icon { kind: IconKind::Eye, size: 13 }
                    }
                }
                span { class: "tab-card-body mono",
                    if lines.is_empty() {
                        span { class: "tab-card-folder", "Tap to see its output" }
                    }
                    for (at , line) in lines.into_iter().enumerate() {
                        PreviewLineView { key: "{at}", line }
                    }
                }
            }
            if pinned {
                button {
                    class: "tap",
                    r#type: "button",
                    aria_label: "Unpin {name}",
                    onclick: move |_| {
                        phone.update(|state, _| {
                            docks::toggle_pin(state, agent, &TabKey::Terminal(terminal));
                        });
                    },
                    Icon { kind: IconKind::Pin, size: 15 }
                }
            } else {
                button {
                    class: "tap",
                    r#type: "button",
                    aria_label: "Close {name}",
                    onclick: move |_| {
                        phone.change(|state, own| own.close_terminal(state, agent, terminal));
                    },
                    Icon { kind: IconKind::Close, size: 15 }
                }
            }
        }
    }
}

#[component]
fn PreviewLineView(line: PreviewLine) -> Element {
    let (class, sign) = match line.kind {
        LineKind::Context => ("preview-line", ""),
        LineKind::Added => ("preview-line added", "+ "),
        LineKind::Removed => ("preview-line removed", "- "),
    };
    rsx! {
        span { class, "{sign}{line.text}" }
    }
}

#[cfg(test)]
mod tests {
    use cockpit_app::state::Loadable;
    use cockpit_protocol::ChangedFile;

    use super::*;
    use crate::demo;
    use crate::phone::testing;

    #[expect(non_snake_case, reason = "a component")]
    fn FirstAgentsTabs() -> Element {
        rsx! {
            TabsPage { agent: demo::first_agent() }
        }
    }

    #[test]
    fn the_cards_of_many_files_draw_a_part_at_a_time() {
        let draws = |count: usize| {
            let (mut state, mut own, agent) = demo::opened();
            let entry = state.agents.get_mut(&agent).unwrap();
            let Loadable::Loaded(details) = &mut entry.details else {
                panic!("the details are loaded");
            };
            let files = (0..count).map(|at| ChangedFile {
                path: entry.summary.folder.join(format!("gen/file_{at}.rs")),
                lines_added: 1,
                lines_removed: 0,
            });
            details.changed_files = files.collect();
            for at in 0..count {
                own.open_file(&mut state, agent, format!("gen/file_{at}.rs").into(), None);
            }
            own.open_tabs(&mut state, agent);
            testing::dom(state, own, FirstAgentsTabs)
                .rebuild_to_vec()
                .edits
                .len()
        };

        assert_eq!(draws(300), draws(FIRST_CARDS));
        assert!(draws(2) < draws(FIRST_CARDS));
    }
}
