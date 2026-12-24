//! An agent's MCP servers: their list, then one server's page, with its tools and its details in two
//! tabs.

use std::time::Instant;

use cockpit_app::state::mcp_servers::{
    self, Fact, NoteOutcome, ReconnectNote, Removal, ShownTool, ShownTools, Source, ToolChip,
};
use cockpit_app::state::{McpTab, actions, mcp_reconnect};
use cockpit_protocol::{AgentId, McpServer, McpServerStatus, McpTool};
use dioxus::prelude::*;

use super::agent_menu::MenuRow;
use super::growing::use_growing;
use super::icons::{Icon, IconKind};
use super::mcp_sign_in::SignInBox;
use super::parts::{self, AgentGone, AppBar, Button, ButtonKind, Fold, Lead, TapButton};
use super::presence::use_presence;
use super::rows::use_rows;
use crate::mcp_view::{self, ServerRow, ServerScreen, ServerView, ServersBody, ServersView};
use crate::phone::{Clock, Phone};
use crate::phone_state::Picker;

/// The tools drawn at once, about two screens of a phone, and those each pause adds.
const FIRST_TOOLS: usize = 40;
const MORE_TOOLS: usize = 40;

#[component]
pub fn McpServersPage(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    let view = use_memo(move || mcp_view::servers(&phone.state.read(), agent));
    let Some(ServersView { title, body }) = view() else {
        return rsx! {
            AgentGone { lead: Lead::Back }
        };
    };
    rsx! {
        AppBar {
            title: "MCP servers",
            lead: Lead::Back,
            sub: rsx! {
                span { class: "ellipsis", title: "{title}", "{title}" }
            },
        }
        match body {
            ServersBody::Loading => rsx! { LoadingNote {} },
            ServersBody::Note(note) => rsx! {
                div { class: "mcp-note", "{note}" }
            },
            ServersBody::List { rows, hidden, show_hidden } => rsx! {
                ServerList { agent, rows }
                footer { class: "page-foot words",
                    span { class: "foot-words", "{mcp_servers::hidden_text(hidden)}" }
                    if hidden > 0 {
                        button {
                            class: "link-button",
                            r#type: "button",
                            onclick: move |_| phone.update(|state, _| {
                                state.ui.mcp.show_hidden = !state.ui.mcp.show_hidden;
                            }),
                            "{mcp_servers::show_hidden_label(show_hidden)}"
                        }
                    }
                }
            },
        }
    }
}

#[component]
fn LoadingNote() -> Element {
    rsx! {
        div { class: "mcp-note", role: "status",
            span { class: "spinner", aria_hidden: true }
            "Loading the servers…"
        }
    }
}

#[component]
fn ServerList(agent: AgentId, rows: Vec<ServerRow>) -> Element {
    let shown: Vec<ServerRow> = rows.into_iter().filter(|row| row.shown).collect();
    let now: Vec<String> = shown.iter().map(|row| row.name.clone()).collect();
    let (names, instant) = use_rows(&now);
    rsx! {
        main { class: "page-scroll",
            for name in names {
                ServerSlot {
                    key: "{name}",
                    agent,
                    row: shown.iter().find(|row| row.name == name).cloned(),
                    instant,
                }
            }
        }
    }
}

/// A server's row, which unfolds as the server comes, and folds away once it left or the user hid it.
#[component]
fn ServerSlot(agent: AgentId, row: Option<ServerRow>, instant: bool) -> Element {
    let phone: Phone = use_context();
    let instant = use_hook(|| instant);
    let Some(shown) = use_presence(row) else {
        return rsx! {};
    };
    let class = parts::fold_class(&shown, instant);
    let ServerRow {
        name,
        status_class,
        detail,
        hidden,
        ..
    } = shown.value;
    let open = name.clone();
    rsx! {
        div { class, inert: shown.leaving.then_some(true),
            div { class: "fold-clip",
                button {
                    class: if hidden { "mcp-row hidden-server {status_class}" } else { "mcp-row {status_class}" },
                    r#type: "button",
                    onclick: move |_| {
                        let server = open.clone();
                        phone.update(|state, own| own.open_mcp_server(state, agent, server));
                    },
                    span { class: "mcp-dot", aria_hidden: true }
                    span { class: "mono ellipsis mcp-row-name", title: "{name}", "{name}" }
                    if hidden {
                        span { class: "hidden-tag", "hidden" }
                    }
                    span { class: "mcp-detail", "{detail}" }
                    Icon { kind: IconKind::ChevronRight, size: 16 }
                }
            }
        }
    }
}

