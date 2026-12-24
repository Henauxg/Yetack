const settings = await dioxus.recv();
const send = (message) => dioxus.send(message);
// WebKitGTK before 2.44 has no highlights: the numbers and notes still show.
const highlights = typeof CSS !== "undefined" && "highlights" in CSS &&
  typeof Highlight === "function";
const drawn = new Map();
// Ranges are live: one drawn stays right while the page changes, so a highlight is set again only
// for other ranges.
const rangeIds = new WeakMap();
let lastRangeId = 0;
const rangeId = (range) => {
  if (!rangeIds.has(range)) {
    lastRangeId += 1;
    rangeIds.set(range, lastRangeId);
  }
  return rangeIds.get(range);
};
const highlight = (name, ranges) => {
  if (!highlights) {
    return;
  }
  const key = ranges.map(rangeId).join(" ");
  if (drawn.get(name) === key) {
    return;
  }
  drawn.set(name, key);
  if (ranges.length === 0) {
    CSS.highlights.delete(name);
  } else {
    CSS.highlights.set(name, new Highlight(...ranges));
  }
};
let layout = { agent: null, quotes: [], editor: null };
// Where a click on a comment's text fell, for the caret of the field it opens.
let caretClick = null;
const chat = () => document.getElementById(settings.chat_scroll_id);
const layer = () => document.getElementById(settings.layer_id);
// An entry's wrapper ends with the element that shows its row (see the chat's scroll script).
const shownOf = (entry) => entry.lastElementChild;
const entryOf = (node) => {
  const element = node instanceof Element ? node : node.parentElement;
  return element === null
    ? null
    : element.closest(`#${settings.chat_scroll_id} .${settings.entry_class}`);
};
// An entry's id is `entry-<agent>-<item>` (see `entry_id`).
const idParts = (entry) => entry.id.split("-").map(Number);
// Offsets count UTF-16 units of text, as `Range.toString` does.
const offsetIn = (root, node, offset) => {
  const range = document.createRange();
  range.setStart(root, 0);
  range.setEnd(node, offset);
  return range.toString().length;
};
const rangeIn = (root, start, end) => {
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  const range = document.createRange();
  let seen = 0;
  let started = false;
  for (let node = walker.nextNode(); node !== null; node = walker.nextNode()) {
    const length = /** @type {Text} */ (node).data.length;
    if (!started && start <= seen + length) {
      range.setStart(node, start - seen);
      started = true;
    }
    if (started && end <= seen + length) {
      range.setEnd(node, end - seen);
      return range;
    }
    seen += length;
  }
  return null;
};
// The passage at its offsets, or, when the entry's text moved, its occurrence nearest to them.
const resolve = (anchor, raw) => {
  const entry = document.getElementById(`entry-${layout.agent}-${anchor.item}`);
  const root = entry === null ? null : shownOf(entry);
  if (root === null) {
    return null;
  }
  const range = rangeIn(root, anchor.start, anchor.end);
  if (range !== null && range.toString() === raw) {
    return range;
  }
  const text = root.textContent;
  let best = -1;
  for (let at = text.indexOf(raw); at !== -1; at = text.indexOf(raw, at + 1)) {
    if (best === -1 || Math.abs(at - anchor.start) < Math.abs(best - anchor.start)) {
      best = at;
    }
  }
  return best === -1 ? null : rangeIn(root, best, best + raw.length);
};
const ranges = new Map();
const rangeOf = (key, anchor, raw) => {
  const kept = ranges.get(key);
  if (
    kept !== undefined && kept.range.startContainer.isConnected && kept.range.toString() === raw
  ) {
    return kept.range;
  }
  const range = resolve(anchor, raw);
  if (range === null) {
    ranges.delete(key);
  } else {
    ranges.set(key, { range });
  }
  return range;
};
// The range's lines that show: a folded row, or a folded message scrolled down, hides some.
const lineRects = (range) => {
  let rects = Array.from(range.getClientRects()).filter((rect) =>
    rect.width > 0 && rect.height > 0
  );
  const box = chat();
  const common = range.commonAncestorContainer;
  for (
    let element = common instanceof Element ? common : common.parentElement;
    element !== null && element !== box;
    element = element.parentElement
  ) {
    if (
      element.scrollHeight > element.clientHeight &&
      getComputedStyle(element).overflowY !== "visible"
    ) {
      const edges = element.getBoundingClientRect();
      rects = rects.filter((rect) => rect.bottom > edges.top && rect.top < edges.bottom);
    }
  }
  return rects;
};
const codeSelector = "pre, code, .code-block, .code-lines, .io-text, .diff-box";
// The chat's selection, when it lies in one entry of the shown agent.
const selected = () => {
  const selection = document.getSelection();
  if (
    selection === null || selection.isCollapsed || selection.rangeCount === 0 ||
    layout.agent === null
  ) {
    return null;
  }
  const range = selection.getRangeAt(0);
  const entry = entryOf(range.startContainer);
  if (entry === null || entryOf(range.endContainer) !== entry) {
    return null;
  }
  const root = shownOf(entry);
  const [, agent, item] = idParts(entry);
  if (
    root === null || agent !== layout.agent || !root.contains(range.startContainer) ||
    !root.contains(range.endContainer)
  ) {
    return null;
  }
  const text = selection.toString();
  const raw = range.toString();
  if (text.trim() === "" || raw === "") {
    return null;
  }
  const start = offsetIn(root, range.startContainer, range.startOffset);
  const common = range.commonAncestorContainer;
  const container = common instanceof Element ? common : common.parentElement;
  const code = container !== null && container.closest(codeSelector) !== null;
  return { range, passage: { anchor: { item, start, end: start + raw.length }, raw, text, code } };
};
const reply = () => {
  const found = selected();
  if (found === null) {
    return;
  }
  send({ type: "reply", agent: layout.agent, passage: found.passage });
  document.getSelection()?.removeAllRanges();
  schedule();
};
// Places by `left` and `top`: a popover's entry animation moves its `transform`. A note keeps the
// strip's right edge from the style sheet, so it takes no `left`.
const at = (element, x, y) => {
  element.style.left = x === null ? "" : `${Math.round(x)}px`;
  element.style.top = `${Math.round(y)}px`;
  element.dataset.placed = "";
};
const away = (element) => {
  delete element.dataset.placed;
};
const placeReply = (area, view) => {
  const button = document.getElementById(settings.reply_button_id);
  if (button === null) {
    return;
  }
  const found = selected();
  const rects = found === null ? [] : lineRects(found.range);
  if (rects.length === 0) {
    away(button);
    return;
  }
  const first = rects[0];
  const last = rects[rects.length - 1];
  const width = button.offsetWidth;
  const height = button.offsetHeight;
  const x = Math.min(Math.max(first.right - width, area.left + 8), area.right - width - 8);
  const above = first.top - height - 6;
  const y = above >= view.top + 4 ? above : last.bottom + 6;
  at(button, x - area.left, y - area.top);
};
// The links from passages to their notes.
const drawLinks = (paths) => {
  const svg = document.getElementById(settings.links_id);
  if (svg === null) {
    return;
  }
  while (svg.childElementCount > paths.length) {
    svg.lastElementChild.remove();
  }
  while (svg.childElementCount < paths.length) {
    svg.appendChild(document.createElementNS("http://www.w3.org/2000/svg", "path"));
  }
  paths.forEach((d, index) => {
    const path = svg.children[index];
    if (path.getAttribute("d") !== d) {
      path.setAttribute("d", d);
    }
  });
};
const place = () => {
  const area = layer()?.getBoundingClientRect();
  const box = chat();
  if (area === undefined || box === null) {
    highlight("quote-pending", []);
    return;
  }
  const editor = /** @type {HTMLElement | null} */ (document.querySelector(
    `#${settings.layer_id} .${settings.field_class}:not(.${settings.leaving_class})`,
  ));
  watch(box, editor);
  const view = box.getBoundingClientRect();
  const column = box.firstElementChild;
  const textRight = column === null
    ? view.right
    : column.getBoundingClientRect().right - parseFloat(getComputedStyle(column).paddingRight);
  scanSent(box);
  placeReply(area, view);
  // The quotes and the passage being commented, in the chat's order.
  const items = layout.quotes.map((quote) => ({
    key: `${layout.agent}:${quote.id}`,
    id: String(quote.id),
    anchor: quote.anchor,
    raw: quote.raw,
  }));
  if (layout.editor !== null) {
    const id = layout.editor.quote === null ? settings.new_field : String(layout.editor.quote);
    if (id === settings.new_field) {
      items.push({
        key: `${layout.agent}:new:${layout.editor.anchor.item}:${layout.editor.anchor.start}`,
        id,
        anchor: layout.editor.anchor,
        raw: layout.editor.raw,
      });
    }
  }
  items.sort((a, b) => a.anchor.item - b.anchor.item || a.anchor.start - b.anchor.start);
  // A range holds its nodes: one kept for a quote that went would keep a removed chat alive.
  const current = new Set(items.map((item) => item.key));
  for (const key of ranges.keys()) {
    if (!current.has(key)) {
      ranges.delete(key);
    }
  }
  const found = [];
  for (const item of items) {
    const range = rangeOf(item.key, item.anchor, item.raw);
    const rects = range === null ? [] : lineRects(range);
    found.push({ ...item, range, rects });
  }
  highlight("quote-pending", found.filter((item) => item.range !== null).map((item) => item.range));
  // Numbers sit at the end of the passage's last line, past the text's right edge.
  const pinX = textRight - area.left + 2;
  let lastPinY = -Infinity;
  for (const item of found) {
    const group = document.querySelector(
      `#${settings.layer_id} .${settings.pin_group_class}[data-quote="${item.id}"]`,
    );
    if (group === null) {
      continue;
    }
    group.toggleAttribute("data-editing", editor !== null && editor.dataset.quote === item.id);
    const last = item.rects[item.rects.length - 1];
    const middle = last === undefined ? 0 : last.top + last.height / 2;
    if (last === undefined || middle < view.top + 9 || middle > view.bottom - 9) {
      away(group);
      continue;
    }
    let y = middle - 9 - area.top;
    // Two passages that end on one line: the second number sits below the first.
    if (y < lastPinY + 20) {
      y = lastPinY + 20;
    }
    lastPinY = y;
    at(group, pinX, y);
    group.toggleAttribute("data-up", last.top > view.top + view.height / 2);
  }
  // Notes go in the strip, below the cards, in the chat's order, each below the one above. When
  // they do not all fit, every note takes one line; the ones with no room even then show their
  // numbers in the "+N" line under the others.
  const cards = document.querySelectorAll(
    `.${settings.blocks_class} .${settings.block_card_class}`,
  );
  const floor = cards.length > 0
    ? cards[cards.length - 1].getBoundingClientRect().bottom + 10
    : view.top + 8;
  const bottom = area.bottom - 8;
  const strip = layer();
  const more = document.getElementById(settings.more_id);
  const shown = [];
  for (const item of found) {
    const group = document.querySelector(
      `#${settings.layer_id} .${settings.pin_group_class}[data-quote="${item.id}"]`,
    );
    const own = /** @type {HTMLElement | null} */ (document.querySelector(
      `#${settings.layer_id} .${settings.note_class}[data-quote="${item.id}"]`,
    ));
    const editing = editor !== null && editor.dataset.quote === item.id &&
      editor.dataset.form === settings.note_form;
    const note = editing ? editor : own;
    group?.removeAttribute("data-note-visible");
    if (note === null) {
      continue;
    }
    if (!editing && note.dataset.placement !== settings.beside) {
      away(note);
      continue;
    }
    const first = item.rects[0];
    const last = item.rects[item.rects.length - 1];
    // The field keeps its form, in the strip or as a card, while its passage stays where it was
    // when the form was chosen: growing or shrinking never moves it from one to the other.
    const passageTop = first === undefined ? "" : String(Math.round(first.top));
    const kept = editing && editor.dataset.formAt === passageTop;
    if (kept && editor.dataset.fallback !== undefined) {
      continue;
    }
    // The field is measured in the strip's width. As a card it is wider, so its text takes fewer
    // lines: measured there, it would fit, move back, grow, and fall back again on every round.
    if (editing) {
      editor.dataset.formAt = passageTop;
      delete editor.dataset.fallback;
    }
    if (first === undefined || !(last.bottom > view.top && first.top < view.bottom)) {
      if (editing) {
        editor.dataset.fallback = "";
      } else {
        away(note);
      }
      continue;
    }
    shown.push({ id: item.id, group, note, editing, kept, first, last });
  }
  // The tops of the notes, each below the one above, and which fit above `limit`. The notes keep
  // the chat's order: once one has no room, none after it shows. A field with no room shows as a
  // card instead, and leaves its place to the notes after it. A field kept in the strip stays
  // there, and moves up as far as the notes above it allow.
  const stack = (heights, limit) => {
    const tops = [];
    const fits = [];
    let below = -Infinity;
    let blocked = false;
    for (const [index, entry] of shown.entries()) {
      let top = Math.max(entry.first.top - 10, floor, below + 8);
      let fit = !blocked && top + heights[index] <= limit;
      if (entry.kept && !fit) {
        top = Math.max(floor, below + 8, Math.min(top, limit - heights[index]));
        fit = true;
      }
      tops.push(top);
      fits.push(fit);
      if (fit) {
        below = top + heights[index];
      } else if (!entry.editing) {
        blocked = true;
      }
    }
    return { tops, fits, below };
  };
  const noteLeft = (placed) => shown.some((entry, index) => !entry.editing && !placed.fits[index]);
  // Full size first. Notes on one line are measured by copies out of the strip, which keeps its
  // form: leaving it would restart the animation of an opened note on every round.
  const fullHeights = () => {
    if (!strip.hasAttribute("data-compact")) {
      return shown.map((entry) => entry.note.offsetHeight);
    }
    const host = document.createElement("div");
    host.className = settings.measure_class;
    const copies = shown.map((entry) => {
      if (entry.editing) {
        return null;
      }
      const copy = entry.note.cloneNode(true);
      delete copy.dataset.open;
      host.appendChild(copy);
      return copy;
    });
    strip.appendChild(host);
    const heights = shown.map((entry, index) =>
      copies[index]?.offsetHeight ?? entry.note.offsetHeight
    );
    host.remove();
    return heights;
  };
  const full = fullHeights();
  const compact = noteLeft(stack(full, bottom));
  if (compact) {
    strip.setAttribute("data-compact", "");
  } else {
    strip.removeAttribute("data-compact");
    shown.forEach((entry) => foldNote(entry.note));
  }
  // An opened line shows over the lines below, which keep the place of a line.
  const lineHeight =
    shown.find((entry) => !entry.editing && !entry.note.matches(settings.open_note))?.note
      .offsetHeight ?? 30;
  const heights = shown.map((entry, index) => {
    if (!compact) {
      return full[index];
    }
    return !entry.editing && entry.note.matches(settings.open_note)
      ? lineHeight
      : entry.note.offsetHeight;
  });
  let placed = stack(heights, bottom);
  const hidden = new Set();
  // The "+N" line takes the last place, as tall as its numbers make it, which more notes going
  // there can make taller: a few rounds settle it.
  if (compact && noteLeft(placed) && more !== null) {
    let reserved = 0;
    for (let round = 0; round < 4; round++) {
      hidden.clear();
      shown.forEach((entry, index) => {
        if (!entry.editing && !placed.fits[index]) {
          hidden.add(entry.id);
        }
      });
      for (
        const item of /** @type {NodeListOf<HTMLElement>} */ (more.querySelectorAll(
          `.${settings.more_item_class}`,
        ))
      ) {
        item.toggleAttribute("data-shown", hidden.has(item.dataset.quote));
      }
      const height = more.offsetHeight;
      if (height <= reserved) {
        break;
      }
      reserved = height;
      placed = stack(heights, bottom - reserved - 8);
    }
  }
  const paths = [];
  let below = -Infinity;
  for (const [index, entry] of shown.entries()) {
    const { note, editing, group, last } = entry;
    if (!placed.fits[index]) {
      if (editing) {
        editor.dataset.fallback = "";
      } else {
        away(note);
        foldNote(note);
      }
      continue;
    }
    const slot = placed.tops[index];
    const top = compact && !editing && note.matches(settings.open_note)
      ? Math.max(Math.min(slot, bottom - note.offsetHeight), floor)
      : slot;
    below = slot + heights[index];
    at(note, null, top - area.top);
    const left = note.getBoundingClientRect().left;
    group?.setAttribute("data-note-visible", "");
    const x1 = pinX + 20;
    const y1 = last.top + last.height / 2 - area.top;
    const x2 = left - area.left;
    const middle = x2 - 12;
    const y2 = slot - area.top + (compact && !editing ? lineHeight / 2 : 17);
    if (x2 > x1) {
      paths.push(`M${x1} ${y1} H${middle} V${y2} H${x2}`);
    }
  }
  if (more !== null) {
    for (
      const item of /** @type {NodeListOf<HTMLElement>} */ (more.querySelectorAll(
        `.${settings.more_item_class}`,
      ))
    ) {
      item.toggleAttribute("data-shown", hidden.has(item.dataset.quote));
    }
    const count = more.querySelector(`.${settings.more_count_class}`);
    if (count !== null) {
      count.textContent = `+${hidden.size} more`;
    }
    if (hidden.size > 0) {
      at(more, null, Math.max(below + 8, floor) - area.top);
    } else {
      away(more);
    }
  }
  drawLinks(paths);
  // The comment field as a card: in a narrow chat, for a hidden comment, or when the strip has no
  // room. A quote's field takes its number's card place, a new quote's goes under its passage.
  if (
    editor !== null &&
    (editor.dataset.form !== settings.note_form || editor.dataset.fallback !== undefined)
  ) {
    const item = found.find((candidate) => candidate.id === editor.dataset.quote);
    const first = item?.rects[0];
    const last = item?.rects[item.rects.length - 1];
    const width = editor.offsetWidth;
    const height = editor.offsetHeight;
    let x;
    let y;
    if (editor.dataset.quote !== settings.new_field && last !== undefined) {
      // Where the number is, placed or not: the field stays in its column while the chat scrolls,
      // and on the side it opened on, so it never jumps.
      const numberTop = last.top + last.height / 2 - 9;
      if (editor.dataset.sideOf !== editor.dataset.quote) {
        editor.dataset.sideOf = editor.dataset.quote;
        editor.dataset.side = last.top > view.top + view.height / 2 ? "up" : "down";
      }
      x = Math.min(Math.max(textRight + 24 - width, area.left + 8), area.right - width - 8);
      y = editor.dataset.side === "up" ? numberTop - 8 - height : numberTop + 26;
    } else {
      x = first === undefined ? view.left + 20 : first.left;
      x = Math.min(Math.max(x, area.left + 8), textRight - width);
      y = last === undefined ? view.bottom - height - 8 : last.bottom + 8;
      // The side is chosen where the passage is, and kept while only the field grows or shrinks:
      // a field under its passage that grows past the view would jump above it.
      const passageTop = first === undefined ? "" : String(Math.round(first.top));
      if (editor.dataset.passageAt !== passageTop) {
        editor.dataset.passageAt = passageTop;
        editor.dataset.passageSide = y + height > view.bottom - 8 && first !== undefined
          ? "up"
          : "down";
      }
      if (editor.dataset.passageSide === "up" && first !== undefined) {
        y = first.top - height - 8;
      }
    }
    y = Math.min(Math.max(y, view.top + 8), view.bottom - height - 8);
    at(editor, x - area.left, y - area.top);
  }
  // A hidden field takes no focus: it takes it once placed, the first time.
  if (
    editor !== null && editor.dataset.placed !== undefined && editor.dataset.focused === undefined
  ) {
    editor.dataset.focused = "";
    const field = editor.querySelector("textarea");
    if (field !== null) {
      const clicked = caretClick !== null && caretClick.quote === editor.dataset.quote
        ? caretClick.offset
        : field.value.length;
      const caret = Math.min(clicked, field.value.length);
      field.focus();
      field.setSelectionRange(caret, caret);
    }
    caretClick = null;
  }
};
// After a send: each quote of a message you sent underlines its passage in an earlier entry.
const sentFound = new WeakMap();
let sent = [];
const normalize = (text) => text.replace(/\s+/g, " ").trim();
const findNormalized = (root, wanted) => {
  if (!normalize(root.textContent).includes(wanted)) {
    return null;
  }
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  let text = "";
  const nodes = [];
  const offsets = [];
  let space = true;
  for (let node = walker.nextNode(); node !== null; node = walker.nextNode()) {
    const data = /** @type {Text} */ (node).data;
    for (let index = 0; index < data.length; index += 1) {
      const blank = /\s/.test(data[index]);
      if (blank && space) {
        continue;
      }
      text += blank ? " " : data[index];
      nodes.push(node);
      offsets.push(index);
      space = blank;
    }
  }
  const start = text.indexOf(wanted);
  if (start === -1) {
    return null;
  }
  const end = start + wanted.length - 1;
  const range = document.createRange();
  range.setStart(nodes[start], offsets[start]);
  range.setEnd(nodes[end], offsets[end] + 1);
  return range;
};
// The text after a quote, up to the next quote: the comment on it, at most its first block.
const commentAfter = (quote) => {
  const next = quote.nextElementSibling;
  return next === null || next.tagName === "BLOCKQUOTE" ? "" : normalize(next.textContent);
};
const unlink = (quote) => {
  for (const name of ["data-quote-link", "tabindex", "role", "title"]) {
    quote.removeAttribute(name);
  }
};
let sentDirty = true;
const scanSent = (box) => {
  if (!sentDirty) {
    return;
  }
  sentDirty = false;
  const entries = Array.from(box.getElementsByClassName(settings.entry_class));
  const found = [];
  entries.forEach((entry, index) => {
    for (
      const quote of entry.querySelectorAll(
        `.${settings.user_bubble_class} .${settings.markdown_class} > blockquote`,
      )
    ) {
      const wanted = normalize(quote.textContent);
      let hit = sentFound.get(quote);
      // A passage not found stays so until older entries load above it.
      if (hit !== undefined && hit.missed !== undefined && hit.missed === index) {
        unlink(quote);
        continue;
      }
      if (
        hit !== undefined &&
        (hit.missed !== undefined ||
          !(hit.range.startContainer.isConnected && normalize(hit.range.toString()) === wanted))
      ) {
        hit = undefined;
      }
      for (let back = index - 1; hit === undefined && back >= 0 && wanted.length > 0; back -= 1) {
        const root = shownOf(entries[back]);
        const range = root === null ? null : findNormalized(root, wanted);
        if (range !== null) {
          hit = { range, root, entry, comment: commentAfter(quote) };
          sentFound.set(quote, hit);
        }
      }
      if (hit === undefined) {
        sentFound.set(quote, { missed: index });
        unlink(quote);
        continue;
      }
      if (!quote.hasAttribute("data-quote-link")) {
        quote.setAttribute("data-quote-link", "");
        quote.setAttribute("tabindex", "0");
        quote.setAttribute("role", "button");
        quote.setAttribute("title", settings.show_passage);
      }
      found.push(hit);
    }
  });
  sent = found;
  highlight("quote-sent", sent.map((hit) => hit.range));
};
// Scrolls the chat until `rect()` sits in the middle of its view, once now and once the entries
// that came into view took their real height.
const center = (rect) => {
  const box = chat();
  if (box === null) {
    return;
  }
  const scroll = () => {
    const target = rect();
    const view = box.getBoundingClientRect();
    box.scrollTop += target.top - view.top - Math.max(12, (box.clientHeight - target.height) / 2);
  };
  scroll();
  requestAnimationFrame(scroll);
};
let flashTimer = null;
const flash = (range) => {
  highlight("quote-flash", [range]);
  clearTimeout(flashTimer);
  flashTimer = setTimeout(() => highlight("quote-flash", []), settings.flash_ms);
};
const revealRange = (range) => {
  center(() => range.getBoundingClientRect());
  flash(range);
};
const revealEntry = (entry) => {
  const element = shownOf(entry);
  if (element === null) {
    return;
  }
  center(() => element.getBoundingClientRect());
  element.classList.remove(settings.revealed_class);
  void element.offsetWidth;
  element.classList.add(settings.revealed_class);
  element.addEventListener(
    "animationend",
    () => element.classList.remove(settings.revealed_class),
    { once: true },
  );
};
// "You replied", while the pointer is on an underlined passage or on the card.
let replied = null;
let pointer = null;
let hideTimer = null;
const repliedCard = (hit) => {
  const card = document.createElement("div");
  card.className = "popover replied-card";
  const head = document.createElement("span");
  head.className = "replied-head";
  head.textContent = settings.you_replied;
  card.appendChild(head);
  if (hit.comment !== "") {
    const comment = document.createElement("p");
    comment.textContent = hit.comment;
    card.appendChild(comment);
  }
  const go = document.createElement("button");
  go.type = "button";
  go.className = "link-button replied-go";
  go.textContent = settings.show_message;
  go.addEventListener("click", () => {
    hideReplied();
    revealEntry(hit.entry);
  });
  card.appendChild(go);
  return card;
};
const hideReplied = () => {
  clearTimeout(hideTimer);
  hideTimer = null;
  document.getElementById(settings.replied_host_id)?.replaceChildren();
  replied = null;
};
const inside = (rect, point, margin) =>
  point.x >= rect.left - margin && point.x <= rect.right + margin &&
  point.y >= rect.top - margin && point.y <= rect.bottom + margin;
