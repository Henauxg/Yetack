//! The menu of an agent's page: its usage, what the desktop keeps beside the chat, and the actions on
//! the agent.

use cockpit_app::state::{AppState, Block, Outgoing, actions, relocate, to_handle};
use cockpit_protocol::{AgentId, MAX_TITLE_CHARS};
use dioxus::prelude::*;

use super::icons::{Icon, IconKind};
use super::parts::{self, Button, ButtonKind, TapButton};
use super::presence::use_presence;
use super::{composer, working_folder};
use crate::blocks_view::{self, BlockHead};
use crate::phone::{Clock, Phone};
use crate::phone_state::Picker;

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
    let mark = use_memo(move || {
        let state = phone.state.read();
        let mark = state.agents.get(&agent)?.summary.mark;
        Some((mark, to_handle::next(mark, state.prefs.sidebar.first_mark)))
    });
    let folder = use_memo(move || {
        let state = phone.state.read();
        let entry = state.agents.get(&agent)?;
        Some(relocate::short_folder(&entry.summary.folder))
    });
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
            div { class: "sheet-divider" }
            if let Some(folder) = folder() {
                MenuRow {
                    icon: IconKind::Folder,
                    label: working_folder::TITLE,
                    detail: folder,
                    onclick: move |()| phone.change_phone(|own| {
                        own.picker = Some(Picker::WorkingFolder(agent));
                    }),
                }
            }
            if let Some((mark, next)) = mark() {
                MenuRow {
                    icon: IconKind::Flag,
                    label: to_handle::action_label(mark, next),
                    onclick: move |()| phone.change(|state, own| {
                        own.picker = None;
                        to_handle::set(state, agent, next)
                    }),
                }
            }
            MenuRow {
                icon: IconKind::Pencil,
                label: "Rename",
                onclick: move |()| phone.change_phone(|own| own.picker = Some(Picker::Rename(agent))),
            }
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

/// A row of a menu: what it opens or does, and what there is of it.
#[component]
pub fn MenuRow(
    icon: IconKind,
    label: String,
    detail: Option<String>,
    onclick: EventHandler<()>,
) -> Element {
    rsx! {
        button { class: "choice", r#type: "button", onclick: move |_| onclick.call(()),
            span { class: "choice-mark", Icon { kind: icon, size: 19 } }
            span { class: "choice-name", "{label}" }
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
