//! The blocks at the top right of the chat: tasks, the messages sent, background work and MCP
//! servers. Each folds to one line. Folded together, by their button or for want of room, they
//! become badges on the chat's right edge, and a click opens one as a popover. A drag of a block's
//! head, or Alt+Up and Alt+Down on it, moves it: every agent's blocks and badges follow the order.

use std::cmp::Reverse;
use std::time::{Duration, SystemTime};

use cockpit_app::format;
use cockpit_app::keymap::{Command, SPACE};
use cockpit_app::machine::MachineId;
use cockpit_app::state::actions::{self, Direction};
use cockpit_app::state::blocks_view::{self, BlocksView, ChatRoom};
use cockpit_app::state::{Block, agent_map, subagent_menu};
use cockpit_protocol::{
    AgentId, AgentStatus, BackgroundTask, BackgroundTaskId, BackgroundTaskKind,
    BackgroundTaskStatus, ItemId, TaskListItem, TaskStatus,
};
use dioxus::prelude::*;
use serde::Serialize;

use crate::connection::{Clock, Cockpit};
use crate::ui::app::SWITCHING_CLASS;
use crate::ui::chat_scroll::InView;
use crate::ui::icons::{Icon, IconKind};
use crate::ui::mcp::{McpPanel, mcp_summary};
use crate::ui::messages::MessagesBody;
use crate::ui::presence::use_agent_presence;
use crate::ui::reorder::block_id;
use crate::ui::splitter::APP_ID;
use crate::ui::stop_button::StopButton;
use crate::{bridge, local};

/// The floating blocks' box. The quotes' notes go below its cards.
pub const BLOCKS_CLASS: &str = "blocks";
/// The badges' rail, on the chat's right edge.
const BADGES_CLASS: &str = "badges";
const FOLD_BUTTON_CLASS: &str = "blocks-fold";
/// The fold button that takes input, which keeps the focus as the column and the rail trade
/// places: the leaving one goes without it.
const FOLD_BUTTON_ID: &str = "blocks-fold";

/// The chat's stage, whose width decides whether the blocks show as cards.
pub const CHAT_STAGE_ID: &str = "chat-stage";

/// The root's attribute while the blocks take the form a switch or the first measure gave them:
/// the style sheet draws that form at once.
const SETTLING_ATTRIBUTE: &str = "data-blocks-settling";

/// How long the root keeps `SETTLING_ATTRIBUTE`: past the frames the app takes to draw the new
/// form, and past its animations, which then stay finished.
const SETTLING_MS: u32 = 400;

/// Tells the app whether the chat stage is wide enough for the blocks as cards, each time that
/// changes. A change in the frame that draws another agent, or the first measure, belongs to the
/// layout the window shows at once: the root keeps `SETTLING_ATTRIBUTE` while the app draws it.
/// Message fields are serde's names for `ChatRoomSettings`.
const CHAT_ROOM_SCRIPT: &str = r#"
const settings = await dioxus.recv();
let watched = null;
let wide = null;
let settled = null;
const settle = () => {
  const root = document.documentElement;
  root.setAttribute(settings.settling_attribute, "");
  clearTimeout(settled);
  settled = setTimeout(() => root.removeAttribute(settings.settling_attribute), settings.settling_ms);
};
const sizes = new ResizeObserver(() => {
  if (watched === null) {
    return;
  }
  const now = watched.getBoundingClientRect().width >= settings.room;
  if (now !== wide) {
    const app = document.getElementById(settings.app_id);
    if (wide === null || app?.classList.contains(settings.switching_class)) {
      settle();
    }
    wide = now;
    dioxus.send(now);
  }
});
// The stage outlives the chat's changes: the script observes it again only when the window draws
// it anew.
const attach = () => {
  const stage = document.getElementById(settings.stage_id);
  if (stage === watched) {
    return;
  }
  sizes.disconnect();
  watched = stage;
  if (stage !== null) {
    sizes.observe(stage);
  }
};
new MutationObserver(attach).observe(document.body, { childList: true, subtree: true });
attach();
"#;

#[derive(Serialize)]
struct ChatRoomSettings {
    stage_id: &'static str,
    room: u16,
    app_id: &'static str,
    switching_class: &'static str,
    settling_attribute: &'static str,
    settling_ms: u32,
}

impl ChatRoomSettings {
    fn new() -> Self {
        Self {
            stage_id: CHAT_STAGE_ID,
            room: blocks_view::CARDS_ROOM,
            app_id: APP_ID,
            switching_class: SWITCHING_CLASS,
            settling_attribute: SETTLING_ATTRIBUTE,
            settling_ms: SETTLING_MS,
        }
    }
}

/// Starts the page's measure of the chat for the window's life.
pub fn use_chat_room(cockpit: Cockpit) {
    use_hook(|| {
        let mut script = document::eval(CHAT_ROOM_SCRIPT);
        if let Err(error) = script.send(ChatRoomSettings::new()) {
            tracing::warn!("cannot start the script that measures the chat: {error}");
        }
        spawn(async move {
            loop {
                match script.recv::<bool>().await {
                    Ok(wide) => {
                        let room = if wide {
                            ChatRoom::ForCards
                        } else {
                            ChatRoom::TooNarrow
                        };
                        cockpit.update(|state| blocks_view::set_chat_room(state, room));
                    }
                    Err(error) => {
                        tracing::warn!("the script that measures the chat stopped: {error}");
                        return;
                    }
                }
            }
        });
    });
}
pub const BLOCK_CARD_CLASS: &str = "block-card";