#[component]
pub fn McpServerPage(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    let Clock(now) = use_context();
    // The state forgets the server as the screen starts to leave, which still shows it.
    let name = use_hook(|| phone.state.peek().ui.mcp.detail.clone().unwrap_or_default());
    let listed = name.clone();
    // The page drawn last, for a list that loads again and for the way out of a removed server.
    let mut last = use_hook(|| CopyValue::new(None::<Box<ServerView>>));
    let screen = use_memo(move || {
        // "Reconnected" and "Signed in" leave after a few seconds.
        now();
        let screen = {
            let last = last.peek();
            let drawn = last.as_ref().map(|view| &view.server);
            mcp_view::server(&phone.state.read(), agent, &listed, drawn, Instant::now())
        };
        if let ServerScreen::Page(view) = &screen {
            last.set(Some(view.clone()));
        }
        screen
    });
    let mut left = use_hook(|| CopyValue::new(false));
    let removed = name.clone();
    let leaves = use_memo(move || {
        screen() == ServerScreen::NotListed && phone.phone.read().removes(agent, &removed)
    });
    use_effect(move || {
        if leaves() {
            phone.update(|state, own| own.leave_removed_server(state, agent));
        }
    });
    if leaves() {
        left.set(true);
    }
    let screen = match (screen(), last.cloned()) {
        (ServerScreen::NotListed, Some(view)) if left() => ServerScreen::Page(view),
        (screen, _) => screen,
    };
    let view = match screen {
        ServerScreen::Page(view) => *view,
        ServerScreen::Gone => {
            return rsx! {
                AgentGone { lead: Lead::Back }
            };
        }
        ServerScreen::Loading => {
            return rsx! {
                AppBar { title: name, lead: Lead::Back, mono: true }
                LoadingNote {}
            };
        }
        ServerScreen::Note(note) => {
            return rsx! {
                AppBar { title: name, lead: Lead::Back, mono: true }
                div { class: "mcp-note", "{note}" }
            };
        }
        ServerScreen::NotListed => {
            return rsx! {
                AppBar { title: name, lead: Lead::Back, mono: true }
                div { class: "mcp-note", "{mcp_servers::NOT_LISTED}" }
            };
        }
    };
    let ServerView {
        server,
        status,
        note,
        error,
        sign_in,
        hidden,
        tab,
        filter,
        machine,
    } = view;
    let source = mcp_servers::source(&server);
    rsx! {
        AppBar {
            title: name.clone(),
            lead: Lead::Back,
            mono: true,
            sub: rsx! {
                span { class: "conn mcp-state {status.class}", "{status.label}" }
                // The Details tab says the whole of both.
                if let Some(Source { word, .. }) = source {
                    span { class: "ellipsis", "\u{b7} {word}" }
                }
                if hidden {
                    span { class: "hidden-tag", "\u{b7} hidden" }
                }
            },
            ReconnectButton {
                agent,
                server: name.clone(),
                offered: status.can_reconnect,
                reconnecting: status.reconnecting,
            }
            TapButton {
                icon: IconKind::More,
                label: "Menu",
                onclick: move |()| phone.change_phone(|own| own.picker = Some(Picker::McpServer(agent))),
            }
        }
        main { class: "page-scroll",
            Notice { note }
            Notice {
                note: error.map(|text| ReconnectNote { outcome: NoteOutcome::Failed, text }),
            }
            SignInBox { agent, server: name.clone(), stage: sign_in, machine }
            div { class: "top-tabs", role: "tablist", aria_label: "Server",
                for (kind , label) in [
                    (McpTab::Tools, format!("Tools {}", server.tools.len())),
                    (McpTab::Details, "Details".to_owned()),
                ]
                {
                    TabButton { key: "{kind:?}", agent, server: name.clone(), kind, label, chosen: tab == kind }
                }
            }
            for shown in [tab] {
                div { key: "{shown:?}", class: "appear", role: "tabpanel",
                    match shown {
                        McpTab::Tools => rsx! {
                            Tools {
                                connected: server.status == McpServerStatus::Connected,
                                tools: ShownTools::of(&server.tools, filter),
                            }
                        },
                        McpTab::Details => rsx! { Details { agent, server: server.clone(), hidden } },
                    }
                }
            }
        }
    }
}

/// Makes room for itself as a Codex server goes down, and gives it back once the server runs.
#[component]
fn ReconnectButton(agent: AgentId, server: String, offered: bool, reconnecting: bool) -> Element {
    let phone: Phone = use_context();
    let drawn = use_hook(|| offered);
    let Some(shown) = use_presence(offered.then_some(())) else {
        return rsx! {};
    };
    let class = if shown.leaving {
        "tap-fold leaving"
    } else if drawn && shown.opening == 1 {
        "tap-fold instant"
    } else {
        "tap-fold"
    };
    rsx! {
        span { class, inert: shown.leaving.then_some(true),
            TapButton {
                icon: IconKind::Reconnect,
                label: if reconnecting { "Reconnecting" } else { "Reconnect" },
                busy: reconnecting,
                onclick: move |()| phone.change(|state, _| mcp_reconnect::start(state, agent, &server)),
            }
        }
    }
}

