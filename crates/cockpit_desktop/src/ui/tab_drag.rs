//! Dragging a tab along its row, to another dock, or to another window.
//!
//! Each window's page script follows the pointer: a lifted copy of the tab moves with it, and the
//! place it lands opens as a slot. While a tab is dragged, a closed dock shows an area to drop it
//! on, which opens the dock. Rust hears of a drag inside a window once, on release. A pinned tab
//! lands among the pinned tabs, and another tab after them. A tab lands in its own agent's group.
//! A press that moves less than `THRESHOLD_PX` stays a click, which shows the tab.
//!
//! Once the pointer leaves the window, [`TabDragRelay`] follows the drag across windows.

use cockpit_app::state::actions::{self, TabDrop};
use cockpit_app::state::docks::{Dock, PopoutId, TERMINAL_KEY_PREFIX, TabKey};
use cockpit_app::state::pages::{self, PAGE_PREFIX, PageKey};
use cockpit_app::state::terminals;

use crate::ui::pages::PAGES_ROW;
use cockpit_protocol::AgentId;
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use strum::IntoStaticStr;

use crate::connection::Cockpit;
use crate::ui::tab_drag_relay::{Lifted, TabDragRelay};
use crate::ui::terminal_pane::TERMINAL_NAME_FIELD_ID;

/// The attribute a row of tabs carries, which names its dock.
pub const DOCK_ATTRIBUTE: &str = "data-dock";

/// The attribute a tab that can be dragged carries: its key, as [`TabKey::to_page`] writes it.
pub const TAB_ATTRIBUTE: &str = "data-tab";

/// On a pinned tab.
pub const PINNED_ATTRIBUTE: &str = "data-pinned";

/// On the area a closed dock shows while a tab is dragged. It carries the dock's attribute too.
pub const ZONE_ATTRIBUTE: &str = "data-dock-zone";

/// How far the pointer moves before a press becomes a drag.
const THRESHOLD_PX: u32 = 4;

/// Near a row's left or right edge, the row scrolls while a tab is dragged.
const EDGE_PX: u32 = 28;
const SCROLL_STEP_PX: u32 = 8;

/// How far above or below a row the pointer may be and still drop on it.
const ROW_REACH_PX: u32 = 24;

/// How long a slot takes to close, after which the page forgets it. Longer than the stylesheet's
/// `--motion-in`.
const SLOT_CLOSE_MS: u32 = 400;

/// Waits for its settings, then follows drags and the relay's messages. Field names are serde's
/// names for `Settings`, `FromPage` and `ToPage`, and the words of `Release`.
const SCRIPT: &str = r#"
const settings = await dioxus.recv();
const tabOf = (target) => target instanceof Element ? target.closest(`[${settings.tab_attribute}]`) : null;
const rowOf = (tab) => tab.closest(`[${settings.dock_attribute}]`);
const keyOf = (tab) => tab.getAttribute(settings.tab_attribute);
const agentOf = (row) => row.getAttribute(settings.agent_attribute);
const pinned = (tab) => tab.hasAttribute(settings.pinned_attribute);
const isZone = (row) => row.hasAttribute(settings.zone_attribute);
const rows = () => Array.from(document.querySelectorAll(`[${settings.dock_attribute}]`));
const near = (box, y) => y >= box.top - settings.row_reach_px && y <= box.bottom + settings.row_reach_px;
// The element that scrolls a row: the row, or in a pop-out the strip of all its groups.
const scrollerOf = (element) => {
  for (let at = element; at !== null; at = at.parentElement) {
    const overflow = getComputedStyle(at).overflowX;
    if (overflow === "auto" || overflow === "scroll") {
      return at;
    }
  }
  return element;
};
let press = null;
// The tab dragged over this page: lifted here (`local`), or from another window, which the relay
// tells this page about.
let drag = null;
let frame = 0;
let released = null;
let skipClick = false;
// What shows around the lifted tab: the hint of what a release does, the agent of a tab new to
// this window, and the edge the tab left by.
const extras = { hint: null, tag: null, edge: null };
const extra = (name, className) => {
  if (extras[name] === null) {
    extras[name] = document.createElement(name === "tag" ? "span" : "div");
    document.body.append(extras[name]);
  }
  extras[name].className = className;
  return extras[name];
};
const dropExtra = (name) => {
  extras[name]?.remove();
  extras[name] = null;
};

