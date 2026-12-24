//! What the desktop keeps beside an agent's chat, as cards that fold: its tasks, its running work and
//! its messages. The MCP servers have a screen of their own.

use cockpit_app::format;
use cockpit_app::state::background_tasks::{self, BackgroundRows};
use cockpit_app::state::sent_messages::{self, SentRow};
use cockpit_app::state::task_list::{self, TaskCount};
use cockpit_app::state::{AppState, Block, harnesses};
use cockpit_protocol::{
    AgentDetails, AgentId, BackgroundTask, BackgroundTaskId, BackgroundTaskKind,
    BackgroundTaskStatus, Capability, ItemId, TaskListItem, TaskStatus,
};
use dioxus::prelude::*;
use serde::Serialize;

use super::agent_map;
use super::agent_menu::{MenuButton, UsageLine, block_icon};
use super::growing::use_growing;
use super::icons::{Icon, IconKind};
use super::parts::{self, AgentGone, AppBar, Button, ButtonKind, Chevron, Fold, Lead};
use super::presence::use_presence;
use super::rows::use_rows;
use super::task_stop::use_task_stop;
use crate::blocks_view::{self, BlockHead, PromptKey, PromptRow};
use crate::map_view;
use crate::phone::{Clock, Phone};

/// Puts the card a menu's row names into view.
const VIEW_SCRIPT: &str = include_str!("blocks.js");

/// The latest messages the card lists by itself: a long chat has hundreds.
const LATEST_MESSAGES: usize = 20;

/// The rows of a long list drawn at once, about two screens of a phone, and those each pause adds.
const FIRST_ROWS: usize = 40;
const MORE_ROWS: usize = 40;

/// Message fields are serde's names for the script.
#[derive(Serialize)]
struct ViewSettings {
    scroll: String,
    card: String,
    smooth: bool,
}

fn scroll_id(agent: AgentId) -> String {
    format!("blocks-{}", agent.get())
}

fn card_id(agent: AgentId, block: Block) -> String {
    format!("block-{}-{}", agent.get(), <&str>::from(block))
}

#[component]
pub fn BlocksPage(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    let title = use_memo(move || {
        let state = phone.state.read();
        Some(state.agents.get(&agent)?.summary.title.clone())
    });
    let heads = use_memo(move || blocks_view::heads(&phone.state.read(), agent));
    let order = use_memo(move || phone.state.read().prefs.blocks.order());
    use_asked_card(phone, agent);
    let Some(title) = title() else {
        return rsx! {
            AgentGone { lead: Lead::Back }
        };
    };
    let heads = heads();
    rsx! {
        AppBar {
            title,
            lead: Lead::Back,
            sub: rsx! {
                UsageLine { agent }
            },
            MenuButton { agent }
        }
        main { id: scroll_id(agent), class: "page-scroll blocks-page",
            for block in order() {
                BlockSlot {
                    key: "{block:?}",
                    agent,
                    block,
                    head: heads.iter().find(|head| head.block == block).cloned(),
                }
            }
        }
    }
}

/// Brings the card asked for into view, as the screen opens and each time the menu asks again.
fn use_asked_card(phone: Phone, agent: AgentId) {
    let asked = use_memo(move || phone.phone.read().asked_block);
    let mut opened = use_hook(|| CopyValue::new(false));
    use_effect(move || {
        let Some(asked) = asked() else {
            return;
        };
        let settings = ViewSettings {
            scroll: scroll_id(agent),
            card: card_id(agent, asked.block),
            smooth: *opened.peek(),
        };
        opened.set(true);
        if let Err(error) = document::eval(VIEW_SCRIPT).send(settings) {
            tracing::warn!("cannot bring a card into view: {error}");
        }
    });
}

