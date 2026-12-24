//! The agent map: the agent and its subagents, each under the one that started it.

use cockpit_app::state::agent_map::{self, MapRow};
use cockpit_app::state::agent_map_rows::{STOPPED, SecondLine};
use cockpit_protocol::{AgentId, ItemId};
use dioxus::prelude::*;

use super::parts::{self, AgentGone, AppBar, Chevron, Lead};
use super::presence::{use_last, use_presence};
use super::rows::use_rows;
use crate::map_view::{self, Count, MapLine, MapPage};
use crate::phone::{Clock, Phone};

/// The map's name, on its page and on what opens it.
pub const TITLE: &str = "Agent map";

/// One level of the outline's indent, in pixels.
const INDENT_PX: u16 = 16;

#[component]
pub fn AgentMapPage(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    let Clock(now) = use_context();
    let gone = use_memo(move || !phone.state.read().agents.contains_key(&agent));
    let page = use_memo(move || {
        let own = phone.phone.read();
        map_view::page(&phone.state.read(), agent, own.map_of(agent)?, now())
    });
    // The details load again after a reconnection: the map stays as it was meanwhile.
    let page = use_last(page());
    if gone() {
        return rsx! {
            AgentGone { lead: Lead::Back }
        };
    }
    let Some(page) = page else {
        return rsx! {
            AppBar { title: TITLE, lead: Lead::Back }
            main { class: "page-scroll",
                p { class: "map-note", "Loading the subagents…" }
            }
        };
    };
    let MapPage {
        title,
        counts,
        only_live,
        rows,
    } = page;
    let nothing_live = only_live && rows.len() <= 1;
    rsx! {
        AppBar {
            title: TITLE,
            lead: Lead::Back,
            sub: rsx! {
                span { class: "ellipsis", title: "{title}", "{title}" }
            },
        }
        div { class: "map-head",
            span { class: "map-counts",
                for Count { class, words } in counts {
                    span { key: "{class}", class: "map-count {class} appear",
                        span { class: "status-dot", aria_hidden: true }
                        "{words}"
                    }
                }
            }
            button {
                class: if only_live { "pill on" } else { "pill" },
                r#type: "button",
                aria_pressed: only_live,
                onclick: move |_| phone.change_phone(|own| {
                    own.change_map(agent, |map| map.only_live = !map.only_live);
                }),
                "Running and failed"
            }
        }
        main { class: "page-scroll",
            MapRows { agent, rows }
            if nothing_live {
                p { class: "map-note appear", "No subagent runs, and none failed." }
            }
        }
    }
}

/// The rows, each of which unfolds as it comes and folds away as it leaves.
#[component]
fn MapRows(agent: AgentId, rows: Vec<MapLine>) -> Element {
    let now: Vec<MapRow> = rows.iter().map(|line| line.row).collect();
    let (keys, instant) = use_rows(&now);
    rsx! {
        div { role: "tree", aria_label: "Agent and subagents",
            for key in keys {
                MapSlot {
                    key: "{key:?}",
                    agent,
                    line: rows.iter().find(|line| line.row == key).cloned(),
                    instant,
                }
            }
        }
    }
}

#[component]
fn MapSlot(agent: AgentId, line: Option<MapLine>, instant: bool) -> Element {
    let instant = use_hook(|| instant);
    let Some(shown) = use_presence(line) else {
        return rsx! {};
    };
    let class = parts::fold_class(&shown, instant);
    let line = shown.value;
    let level = line.depth.saturating_add(1);
    let expanded = line.folded.map(|folded| !folded);
    rsx! {
        div {
            class,
            role: "treeitem",
            aria_level: "{level}",
            aria_expanded: expanded,
            inert: shown.leaving.then_some(true),
            div { class: "fold-clip", MapLineView { agent, line } }
        }
    }
}

#[component]
fn MapLineView(agent: AgentId, line: MapLine) -> Element {
    let phone: Phone = use_context();
    let indent = line.depth.saturating_mul(INDENT_PX);
    let style = format!("--indent: {indent}px");
    let row = line.row;
    let folded = line.folded;
    let fold = move || {
        phone.change_phone(|own| {
            own.change_map(agent, |map| {
                agent_map::set_folded(map, row, folded == Some(false));
            });
        });
    };
    let status = line.status.clone().unwrap_or_default();
    match row {
        MapRow::Agent => rsx! {
            div { class: "map-row {status}", style,
                span { class: "map-fold" }
                div { class: "map-line",
                    span { class: "status-dot", aria_hidden: true }
                    LineText { line }
                }
            }
        },
        MapRow::Earlier | MapRow::More(_) => rsx! {
            button { class: "map-row map-group", style, r#type: "button", onclick: move |_| fold(),
                span { class: "map-fold", Chevron { open: folded == Some(false) } }
                span { class: "map-title", "{line.title}" }
            }
        },
        MapRow::Subagent(item) => rsx! {
            div { class: "map-row {status}", style,
                match folded {
                    Some(folded) => rsx! {
                        button {
                            class: "map-fold",
                            r#type: "button",
                            aria_label: if folded { "Unfold" } else { "Fold" },
                            onclick: move |_| fold(),
                            Chevron { open: !folded }
                        }
                    },
                    None => rsx! {
                        span { class: "map-fold" }
                    },
                }
                OpenSubagent { agent, item, line }
            }
        },
    }
}

/// The part of a row that opens its subagent's page.
#[component]
fn OpenSubagent(agent: AgentId, item: ItemId, line: MapLine) -> Element {
    let phone: Phone = use_context();
    rsx! {
        button {
            class: "map-line",
            r#type: "button",
            onclick: move |_| phone.update(|state, own| own.open_subagent(state, agent, item)),
            span { class: "status-dot", aria_hidden: true }
            LineText { line }
            Chevron { open: false }
        }
    }
}

#[component]
fn LineText(line: MapLine) -> Element {
    let second = line.second.map(second_words);
    rsx! {
        span { class: "map-text",
            span { class: "map-title", "{line.title}" }
            if let Some((class, tool, words)) = second {
                span { class: "map-second{class}",
                    if let Some(tool) = tool {
                        b { "{tool}" }
                        " "
                    }
                    "{words}"
                }
            }
            if !line.numbers.is_empty() {
                span { class: "map-numbers", "{line.numbers}" }
            }
        }
    }
}

/// The class of a second line, the tool it names, and its words.
fn second_words(second: SecondLine) -> (&'static str, Option<String>, String) {
    match second {
        SecondLine::Tool { tool, summary } => ("", Some(tool), summary),
        SecondLine::WaitsFor { description, .. } => {
            ("", None, format!("Waits for \u{201c}{description}\u{201d}"))
        }
        SecondLine::WaitsForYou(words) => (" waits", None, words),
        SecondLine::Failed(error) => (" failed", None, error),
        SecondLine::Stopped => ("", None, STOPPED.to_owned()),
        SecondLine::Plain(words) => ("", None, words),
    }
}