// The place the tab lands opens: the element after it moves aside (`before`), or the last one
// makes room after itself (`after`). The slot is drawn over the space, glued to it each frame.
let slot = null;
let slotFrame = 0;
const slotted = new Set();
const slotProperty = (side) => side === "before" ? "--slot-before" : "--slot-after";
const slotShape = (group) => {
  const space = document.createElement("div");
  space.className = settings.slot_class;
  if (!group) {
    return space;
  }
  const shape = document.createElement("div");
  shape.className = settings.slot_group_class;
  const chip = document.createElement("span");
  chip.className = `${settings.chip_class} ${settings.arriving_class} ${drag.status}`;
  const dot = document.createElement("span");
  dot.className = settings.status_dot_class;
  const name = document.createElement("span");
  name.className = settings.chip_name_class;
  name.textContent = drag.title;
  chip.append(dot, name);
  space.style.width = `${Math.round(drag.width)}px`;
  shape.append(chip, space);
  return shape;
};
const placeSlot = () => {
  slotFrame = 0;
  if (slot === null) {
    return;
  }
  const { element, side, shape, gap } = slot;
  if (!element.isConnected) {
    closeSlot();
    return;
  }
  const box = element.getBoundingClientRect();
  const open = parseFloat(getComputedStyle(element).getPropertyValue(slotProperty(side))) || 0;
  const left = side === "before" ? box.left - open : box.right + gap;
  const clip = scrollerOf(element).getBoundingClientRect();
  const from = Math.max(left, clip.left);
  const to = Math.min(left + Math.max(0, open - gap), clip.right);
  shape.style.display = to > from ? "" : "none";
  shape.style.left = `${Math.round(from)}px`;
  shape.style.width = `${Math.round(Math.max(0, to - from))}px`;
  const inset = slot.group ? 0 : 3;
  shape.style.top = `${Math.round(box.top + inset)}px`;
  shape.style.height = `${Math.round(box.height - 2 * inset)}px`;
  slotFrame = requestAnimationFrame(placeSlot);
};
const openSlot = (place) => {
  if (slot !== null && slot.element === place.element && slot.side === place.side && slot.group === place.group) {
    return;
  }
  closeSlot();
  const shape = slotShape(place.group);
  shape.style.visibility = "hidden";
  document.body.append(shape);
  const width = place.group ? shape.getBoundingClientRect().width : drag.width;
  shape.style.visibility = "";
  const gap = parseFloat(getComputedStyle(place.element.parentElement).columnGap) || 0;
  place.element.setAttribute(settings.slot_attribute, "");
  place.element.style.setProperty(slotProperty(place.side), `${Math.round(width + gap)}px`);
  slotted.add(place.element);
  slot = { ...place, shape, gap };
  placeSlot();
};
// Closes the open slot: its space shrinks back.
const closeSlot = () => {
  cancelAnimationFrame(slotFrame);
  slotFrame = 0;
  if (slot === null) {
    return;
  }
  slot.element.style.setProperty(slotProperty(slot.side), "0px");
  slot.shape.remove();
  slot = null;
};
// Forgets every slot: at once when the tab lands, as the row then shows it in its place.
const clearSlots = (atOnce) => {
  closeSlot();
  const elements = Array.from(slotted);
  slotted.clear();
  const forget = () => {
    for (const element of elements.filter((element) => !slotted.has(element))) {
      element.removeAttribute(settings.slot_attribute);
      element.style.removeProperty("--slot-before");
      element.style.removeProperty("--slot-after");
    }
  };
  if (atOnce) {
    forget();
  } else {
    setTimeout(forget, settings.slot_close_ms);
  }
};