/// The rows of its list a card keeps in sight when a short window shrinks it: its list marked
/// `data-kept-rows` shrinks and scrolls, and the rest of the card keeps its size.
pub const KEPT_ROWS: usize = 2;

/// Keeps each marked list at least as tall as its first rows, and its card as tall as the card
/// with the list at that height. The rows' heights depend on the width and on wrapping, which only
/// the page knows. Message fields are serde's names for `KeptRowsSettings`.
const KEPT_ROWS_SCRIPT: &str = r#"
const settings = await dioxus.recv();
if (!window.agentsCockpitKeptRows) {
  window.agentsCockpitKeptRows = true;
  const px = (value) => `${Math.ceil(value)}px`;
  const cardOf = (list) => list.closest(`.${settings.card_class}`);
  const keptRows = (list) => Array.from(list.children).slice(0, Number(list.getAttribute(settings.attribute)));
  const marked = () => {
    const blocks = document.getElementById(settings.blocks_id);
    return blocks === null ? [] : Array.from(blocks.querySelectorAll(`[${settings.attribute}]`))
      .filter((list) => cardOf(list) !== null);
  };
  // The height `parent` takes around `children` stacked in a column, `inner` among them counted
  // `innerHeight` tall. It adds up the parts: a shrunk card's height and overflow fall short.
  const columnHeight = (parent, children, inner = null, innerHeight = 0) => {
    const style = getComputedStyle(parent);
    const edges = ["paddingTop", "paddingBottom", "borderTopWidth", "borderBottomWidth"]
      .reduce((sum, edge) => sum + parseFloat(style[edge]), 0);
    const gap = parseFloat(style.rowGap) || 0;
    return children.reduce((sum, child) => sum + (child === inner ? innerHeight : child.getBoundingClientRect().height), edges)
      + gap * Math.max(0, children.length - 1);
  };
  // The cards with a least height, which they lose with their list.
  const sized = new Set();
  const measure = (list) => {
    const card = cardOf(list);
    const kept = Math.ceil(columnHeight(list, keptRows(list)));
    let height = kept;
    for (let element = list; element !== card; element = element.parentElement) {
      const parent = element.parentElement;
      height = columnHeight(parent, Array.from(parent.children), element, height);
    }
    const listMin = px(kept);
    const cardMin = px(height);
    if (list.style.minHeight !== listMin) {
      list.style.minHeight = listMin;
    }
    if (card.style.minHeight !== cardMin) {
      card.style.minHeight = cardMin;
    }
    sized.add(card);
  };
  const sizes = new ResizeObserver(() => marked().forEach(measure));
  let watched = [];
  // The chat changes the page at every streamed word. Observing an element measures it once, so
  // the script observes the elements again only when they change.
  const attach = () => {
    const lists = marked();
    const cards = lists.map(cardOf);
    sized.forEach((card) => {
      if (!cards.includes(card)) {
        card.style.minHeight = "";
        sized.delete(card);
      }
    });
    const next = lists.flatMap((list) => {
      const measured = keptRows(list);
      for (let element = list; element !== cardOf(list); element = element.parentElement) {
        measured.push(...element.parentElement.children);
      }
      return measured;
    });
    if (next.length === watched.length && next.every((element, index) => element === watched[index])) {
      return;
    }
    sizes.disconnect();
    next.forEach((element) => sizes.observe(element));
    watched = next;
  };
  new MutationObserver(attach).observe(document.body, { childList: true, subtree: true });
  attach();
}
"#;

#[derive(Serialize)]
struct KeptRowsSettings {
    attribute: &'static str,
    blocks_id: &'static str,
    card_class: &'static str,
}

fn start_kept_rows_script() {
    let script = document::eval(KEPT_ROWS_SCRIPT);
    let settings = KeptRowsSettings {
        attribute: KEPT_ROWS_ATTRIBUTE,
        blocks_id: BLOCKS_LIST_ID,
        card_class: BLOCK_CARD_CLASS,
    };
    if let Err(error) = script.send(settings) {
        tracing::warn!("cannot start the script that keeps the blocks' first rows: {error}");
    }
}

/// The attribute that marks a card's list, whose value is how many of its rows the card keeps.
pub const KEPT_ROWS_ATTRIBUTE: &str = "data-kept-rows";

/// The keyed wrapper of a card or a badge, which leaves the layout to them.
const BLOCK_SLOT_CLASS: &str = "block-slot";

/// The floating blocks' box, which the drag script finds the cards in.
pub const BLOCKS_LIST_ID: &str = "floating-blocks";

/// A block's head: a click folds the block, a drag moves it.
pub const BLOCK_HEAD_CLASS: &str = "block-head";

/// The id of `block`'s head, which keeps the focus as Alt+Up and Alt+Down move the block.
fn block_head_id(block: Block) -> String {
    format!("{}-head", block_id(block))
}

