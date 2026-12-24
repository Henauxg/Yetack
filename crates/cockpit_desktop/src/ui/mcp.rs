//! The MCP servers block: the list, with hidden servers left out until "Show them", and a
//! server's detail: its actions, then its tools and its details in two tabs.

use std::collections::BTreeSet;
use std::time::Instant;

use cockpit_app::format;
use cockpit_app::state::mcp_reconnect::{self, Reconnect};
use cockpit_app::state::mcp_servers::{
    self, NoteOutcome, ReconnectNote, Removal, ShownStatus, ShownTool, ShownTools, Source, ToolChip,
};
use cockpit_app::state::{McpTab, McpView, ToolFilter, actions};
use cockpit_protocol::{AgentId, McpServer, McpServerStatus, McpTool};
use dioxus::prelude::*;

use crate::connection::{Clock, Cockpit};
use crate::ui::blocks::KEPT_ROWS;
use crate::ui::icons::{Icon, IconKind};
use crate::ui::mcp_sign_in::SignInBox;
use crate::ui::presence::{use_presence, use_screen_presence};

#[component]
pub fn McpPanel(
    agent: AgentId,
    alive: bool,
    servers: Vec<McpServer>,
    hidden: BTreeSet<String>,
    view: McpView,
    machine: String,
) -> Element {
    if !alive {
        return rsx! {
            span { class: "block-note", "{mcp_servers::NOT_RUNNING}" }
        };
    }
    let selected = view
        .detail
        .as_ref()
        .and_then(|name| servers.iter().find(|server| &server.name == name))
        .cloned();
    if let Some(server) = selected {
        let is_hidden = hidden.contains(&server.name);
        let tab = view.tab(agent, &server.name);
        return rsx! {
            McpDetail { agent, server, hidden: is_hidden, filter: view.filter, tab, machine }
        };
    }
    rsx! {
        McpList { servers, hidden, show_hidden: view.show_hidden }
    }
}

#[component]
fn McpList(servers: Vec<McpServer>, hidden: BTreeSet<String>, show_hidden: bool) -> Element {
    let cockpit: Cockpit = use_context();
    let hidden_count = servers
        .iter()
        .filter(|server| hidden.contains(&server.name))
        .count();
    let shown: Vec<McpServer> = servers
        .into_iter()
        .filter(|server| show_hidden || !hidden.contains(&server.name))
        .collect();
    let hidden_text = mcp_servers::hidden_text(hidden_count);
    rsx! {
        div { class: "mcp-list", "data-kept-rows": KEPT_ROWS,
            if shown.is_empty() {
                span { class: "block-note", "{mcp_servers::NO_SERVER}" }
            }
            for server in shown {
                {
                    let is_hidden = hidden.contains(&server.name);
                    let status_class = format::mcp_status_class(server.status);
                    let detail = mcp_servers::row_detail(&server);
                    let name = server.name.clone();
                    rsx! {
                        button {
                            key: "{server.name}",
                            class: if is_hidden { "mcp-row hidden-server {status_class}" } else { "mcp-row {status_class}" },
                            onclick: move |_| {
                                let name = name.clone();
                                cockpit.update(|state| mcp_servers::open_page(state, name));
                            },
                            span { class: "mcp-dot", aria_hidden: true }
                            span { class: "mono mcp-row-name", title: "{server.name}", "{server.name}" }
                            if is_hidden {
                                span { class: "hidden-tag", "hidden" }
                            }
                            span { class: "spacer" }
                            span { class: "mcp-detail", "{detail}" }
                            Icon { kind: IconKind::ChevronRight, size: 12 }
                        }
                    }
                }
            }
        }
        // Beside the list, which scrolls in a short window: the foot stays in sight.
        div { class: "mcp-foot",
            span { class: "spacer", "{hidden_text}" }
            if hidden_count > 0 {
                button {
                    class: "link-button",
                    onclick: move |_| cockpit.update(|state| state.ui.mcp.show_hidden = !state.ui.mcp.show_hidden),
                    "{mcp_servers::show_hidden_label(show_hidden)}"
                }
            }
        }
    }
}