const isPage = (key) => key.startsWith(settings.page_prefix);
// Where the dragged tab lands in `row`, a row of its agent's tabs, or null where it already is. An
// agent's pages come after its files and terminals: a tab lands among the tabs of its kind.
const rowTarget = (row) => {
  const tabs = Array.from(row.querySelectorAll(`[${settings.tab_attribute}]`));
  const all = tabs.filter((tab) => isPage(keyOf(tab)) === isPage(drag.key));
  const others = all.filter((tab) => tab !== drag.tab);
  // A pinned tab lands among the pinned ones, another tab after them.
  const group = others.filter((tab) => pinned(tab) === drag.pinned);
  let before = group.find((tab) => {
    const rect = tab.getBoundingClientRect();
    return drag.x < rect.left + rect.width / 2;
  }) ?? null;
  // The end of the pinned tabs is the place before the first other tab.
  if (before === null && drag.pinned) {
    before = others.find((tab) => !pinned(tab)) ?? null;
  }
  const next = all.includes(drag.tab) ? (all[all.indexOf(drag.tab) + 1] ?? null) : undefined;
  if (before === next) {
    return null;
  }
  // A file that goes after the other files lands before the first page, and a page with no other
  // page in the row after the last tab.
  const firstPage = isPage(drag.key) ? undefined : tabs.find((tab) => isPage(keyOf(tab)));
  const last = others[others.length - 1] ?? (isPage(drag.key) ? tabs.filter((tab) => tab !== drag.tab).pop() : undefined);
  const place = before !== null ? { element: before, side: "before", group: false }
    : firstPage !== undefined ? { element: firstPage, side: "before", group: false }
    : last !== undefined ? { element: last, side: "after", group: false }
    : null;
  return { dock: row.getAttribute(settings.dock_attribute), before: before === null ? null : keyOf(before), group_before: null, place };
};
// In a pop-out without the tab's agent: a new group, between the groups around the pointer. The
// app pages' group comes first and has no chip: their slot opens before the first agent's group.
const newGroupTarget = () => {
  const groups = Array.from(document.querySelectorAll(settings.group_selector));
  const agentGroups = groups.filter((group) => !group.matches(settings.app_group_selector));
  const appPages = drag.agent === settings.pages_row;
  const next = (appPages ? agentGroups[0] : agentGroups.find((group) => {
    const rect = group.getBoundingClientRect();
    return drag.x < rect.left + rect.width / 2;
  })) ?? null;
  const last = groups[groups.length - 1];
  const nextRow = appPages ? null : next?.querySelector(`[${settings.dock_attribute}]`) ?? null;
  const place = next !== null ? { element: next, side: "before", group: !appPages }
    : last !== undefined ? { element: last, side: "after", group: true }
    : null;
  return { dock: settings.window_dock, before: null, group_before: nextRow === null ? null : Number(agentOf(nextRow)), place };
};
const homeTarget = () => ({ dock: null, before: null, group_before: null, home: true });
// The row of the tab's agent the pointer is over, or the closed dock's drop area. Over the row of
// another group of a dock's strip, as the app pages' row beside an agent's, the tab lands in its
// own group's row of that strip.
const rowAt = () => {
  const over = rows().find((row) => {
    const box = row.getBoundingClientRect();
    return box.width > 0 && drag.x >= box.left && drag.x <= box.right && near(box, drag.y);
  }) ?? null;
  if (over === null || isZone(over) || agentOf(over) === drag.agent) {
    return over;
  }
  return Array.from(over.parentElement?.children ?? [])
    .find((row) => row.hasAttribute(settings.dock_attribute) && !isZone(row) && agentOf(row) === drag.agent) ?? null;
};
// Near the left or right edge of the strip that scrolls `row`, the strip scrolls. Says whether it
// did.
const edgeScroll = (row) => {
  const scroller = scrollerOf(row);
  const box = scroller.getBoundingClientRect();
  if (!near(box, drag.y)) {
    return false;
  }
  let step = 0;
  if (drag.x < box.left + settings.edge_px) {
    step = -settings.scroll_step_px;
  } else if (drag.x > box.right - settings.edge_px) {
    step = settings.scroll_step_px;
  }
  const scrolled = scroller.scrollLeft;
  scroller.scrollLeft += step;
  return scroller.scrollLeft !== scrolled;
};
const lifted = () => ({ agent: drag.agent === settings.pages_row ? null : Number(drag.agent), tab: drag.key, pinned: drag.pinned, ghost: drag.html, grab_x: drag.grabX, grab_y: drag.grabY });
// A tab lifted here tells the relay when it leaves the window, moves outside it, and comes back.
// A terminal's tab stays in the main window.
const tellOutside = () => {
  if (drag.key.startsWith(settings.terminal_prefix)) {
    return;
  }
  const inside = drag.x >= 0 && drag.y >= 0 && drag.x < innerWidth && drag.y < innerHeight;
  if (!inside && !drag.outside) {
    drag.outside = true;
    dioxus.send({ kind: "out", ...lifted() });
  } else if (!inside && drag.moved) {
    dioxus.send({ kind: "moved" });
  } else if (inside && drag.outside) {
    drag.outside = false;
    drag.release = "nothing";
    dioxus.send({ kind: "in" });
  }
  drag.moved = false;
};
const follow = () => {
  frame = 0;
  if (drag === null) {
    return;
  }
  if (drag.local) {
    tellOutside();
  }
  // A release takes the tab to another window, or to a new one.
  const away = drag.local && drag.outside && drag.release !== "nothing";
  let row = null;
  let target = null;
  if (away) {
    // Nothing lands here.
  } else if (settings.popout) {
    row = rows().find((found) => !isZone(found) && agentOf(found) === drag.agent) ?? null;
    if (row === null) {
      target = drag.local ? null : newGroupTarget();
    } else if (drag.local && !near(scrollerOf(row).getBoundingClientRect(), drag.y)) {
      row = null;
    }
  } else if (drag.docks) {
    row = rowAt();
    if (row === null && !drag.local) {
      target = homeTarget();
    }
  } else {
    target = homeTarget();
  }
  const scrolled = row !== null && edgeScroll(row);
  if (row !== null && isZone(row)) {
    target = { dock: row.getAttribute(settings.dock_attribute), before: null, group_before: null, zone: row };
  } else if (row !== null) {
    target = rowTarget(row);
  }
  drag.target = target;
  for (const zone of document.querySelectorAll(`[${settings.zone_attribute}]`)) {
    zone.classList.toggle(settings.zone_target_class, zone === target?.zone);
  }
  if (target?.place) {
    openSlot(target.place);
  } else {
    closeSlot();
  }
  const left = Math.min(Math.max(drag.x - drag.grabX, 0), Math.max(0, innerWidth - drag.width));
  const top = Math.min(Math.max(drag.y - drag.grabY, 0), Math.max(0, innerHeight - drag.height));
  drag.ghost.style.left = `${Math.round(left)}px`;
  drag.ghost.style.top = `${Math.round(top)}px`;
  drag.ghost.style.visibility = drag.local && drag.outside && drag.release === "other_window" ? "hidden" : "";
  const opens = drag.local && drag.outside && drag.release === "new_window";
  const hint = target?.home ? drag.home : opens ? drag.hint : "";
  if (hint === "") {
    dropExtra("hint");
  } else {
    const shown = extra("hint", settings.hint_class);
    shown.textContent = hint;
    const box = shown.getBoundingClientRect();
    const below = top + drag.height + 6;
    shown.style.left = `${Math.round(Math.max(4, Math.min(left, innerWidth - box.width - 4)))}px`;
    shown.style.top = `${Math.round(below + box.height > innerHeight - 4 ? top - box.height - 6 : below)}px`;
  }
  if (target?.place?.group) {
    const tag = extra("tag", `${settings.chip_class} ${settings.ghost_tag_class} ${drag.status}`);
    if (tag.childElementCount === 0) {
      const dot = document.createElement("span");
      dot.className = settings.status_dot_class;
      const name = document.createElement("span");
      name.className = settings.chip_name_class;
      name.textContent = drag.title;
      tag.append(dot, name);
    }
    const box = tag.getBoundingClientRect();
    tag.style.left = `${Math.round(Math.min(left + drag.width + 6, innerWidth - box.width - 4))}px`;
    tag.style.top = `${Math.round(top + (drag.height - box.height) / 2)}px`;
  } else {
    dropExtra("tag");
  }
  if (opens) {
    const side = drag.x < 0 ? "left" : drag.x >= innerWidth ? "right" : drag.y < 0 ? "top" : "bottom";
    extra("edge", `${settings.edge_class} ${side}`);
  } else {
    dropExtra("edge");
  }
  if (scrolled) {
    frame = requestAnimationFrame(follow);
  }
};
const schedule = () => {
  if (frame === 0) {
    frame = requestAnimationFrame(follow);
  }
};
const start = (event) => {
  const { tab, x, y } = press;
  press = null;
  if (!tab.isConnected) {
    return;
  }
  tab.setPointerCapture(event.pointerId);
  const rect = tab.getBoundingClientRect();
  const ghost = tab.cloneNode(true);
  for (const element of [ghost, ...ghost.querySelectorAll("*")]) {
    for (const name of ["id", "data-dioxus-id", settings.tab_attribute, settings.slot_attribute]) {
      element.removeAttribute(name);
    }
  }
  ghost.setAttribute("aria-hidden", "true");
  ghost.classList.add(settings.ghost_class);
  ghost.classList.remove(settings.selected_class);
  ghost.style.width = `${Math.round(rect.width)}px`;
  ghost.style.height = `${Math.round(rect.height)}px`;
  document.body.append(ghost);
  drag = {
    local: true,
    pointer: event.pointerId,
    tab,
    key: keyOf(tab),
    agent: agentOf(rowOf(tab)),
    pinned: pinned(tab),
    ghost,
    html: ghost.outerHTML,
    width: rect.width,
    height: rect.height,
    grabX: x - rect.left,
    grabY: y - rect.top,
    x: event.clientX,
    y: event.clientY,
    docks: true,
    target: null,
    outside: false,
    moved: false,
    release: "nothing",
    hint: "",
  };
  tab.setAttribute(settings.dragged_attribute, "");
  document.documentElement.classList.add(settings.dragging_class);
  follow();
};
// Ends the drag in this page. Says whether the pointer was outside the window.
const stop = (atOnce) => {
  cancelAnimationFrame(frame);
  frame = 0;
  for (const zone of document.querySelectorAll(`[${settings.zone_attribute}]`)) {
    zone.classList.remove(settings.zone_target_class);
  }
  clearSlots(atOnce);
  dropExtra("hint");
  dropExtra("tag");
  dropExtra("edge");
  drag.tab?.removeAttribute(settings.dragged_attribute);
  drag.ghost.remove();
  document.documentElement.classList.remove(settings.dragging_class);
  if (drag.local) {
    released = drag.pointer;
  }
  const outside = drag.outside;
  drag = null;
  return outside;
};
const landing = (target) => ({ agent: drag.agent === settings.pages_row ? null : Number(drag.agent), tab: drag.key, dock: target.dock, before: target.before, group_before: target.group_before });
document.addEventListener("pointerdown", (event) => {
  const tab = tabOf(event.target);
  // A press on the tab's close or pin button stays a press on that button, and one in its name
  // field selects text.
  const onButton = event.target instanceof Element && event.target.closest(settings.button_selector) !== null;
  if (tab === null || onButton || event.button !== 0 || drag !== null) {
    return;
  }
  press = { pointer: event.pointerId, tab, x: event.clientX, y: event.clientY };
});
document.addEventListener("pointermove", (event) => {
  if (press !== null && event.pointerId === press.pointer) {
    if (Math.hypot(event.clientX - press.x, event.clientY - press.y) < settings.threshold_px) {
      return;
    }
    start(event);
  }
  if (drag === null || !drag.local || event.pointerId !== drag.pointer) {
    return;
  }
  drag.x = event.clientX;
  drag.y = event.clientY;
  drag.moved = true;
  schedule();
});
const end = (event, dropped) => {
  if (press !== null && event.pointerId === press.pointer) {
    press = null;
  }
  if (drag !== null && drag.local && event.pointerId === drag.pointer) {
    if (dropped) {
      drag.x = event.clientX;
      drag.y = event.clientY;
      drag.moved = true;
      follow();
    }
    const target = drag.target;
    const landed = target === null ? null : landing(target);
    if (stop(true)) {
      dioxus.send(dropped ? { kind: "released", local: landed } : { kind: "ended" });
    } else if (dropped && landed !== null) {
      dioxus.send({ kind: "dropped", ...landed });
    }
  }
  if (released === event.pointerId) {
    released = null;
    skipClick = true;
    setTimeout(() => { skipClick = false; }, 0);
  }
};
document.addEventListener("pointerup", (event) => end(event, true));
document.addEventListener("pointercancel", (event) => end(event, false));
window.addEventListener("click", (event) => {
  if (skipClick) {
    skipClick = false;
    event.stopPropagation();
    event.preventDefault();
  }
}, true);
// Esc puts the tab back. It reaches the page's other scripts only when no tab is dragged.
window.addEventListener("keydown", (event) => {
  if (drag !== null && drag.local && event.key === "Escape") {
    event.stopPropagation();
    event.preventDefault();
    if (stop(false)) {
      dioxus.send({ kind: "ended" });
    }
  }
}, true);
// A tab from another window hovers this page.
const hover = (message) => {
  if (drag !== null && drag.local) {
    return;
  }
  if (drag === null) {
    const template = document.createElement("template");
    template.innerHTML = message.ghost;
    const ghost = template.content.firstElementChild;
    if (!(ghost instanceof HTMLElement)) {
      return;
    }
    document.body.append(ghost);
    const rect = ghost.getBoundingClientRect();
    drag = {
      local: false,
      tab: null,
      key: message.tab,
      agent: String(message.agent),
      pinned: message.pinned,
      ghost,
      width: rect.width,
      height: rect.height,
      grabX: message.grab_x,
      grabY: message.grab_y,
      target: null,
      outside: false,
    };
  }
  Object.assign(drag, { x: message.x, y: message.y, docks: message.docks, home: message.home, title: message.title, status: message.status });
  document.documentElement.classList.toggle(settings.dragging_class, drag.docks);
  schedule();
};
for (;;) {
  const message = await dioxus.recv();
  if (message.kind === "outside") {
    if (drag !== null && drag.local && drag.outside) {
      drag.release = message.release;
      drag.hint = message.hint;
      schedule();
    }
  } else if (message.kind === "hover") {
    hover(message);
  } else if (message.kind === "leave") {
    if (drag !== null && !drag.local) {
      stop(false);
    }
  } else if (message.kind === "drop") {
    if (drag !== null && !drag.local) {
      drag.x = message.x;
      drag.y = message.y;
      follow();
      const landed = drag.target === null ? null : landing(drag.target);
      stop(true);
      if (landed !== null) {
        dioxus.send({ kind: "dropped", ...landed });
      }
    }
  }
}
"#;