#[component]
pub fn FloatingBlocks(in_view: Signal<Option<InView>>) -> Element {
    let cockpit: Cockpit = use_context();
    use_hook(start_kept_rows_script);
    let state = cockpit.state.read();
    // The cards' column and the badges' rail fade in and out as the blocks fold and unfold. A
    // switch draws the other agent's at once.
    let selected = state.ui.selected;
    let view = selected.map(|agent| blocks_view::view(&state, agent));
    let as_cards = selected.filter(|_| view == Some(BlocksView::Cards));
    let as_badges = selected.filter(|_| view.is_some_and(BlocksView::shows_badges));
    let column = use_agent_presence(selected, as_cards);
    let rail = use_agent_presence(selected, as_badges);
    let Some(entry) = state.selected() else {
        return rsx! {};
    };
    let agent = entry.id();
    let details = entry.details.loaded().cloned().unwrap_or_default();
    let view = blocks_view::view(&state, agent);
    let badge_mode = view.shows_badges();
    let badge = state.ui.badge;
    let open_blocks = state.ui.open_blocks.clone();
    let finished_rows = if state.ui.finished_tasks_unfolded.contains(&agent) {
        FinishedRows::All
    } else {
        FinishedRows::Hidden
    };
    let alive = entry.summary.status != AgentStatus::Exited;
    let known = state
        .machines
        .get(MachineId::of(agent))
        .unwrap_or(local::this(&state));
    let hidden = known.settings.hidden_mcp_servers.clone();
    let mcp_view = state.ui.mcp.clone();
    let machine = known.daemon.machine.clone();
    let tasks = details.tasks;
    let background = details.background_tasks;
    let subagent_tasks: Vec<SubagentTask> = details
        .subagents
        .iter()
        .filter_map(|subagent| {
            Some(SubagentTask {
                task: subagent.task.clone()?,
                item: subagent.item,
            })
        })
        .collect();
    let servers = details.mcp_servers;
    let waiting = details.waiting_prompts;
    let scheduled = details.scheduled_prompts;
    let folder = entry.summary.folder.clone();
    let sent = entry.transcript.sent_messages().count();
    let messages_summary = format!("{sent} sent");
    let mut messages_label = match waiting.len() {
        0 => messages_summary.clone(),
        count => format!("{messages_summary}, {count} not read yet"),
    };
    if !scheduled.is_empty() {
        messages_label = format!("{messages_label}, {} to send later", scheduled.len());
    }
    let done = tasks
        .iter()
        .filter(|task| task.status == TaskStatus::Completed)
        .count();
    let tasks_summary = format!("{done} of {}", tasks.len());
    let tasks_badge = format!("{done}/{}", tasks.len());
    let background_head = BackgroundHead::new(&background);
    let (mcp_alert, mcp_text) = mcp_summary(alive, &servers, &hidden);
    let has_messages = sent > 0 || !waiting.is_empty() || !scheduled.is_empty();
    let has_content = |block: &Block| match block {
        Block::Tasks => !tasks.is_empty(),
        Block::Messages => has_messages,
        Block::Running => !background.is_empty(),
        Block::Mcp => true,
    };
    // A card shows unfolded in the column, or alone as its badge's popover.
    let is_open = |block: Block, from_badge: bool| {
        if from_badge {
            badge == Some(block)
        } else {
            open_blocks.contains(&block)
        }
    };
    // The blocks with something to show, in order: the column's cards and the rail's badges. Each
    // loop item has one keyed root, so that a move keeps every card's state.
    let shown: Vec<Block> = state
        .prefs
        .blocks
        .order()
        .into_iter()
        .filter(has_content)
        .collect();
    let mut boxes = Vec::new();
    if let Some(column) = column {
        boxes.push(CardBox {
            key: format!("column-{}", column.opening),
            id: (!column.leaving).then_some(BLOCKS_LIST_ID),
            class: column.class(BLOCKS_CLASS),
            leaving: column.leaving,
            cards: shown.clone(),
            from_badge: false,
            fold_button: true,
        });
    }
    if badge_mode {
        let opened: Vec<Block> = shown
            .iter()
            .copied()
            .filter(|block| badge == Some(*block))
            .collect();
        boxes.push(CardBox {
            key: "badge".to_owned(),
            id: Some(BLOCKS_LIST_ID),
            class: format!("{BLOCKS_CLASS} beside-badges"),
            leaving: false,
            cards: opened,
            from_badge: true,
            fold_button: false,
        });
    }
    rsx! {
        for card_box in boxes {
            div {
                key: "{card_box.key}",
                id: card_box.id,
                class: "{card_box.class}",
                inert: card_box.leaving.then_some(true),
                if card_box.fold_button {
                    div { class: "blocks-fold-row",
                        FoldButton { view, live: !card_box.leaving }
                    }
                }
                for block in card_box.cards.clone() {
                div { key: "{block:?}", class: BLOCK_SLOT_CLASS,
                if block == Block::Tasks {
                    BlockCard {
                        agent,
                        block: Block::Tasks,
                        title: "Tasks",
                        icon: IconKind::Tasks,
                        running: false,
                        summary: tasks_summary.clone(),
                        alert: false,
                        open: is_open(Block::Tasks, card_box.from_badge),
                        badge_mode: card_box.from_badge,
                        wide: false,
                        shown: card_box.cards.clone(),
                        TasksBody { tasks: tasks.clone() }
                    }
                }
                if block == Block::Messages {
                    BlockCard {
                        agent,
                        block: Block::Messages,
                        title: "Messages",
                        icon: IconKind::Message,
                        running: false,
                        summary: messages_summary.clone(),
                        alert: false,
                        open: is_open(Block::Messages, card_box.from_badge),
                        badge_mode: card_box.from_badge,
                        wide: false,
                        shown: card_box.cards.clone(),
                        MessagesBody { agent, folder: folder.clone(), waiting: waiting.clone(), scheduled: scheduled.clone(), in_view }
                    }
                }
                if block == Block::Running {
                    BlockCard {
                        agent,
                        block: Block::Running,
                        title: background_head.title,
                        icon: background_head.icon(),
                        running: background_head.running,
                        summary: background_head.summary.clone(),
                        alert: false,
                        open: is_open(Block::Running, card_box.from_badge),
                        badge_mode: card_box.from_badge,
                        wide: false,
                        shown: card_box.cards.clone(),
                        RunningBody { agent, tasks: background.clone(), finished_rows, subagent_tasks: subagent_tasks.clone() }
                    }
                }
                if block == Block::Mcp {
                    BlockCard {
                        agent,
                        block: Block::Mcp,
                        title: "MCP servers",
                        icon: IconKind::Plug,
                        running: false,
                        summary: mcp_text.clone(),
                        alert: mcp_alert,
                        open: is_open(Block::Mcp, card_box.from_badge),
                        badge_mode: card_box.from_badge,
                        wide: is_open(Block::Mcp, card_box.from_badge) && mcp_view.detail.is_some(),
                        shown: card_box.cards.clone(),
                        McpPanel { agent, alive, servers: servers.clone(), hidden: hidden.clone(), view: mcp_view.clone(), machine: machine.clone() }
                    }
                }
                }
                }
            }
        }
        if let Some(rail) = rail {
            div {
                key: "rail-{rail.opening}",
                class: rail.class(BADGES_CLASS),
                inert: rail.leaving.then_some(true),
                role: "toolbar",
                aria_label: "Agent activity",
                aria_orientation: "vertical",
                FoldButton { view, live: !rail.leaving }
                for block in shown.clone() {
                div { key: "{block:?}", class: BLOCK_SLOT_CLASS,
                if block == Block::Tasks {
                    Badge { agent, block: Block::Tasks, pressed: badge == Some(Block::Tasks), icon: IconKind::Tasks, running: false, text: tasks_badge.clone(), label: "Tasks, {tasks_summary} done", alert: false }
                }
                if block == Block::Messages {
                    Badge { agent, block: Block::Messages, pressed: badge == Some(Block::Messages), icon: IconKind::Message, running: false, text: sent.to_string(), label: "Messages, {messages_label}", alert: false }
                }
                if block == Block::Running {
                    Badge { agent, block: Block::Running, pressed: badge == Some(Block::Running), icon: background_head.icon(), running: background_head.running, text: background_head.badge.clone(), label: "{background_head.label}, {background_head.summary}", alert: false }
                }
                if block == Block::Mcp {
                    Badge { agent, block: Block::Mcp, pressed: badge == Some(Block::Mcp), icon: IconKind::Plug, running: false, text: "MCP", label: "MCP servers, {mcp_text}", alert: mcp_alert }
                }
                }
                }
            }
        }
    }
}

