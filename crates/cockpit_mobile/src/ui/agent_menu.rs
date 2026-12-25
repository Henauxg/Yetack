//! The menu of an agent: from its page, its usage and what the desktop keeps beside the chat, then the
//! actions on the agent. From its row in the list, the actions alone, under its name.

use cockpit_app::format;
use cockpit_app::machine::MachineId;
use cockpit_app::state::machines::MachineName;
use cockpit_app::state::stop_session::{self, STOP};
use cockpit_app::state::{
    AppState, Block, Outgoing, actions, projects, relocate, to_handle, unread,
};
use cockpit_protocol::{AgentId, MAX_TITLE_CHARS, Mark};
use dioxus::prelude::*;

use super::icons::{Icon, IconKind};
use super::parts::{self, Button, ButtonKind, TapButton};
use super::presence::{use_last, use_presence};
use super::{agent_map, agent_project, composer, working_folder};
use crate::blocks_view::{self, BlockHead};
use crate::phone::{Clock, Phone};
use crate::phone_state::Picker;
use crate::{banner, map_view};

/// The id of the field of the agent's title.
const TITLE_FIELD_ID: &str = "agent-title";

/// Opens the agent's menu.
#[component]
pub fn MenuButton(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    rsx! {
        TapButton {
            icon: IconKind::More,
            label: "Menu",
            onclick: move |()| phone.change_phone(|own| own.picker = Some(Picker::Agent(agent))),
        }
    }
}

/// "Context 61% · Plan 42% · Load 41%".
#[component]
pub fn UsageLine(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    let Clock(now) = use_context();
    let usage = use_memo(move || {
        blocks_view::usage(&phone.state.read(), &phone.phone.read(), agent, now())
    });
    let usage = usage().unwrap_or_default();
    rsx! {
        span { class: "ellipsis usage-line", title: "{usage}", "{usage}" }
    }
}

pub fn block_icon(head: &BlockHead) -> IconKind {
    match head.block {
        Block::Tasks => IconKind::Tasks,
        Block::Messages => IconKind::Message,
        Block::Running if head.running => IconKind::Running,
        Block::Running => IconKind::Circle,
        Block::Mcp => IconKind::Plug,
    }
}

#[component]
pub fn AgentMenu(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    let heads = use_memo(move || blocks_view::heads(&phone.state.read(), agent));
    let order = use_memo(move || phone.state.read().prefs.blocks.order());
    let heads = heads();
    rsx! {
        div { class: "sheet-usage", UsageLine { agent } }
        div { class: "sheet-items",
            for block in order() {
                BlockRow {
                    key: "{block:?}",
                    agent,
                    head: heads.iter().find(|head| head.block == block).cloned(),
                }
            }
            MapRow { agent }
            div { class: "sheet-divider" }
            AgentActions { agent }
        }
    }
}

/// Who the menu of a row is about: the list may show two rows alike.
#[derive(Debug, Clone, PartialEq)]
struct RowHead {
    title: String,
    status_class: String,
    /// "Tide charts · kestrel".
    place: String,
}

impl RowHead {
    fn of(state: &AppState, agent: AgentId) -> Option<Self> {
        let entry = state.agents.get(&agent)?;
        let project = projects::look(state, &projects::project_of(state, entry)).name;
        let machine = MachineName::of(state, MachineId::of(agent)).name;
        Some(Self {
            title: entry.summary.title.clone(),
            status_class: format::agent_status_class(&entry.summary),
            place: format!("{project} \u{b7} {machine}"),
        })
    }
}

/// The menu of the agent's row in the list.
#[component]
pub fn AgentRowMenu(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    let head = use_memo(move || RowHead::of(&phone.state.read(), agent));
    // A menu that leaves with its agent goes on showing it.
    let Some(RowHead {
        title,
        status_class,
        place,
    }) = use_last(head())
    else {
        return rsx! {};
    };
    rsx! {
        div { class: "sheet-agent {status_class}",
            span { class: "status-dot", aria_hidden: true }
            span { class: "choice-text",
                span { class: "choice-name", "{title}" }
                span { class: "choice-sub ellipsis", "{place}" }
            }
        }
        div { class: "sheet-items", AgentActions { agent } }
    }
}

