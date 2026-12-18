const settings = await dioxus.recv();
const list = () => document.getElementById(settings.list_id);
const rowOf = (target) =>
  target instanceof Element ? target.closest("." + settings.row_class) : null;
const itemOf = (row) => Number(row.id.slice(settings.row_id_prefix.length));
// A group's end marker, after its last row: a drop there lands at the end of that group.
const isEnd = (row) => settings.end_class !== null && row.classList.contains(settings.end_class);
const rows = () => {
  const element = list();
  const selector = settings.end_class === null
    ? "." + settings.row_class
    : `.${settings.row_class}, .${settings.end_class}`;
  return element === null ? [] : Array.from(element.querySelectorAll(selector));
};
// A press on a row: it becomes a drag once the pointer moves far enough.
let press = null;
let drag = null;
let frame = 0;
// The pointer of the last drag: its release would click the row and select its agent.
let released = null;
let skipClick = false;
const follow = () => {
  frame = 0;
  if (drag === null) {
    return;
  }
  const box = drag.list.getBoundingClientRect();
  let scroll = 0;
  if (drag.y < box.top + settings.edge_px) {
    scroll = -settings.scroll_step_px;
  } else if (drag.y > box.bottom - settings.edge_px) {
    scroll = settings.scroll_step_px;
  }
  const scrolled = drag.list.scrollTop;
  drag.list.scrollTop += scroll;
  drag.ghost.style.top = `${Math.round(drag.ghostTop + drag.y - drag.startY)}px`;
  const all = rows();
  const others = all.filter((row) => row !== drag.row);
  let before = null;
  for (const row of others) {
    const rect = row.getBoundingClientRect();
    if (drag.y < rect.top + rect.height / 2) {
      before = row;
      break;
    }
  }
  const last = others[others.length - 1];
  const edge = before !== null
    ? before.getBoundingClientRect().top
    : last !== undefined
    ? last.getBoundingClientRect().bottom
    : box.top;
  // Where the row already is: no line, and nothing to send.
  const next = all[all.indexOf(drag.row) + 1] ?? null;
  drag.stays = before === next;
  drag.before = before === null || isEnd(before) ? null : itemOf(before);
  drag.end = before !== null && isEnd(before)
    ? /** @type {HTMLElement} */ (before).dataset.end
    : null;
  drag.line.style.display = drag.stays ? "none" : "block";
  drag.line.style.top = `${Math.round(edge - 1)}px`;
  // The line ends as far from the content's right edge as it starts from its left, whatever
  // room the list keeps on its right for its scrollbar.
  const padding = getComputedStyle(drag.list);
  const span = drag.list.clientWidth - parseFloat(padding.paddingRight) +
    parseFloat(padding.paddingLeft);
  drag.line.style.left = `${Math.round(box.left + 4)}px`;
  drag.line.style.width = `${Math.round(span - 8)}px`;
  if (drag.list.scrollTop !== scrolled) {
    frame = requestAnimationFrame(follow);
  }
};
const start = (event) => {
  const element = list();
  const { row, y: startY } = press;
  press = null;
  if (element === null || !row.isConnected) {
    return;
  }
  row.setPointerCapture(event.pointerId);
  const rect = row.getBoundingClientRect();
  // A copy of the row follows the pointer, outside the list, which would cut it.
  const ghost = row.cloneNode(true);
  // No id may show twice while the copy is on the page.
  ghost.removeAttribute("id");
  ghost.querySelectorAll("[id]").forEach((element) => element.removeAttribute("id"));
  ghost.setAttribute("aria-hidden", "true");
  ghost.classList.add(settings.ghost_class);
  ghost.style.left = `${Math.round(rect.left)}px`;
  ghost.style.width = `${Math.round(rect.width)}px`;
  // A block shrunk in a short window would show all its rows.
  ghost.style.height = `${Math.round(rect.height)}px`;
  const line = document.createElement("div");
  line.className = settings.drop_line_class;
  document.body.append(line, ghost);
  drag = {
    pointer: event.pointerId,
    row,
    list: element,
    line,
    ghost,
    ghostTop: rect.top,
    startY,
    y: event.clientY,
    before: null,
    end: null,
    stays: true,
  };
  row.setAttribute(settings.dragged_attribute, "");
  document.documentElement.classList.add(settings.dragging_class);
  follow();
};
const stop = () => {
  cancelAnimationFrame(frame);
  frame = 0;
  drag.row.removeAttribute(settings.dragged_attribute);
  drag.line.remove();
  drag.ghost.remove();
  document.documentElement.classList.remove(settings.dragging_class);
  released = drag.pointer;
  drag = null;
};
document.addEventListener("pointerdown", (event) => {
  const row = rowOf(event.target);
  const editing = event.target instanceof Element &&
    event.target.closest("input, textarea") !== null;
  // With a handle, only a press on it starts a drag.
  const handled = settings.handle_class === null ||
    (event.target instanceof Element && event.target.closest("." + settings.handle_class) !== null);
  if (row === null || editing || !handled || event.button !== 0 || drag !== null) {
    return;
  }
  press = { pointer: event.pointerId, row, x: event.clientX, y: event.clientY };
});
document.addEventListener("pointermove", (event) => {
  if (press !== null && event.pointerId === press.pointer) {
    if (Math.hypot(event.clientX - press.x, event.clientY - press.y) < settings.threshold_px) {
      return;
    }
    start(event);
  }
  if (drag === null || event.pointerId !== drag.pointer) {
    return;
  }
  drag.y = event.clientY;
  if (frame === 0) {
    frame = requestAnimationFrame(follow);
  }
});
const end = (event, dropped) => {
  if (press !== null && event.pointerId === press.pointer) {
    press = null;
  }
  if (drag !== null && event.pointerId === drag.pointer) {
    if (dropped) {
      drag.y = event.clientY;
      follow();
    }
    const { row, before, end: group, stays } = drag;
    stop();
    if (dropped && !stays) {
      dioxus.send({ item: itemOf(row), before, end: group });
    }
  }
  if (released === event.pointerId) {
    released = null;
    skipClick = true;
    setTimeout(() => {
      skipClick = false;
    }, 0);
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
// Esc puts the row back. It reaches the page's other scripts only when no row is dragged.
window.addEventListener("keydown", (event) => {
  if (drag !== null && event.key === "Escape") {
    event.stopPropagation();
    event.preventDefault();
    stop();
  }
}, true);
await new Promise(() => {});