/// A box of cards at the chat's top right: the column of cards, the column leaving as the blocks
/// fold, or the card a badge opened.
struct CardBox {
    key: String,
    id: Option<&'static str>,
    class: String,
    leaving: bool,
    cards: Vec<Block>,
    /// The card is its badge's popover: it shows alone, and closes rather than folds.
    from_badge: bool,
    fold_button: bool,
}

/// The button at the top of the cards' column and of the badges' rail: folds the blocks into
/// badges, or unfolds them. While the chat has no room for the cards, it shows dimmed and does
/// nothing.
#[component]
fn FoldButton(
    view: BlocksView,
    /// Not in a leaving column or rail: it holds the id the focus goes back to.
    live: bool,
) -> Element {
    let cockpit: Cockpit = use_context();
    // Pressed with a key, the button hands the focus to the one that takes its place. Pressed
    // with the pointer, it does not: a focus given by a script would draw the keyboard's ring.
    let mut by_key = use_hook(|| CopyValue::new(false));
    let shortcut = cockpit.state.read().prefs.keys.shown(Command::Blocks);
    let (icon, label, title) = match view {
        BlocksView::Cards => (
            IconKind::PanelRightClose,
            "Fold the blocks into badges",
            format!("Fold the blocks into badges ({shortcut})"),
        ),
        BlocksView::Folded => (
            IconKind::PanelRightOpen,
            "Show the blocks",
            format!("Show the blocks ({shortcut})"),
        ),
        BlocksView::BesideFileView => (
            IconKind::PanelRightOpen,
            "Show the blocks",
            "The file view takes the blocks' room: open a badge, or close the file view".to_owned(),
        ),
        BlocksView::TooNarrow => (
            IconKind::PanelRightOpen,
            "Show the blocks",
            "The chat is too narrow for the blocks: widen it, or open a badge".to_owned(),
        ),
    };
    rsx! {
        button {
            id: live.then_some(FOLD_BUTTON_ID),
            class: FOLD_BUTTON_CLASS,
            aria_label: label,
            aria_disabled: view.squeezed(),
            title: "{title}",
            onpointerdown: move |_| by_key.set(false),
            onkeydown: move |event| {
                by_key.set(match event.key() {
                    Key::Enter => true,
                    Key::Character(typed) => typed == SPACE,
                    _ => false,
                });
            },
            onclick: move |_| {
                cockpit.update(blocks_view::toggle);
                // The button pressed leaves with its column or rail.
                if by_key() && !view.squeezed() {
                    bridge::keep_focus(FOLD_BUTTON_ID.to_owned());
                }
            },
            Icon { kind: icon, size: 14 }
        }
    }
}