#[derive(Debug, Serialize)]
struct Settings {
    dock_attribute: &'static str,
    /// On a row of tabs: the agent its tabs belong to.
    agent_attribute: &'static str,
    tab_attribute: &'static str,
    pinned_attribute: &'static str,
    zone_attribute: &'static str,
    /// On the drop area under the pointer.
    zone_target_class: &'static str,
    /// The tab's buttons and field, which a drag does not start from.
    button_selector: String,
    /// On the dragged tab, which stays in its place, dimmed.
    dragged_attribute: &'static str,
    /// On the lifted copy of the tab that follows the pointer.
    ghost_class: &'static str,
    /// On the shown tab, which its lifted copy drops.
    selected_class: &'static str,
    /// On the page's root while a tab is dragged.
    dragging_class: &'static str,
    /// On the element whose margin makes room for the slot.
    slot_attribute: &'static str,
    slot_class: &'static str,
    slot_group_class: &'static str,
    /// A pop-out's group of tabs: one agent's, after its chip, or the app pages'.
    group_selector: &'static str,
    /// The group of the app pages, which comes first: no other group opens before it.
    app_group_selector: &'static str,
    chip_class: &'static str,
    chip_name_class: &'static str,
    status_dot_class: &'static str,
    /// On the chip of a group the tab would open.
    arriving_class: &'static str,
    /// On the chip beside a tab dragged into a window without its agent.
    ghost_tag_class: &'static str,
    hint_class: &'static str,
    edge_class: &'static str,
    /// How a page tab's key starts.
    page_prefix: &'static str,
    /// How a terminal tab's key starts: such a tab never leaves its window.
    terminal_prefix: &'static str,
    /// The `data-agent` of the rows of the app pages' tabs.
    pages_row: &'static str,
    /// Whether the page is a pop-out window's, whose rows all carry `window_dock`.
    popout: bool,
    window_dock: &'static str,
    threshold_px: u32,
    edge_px: u32,
    scroll_step_px: u32,
    row_reach_px: u32,
    slot_close_ms: u32,
}