/// A block's place: its card unfolds once the block has something to show, and folds away once it
/// has nothing.
#[component]
fn BlockSlot(agent: AgentId, block: Block, head: Option<BlockHead>) -> Element {
    let drawn = use_hook(|| head.is_some());
    let Some(shown) = use_presence(head) else {
        return rsx! {};
    };
    let class = parts::fold_class(&shown, drawn);
    let title = shown.value.title;
    rsx! {
        div { class, inert: shown.leaving.then_some(true),
            div { class: "fold-clip",
                section { id: card_id(agent, block), class: "block-card", aria_label: title,
                    if block == Block::Mcp {
                        ServersHead { agent, head: shown.value }
                    } else {
                        FoldingCard { agent, block, head: shown.value }
                    }
                }
            }
        }
    }
}

/// The head of a card whose body folds under it.
#[component]
fn FoldingCard(agent: AgentId, block: Block, head: BlockHead) -> Element {
    let phone: Phone = use_context();
    let open = use_memo(move || phone.state.read().ui.open_blocks.contains(&block));
    let open = open();
    let drawn_open = use_hook(|| open);
    rsx! {
        button {
            class: "block-head",
            r#type: "button",
            aria_expanded: open,
            onclick: move |_| phone.update(|state, _| state.ui.fold_block(block)),
            HeadParts { head }
            Chevron { open }
        }
        Fold { open, instant: drawn_open,
            div { class: "block-body",
                match block {
                    Block::Tasks => rsx! { TasksBody { agent } },
                    Block::Running => rsx! { RunningBody { agent } },
                    Block::Messages => rsx! { MessagesBody { agent } },
                    // Its head opens a screen.
                    Block::Mcp => rsx! {},
                }
            }
        }
    }
}

/// The MCP servers' card is its head alone, which opens their screen.
#[component]
fn ServersHead(agent: AgentId, head: BlockHead) -> Element {
    let phone: Phone = use_context();
    rsx! {
        button {
            class: "block-head",
            r#type: "button",
            onclick: move |_| phone.change(|state, own| own.open_mcp_servers(state, agent)),
            HeadParts { head }
            Chevron { open: false }
        }
    }
}

#[component]
fn HeadParts(head: BlockHead) -> Element {
    let icon = block_icon(&head);
    let BlockHead {
        title,
        summary,
        running,
        alert,
        ..
    } = head;
    rsx! {
        span { class: if running { "block-icon running" } else { "block-icon" },
            Icon { kind: icon, size: 18 }
        }
        span { class: "block-title", "{title}" }
        span { class: if alert { "alert-dot on" } else { "alert-dot" }, aria_hidden: true }
        span { class: "block-summary", "{summary}" }
    }
}

/// A part of the agent's loaded details, copied only when it changes.
fn use_details<T: Clone + PartialEq + 'static>(
    agent: AgentId,
    part: fn(&AgentDetails) -> &Vec<T>,
) -> Memo<Vec<T>> {
    let phone: Phone = use_context();
    use_memo(move || {
        let state = phone.state.read();
        let details =
            |state: &AppState| Some(part(state.agents.get(&agent)?.details.loaded()?).clone());
        details(&state).unwrap_or_default()
    })
}

/// A plain number: only newer web views take a percent in `scaleX`.
fn bar_style(count: TaskCount) -> String {
    let percent = u8::try_from(count.percent()).unwrap_or(100);
    format!("transform: scaleX({})", f32::from(percent) / 100.0)
}

#[component]
fn TasksBody(agent: AgentId) -> Element {
    let tasks = use_details(agent, |details| &details.tasks);
    let tasks = tasks();
    let fill = bar_style(TaskCount::of(&tasks));
    let now: Vec<usize> = (0..tasks.len()).collect();
    let (rows, instant) = use_rows(&now);
    rsx! {
        div { class: "bar tasks-bar", aria_hidden: true,
            span { class: "bar-fill", style: fill }
        }
        div { role: "list",
            for row in rows {
                TaskRow { key: "{row}", task: tasks.get(row).cloned(), instant }
            }
        }
    }
}