/// What the actions' rows say.
#[derive(Debug, Clone, PartialEq)]
struct ActionsView {
    mark: &'static str,
    next_mark: Mark,
    unread: &'static str,
    project: String,
    /// Whether the agent raises banners.
    notifies: bool,
    folder: String,
    stop_blocked: Option<&'static str>,
}

impl ActionsView {
    fn of(state: &AppState, agent: AgentId) -> Option<Self> {
        let entry = state.agents.get(&agent)?;
        let summary = &entry.summary;
        let next_mark = to_handle::next(summary.mark, state.prefs.sidebar.first_mark);
        Some(Self {
            mark: to_handle::action_label(summary.mark, next_mark),
            next_mark,
            unread: unread::action_label(state.is_unread(agent)),
            project: projects::look(state, &projects::project_of(state, entry)).name,
            notifies: banner::notifies(state, agent),
            folder: relocate::short_folder(&summary.folder),
            stop_blocked: stop_session::blocked(summary),
        })
    }
}

/// The actions on the agent, in the order of the desktop's row menu.
#[component]
fn AgentActions(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    let view = use_memo(move || ActionsView::of(&phone.state.read(), agent));
    // As the agent closes, its menu leaves with its rows.
    let Some(view) = use_last(view()) else {
        return rsx! {};
    };
    let next_mark = view.next_mark;
    let open = move |picker| phone.change_phone(|own| own.picker = Some(picker));
    rsx! {
        MenuRow {
            icon: IconKind::Flag,
            label: view.mark,
            onclick: move |()| phone.change(|state, own| {
                own.picker = None;
                to_handle::set(state, agent, next_mark)
            }),
        }
        MenuRow {
            icon: IconKind::Circle,
            label: view.unread,
            onclick: move |()| phone.update(|state, own| own.toggle_unread(state, agent)),
        }
        MenuRow {
            icon: IconKind::Pencil,
            label: "Rename",
            onclick: move |()| open(Picker::Rename(agent)),
        }
        div { class: "sheet-divider" }
        MenuRow {
            icon: IconKind::List,
            label: agent_project::TITLE,
            detail: view.project,
            onclick: move |()| open(Picker::AgentProject(agent)),
        }
        MenuRow {
            icon: if view.notifies { IconKind::Bell } else { IconKind::BellOff },
            label: "Notifications",
            detail: if view.notifies { "On" } else { "Off" },
            onclick: move |()| phone.update(|state, _| banner::toggle_notifies(state, agent)),
        }
        MenuRow {
            icon: IconKind::Folder,
            label: working_folder::TITLE,
            detail: view.folder,
            onclick: move |()| open(Picker::WorkingFolder(agent)),
        }
        div { class: "sheet-divider" }
        MenuRow {
            icon: IconKind::Power,
            label: STOP,
            blocked: view.stop_blocked,
            onclick: move |()| phone.change(|state, own| own.request_stop(state, agent)),
        }
        MenuRow {
            icon: IconKind::Close,
            label: "Close",
            danger: true,
            onclick: move |()| {
                let mut drafts = phone.drafts;
                phone.change(|state, own| own.request_close(state, &mut drafts.write(), agent));
            },
        }
    }
}

/// The row that opens a block. It unfolds once the block has something to show.
#[component]
fn BlockRow(agent: AgentId, head: Option<BlockHead>) -> Element {
    let phone: Phone = use_context();
    let drawn = use_hook(|| head.is_some());
    let Some(shown) = use_presence(head) else {
        return rsx! {};
    };
    let class = parts::fold_class(&shown, drawn);
    let head = shown.value;
    let block = head.block;
    rsx! {
        div { class, inert: shown.leaving.then_some(true),
            div { class: "fold-clip",
                MenuRow {
                    icon: block_icon(&head),
                    label: head.title,
                    detail: head.summary,
                    onclick: move |()| phone.change(|state, own| match block {
                        Block::Mcp => own.open_mcp_servers(state, agent),
                        Block::Tasks | Block::Messages | Block::Running => {
                            own.open_block(state, agent, block);
                            Vec::new()
                        }
                    }),
                }
            }
        }
    }
}