/// The head of the background block and its badge: the spinner and "Running" only while a task
/// runs.
#[derive(Debug)]
struct BackgroundHead {
    running: bool,
    title: &'static str,
    /// The badge's tooltip, before the summary.
    label: &'static str,
    summary: String,
    badge: String,
}

impl BackgroundHead {
    fn new(tasks: &[BackgroundTask]) -> Self {
        let count = |status: BackgroundTaskStatus| {
            tasks.iter().filter(|task| task.status == status).count()
        };
        let running = count(BackgroundTaskStatus::Running);
        if running > 0 {
            return Self {
                running: true,
                title: "Running",
                label: "Running in the background",
                summary: format!("{running} running"),
                badge: running.to_string(),
            };
        }
        let ended = [
            (BackgroundTaskStatus::Done, "done"),
            (BackgroundTaskStatus::Failed, "failed"),
            (BackgroundTaskStatus::Stopped, "stopped"),
        ];
        let counts: Vec<String> = ended
            .into_iter()
            .map(|(status, word)| (count(status), word))
            .filter(|(number, _)| *number > 0)
            .map(|(number, word)| format!("{number} {word}"))
            .collect();
        Self {
            running: false,
            title: "Background",
            label: "Background tasks",
            summary: counts.join(", "),
            badge: tasks.len().to_string(),
        }
    }

    fn icon(&self) -> IconKind {
        if self.running {
            IconKind::Running
        } else {
            IconKind::Circle
        }
    }
}

#[component]
fn BlockCard(
    agent: AgentId,
    block: Block,
    title: String,
    icon: IconKind,
    /// Shows the icon in the color of work in progress.
    running: bool,
    summary: String,
    alert: bool,
    open: bool,
    badge_mode: bool,
    wide: bool,
    /// The blocks this agent shows, in order, which Alt+Up and Alt+Down move past.
    shown: Vec<Block>,
    children: Element,
) -> Element {
    let cockpit: Cockpit = use_context();
    let mut class = vec![BLOCK_CARD_CLASS];
    if wide {
        class.push("wide");
    }
    if running {
        class.push("running-block");
    }
    rsx! {
        section { id: block_id(block), class: class.join(" "), aria_label: "{title}",
            button {
                id: block_head_id(block),
                class: BLOCK_HEAD_CLASS,
                aria_expanded: open,
                title: "Drag, or Alt+Up and Alt+Down, to move the block",
                // Alt+Up and Alt+Down move the block here, not the selected agent. A badge's card
                // shows alone, with nothing to move past.
                "data-own-moves": (!badge_mode).then_some(true),
                onclick: move |_| cockpit.change(|state| actions::toggle_block(state, agent, block)),
                onkeydown: move |event| {
                    let modifiers = event.modifiers();
                    if !modifiers.alt() || modifiers.ctrl() || modifiers.shift() || modifiers.meta() {
                        return;
                    }
                    let direction = match event.key() {
                        Key::ArrowUp => Direction::Up,
                        Key::ArrowDown => Direction::Down,
                        _ => return,
                    };
                    event.prevent_default();
                    cockpit.update(|state| actions::step_block(state, block, direction, &shown));
                    bridge::keep_focus(block_head_id(block));
                },
                span { class: "block-icon", Icon { kind: icon, size: 14 } }
                span { class: "block-title", "{title}" }
                if alert {
                    span { class: "alert-dot", aria_hidden: true }
                }
                span { class: "block-summary", "{summary}" }
                if badge_mode {
                    Icon { kind: IconKind::Close, size: 12 }
                } else {
                    span { class: if open { "chevron open" } else { "chevron" }, Icon { kind: IconKind::ChevronRight, size: 12 } }
                }
            }
            if open {
                div { class: "block-body", {children} }
            }
        }
    }
}

#[component]
fn Badge(
    agent: AgentId,
    block: Block,
    pressed: bool,
    icon: IconKind,
    running: bool,
    text: String,
    label: String,
    alert: bool,
) -> Element {
    let cockpit: Cockpit = use_context();
    rsx! {
        button {
            class: if pressed { "badge pressed" } else { "badge" },
            aria_pressed: pressed,
            aria_label: "{label}",
            title: "{label}",
            onclick: move |_| cockpit.change(|state| actions::toggle_block(state, agent, block)),
            span { class: if running { "badge-icon running" } else { "badge-icon" }, Icon { kind: icon, size: 14 } }
            span { class: "badge-text", "{text}" }
            if alert {
                span { class: "alert-dot badge-alert", aria_hidden: true }
            }
        }
    }
}