/// A line over the page's tabs, which folds away as it leaves.
#[component]
fn Notice(note: Option<ReconnectNote>) -> Element {
    let drawn = use_hook(|| note.is_some());
    let Some(shown) = use_presence(note) else {
        return rsx! {};
    };
    let class = parts::fold_class(&shown, drawn);
    let ReconnectNote { outcome, text } = shown.value;
    let tone = match outcome {
        NoteOutcome::Done => "mcp-box done",
        NoteOutcome::Failed => "mcp-box failed",
    };
    rsx! {
        div { class, role: "status", inert: shown.leaving.then_some(true),
            div { class: "fold-clip",
                p { class: tone, "{text}" }
            }
        }
    }
}

#[component]
fn TabButton(agent: AgentId, server: String, kind: McpTab, label: String, chosen: bool) -> Element {
    let phone: Phone = use_context();
    rsx! {
        button {
            class: if chosen { "top-tab chosen" } else { "top-tab" },
            r#type: "button",
            role: "tab",
            aria_selected: chosen,
            onclick: move |_| {
                let server = server.clone();
                phone.update(|state, _| state.ui.mcp.set_tab(agent, server, kind));
            },
            "{label}"
        }
    }
}

#[component]
fn Tools(connected: bool, tools: ShownTools) -> Element {
    let phone: Phone = use_context();
    let ShownTools {
        filters,
        filter,
        tools,
    } = tools;
    let drawn = use_growing(tools.len(), FIRST_TOOLS, MORE_TOOLS);
    let empty = tools.is_empty() && filters.is_empty();
    rsx! {
        if !filters.is_empty() {
            div { class: "chips", role: "group", aria_label: "Filter tools",
                for (kind , label) in filters {
                    button {
                        key: "{kind:?}",
                        class: if kind == filter { "filter-chip chosen" } else { "filter-chip" },
                        r#type: "button",
                        aria_pressed: kind == filter,
                        onclick: move |_| phone.update(|state, _| state.ui.mcp.filter = kind),
                        "{label}"
                    }
                }
            }
        }
        if empty {
            div { class: "mcp-note", "{mcp_servers::no_tools_note(connected)}" }
        }
        for ShownTool { key , tool } in tools.into_iter().take(drawn) {
            ToolRow { key: "{key}", tool }
        }
    }
}

/// The characters of a tool's name that always fit its row.
const NAME_FITS: usize = 24;

/// A tool's row, which a tap unfolds to its whole description, and to its name when the row may
/// cut it.
#[component]
fn ToolRow(tool: McpTool) -> Element {
    let mut open = use_signal(|| false);
    let description = tool.description.clone().unwrap_or_default();
    let long_name = tool.name.chars().count() > NAME_FITS;
    let unfolds = long_name || !description.is_empty();
    rsx! {
        button {
            class: "tool-row",
            r#type: "button",
            disabled: !unfolds,
            aria_expanded: unfolds.then_some(open()),
            onclick: move |_| open.toggle(),
            span { class: "tool-row-text",
                span { class: "mono ellipsis", "{tool.name}" }
                if unfolds {
                    Fold { open: !open(), instant: true,
                        span { class: "ellipsis tool-help", "{description}" }
                    }
                    Fold { open: open(),
                        if long_name {
                            span { class: "mono tool-help whole", "{tool.name}" }
                        }
                        span { class: "tool-help whole", "{description}" }
                    }
                }
            }
            span { class: "tool-row-facts",
                if let Some(ToolChip { class, label }) = ToolChip::of(&tool) {
                    span { class, "{label}" }
                }
                if let Some((used, _)) = mcp_servers::tool_use(&tool) {
                    span { "{used}" }
                }
            }
        }
    }
}