fn note_class(outcome: NoteOutcome) -> &'static str {
    match outcome {
        NoteOutcome::Done => "mcp-reconnect-note done",
        NoteOutcome::Failed => "mcp-reconnect-note failed",
    }
}

#[component]
fn McpDetail(
    agent: AgentId,
    server: McpServer,
    hidden: bool,
    filter: ToolFilter,
    tab: McpTab,
    machine: String,
) -> Element {
    let cockpit: Cockpit = use_context();
    let name = server.name.clone();
    let status = server.status;
    let clock: Clock = use_context();
    let reconnect = mcp_reconnect::shown(&cockpit.state.read(), agent, &name, Instant::now());
    // "Reconnected" leaves after a few seconds: the clock's tick renders the page again.
    if matches!(reconnect, Some(Reconnect::Reconnected { .. })) {
        let _ = (clock.0)();
    }
    // The note folds shut as it leaves.
    let note = use_presence(reconnect.as_ref().and_then(ReconnectNote::of));
    let disabled = status == McpServerStatus::Disabled;
    let source = mcp_servers::source(&server);
    let ShownStatus {
        class: status_class,
        label: status_label,
        reconnecting,
        can_reconnect,
    } = ShownStatus::of(&cockpit.state.read(), agent, &server, Instant::now());
    let can_toggle = mcp_servers::can_toggle(&cockpit.state.read(), agent);
    let (toggle, toggle_label) = mcp_servers::toggle(status);
    let hide_label = mcp_servers::hide_label(hidden);
    let tab_class = |button_tab: McpTab| {
        if tab == button_tab {
            "dialog-tab mcp-tab selected"
        } else {
            "dialog-tab mcp-tab"
        }
    };
    let tools_tab = format!("Tools {}", server.tools.len());
    let (toggle_name, hide_name, tools_name, details_name) =
        (name.clone(), name.clone(), name.clone(), name.clone());
    rsx! {
        div { class: "mcp-detail-view",
            button {
                class: "back-button",
                onclick: move |_| cockpit.update(|state| mcp_servers::close_page(state, agent)),
                Icon { kind: IconKind::ChevronLeft, size: 12 }
                "All servers"
            }
            div { class: "mcp-title-row",
                span { class: "mcp-name mono", title: "{name}", "{name}" }
                span { class: "mcp-chip {status_class}", "{status_label}" }
                if hidden {
                    span { class: "mcp-chip mcp-hidden", title: mcp_servers::HIDDEN_NOTE, "Hidden" }
                }
                if let Some(Source { word, line }) = &source {
                    span { class: "mcp-scope", title: "{line}", "\u{b7} {word}" }
                }
                span { class: "spacer" }
                ReconnectButton { agent, server: name.clone(), offered: can_reconnect, reconnecting }
                if can_toggle {
                    span { class: "tooltip-anchor",
                        button {
                            class: if disabled { "icon-button framed toggled-warning" } else { "icon-button framed" },
                            aria_label: "{toggle_label}",
                            aria_pressed: disabled,
                            onclick: move |_| cockpit.change(|_| actions::mcp_toggle(agent, toggle_name.clone(), toggle)),
                            Icon { kind: IconKind::Power, size: 14 }
                        }
                        span { class: "tooltip", role: "tooltip", "{toggle_label}" }
                    }
                }
                span { class: "tooltip-anchor",
                    button {
                        class: if hidden { "icon-button framed toggled" } else { "icon-button framed" },
                        aria_label: "{hide_label}",
                        aria_pressed: hidden,
                        onclick: move |_| cockpit.change(|state| actions::set_mcp_hidden(state, &hide_name, !hidden)),
                        if hidden {
                            Icon { kind: IconKind::Eye, size: 14 }
                        } else {
                            Icon { kind: IconKind::EyeOff, size: 14 }
                        }
                    }
                    span { class: "tooltip", role: "tooltip", "{hide_label}" }
                }
            }
            if let Some(shown) = note {
                div {
                    class: if shown.leaving { "{note_class(shown.value.outcome)} leaving" } else { "{note_class(shown.value.outcome)}" },
                    role: "status",
                    inert: shown.leaving.then_some(true),
                    p { class: "mcp-reconnect-text", "{shown.value.text}" }
                }
            }
            if status == McpServerStatus::Failed {
                if let Some(error) = &server.error {
                    div { class: "error-box", "{error}" }
                }
            }
            SignInBox { agent, server: server.clone(), machine }
            div { class: "dialog-tabs mcp-tabs", role: "tablist", aria_label: "Server",
                button {
                    class: tab_class(McpTab::Tools),
                    role: "tab",
                    aria_selected: tab == McpTab::Tools,
                    onclick: move |_| {
                        let name = tools_name.clone();
                        cockpit.update(|state| state.ui.mcp.set_tab(agent, name, McpTab::Tools));
                    },
                    "{tools_tab}"
                }
                button {
                    class: tab_class(McpTab::Details),
                    role: "tab",
                    aria_selected: tab == McpTab::Details,
                    onclick: move |_| {
                        let name = details_name.clone();
                        cockpit.update(|state| state.ui.mcp.set_tab(agent, name, McpTab::Details));
                    },
                    "Details"
                }
            }
            div { class: "mcp-tab-panels",
                McpTabPanel { shown: tab == McpTab::Tools, label: "Tools",
                    McpTools {
                        tools: server.tools.clone(),
                        connected: status == McpServerStatus::Connected,
                        filter,
                    }
                }
                McpTabPanel { shown: tab == McpTab::Details, label: "Details",
                    McpDetails { agent, server }
                }
            }
        }
    }
}