#[component]
fn TasksBody(tasks: Vec<TaskListItem>) -> Element {
    let done = tasks
        .iter()
        .filter(|task| task.status == TaskStatus::Completed)
        .count();
    let percent = done * 100 / tasks.len().max(1);
    rsx! {
        div { class: "bar small", div { class: "bar-fill done", style: "width: {percent}%" } }
        div { class: "task-list", role: "list", "data-kept-rows": KEPT_ROWS,
            for (index, task) in tasks.into_iter().enumerate() {
                {
                    let (class, words) = match task.status {
                        TaskStatus::Completed => ("task done", "done"),
                        TaskStatus::InProgress => ("task doing", "in progress"),
                        TaskStatus::Pending => ("task todo", "not started"),
                    };
                    let text = if task.status == TaskStatus::InProgress && !task.active_form.is_empty() {
                        task.active_form.clone()
                    } else {
                        task.content.clone()
                    };
                    rsx! {
                        div { key: "{index}", class, role: "listitem",
                            if task.status == TaskStatus::Completed {
                                span { class: "task-mark", Icon { kind: IconKind::Check, size: 14 } }
                            } else {
                                span { class: "task-mark", span { class: "task-dot" } }
                            }
                            span { class: "task-content",
                                "{text}"
                                span { class: "visually-hidden", ", {words}" }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Which finished background tasks the block lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FinishedRows {
    /// None: the block lists the running tasks alone, until "Show finished".
    Hidden,
    All,
}

/// The background block's rows: every running task in the order they started, then the finished
/// ones, the latest to end first.
#[derive(Debug)]
struct BackgroundRows {
    tasks: Vec<BackgroundTask>,
    /// The finished tasks left out.
    hidden: usize,
    /// Finished tasks exist: the block offers to fold or unfold them.
    foldable: bool,
}

impl BackgroundRows {
    fn new(tasks: Vec<BackgroundTask>, finished_rows: FinishedRows) -> Self {
        let (mut running, mut finished): (Vec<BackgroundTask>, Vec<BackgroundTask>) = tasks
            .into_iter()
            .partition(|task| task.status == BackgroundTaskStatus::Running);
        running.sort_by_key(|task| task.started_at);
        finished.sort_by_key(|task| Reverse(task.ended_at.unwrap_or(task.started_at)));
        let foldable = !finished.is_empty();
        let hidden = match finished_rows {
            FinishedRows::Hidden => finished.len(),
            FinishedRows::All => {
                running.extend(finished);
                0
            }
        };
        Self {
            tasks: running,
            hidden,
            foldable,
        }
    }
}

fn elapsed(task: &BackgroundTask, now: SystemTime) -> Option<Duration> {
    let end = match task.ended_at {
        Some(ended) => ended.to_system_time()?,
        None => now,
    };
    let start = task.started_at.to_system_time()?;
    // The daemon's clock may run ahead of the laptop's: a task that starts later than now has
    // just started.
    Some(end.duration_since(start).unwrap_or(Duration::ZERO))
}

fn task_meta(task: &BackgroundTask, now: SystemTime) -> String {
    let time = elapsed(task, now)
        .map(|duration| format::duration(Duration::from_secs(duration.as_secs())))
        .unwrap_or_default();
    let calls = format::count(
        usize::try_from(task.tool_calls).unwrap_or(usize::MAX),
        "tool call",
        "tool calls",
    );
    match (task.status, task.kind) {
        (BackgroundTaskStatus::Running, BackgroundTaskKind::Agent) => format!("{calls}, {time}"),
        (BackgroundTaskStatus::Running, BackgroundTaskKind::Command) => format!("running, {time}"),
        (BackgroundTaskStatus::Stopped, _) => "Stopped".to_owned(),
        (BackgroundTaskStatus::Done, _) => format!("Done in {time}"),
        (BackgroundTaskStatus::Failed, _) => format!("Failed after {time}"),
    }
}

/// A task row's tooltip: its whole description, which the row cuts, then its state, and what a
/// click does when the row opens the agent map.
fn task_title(description: &str, meta: &str, opens_map: bool) -> String {
    let state = format::sentence(meta);
    if opens_map {
        format!("{description}\n{state} Click to show it in the agent map.")
    } else {
        format!("{description}\n{state}")
    }
}

/// A subagent's background task.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SubagentTask {
    task: BackgroundTaskId,
    /// The subagent's item.
    item: ItemId,
}

#[component]
fn RunningBody(
    agent: AgentId,
    tasks: Vec<BackgroundTask>,
    finished_rows: FinishedRows,
    /// The subagents' tasks, which the map opens on.
    subagent_tasks: Vec<SubagentTask>,
) -> Element {
    let cockpit: Cockpit = use_context();
    let Clock(now) = use_context::<Clock>();
    let now = now();
    let BackgroundRows {
        tasks,
        hidden,
        foldable,
    } = BackgroundRows::new(tasks, finished_rows);
    let fold_text = if hidden > 0 {
        format!("Show {hidden} finished")
    } else {
        "Show less".to_owned()
    };
    let map_keys = cockpit.state.read().prefs.keys.shown(Command::AgentMap);
    rsx! {
        div { class: "running-list scroll", "data-kept-rows": KEPT_ROWS,
            for task in tasks {
                {
                    let meta = task_meta(&task, now);
                    let running = task.status == BackgroundTaskStatus::Running;
                    let state_class = match task.status {
                        BackgroundTaskStatus::Running => "background-task running",
                        BackgroundTaskStatus::Stopped => "background-task stopped",
                        BackgroundTaskStatus::Done => "background-task done",
                        BackgroundTaskStatus::Failed => "background-task failed",
                    };
                    let icon = match task.kind {
                        BackgroundTaskKind::Agent => IconKind::Person,
                        BackgroundTaskKind::Command => IconKind::Terminal,
                    };
                    let stop_label = format!("Stop: {}", task.description);
                    let id = task.id.clone();
                    let subagent = subagent_tasks
                        .iter()
                        .find(|subagent_task| subagent_task.task == task.id)
                        .map(|subagent_task| subagent_task.item);
                    rsx! {
                        div {
                            key: "{task.id.as_str()}",
                            class: if subagent.is_some() { format!("{state_class} opens") } else { state_class.to_owned() },
                            title: task_title(&task.description, &meta, subagent.is_some()),
                            onclick: move |_| {
                                if let Some(item) = subagent {
                                    cockpit.update(|state| agent_map::open_on(state, agent, item));
                                }
                            },
                            oncontextmenu: move |event: MouseEvent| {
                                let Some(item) = subagent else {
                                    return;
                                };
                                event.prevent_default();
                                let point = event.client_coordinates();
                                // Whole pixels are enough to place a menu.
                                #[expect(clippy::cast_possible_truncation, reason = "a window's pixels fit in i32")]
                                let (x, y) = (point.x.round() as i32, point.y.round() as i32);
                                cockpit.update(|state| subagent_menu::open_in_block(state, agent, item, x, y));
                            },
                            span { class: "task-icon", Icon { kind: icon, size: 14 } }
                            span { class: "task-text",
                                match subagent {
                                    Some(_) => rsx! {
                                        // Enter and Space click the button, and the row takes the click.
                                        button {
                                            class: "task-description task-link",
                                            "aria-description": "Shows it in the agent map",
                                            "{task.description}"
                                        }
                                    },
                                    None => rsx! {
                                        span { class: "task-description", "{task.description}" }
                                    },
                                }
                                span { class: "task-meta",
                                    span { class: "task-state-dot", aria_hidden: true }
                                    "{meta}"
                                }
                            }
                            if running {
                                StopButton {
                                    title: "{stop_label}",
                                    onclick: move |event: MouseEvent| {
                                        // The row under it opens the agent map.
                                        event.stop_propagation();
                                        let id = id.clone();
                                        cockpit.change(|_| actions::stop_task(agent, id));
                                    },
                                }
                            }
                        }
                    }
                }
            }
        }
        div { class: "running-foot",
            if foldable {
                button {
                    class: "running-fold",
                    aria_expanded: hidden == 0,
                    onclick: move |_| cockpit.update(|state| state.ui.toggle_finished_tasks(agent)),
                    "{fold_text}"
                }
            }
            span { class: "spacer" }
            button {
                class: "running-fold map-link",
                title: "Open the agent map ({map_keys})",
                onclick: move |_| cockpit.update(|state| agent_map::open_on_agent(state, agent)),
                Icon { kind: IconKind::Map, size: 13 }
                "Agent map"
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::{BackgroundTaskId, Timestamp};
    use serde_json::json;

    use super::*;

    #[test]
    fn a_task_tooltip_gives_the_whole_description_then_the_state() {
        let subagent = task_title(
            "Run the network loss simulation against the staging relay",
            "5 tool calls, 2 min 41 s",
            true,
        );
        let command = task_title("cargo test -p calc-stream", "running, 48 s", false);

        assert_eq!(
            subagent,
            "Run the network loss simulation against the staging relay\n5 tool calls, 2 min 41 s. Click to show it in the agent map."
        );
        assert_eq!(command, "cargo test -p calc-stream\nRunning, 48 s.");
    }

    fn task(status: BackgroundTaskStatus, kind: BackgroundTaskKind) -> BackgroundTask {
        BackgroundTask {
            id: BackgroundTaskId::new("task-1".to_owned()),
            kind,
            description: "Review the parser".to_owned(),
            status,
            started_at: Timestamp::from_unix_millis(1_000_000),
            ended_at: None,
            tool_calls: 5,
            call: None,
        }
    }

    #[test]
    fn running_tasks_count_their_time_and_ended_ones_stop_counting() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_041);
        let agent = task(BackgroundTaskStatus::Running, BackgroundTaskKind::Agent);
        let command = task(BackgroundTaskStatus::Running, BackgroundTaskKind::Command);
        let mut done = task(BackgroundTaskStatus::Done, BackgroundTaskKind::Command);
        done.ended_at = Some(Timestamp::from_unix_millis(1_012_000));

        assert_eq!(task_meta(&agent, now), "5 tool calls, 41 s");
        assert_eq!(task_meta(&command, now), "running, 41 s");
        assert_eq!(task_meta(&done, now), "Done in 12 s");
    }

    #[test]
    fn a_task_started_by_a_clock_ahead_of_the_laptops_reads_zero_seconds() {
        let behind = SystemTime::UNIX_EPOCH + Duration::from_secs(997);
        let command = task(BackgroundTaskStatus::Running, BackgroundTaskKind::Command);

        assert_eq!(task_meta(&command, behind), "running, 0 s");
    }

    /// A task started and ended that many seconds after the epoch; `ended` is `None` while it runs.
    fn timed(
        id: &str,
        status: BackgroundTaskStatus,
        started: u64,
        ended: Option<u64>,
    ) -> BackgroundTask {
        BackgroundTask {
            id: BackgroundTaskId::new(id.to_owned()),
            started_at: Timestamp::from_unix_millis(started * 1_000),
            ended_at: ended.map(|ended| Timestamp::from_unix_millis(ended * 1_000)),
            ..task(status, BackgroundTaskKind::Agent)
        }
    }

    fn ids(rows: &BackgroundRows) -> Vec<&str> {
        rows.tasks.iter().map(|task| task.id.as_str()).collect()
    }

    #[test]
    fn running_tasks_come_first_as_they_started_then_the_latest_finished() {
        use BackgroundTaskStatus::{Done, Running, Stopped};
        // In the daemon's order: the order the tasks started.
        let tasks = vec![
            timed("early-done", Done, 10, Some(90)),
            timed("first-running", Running, 20, None),
            timed("late-done", Done, 30, Some(40)),
            timed("stopped", Stopped, 50, Some(60)),
            timed("second-running", Running, 70, None),
        ];

        let rows = BackgroundRows::new(tasks, FinishedRows::All);

        assert_eq!(
            ids(&rows),
            [
                "first-running",
                "second-running",
                "early-done",
                "stopped",
                "late-done"
            ]
        );
        assert_eq!((rows.hidden, rows.foldable), (0, true));

        let running_only =
            BackgroundRows::new(vec![timed("only", Running, 0, None)], FinishedRows::All);
        assert_eq!((running_only.hidden, running_only.foldable), (0, false));
    }

    #[test]
    fn the_fold_lists_the_running_tasks_alone() {
        use BackgroundTaskStatus::{Done, Failed, Running};
        let tasks = vec![
            timed("running", Running, 0, None),
            timed("failed", Failed, 1, Some(10)),
            timed("done-11", Done, 2, Some(11)),
            timed("done-12", Done, 3, Some(12)),
            timed("done-13", Done, 4, Some(13)),
            timed("done-14", Done, 5, Some(14)),
        ];

        let folded = BackgroundRows::new(tasks.clone(), FinishedRows::Hidden);
        assert_eq!(ids(&folded), ["running"]);
        assert_eq!((folded.hidden, folded.foldable), (5, true));

        let unfolded = BackgroundRows::new(tasks.clone(), FinishedRows::All);
        assert_eq!(unfolded.tasks.len(), 6);
        assert_eq!((unfolded.hidden, unfolded.foldable), (0, true));

        // The head counts every task, the folded ones too.
        let head = BackgroundHead::new(&tasks);
        assert_eq!(
            (head.summary.as_str(), head.badge.as_str()),
            ("1 running", "1")
        );
        let ended: Vec<BackgroundTask> = tasks.into_iter().skip(1).collect();
        let head = BackgroundHead::new(&ended);
        assert_eq!(
            (head.title, head.summary.as_str()),
            ("Background", "4 done, 1 failed")
        );
        assert_eq!(head.badge, "5");
    }

    #[test]
    fn the_background_head_says_running_only_while_a_task_runs() {
        let running = task(BackgroundTaskStatus::Running, BackgroundTaskKind::Agent);
        let stopped = task(BackgroundTaskStatus::Stopped, BackgroundTaskKind::Command);
        let done = task(BackgroundTaskStatus::Done, BackgroundTaskKind::Command);

        let head = BackgroundHead::new(&[running, stopped.clone()]);
        assert_eq!((head.title, head.icon()), ("Running", IconKind::Running));
        assert_eq!(
            (head.summary.as_str(), head.badge.as_str()),
            ("1 running", "1")
        );

        let head = BackgroundHead::new(std::slice::from_ref(&stopped));
        assert_eq!((head.title, head.icon()), ("Background", IconKind::Circle));
        assert!(!head.running);
        assert_eq!(
            (head.summary.as_str(), head.badge.as_str()),
            ("1 stopped", "1")
        );

        let head = BackgroundHead::new(&[stopped, done.clone(), done]);
        assert_eq!(head.summary, "2 done, 1 stopped");
        assert_eq!(head.badge, "3");
    }

    #[test]
    fn the_chat_room_script_reads_each_setting_by_its_serde_name() {
        let settings = ChatRoomSettings::new();

        assert_eq!(
            serde_json::to_value(settings).expect("the settings are strings and numbers"),
            json!({
                "stage_id": "chat-stage",
                "room": 760,
                "app_id": "app",
                "switching_class": "switching",
                "settling_attribute": "data-blocks-settling",
                "settling_ms": 400,
            })
        );
        for name in [
            "stage_id",
            "room",
            "app_id",
            "switching_class",
            "settling_attribute",
            "settling_ms",
        ] {
            assert!(
                CHAT_ROOM_SCRIPT.contains(&format!("settings.{name}")),
                "the script does not read {name}"
            );
        }
    }

    #[test]
    fn the_kept_rows_script_reads_each_setting_by_its_serde_name() {
        let settings = KeptRowsSettings {
            attribute: KEPT_ROWS_ATTRIBUTE,
            blocks_id: BLOCKS_LIST_ID,
            card_class: BLOCK_CARD_CLASS,
        };

        assert_eq!(
            serde_json::to_value(settings).expect("the settings are plain strings"),
            json!({
                "attribute": "data-kept-rows",
                "blocks_id": "floating-blocks",
                "card_class": "block-card",
            })
        );
        for name in ["attribute", "blocks_id", "card_class"] {
            assert!(
                KEPT_ROWS_SCRIPT.contains(&format!("settings.{name}")),
                "the script does not read {name}"
            );
        }
    }
}