impl Settings {
    fn new(window: Option<PopoutId>) -> Self {
        Self {
            dock_attribute: DOCK_ATTRIBUTE,
            agent_attribute: "data-agent",
            tab_attribute: TAB_ATTRIBUTE,
            pinned_attribute: PINNED_ATTRIBUTE,
            zone_attribute: ZONE_ATTRIBUTE,
            zone_target_class: "drop-target",
            button_selector: format!(".file-tab-close, #{TERMINAL_NAME_FIELD_ID}"),
            dragged_attribute: "data-dragged",
            ghost_class: "tab-ghost",
            selected_class: "selected",
            dragging_class: "dragging-tab",
            slot_attribute: "data-slot",
            slot_class: "tab-slot",
            slot_group_class: "tab-slot-group",
            group_selector: ".tab-group",
            app_group_selector: ".app-group",
            chip_class: "agent-chip",
            chip_name_class: "agent-chip-name",
            status_dot_class: "status-dot",
            arriving_class: "arriving",
            ghost_tag_class: "tab-ghost-tag",
            hint_class: "tab-drag-hint",
            edge_class: "tab-drag-edge",
            page_prefix: PAGE_PREFIX,
            terminal_prefix: TERMINAL_KEY_PREFIX,
            pages_row: PAGES_ROW,
            popout: window.is_some(),
            window_dock: PageDock::Window.into(),
            threshold_px: THRESHOLD_PX,
            edge_px: EDGE_PX,
            scroll_step_px: SCROLL_STEP_PX,
            row_reach_px: ROW_REACH_PX,
            slot_close_ms: SLOT_CLOSE_MS,
        }
    }
}