/// Makes room for itself as a Codex server goes down, and gives it back once the server runs.
#[component]
fn ReconnectButton(agent: AgentId, server: String, offered: bool, reconnecting: bool) -> Element {
    let cockpit: Cockpit = use_context();
    let Some(shown) = use_screen_presence(Some(agent), offered.then_some(())) else {
        return rsx! {};
    };
    let class = if shown.leaving {
        "tooltip-anchor mcp-reconnect leaving"
    } else if shown.instant {
        "tooltip-anchor mcp-reconnect instant"
    } else {
        "tooltip-anchor mcp-reconnect"
    };
    rsx! {
        span { class, inert: shown.leaving.then_some(true),
            button {
                class: "icon-button framed",
                aria_label: if reconnecting { "Reconnecting" } else { "Reconnect" },
                aria_busy: reconnecting,
                // Not `disabled`, which would take the focus away: a press while busy does
                // nothing.
                aria_disabled: reconnecting,
                onclick: move |_| {
                    if !reconnecting {
                        cockpit.change(|state| mcp_reconnect::start(state, agent, &server));
                    }
                },
                if reconnecting {
                    span { class: "spinner", aria_hidden: true }
                } else {
                    Icon { kind: IconKind::Reconnect, size: 14 }
                }
            }
            span { class: "tooltip", role: "tooltip", if reconnecting { "Reconnecting…" } else { "Reconnect" } }
        }
    }
}

/// A tab's panel. Both panels stay on the page, and the hidden one is folded shut and inert, so
/// the card's height moves from one tab's to the other's.
#[component]
fn McpTabPanel(shown: bool, label: &'static str, children: Element) -> Element {
    rsx! {
        div {
            class: if shown { "mcp-tab-panel shown" } else { "mcp-tab-panel" },
            role: "tabpanel",
            aria_label: label,
            inert: (!shown).then_some(true),
            div { class: "mcp-tab-clip",
                div { class: "mcp-tab-content", {children} }
            }
        }
    }
}