/// The row that opens the agent map. It unfolds once the agent started a subagent.
#[component]
fn MapRow(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    let has_map = use_memo(move || map_view::has_map(&phone.state.read(), agent));
    let has_map = has_map();
    let drawn = use_hook(|| has_map);
    let Some(shown) = use_presence(has_map.then_some(())) else {
        return rsx! {};
    };
    let class = parts::fold_class(&shown, drawn);
    rsx! {
        div { class, inert: shown.leaving.then_some(true),
            div { class: "fold-clip",
                MenuRow {
                    icon: IconKind::Map,
                    label: agent_map::TITLE,
                    onclick: move |()| phone.update(|state, own| own.open_map(state, agent)),
                }
            }
        }
    }
}

/// A row of a menu: what it opens or does, and what there is of it.
#[component]
pub fn MenuRow(
    icon: IconKind,
    label: String,
    detail: Option<String>,
    /// Why it cannot run now.
    #[props(default)]
    blocked: Option<&'static str>,
    /// What it does, for a label that does not say it all.
    #[props(default)]
    note: Option<&'static str>,
    /// It ends or removes something.
    #[props(default)]
    danger: bool,
    onclick: EventHandler<()>,
) -> Element {
    rsx! {
        button {
            class: if danger { "choice danger" } else { "choice" },
            r#type: "button",
            disabled: blocked.is_some(),
            onclick: move |_| onclick.call(()),
            span { class: "choice-mark", Icon { kind: icon, size: 19 } }
            if let Some(note) = blocked.or(note) {
                span { class: "choice-text",
                    span { class: "choice-name", "{label}" }
                    span { class: "choice-sub", "{note}" }
                }
            } else {
                span { class: "choice-name", "{label}" }
            }
            if let Some(detail) = detail {
                span { class: "count", "{detail}" }
            }
        }
    }
}

/// The rename that saving the form asks for. Nothing for a text left as the form `opened` with it: the
/// title may have changed meanwhile, on another device.
fn renamed(state: &AppState, agent: AgentId, opened: &str, typed: &str) -> Vec<Outgoing> {
    if typed == opened {
        return Vec::new();
    }
    actions::rename(state, agent, typed)
}

/// The agent's title in a field, and what saves it.
#[component]
pub fn RenameForm(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    let opened = use_hook(|| {
        let state = phone.state.peek();
        let entry = state.agents.get(&agent);
        CopyValue::new(entry.map_or_else(String::new, |entry| entry.summary.title.clone()))
    });
    let mut text = use_signal(|| opened.cloned());
    let save = move || {
        phone.change(|state, own| {
            own.picker = None;
            renamed(state, agent, &opened.read(), &text.peek())
        });
    };
    rsx! {
        h2 { class: "sheet-title", "Rename" }
        form {
            class: "rename-form",
            onsubmit: move |event| {
                event.prevent_default();
                save();
            },
            input {
                id: TITLE_FIELD_ID,
                class: "text-field",
                r#type: "text",
                aria_label: "Agent title",
                autocomplete: "off",
                maxlength: "{MAX_TITLE_CHARS}",
                // Follows the keyboard alone: a render that lags behind typing would put an older
                // title back.
                initial_value: "{text.peek()}",
                onmounted: move |_| composer::focus_field(TITLE_FIELD_ID.to_owned()),
                oninput: move |event: FormEvent| text.set(event.value()),
            }
            div { class: "form-buttons",
                Button { kind: ButtonKind::Plain, grow: true, onclick: move |()| phone.back(), "Cancel" }
                Button { kind: ButtonKind::Primary, grow: true, submits: true, "Save" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo;

    #[test]
    fn a_form_left_as_it_opened_puts_no_old_title_back() {
        let (mut state, _, agent) = demo::opened();
        let opened = state.agents[&agent].summary.title.clone();
        state.agents.get_mut(&agent).unwrap().summary.title = "Named elsewhere".to_owned();

        assert!(renamed(&state, agent, &opened, &opened).is_empty());
        assert_eq!(renamed(&state, agent, &opened, "Named here").len(), 1);
    }
}