/// A dock as a row of tabs names it on the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, IntoStaticStr)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
enum PageDock {
    Bottom,
    Side,
    /// The dock of the pop-out window the page belongs to.
    Window,
}

/// Where a tab lands: in the row of `dock`, just before the tab `before`, or at the end when it
/// is `None`. A tab new to a pop-out window opens its agent's group before the group of
/// `group_before`, or last. With no dock, the tab goes back to the main window's dock it came
/// from. Tabs are named by their keys on the page.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Landing {
    /// `None` for a tab of the app pages' row.
    agent: Option<AgentId>,
    tab: String,
    dock: Option<PageDock>,
    before: Option<String>,
    group_before: Option<AgentId>,
}

/// What a page's script says.
#[derive(Debug, PartialEq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum FromPage {
    /// A tab was dropped in this window.
    Dropped(Landing),
    /// The dragged tab left the window.
    Out(Lifted),
    /// It moved outside the window.
    Moved,
    /// It came back in.
    In,
    /// It was released outside the window, where it would land in `local` if the pointer is
    /// still over the window.
    Released { local: Option<Landing> },
    /// The drag ended outside the window without a release.
    Ended,
}

/// Runs the drag's script for the window's life, in the main window with `None`. It finds the
/// tabs by their attribute, so it keeps working as tabs come and go.
pub fn use_tab_drag(cockpit: Cockpit, window: Option<PopoutId>) {
    let relay: TabDragRelay = use_context();
    let parting = relay.clone();
    use_hook(move || {
        let mut script = document::eval(SCRIPT);
        if let Err(error) = script.send(Settings::new(window)) {
            tracing::warn!("cannot start the tabs' drag script: {error}");
        }
        relay.join(window, script, dioxus::desktop::window());
        spawn(async move {
            loop {
                match script.recv::<FromPage>().await {
                    Ok(message) => heard(cockpit, &relay, window, message),
                    Err(error) => {
                        tracing::warn!("the tabs' drag script stopped: {error}");
                        return;
                    }
                }
            }
        });
    });
    use_drop(move || parting.part(window));
}