const hover = () => {
  const host = document.getElementById(settings.replied_host_id);
  const area = layer()?.getBoundingClientRect();
  const view = chat()?.getBoundingClientRect();
  if (host === null || area === undefined || view === undefined || pointer === null) {
    return;
  }
  const card = host.firstElementChild;
  if (card !== null && inside(card.getBoundingClientRect(), pointer, 4)) {
    clearTimeout(hideTimer);
    hideTimer = null;
    return;
  }
  // A passage's rects can lie under other elements, as when it is scrolled out of the chat: the
  // element under the pointer must be in the passage's entry and overlap the passage.
  const under = document.elementFromPoint(pointer.x, pointer.y);
  let hit = null;
  let hitRect = null;
  for (const candidate of sent) {
    if (
      under === null || !candidate.root.contains(under) || !candidate.range.intersectsNode(under)
    ) {
      continue;
    }
    const rect = lineRects(candidate.range).find((line) => inside(line, pointer, 1));
    if (rect !== undefined) {
      hit = candidate;
      hitRect = rect;
      break;
    }
  }
  if (hit === null) {
    if (replied !== null && hideTimer === null) {
      hideTimer = setTimeout(hideReplied, settings.hide_ms);
    }
    return;
  }
  clearTimeout(hideTimer);
  hideTimer = null;
  if (replied === hit) {
    return;
  }
  replied = hit;
  const shown = repliedCard(hit);
  host.replaceChildren(shown);
  const x = Math.min(hitRect.left, area.right - shown.offsetWidth - 8);
  let y = hitRect.bottom + 6;
  if (y + shown.offsetHeight > view.bottom - 8) {
    y = hitRect.top - 6 - shown.offsetHeight;
  }
  at(shown, x - area.left, y - area.top);
};
let hoverQueued = false;
document.addEventListener("mousemove", (event) => {
  pointer = { x: event.clientX, y: event.clientY };
  if (!hoverQueued) {
    hoverQueued = true;
    requestAnimationFrame(() => {
      hoverQueued = false;
      hover();
    });
  }
}, { passive: true });
let queued = false;
const schedule = () => {
  if (!queued) {
    queued = true;
    requestAnimationFrame(() => {
      queued = false;
      place();
    });
  }
};
// The comment field's own height places it in the same frame: a field above its passage that
// grows would cover the passage for a frame.
const resizes = new ResizeObserver((entries) => {
  if (entries.some((entry) => entry.target.classList.contains(settings.field_class))) {
    place();
  } else {
    schedule();
  }
});
let watched = [];
const watch = (box, editor) => {
  const now = [
    box,
    box.firstElementChild,
    document.querySelector(`.${settings.blocks_class}`),
    layer(),
    editor,
  ].filter((element) => element !== null);
  if (now.length === watched.length && now.every((element, index) => element === watched[index])) {
    return;
  }
  resizes.disconnect();
  now.forEach((element) => resizes.observe(element));
  watched = now;
};
new MutationObserver((records) => {
  const own = layer();
  if (records.some((record) => own === null || !own.contains(record.target))) {
    sentDirty = true;
    schedule();
  }
}).observe(document.body, { childList: true, subtree: true, characterData: true });
document.addEventListener("scroll", () => {
  schedule();
  if (replied !== null) {
    hideReplied();
  }
}, { capture: true, passive: true });
document.addEventListener("selectionchange", schedule);
// A part of the comment field that animates its height has set its first frame.
document.addEventListener(settings.height_event, (event) => {
  if (
    event.target instanceof Element && event.target.closest(`.${settings.field_class}`) !== null
  ) {
    place();
  }
});
window.addEventListener("resize", schedule);
// A press on Reply keeps the selection it replies to.
document.addEventListener("pointerdown", (event) => {
  if (
    event.target instanceof Element && event.target.closest(`#${settings.reply_button_id}`) !== null
  ) {
    event.preventDefault();
  }
}, true);
// A click that is no drag clears the selection wherever it lands: WebKit keeps it on a press on a
// button or a link. Reply keeps it, a click in a field moves it there, Shift extends it, and a
// double or triple click selects a word or a line. The click's handlers run first and see the
// selection: a call's line stays as it is when the click lands in its selection. A selection the
// click changed stays, as the caret a click on text leaves, which Shift+click extends from.
let selectedAtPress = null;
const endsOf = (
  selection,
) => [selection.anchorNode, selection.anchorOffset, selection.focusNode, selection.focusOffset];
document.addEventListener("mousedown", (event) => {
  const selection = document.getSelection();
  const plain = event.button === 0 && !event.shiftKey && event.detail <= 1;
  selectedAtPress = plain && selection !== null && !selection.isCollapsed
    ? { x: event.clientX, y: event.clientY, ends: endsOf(selection) }
    : null;
}, true);
document.addEventListener("click", (event) => {
  const press = selectedAtPress;
  selectedAtPress = null;
  if (press === null || !(event.target instanceof Element)) {
    return;
  }
  const moved =
    Math.hypot(event.clientX - press.x, event.clientY - press.y) > settings.click_slop_px;
  const keeps =
    event.target.closest(`#${settings.reply_button_id}, input, textarea, [contenteditable]`) !==
      null;
  if (moved || keeps) {
    return;
  }
  setTimeout(() => {
    const selection = document.getSelection();
    if (
      selection !== null && !selection.isCollapsed &&
      endsOf(selection).every((end, index) => end === press.ends[index])
    ) {
      selection.removeAllRanges();
    }
  }, 0);
}, true);
const revealSent = (quote) => {
  const hit = sentFound.get(quote);
  if (hit !== undefined && hit.range !== undefined) {
    revealRange(hit.range);
  }
};
const openNotes = () =>
  document.querySelectorAll(`#${settings.layer_id} .${settings.note_class}[data-open]`);