#[component]
fn Details(agent: AgentId, server: McpServer, hidden: bool) -> Element {
    let phone: Phone = use_context();
    let mut confirming = use_signal(|| false);
    let name = server.name.clone();
    let state = phone.state.read();
    let facts = mcp_servers::detail_facts(&state, agent, &server);
    let (scope, refused) = match mcp_servers::removal(&state, agent, &server) {
        Some(Removal::Command(scope)) => (Some(scope), None),
        Some(Removal::Refused(reason)) => (None, Some(reason)),
        None => (None, None),
    };
    drop(state);
    rsx! {
        if facts.is_empty() {
            div { class: "mcp-note", "{mcp_servers::NO_DETAILS}" }
        } else {
            dl { class: "mcp-facts",
                for Fact { label , value , mono } in facts {
                    div { key: "{label}", class: "mcp-fact",
                        dt { "{label}" }
                        dd { class: if mono { "mono" }, "{value}" }
                    }
                }
            }
        }
        div { class: "mcp-asides",
            if let Some(Source { line, .. }) = mcp_servers::source(&server) {
                p { "{line}" }
            }
            if hidden {
                p { "{mcp_servers::HIDDEN_NOTE}" }
            }
            if let Some(reason) = refused {
                p { "{reason}" }
            }
        }
        if let Some(scope) = scope {
            Fold { open: !confirming(), instant: true,
                div { class: "mcp-removal",
                    Button {
                        kind: ButtonKind::Danger,
                        onclick: move |()| confirming.set(true),
                        "Remove"
                    }
                }
            }
            Fold { open: confirming(),
                div { class: "mcp-removal",
                    p { "{mcp_servers::removal_question(&name, scope)}" }
                    div { class: "form-buttons",
                        Button {
                            kind: ButtonKind::Danger,
                            onclick: move |()| {
                                confirming.set(false);
                                let name = name.clone();
                                phone.change(|_, own| own.remove_server(agent, name, scope));
                            },
                            "Remove"
                        }
                        Button { kind: ButtonKind::Plain, onclick: move |()| confirming.set(false), "Cancel" }
                    }
                }
            }
        }
    }
}

/// The menu of a server's page: turns it off for the agent, or hides it from every agent's list.
#[component]
pub fn McpServerMenu(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    // As the page, the menu keeps its server while it leaves.
    let name = use_hook(|| phone.state.peek().ui.mcp.detail.clone().unwrap_or_default());
    let listed = name.clone();
    let view = use_memo(move || {
        let state = phone.state.read();
        match mcp_view::server(&state, agent, &listed, None, Instant::now()) {
            ServerScreen::Page(view) => Some((view.server.status, view.hidden)),
            _ => None,
        }
    });
    let can_toggle = use_memo(move || mcp_servers::can_toggle(&phone.state.read(), agent));
    let title = name.clone();
    let hides = name.clone();
    rsx! {
        h2 { class: "sheet-title ellipsis mono", title: "{title}", "{title}" }
        div { class: "sheet-items",
            if let Some((status, hidden)) = view() {
                if can_toggle() {
                    MenuRow {
                        icon: IconKind::Power,
                        label: mcp_servers::toggle(status).1,
                        onclick: move |()| {
                            let (action, _) = mcp_servers::toggle(status);
                            let name = name.clone();
                            phone.change(|_, own| {
                                own.picker = None;
                                actions::mcp_toggle(agent, name, action)
                            });
                        },
                    }
                }
                MenuRow {
                    icon: if hidden { IconKind::Eye } else { IconKind::EyeOff },
                    label: mcp_servers::hide_label(hidden),
                    onclick: move |()| phone.change(|state, own| {
                        own.picker = None;
                        actions::set_mcp_hidden(state, &hides, !hidden)
                    }),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use cockpit_app::state::AppState;
    use cockpit_protocol::McpScope;

    use super::*;
    use crate::demo;
    use crate::phone::testing;
    use crate::phone_state::{PhoneState, Screen};

    #[expect(non_snake_case, reason = "a component")]
    fn FirstAgentsServer() -> Element {
        rsx! {
            McpServerPage { agent: demo::first_agent() }
        }
    }

    /// The page of "tickets" is open.
    fn on_a_page() -> (AppState, PhoneState, AgentId) {
        let (mut state, mut own, agent) = demo::opened();
        own.open_mcp_servers(&mut state, agent);
        own.open_mcp_server(&mut state, agent, "tickets".to_owned());
        (state, own, agent)
    }

    /// Claude Code stops listing "tickets" under its open page. Returns the screen on top a moment
    /// later.
    async fn top_once_unlisted(by_the_user: bool) -> Option<Screen> {
        let (state, own, agent) = on_a_page();
        let mut dom = testing::dom(state, own, FirstAgentsServer);
        dom.rebuild_in_place();
        let phone = testing::phone(&dom);
        dom.in_scope(ScopeId::APP, || {
            phone.change(|state, own| {
                if by_the_user {
                    own.remove_server(agent, "tickets".to_owned(), McpScope::Project);
                }
                let entry = state.agents.get_mut(&agent);
                if let Some(details) = entry.and_then(|entry| entry.details.loaded_mut()) {
                    details
                        .mcp_servers
                        .retain(|server| server.name != "tickets");
                }
                Vec::new()
            });
        });
        testing::run_for(&mut dom, Duration::from_secs(1)).await;
        phone.phone.peek().screens.last().copied()
    }

    #[tokio::test(start_paused = true)]
    async fn only_a_server_the_user_removed_gives_its_place_to_the_list() {
        let agent = demo::first_agent();

        let removed = top_once_unlisted(true).await;
        let gone = top_once_unlisted(false).await;

        assert_eq!(removed, Some(Screen::McpServers(agent)));
        assert_eq!(gone, Some(Screen::McpServer(agent)));
    }
}