#[component]
fn McpTools(tools: Vec<McpTool>, connected: bool, filter: ToolFilter) -> Element {
    let cockpit: Cockpit = use_context();
    if tools.is_empty() {
        let note = mcp_servers::no_tools_note(connected);
        return rsx! {
            span { class: "block-note", "{note}" }
        };
    }
    let ShownTools {
        filters,
        filter,
        tools: shown_tools,
    } = ShownTools::of(&tools, filter);
    rsx! {
        if !filters.is_empty() {
            div { class: "tool-filters", role: "group", aria_label: "Filter tools",
                for (kind, label) in filters {
                    button {
                        key: "{label}",
                        class: if kind == filter { "filter chosen" } else { "filter" },
                        aria_pressed: kind == filter,
                        onclick: move |_| cockpit.update(|state| state.ui.mcp.filter = kind),
                        "{label}"
                    }
                }
            }
        }
        div { class: "tool-list scroll",
            for ShownTool { key, tool } in shown_tools {
                ToolRow { key: "{key}", tool }
            }
        }
    }
}

#[component]
fn McpDetails(agent: AgentId, server: McpServer) -> Element {
    let cockpit: Cockpit = use_context();
    let mut confirming = use_signal(|| false);
    let state = cockpit.state.read();
    let facts = mcp_servers::detail_facts(&state, agent, &server);
    let last = facts.len().saturating_sub(1);
    let name = server.name.clone();
    // The scope, the last fact, carries the Remove link, or why there is none.
    let (link, refused) = match mcp_servers::removal(&state, agent, &server) {
        Some(Removal::Command(scope)) => (Some((scope, format::scope_word(scope))), None),
        Some(Removal::Refused(reason)) => (None, Some(reason)),
        None => (None, None),
    };
    drop(state);
    if facts.is_empty() {
        return rsx! {
            span { class: "block-note", "{mcp_servers::NO_DETAILS}" }
        };
    }
    let remove_name = name.clone();
    rsx! {
        dl { class: "mcp-facts",
            for (index, fact) in facts.into_iter().enumerate() {
                div { key: "{fact.label}", class: "mcp-fact",
                    dt { "{fact.label}" }
                    dd {
                        class: if fact.mono { "mono" },
                        title: (index == last).then(|| refused.clone()).flatten(),
                        "{fact.value}"
                    }
                    if index == last && let Some((_, word)) = link {
                        button {
                            class: "link-button danger mcp-remove-link",
                            title: "Removes {name} from the {word} config. Every agent that reads this config loses the server. It runs claude mcp remove {name} -s {word}.",
                            onclick: move |_| confirming.set(true),
                            "Remove"
                        }
                    }
                }
            }
        }
        if let Some((scope, _)) = link.filter(|_| confirming()) {
            div { class: "mcp-remove",
                span { class: "block-note", "{mcp_servers::removal_question(&name, scope)}" }
                div { class: "card-actions",
                    button {
                        class: "button danger small",
                        onclick: move |_| {
                            confirming.set(false);
                            cockpit.change(|_| actions::mcp_remove(agent, remove_name.clone(), scope));
                        },
                        "Remove"
                    }
                    button { class: "button small", onclick: move |_| confirming.set(false), "Cancel" }
                }
            }
        }
    }
}

#[component]
fn ToolRow(tool: McpTool) -> Element {
    let used = mcp_servers::tool_use(&tool);
    let chip = ToolChip::of(&tool);
    rsx! {
        div { class: "tool-row",
            span { class: "mono tool-row-name", title: "{tool.name}", "{tool.name}" }
            span { class: "tool-description", title: tool.description.clone(),
                {tool.description.as_deref().unwrap_or_default()}
            }
            if let Some(ToolChip { class, label }) = chip {
                span { class, "{label}" }
            }
            if let Some((used, title)) = used {
                span { class: "tool-used", title, "{used}" }
            }
        }
    }
}