fn heard(cockpit: Cockpit, relay: &TabDragRelay, window: Option<PopoutId>, message: FromPage) {
    match message {
        FromPage::Dropped(landing) => drop_tab(cockpit, window, &landing),
        FromPage::Out(lifted) => relay.lift(cockpit, window, lifted),
        FromPage::Moved => relay.follow(cockpit),
        FromPage::In | FromPage::Ended => relay.settle(),
        FromPage::Released { local } => relay.release(cockpit, local.as_ref()),
    }
}

/// Puts the tab where `landing` says, on the page of `window`, or of the main window with `None`.
pub fn drop_tab(cockpit: Cockpit, window: Option<PopoutId>, landing: &Landing) {
    let dock = match (landing.dock, window) {
        (None, _) => None,
        (Some(PageDock::Bottom), None) => Some(Dock::Bottom),
        (Some(PageDock::Side), None) => Some(Dock::Side),
        (Some(PageDock::Window), Some(id)) => Some(Dock::Window(id)),
        // No such row on that page.
        (Some(PageDock::Bottom | PageDock::Side), Some(_)) | (Some(PageDock::Window), None) => {
            return;
        }
    };
    if let Some(page) = PageKey::from_page(&landing.tab) {
        let before = landing.before.as_deref().and_then(PageKey::from_page);
        let drop = match dock {
            Some(dock) => TabDrop::Dock {
                dock,
                before: None,
                group_before: landing.group_before,
            },
            None => TabDrop::Home,
        };
        cockpit.update(|state| pages::drop_page(state, page, drop, before));
        return;
    }
    let (Some(tab), Some(agent)) = (TabKey::from_page(&landing.tab), landing.agent) else {
        return;
    };
    let before = landing.before.as_deref().and_then(TabKey::from_page);
    cockpit.update(|state| match &tab {
        // A terminal moves between the main window's docks only, of the agent it shows.
        TabKey::Terminal(terminal) => {
            if let Some(dock @ (Dock::Side | Dock::Bottom)) = dock
                && state.ui.selected == Some(agent)
            {
                terminals::move_terminal(state, agent, *terminal, dock, before.as_ref());
            }
        }
        TabKey::File(path) => {
            let drop = match dock {
                Some(dock) => TabDrop::Dock {
                    dock,
                    before,
                    group_before: landing.group_before,
                },
                None => TabDrop::Home,
            };
            actions::drop_file(state, agent, path, drop);
        }
    });
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// The script reads and writes these fields by name: a rename in Rust would make it read
    /// `undefined`, with no error.
    #[test]
    fn the_fields_the_script_reads_and_writes_are_pinned() {
        assert_eq!(
            serde_json::to_value(Settings::new(Some(PopoutId::new(2)))).unwrap(),
            json!({
                "dock_attribute": "data-dock",
                "agent_attribute": "data-agent",
                "tab_attribute": "data-tab",
                "pinned_attribute": "data-pinned",
                "zone_attribute": "data-dock-zone",
                "zone_target_class": "drop-target",
                "button_selector": ".file-tab-close, #terminal-name-field",
                "dragged_attribute": "data-dragged",
                "ghost_class": "tab-ghost",
                "selected_class": "selected",
                "dragging_class": "dragging-tab",
                "slot_attribute": "data-slot",
                "slot_class": "tab-slot",
                "slot_group_class": "tab-slot-group",
                "group_selector": ".tab-group",
                "app_group_selector": ".app-group",
                "chip_class": "agent-chip",
                "chip_name_class": "agent-chip-name",
                "status_dot_class": "status-dot",
                "arriving_class": "arriving",
                "ghost_tag_class": "tab-ghost-tag",
                "hint_class": "tab-drag-hint",
                "edge_class": "tab-drag-edge",
                "page_prefix": "page:",
                "terminal_prefix": "terminal:",
                "pages_row": "pages",
                "popout": true,
                "window_dock": "window",
                "threshold_px": 4,
                "edge_px": 28,
                "scroll_step_px": 8,
                "row_reach_px": 24,
                "slot_close_ms": 400,
            })
        );
        let dropped: FromPage = serde_json::from_str(
            r#"{"kind":"dropped","agent":3,"tab":"file:a.rs","dock":"window","before":null,"group_before":4}"#,
        )
        .unwrap();
        let released: FromPage =
            serde_json::from_str(r#"{"kind":"released","local":null}"#).unwrap();
        let out: FromPage = serde_json::from_str(
            r#"{"kind":"out","agent":3,"tab":"file:a.rs","pinned":true,"ghost":"<div></div>","grab_x":1.5,"grab_y":2}"#,
        )
        .unwrap();
        assert_eq!(
            dropped,
            FromPage::Dropped(Landing {
                agent: Some(AgentId::new(3)),
                tab: "file:a.rs".to_owned(),
                dock: Some(PageDock::Window),
                before: None,
                group_before: Some(AgentId::new(4)),
            })
        );
        assert_eq!(released, FromPage::Released { local: None });
        assert!(matches!(out, FromPage::Out(_)));
        for kind in ["moved", "in", "ended"] {
            let message = format!(r#"{{"kind":"{kind}"}}"#);
            assert!(serde_json::from_str::<FromPage>(&message).is_ok(), "{kind}");
        }
    }

    /// The dock words of the rows, as `Dock` writes them, read back.
    #[test]
    fn the_page_reads_the_docks_as_the_rows_name_them() {
        for (dock, page) in [
            (Dock::Bottom, PageDock::Bottom),
            (Dock::Side, PageDock::Side),
            (Dock::Window(PopoutId::new(1)), PageDock::Window),
        ] {
            let word: &str = dock.into();
            assert_eq!(
                serde_json::from_value::<PageDock>(json!(word)).unwrap(),
                page
            );
        }
    }
}