const openNote = (note) => {
  note.dataset.open = "";
  note.setAttribute(settings.takes_escape_attribute, "");
  schedule();
};
const foldNote = (note) => {
  delete note.dataset.open;
  note.removeAttribute(settings.takes_escape_attribute);
};
const foldNotes = (except) => {
  let folded = false;
  for (const note of openNotes()) {
    if (note !== except) {
      foldNote(note);
      folded = true;
    }
  }
  if (folded) {
    schedule();
  }
  return folded;
};
document.addEventListener("click", (event) => {
  if (!(event.target instanceof Element)) {
    return;
  }
  const note = event.target.closest(`#${settings.layer_id}[data-compact] .${settings.note_class}`);
  foldNotes(note);
  // On one line, a click opens the note; its buttons still act at once.
  if (
    note !== null && !note.matches(settings.open_note) && event.target.closest("button") === null
  ) {
    event.preventDefault();
    event.stopPropagation();
    openNote(note);
  }
}, true);
// A note on one line shows in full while it holds the focus: its place follows.
document.addEventListener("focusin", (event) => {
  if (event.target instanceof Element && event.target.closest(`#${settings.layer_id}`) !== null) {
    schedule();
  }
});
document.addEventListener("focusout", (event) => {
  if (event.target instanceof Element && event.target.closest(`#${settings.layer_id}`) !== null) {
    schedule();
  }
});
document.addEventListener("mouseout", (event) => {
  if (!(event.target instanceof Element)) {
    return;
  }
  const note = event.target.closest(`.${settings.note_class}[data-open]`);
  if (
    note !== null && !(event.relatedTarget instanceof Node && note.contains(event.relatedTarget))
  ) {
    foldNote(note);
    schedule();
  }
});
document.addEventListener("click", (event) => {
  caretClick = null;
  if (!(event.target instanceof Element)) {
    return;
  }
  const comment = /** @type {HTMLElement | null} */ (event.target.closest(
    `.${settings.comment_text_class}[data-quote]`,
  ));
  if (comment !== null) {
    const point = document.caretRangeFromPoint(event.clientX, event.clientY);
    if (point !== null && comment.contains(point.startContainer)) {
      caretClick = { quote: comment.dataset.quote, offset: point.startOffset };
    }
    return;
  }
  if (event.target.closest(`#${settings.reply_button_id}`) !== null) {
    reply();
    return;
  }
  const quote = event.target.closest("[data-quote-link]");
  const own = event.target.closest("a, button");
  const ownInQuote = own !== null && quote !== null && quote.contains(own);
  if (quote !== null && !ownInQuote && document.getSelection()?.isCollapsed !== false) {
    revealSent(quote);
  }
});
document.addEventListener("keydown", (event) => {
  if (event.isComposing) {
    return;
  }
  const command = event.ctrlKey || event.metaKey;
  const target = event.target;
  if (
    target instanceof Element && target.closest(`[${settings.records_keys_attribute}]`) !== null
  ) {
    return;
  }
  if (
    command && !event.altKey && !event.shiftKey && event.key.toLowerCase() === settings.reply_key
  ) {
    // Ctrl+R would reload the page.
    event.preventDefault();
    reply();
    return;
  }
  if (command || event.altKey) {
    return;
  }
  // An Esc that folds a note does nothing else: the page's key script leaves it alone.
  if (event.key === "Escape" && foldNotes(null)) {
    event.preventDefault();
    return;
  }
  // That Enter stops the dictation: the page's key script sends it. Out of a dictation, the
  // field's own key handler saves the comment.
  if (
    target instanceof HTMLTextAreaElement && target.id === settings.comment_field_id &&
    event.key === "Enter" && !event.shiftKey && target.hasAttribute(settings.dictating_attribute)
  ) {
    event.preventDefault();
    return;
  }
  if (
    target instanceof Element && target.matches("[data-quote-link]") &&
    (event.key === "Enter" || event.key === " ")
  ) {
    event.preventDefault();
    revealSent(target);
  }
}, true);
for (;;) {
  const command = await dioxus.recv();
  if (command.type === "layout") {
    layout = command;
    schedule();
  } else if (command.type === "reveal") {
    const kept = ranges.get(`${layout.agent}:${command.id}`);
    if (kept !== undefined) {
      revealRange(kept.range);
    }
  }
}
