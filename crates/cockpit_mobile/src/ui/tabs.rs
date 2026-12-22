//! An agent's tabs: its chat and its open files, as cards.

use std::collections::HashMap;
use std::path::PathBuf;

use cockpit_app::render::LineKind;
use cockpit_app::state::docks::Dock;
use cockpit_protocol::AgentId;
use dioxus::prelude::*;

use super::growing::use_growing;
use super::icons::{Icon, IconKind};
use super::parts::{AgentGone, AppBar, Button, ButtonKind, Lead, LineCountsView};
use super::presence::use_presence;
use crate::left_keys::keep_left;
use crate::phone::Phone;
use crate::phone_state::Screen;
use crate::tabs_view::{self, CountWatch, FileCard, PreviewLine, TabsView, TabsWatch};

/// Slides the cards to their new places when one leaves.
const PLACES_SCRIPT: &str = include_str!("tabs.js");

/// The cards drawn at once, about two screens of a phone, and those each pause adds.
const FIRST_CARDS: usize = 16;
const MORE_CARDS: usize = 16;

/// The highest count the button shows: its square has room for two digits.
const MOST_COUNTED: usize = 99;

/// Opens the agent's tabs, and shows how many files are open.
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
        let from_file = under() == Some(Screen::File(agent)) && !phone.phone.read().file_closed;
        from_file.then(|| view.path.clone())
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
    } = view;
    let now: Vec<_> = files.iter().map(|card| card.path.clone()).collect();
    let paths = keep_left(&drawn.peek(), &now);
    drawn.set(paths.clone());
    let no_file = files.is_empty();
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
            if no_file {
                p { class: "tabs-empty",
                    "No file is open for this agent. A path in the chat opens its file here too."
                }
            } else {
                h2 { class: "tabs-label", "Files" }
            }
            div {
                class: "tab-cards",
                onmounted: move |_| {
                    document::eval(PLACES_SCRIPT);
                },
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
        footer { class: "page-foot",
            Button {
                kind: ButtonKind::Plain,
                grow: true,
                onclick: move |()| phone.update(|state, own| own.open_files(state, agent)),
                Icon { kind: IconKind::Folder, size: 16 }
                "Browse files"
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
            own.open_file(&mut state, agent, "gen/file_0.rs".into(), None);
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