#[component]
fn TaskRow(task: Option<TaskListItem>, instant: bool) -> Element {
    let instant = use_hook(|| instant);
    let Some(shown) = use_presence(task) else {
        return rsx! {};
    };
    let fold = parts::fold_class(&shown, instant);
    let task = &shown.value;
    let (class, word) = task_list::class_and_word(task.status);
    let text = task_list::text(task);
    rsx! {
        div { class: fold, role: "listitem", inert: shown.leaving.then_some(true),
            div { class: "fold-clip",
                div { class,
                    span { class: "task-mark",
                        if task.status == TaskStatus::Completed {
                            Icon { kind: IconKind::Check, size: 15 }
                        } else {
                            span { class: "task-dot", aria_hidden: true }
                        }
                    }
                    span { class: "task-content",
                        "{text}"
                        span { class: "visually-hidden", ", {word}" }
                    }
                }
            }
        }
    }
}

#[component]
fn RunningBody(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    let tasks = use_details(agent, |details| &details.background_tasks);
    let unfolded = use_memo(move || {
        let state = phone.state.read();
        state.ui.finished_tasks_unfolded.contains(&agent)
    });
    let has_map = use_memo(move || map_view::has_map(&phone.state.read(), agent));
    let unfolded = unfolded();
    let drawn_unfolded = use_hook(|| unfolded);
    let rows = BackgroundRows::new(tasks());
    let label = rows.fold_label(unfolded);
    rsx! {
        WorkRows { agent, tasks: rows.running }
        Fold { open: unfolded, instant: drawn_unfolded,
            WorkRows { agent, tasks: rows.finished }
        }
        if label.is_some() || has_map() {
            div { class: "block-foot",
                if let Some(label) = label {
                    Button {
                        kind: ButtonKind::Quiet,
                        onclick: move |()| phone.update(|state, _| state.ui.toggle_finished_tasks(agent)),
                        "{label}"
                    }
                }
                if has_map() {
                    span { class: "open-map appear",
                        Button {
                            kind: ButtonKind::Quiet,
                            onclick: move |()| phone.update(|state, own| own.open_map(state, agent)),
                            Icon { kind: IconKind::Map, size: 17 }
                            "{agent_map::TITLE}"
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn WorkRows(agent: AgentId, tasks: Vec<BackgroundTask>) -> Element {
    let now: Vec<BackgroundTaskId> = tasks.iter().map(|task| task.id.clone()).collect();
    let (rows, instant) = use_rows(&now);
    let drawn = use_growing(rows.len(), FIRST_ROWS, MORE_ROWS);
    rsx! {
        div { role: "list",
            for id in rows.into_iter().take(drawn) {
                WorkRow {
                    key: "{id.as_str()}",
                    agent,
                    task: tasks.iter().find(|task| task.id == id).cloned(),
                    instant,
                }
            }
        }
    }
}

/// A subagent or a command that runs, or ran, in the background.
#[component]
fn WorkRow(agent: AgentId, task: Option<BackgroundTask>, instant: bool) -> Element {
    let phone: Phone = use_context();
    let can_stop =
        use_memo(move || !harnesses::agent_lacks(&phone.state.read(), agent, Capability::StopTask));
    let instant = use_hook(|| instant);
    let Some(shown) = use_presence(task) else {
        return rsx! {};
    };
    let fold = parts::fold_class(&shown, instant);
    let task = shown.value;
    let status = background_tasks::status_class(task.status);
    let icon = match task.kind {
        BackgroundTaskKind::Agent => IconKind::Person,
        BackgroundTaskKind::Command => IconKind::Terminal,
    };
    let running = task.status == BackgroundTaskStatus::Running;
    rsx! {
        div { class: fold, role: "listitem", inert: shown.leaving.then_some(true),
            div { class: "fold-clip",
                div { class: "background-task {status}",
                    span { class: "task-icon", Icon { kind: icon, size: 17 } }
                    span { class: "task-text",
                        span { class: "ellipsis task-description", title: "{task.description}", "{task.description}" }
                        span { class: "task-meta",
                            span { class: "task-state-dot", aria_hidden: true }
                            WorkMeta { task: task.clone() }
                        }
                    }
                    if running && can_stop() {
                        StopWork { agent, id: task.id.clone(), label: background_tasks::stop_label(&task) }
                    }
                }
            }
        }
    }
}

/// "5 tool calls, 2 min 41 s", which follows the clock while the task runs.
#[component]
fn WorkMeta(task: BackgroundTask) -> Element {
    let Clock(now) = use_context();
    let meta = use_memo(use_reactive!(|task| background_tasks::task_meta(
        &task,
        now()
    )));
    rsx! {
        span { class: "ellipsis", "{meta}" }
    }
}

#[component]
fn StopWork(agent: AgentId, id: BackgroundTaskId, label: String) -> Element {
    let (asked, stop) = use_task_stop(agent);
    rsx! {
        button {
            class: "task-stop",
            r#type: "button",
            aria_label: "{label}",
            disabled: asked,
            onclick: move |_| stop.call(id.clone()),
            span { class: "stop-square", aria_hidden: true }
        }
    }
}

/// The messages sent, oldest first, then those Claude has not read yet.
#[component]
fn MessagesBody(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    let Clock(now) = use_context();
    // Parsing the messages' Markdown takes time: the rows are made again only when one comes.
    let items = use_memo(move || -> Vec<ItemId> {
        let state = phone.state.read();
        let sent = state.agents.get(&agent).into_iter();
        sent.flat_map(|entry| entry.transcript.sent_messages())
            .map(|(item, _)| item)
            .collect()
    });
    let sent = use_memo(move || {
        items.read();
        let state = phone.state.peek();
        state
            .agents
            .get(&agent)
            .map(sent_messages::rows)
            .unwrap_or_default()
    });
    let prompts = use_memo(move || blocks_view::prompts(&phone.state.read(), agent, now()));
    let mut older_shown = use_signal(|| false);
    let mut latest = sent();
    let older = latest.len().saturating_sub(LATEST_MESSAGES);
    let latest = latest.split_off(older);
    let older_label = if older_shown() {
        "Show less".to_owned()
    } else {
        format!("Show {older} older")
    };
    rsx! {
        if older > 0 {
            div { class: "block-foot",
                Button {
                    kind: ButtonKind::Quiet,
                    onclick: move |()| older_shown.toggle(),
                    "{older_label}"
                }
            }
            Fold { open: older_shown(),
                OlderMessages { agent, rows: sent.read().iter().take(older).cloned().collect::<Vec<_>>() }
            }
        }
        MessageRows { agent, sent: latest, prompts: prompts() }
    }
}

/// A row of the messages' card.
#[derive(Debug, Clone, PartialEq, Eq)]
enum MessageRow {
    Sent(SentRow),
    Prompt(PromptRow),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MessageKey {
    Sent(ItemId),
    Prompt(PromptKey),
}

impl MessageRow {
    fn key(&self) -> MessageKey {
        match self {
            Self::Sent(row) => MessageKey::Sent(row.item),
            Self::Prompt(row) => MessageKey::Prompt(row.key),
        }
    }
}

/// The latest messages sent, then those Claude has not read yet. One that Claude reads folds away
/// among these as it unfolds among the sent ones.
#[component]
fn MessageRows(agent: AgentId, sent: Vec<SentRow>, prompts: Vec<PromptRow>) -> Element {
    let sent = sent.into_iter().map(MessageRow::Sent);
    let rows: Vec<MessageRow> = sent
        .chain(prompts.into_iter().map(MessageRow::Prompt))
        .collect();
    let now: Vec<MessageKey> = rows.iter().map(MessageRow::key).collect();
    let (keys, instant) = use_rows(&now);
    rsx! {
        for key in keys {
            MessageSlot {
                key: "{key:?}",
                agent,
                row: rows.iter().find(|row| row.key() == key).cloned(),
                instant,
            }
        }
    }
}

#[component]
fn MessageSlot(agent: AgentId, row: Option<MessageRow>, instant: bool) -> Element {
    let instant = use_hook(|| instant);
    let Some(shown) = use_presence(row) else {
        return rsx! {};
    };
    let class = parts::fold_class(&shown, instant);
    rsx! {
        div { class, inert: shown.leaving.then_some(true),
            div { class: "fold-clip message-clip",
                match shown.value {
                    MessageRow::Sent(row) => rsx! { SentMessage { agent, row } },
                    MessageRow::Prompt(row) => rsx! { PromptMessage { row } },
                }
            }
        }
    }
}

#[component]
fn OlderMessages(agent: AgentId, rows: Vec<SentRow>) -> Element {
    let drawn = use_growing(rows.len(), FIRST_ROWS, MORE_ROWS);
    rsx! {
        for row in rows.into_iter().take(drawn) {
            SentMessage { key: "{row.item.get()}", agent, row }
        }
    }
}

/// A message sent, which a tap shows in the chat.
#[component]
fn SentMessage(agent: AgentId, row: SentRow) -> Element {
    let phone: Phone = use_context();
    let Clock(now) = use_context();
    let SentRow {
        item,
        text,
        sent_at,
        origin,
    } = row;
    let ago = use_memo(move || Some(format::ago(sent_at?, now())));
    rsx! {
        button {
            class: "message-row",
            r#type: "button",
            title: "{text}",
            onclick: move |_| phone.update(|state, own| own.show_message(state, agent, item)),
            MessageParts { text: text.clone(), meta: origin, time: ago() }
        }
    }
}

#[component]
fn PromptMessage(row: PromptRow) -> Element {
    rsx! {
        div { class: if row.failed { "message-row failed" } else { "message-row waiting" }, title: "{row.text}",
            MessageParts { text: row.text.clone(), meta: row.meta, time: row.time }
        }
    }
}

#[component]
fn MessageParts(
    text: String,
    /// What the row says of the message under its text, when it is no plain message of the user's.
    meta: Option<String>,
    time: Option<String>,
) -> Element {
    rsx! {
        span { class: "message-words",
            span { class: "ellipsis", "{text}" }
            if let Some(meta) = meta {
                span { class: "ellipsis message-meta", title: "{meta}", "{meta}" }
            }
        }
        if let Some(time) = time {
            span { class: "message-when", "{time}" }
        }
    }
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::{ItemBody, TranscriptItem, UserMessage};

    use super::*;
    use crate::demo;
    use crate::phone::testing;

    #[expect(non_snake_case, reason = "a component")]
    fn FirstAgentsBlocks() -> Element {
        rsx! {
            BlocksPage { agent: demo::first_agent() }
        }
    }

    #[test]
    fn the_bar_is_scaled_by_a_plain_number() {
        let style = |done, total| bar_style(TaskCount { done, total });

        assert_eq!(style(3, 5), "transform: scaleX(0.6)");
        assert_eq!(style(0, 0), "transform: scaleX(0)");
        assert_eq!(style(4, 4), "transform: scaleX(1)");
    }

    #[test]
    fn a_long_chat_lists_its_latest_messages_alone() {
        let draws = |sent: u32| {
            let (mut state, mut own, agent) = demo::opened();
            let entry = state.agents.get_mut(&agent).unwrap();
            for id in 0..sent {
                entry.transcript.append(TranscriptItem {
                    id: ItemId::new(10_000 + id),
                    parent: None,
                    body: ItemBody::UserMessage(UserMessage {
                        text: "Go on.".to_owned(),
                        images: Vec::new(),
                        sent_at: None,
                        origin: None,
                    }),
                });
            }
            own.open_block(&mut state, agent, Block::Messages);
            testing::dom(state, own, FirstAgentsBlocks)
                .rebuild_to_vec()
                .edits
                .len()
        };

        assert_eq!(draws(100), draws(500));
        assert!(draws(1) < draws(100));
    }
}
