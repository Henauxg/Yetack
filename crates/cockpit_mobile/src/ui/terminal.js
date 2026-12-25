// Draws one terminal in the element `settings.screen` names, for as long as that element is on the
// page. The messages from the app come one at a time, and a `null` ends the script.
const settings = await dioxus.recv();
const send = (message) => dioxus.send(message);
const byId = (id) => /** @type {HTMLElement} */ (document.getElementById(id));
const screen = byId(settings.screen);
const keyRow = byId(settings.keys);
// The menu over a long press, and the one over a web address.
const menu = byId(settings.menu);
const linkMenu = byId(settings.link_menu);
// What says that the terminal waits for the output to rest.
const behindNote = byId(settings.behind);
const listening = new AbortController();
const { signal } = listening;
const style = getComputedStyle(document.documentElement);
const color = (name) => style.getPropertyValue(name).trim();

// The terminal on the screen, `null` before the first one drew, and the one that waits for the kept
// output to take its place. The keyboard's field and the touches belong to neither.
let entry = null;
let next = null;
let ended = false;
// The output that may wait for the kept output, in bytes: what the daemon keeps.
const KEPT_BYTES = 512 * 1024;

// ghostty-web's module, which the page keeps once a terminal loaded it.
function libraryFrom(source) {
  const url = URL.createObjectURL(new Blob([source], { type: "text/javascript" }));
  return import(url).finally(() => URL.revokeObjectURL(url));
}

// Opens a terminal at the size of the screen, out of sight, then asks for the output the daemon
// kept. Each terminal has a ghostty-web instance of its own: a new terminal can show the text of a
// closed one that had its memory (coder/ghostty-web#141).
let starting = false;
async function start() {
  starting = true;
  try {
    const ghostty = await window.yetackGhostty;
    const instance = await ghostty.Ghostty.load();
    if (ended) return;
    next = openTerminal(ghostty, instance);
    fit(next);
    send({ type: "attach" });
  } catch (error) {
    window.yetackGhostty = undefined;
    send({ type: "failed", text: String(error) });
  } finally {
    starting = false;
  }
}

function openTerminal(ghostty, instance) {
  const box = document.createElement("div");
  box.className = "terminal-box waiting";
  // The keyboard's field and the touches are beside it.
  box.inert = true;
  screen.prepend(box);
  const term = new ghostty.Terminal({
    ghostty: instance,
    fontSize: settings.font_size,
    fontFamily: color("--mono"),
    cursorBlink: false,
    scrollback: settings.scrollback_bytes,
    theme: {
      background: color("--terminal-bg"),
      foreground: color("--terminal-text"),
      cursor: color("--teal"),
      selectionBackground: "rgba(45, 212, 191, 0.35)",
      selectionForeground: color("--terminal-text"),
    },
  });
  const documentListeners = openIn(term, box);
  sizeCells(term);
  const drawer = drawerFor(term, box, screen);
  // A resize of a terminal that holds an OSC 8 link can hang ghostty-web for good
  // (coder/ghostty-web#240).
  const hyperlinks = osc8Filter();
  const writeAll = term.write.bind(term);
  term.write = (data, callback) => {
    const kept = hyperlinks.filter(data);
    // ghostty-web throws on an empty write.
    if (kept.length > 0) writeAll(kept, callback);
  };
  const replaying = { on: false, answers: false };
  tellAnswersApart(term, sendInput, (data) => {
    if (!replaying.on || replaying.answers) sendAnswer(data);
  });
  // The text moves from under the menu and its selection.
  term.onResize(() => {
    if (!replaying.on) hideMenus();
  });
  term.inputHandler.onDataCallback = typeKey;
  return {
    term,
    box,
    drawer,
    documentListeners,
    hyperlinks,
    replaying,
    sendAnswer,
    sizer: sizeKeeperFor(term, box, { roomFor: roomUnderNote, sendSize, tell: sizeNote.show }),
    scrollbar: scrollbarFor(term, box),
    // Where the shell's output shown ends.
    end: 0,
    // The output that waits for the kept output, and its size in bytes.
    pending: [],
    waiting: 0,
  };
}

const sendInput = (data) => send({ type: "input", data });
const sendAnswer = (data) => send({ type: "answer", data });
const sendSize = ({ cols, rows }) => send({ type: "resize", cols, rows });

// Says that the terminal has another device's size. It covers the screen's top rather than shorten
// it: the size that its button takes is the whole screen's.
const sizeNote = sizeNoteFor(() => sendInput(""));
function roomUnderNote() {
  const box = (entry ?? next).box;
  const top = sizeNote.note.offsetHeight;
  return {
    top,
    width: box.clientWidth - settings.scrollbar_px,
    height: box.clientHeight - top,
  };
}

// Gives the cells the font's own width, and room between the lines. ghostty-web rounds the width up
// to a whole CSS pixel, which costs a phone five columns, and leaves the lines no room. The cells
// still end on device pixels.
function sizeCells({ renderer, options }) {
  const onPixels = (size) => Math.round(size * devicePixelRatio) / devicePixelRatio;
  const { ctx, metrics } = renderer;
  ctx.font = `${options.fontSize}px ${options.fontFamily}`;
  const height = onPixels(options.fontSize * settings.line_height);
  renderer.metrics = {
    width: onPixels(ctx.measureText("M").width),
    height,
    baseline: onPixels(metrics.baseline + (height - metrics.height) / 2),
  };
}

function dispose({ term, box, drawer, sizer, documentListeners }) {
  drawer.dispose();
  sizer.dispose();
  box.remove();
  try {
    term.dispose();
  } catch (error) {
    send({ type: "problem", text: `dispose: ${error}` });
  }
  for (const [type, listener, options] of documentListeners) {
    document.removeEventListener(type, listener, options);
  }
}

// Says the cells a terminal's screen has room for. The strip at the right holds the scrollbar.
function fit(opened) {
  if (opened === null || opened.box.clientWidth === 0) return;
  const { width, height } = opened.term.renderer.getMetrics();
  opened.sizer.fit({
    cols: Math.max(2, Math.floor((opened.box.clientWidth - settings.scrollbar_px) / width)),
    rows: Math.max(1, Math.floor(opened.box.clientHeight / height)),
  });
}
let settling = 0;
const sizes = new ResizeObserver(() => {
  entry?.sizer.follow();
  entry?.scrollbar();
  clearTimeout(settling);
  // The keyboard moves the page a step at a time: each size would make the shell draw again.
  settling = setTimeout(() => {
    fit(entry);
    fit(next);
  }, settings.settle_ms);
});

// The terminal on the screen lacks output, and takes no more: a new one takes its place once the
// output rests. What is typed still goes to the shell. `null` while it lacks none.
let behind = null;
// When the terminal started again.
const restarts = [];
let restarting = 0;
// How many times in a row the kept output could not be drawn.
let failedDraws = 0;

function fallBehind() {
  if (behind !== null) return;
  const now = performance.now();
  behind = { since: now, plan: restPlan(restarts, now, failedDraws) };
  const isLong = behind.plan !== SHORT_REST;
  behindNote.inert = !isLong;
  behindNote.toggleAttribute("data-shown", isLong);
  restartLater();
}
function restartLater() {
  clearTimeout(restarting);
  if (behind.plan === NO_RESTART) return;
  restarting = setTimeout(restart, restartWait(behind.plan, behind.since, performance.now()));
}
function restart() {
  clearTimeout(restarting);
  if (behind === null || starting || next !== null) return;
  restarts.push(performance.now());
  if (restarts.length > RESTARTS_IN_A_ROW) restarts.shift();
  start();
}
behindNote.addEventListener("mousedown", (event) => event.preventDefault(), { signal });
behindNote.addEventListener("click", () => {
  failedDraws = 0;
  restart();
}, { signal });

// Takes output that starts at byte `offset`, and the size the shell writes for after it, `null` when
// it stays the same.
function takeOutput(offset, data, size) {
  if (next !== null) {
    // Past what the daemon keeps, the gap this leaves asks for it again.
    if (next.waiting + data.length > KEPT_BYTES) {
      next.pending = [];
      next.waiting = 0;
    }
    next.pending.push([offset, data, size]);
    next.waiting += data.length;
  } else if (behind !== null) {
    restartLater();
  } else if (entry !== null) {
    write(offset, data, size);
  }
}

function write(offset, data, size) {
  const { does, from } = outputStep(entry.end, offset, data.length);
  if (does === "lost") {
    fallBehind();
  } else if (does === "write") {
    writeKeepingView(entry.term, data.subarray(from));
    entry.end = offset + data.length;
    entry.scrollbar();
    wroteOutput();
  }
  // A size from before the kept output's end is an old one.
  if (size !== null && does !== "lost" && offset + data.length === entry.end) {
    entry.sizer.take(size);
  }
}

// Draws the kept output in the terminal that waits for it, which then takes the screen.
function showKept({ offset, data, sizes, fresh, tells_sizes: tells }) {
  if (next === null) return;
  const opened = next;
  const kept = bytes(data);
  try {
    replay(opened, offset, kept, sizes, fresh, tells);
  } catch (error) {
    next = null;
    dispose(opened);
    behind = null;
    failedDraws += 1;
    fallBehind();
    throw error;
  }
  next = null;
  failedDraws = 0;
  opened.end = offset + kept.length;
  hideMenus();
  opened.box.classList.remove("waiting");
  opened.box.classList.toggle("instant", entry !== null);
  if (entry !== null) dispose(entry);
  entry = opened;
  behind = null;
  behindNote.inert = true;
  behindNote.removeAttribute("data-shown");
  entry.scrollbar();
  wroteOutput();
  for (const [at, waited, size] of opened.pending.splice(0)) {
    if (behind === null) write(at, waited, size);
  }
}

let wroteAt = 0;
function wroteOutput() {
  wroteAt = performance.now();
  tellLines();
  if (command !== null) offerCommand();
}

// The command that waits for the prompt of a new terminal, for the user to run.
let command = null;
let offering = 0;
function offerCommand() {
  clearTimeout(offering);
  if (command === null || entry === null) return;
  const wait = commandWait(entry.term.hasBracketedPaste(), performance.now() - wroteAt);
  if (wait > 0) {
    offering = setTimeout(offerCommand, wait);
    return;
  }
  const text = command;
  command = null;
  pasteInto(entry.term, text);
}

// The last lines with text go to the app once the output rests, for the terminal's card. A shell
// that writes without end tells them once a second.
let linesTimer = 0;
let linesDue = 0;
function tellLines() {
  const now = performance.now();
  if (linesTimer === 0) linesDue = now + 1000;
  clearTimeout(linesTimer);
  linesTimer = setTimeout(() => {
    linesTimer = 0;
    if (entry !== null) send({ type: "lines", lines: lastLines(entry.term) });
  }, Math.min(settings.lines_rest_ms, Math.max(0, linesDue - now)));
}
function lastLines(term) {
  const buffer = term.buffer.active;
  const last = term.getScrollbackLength() + term.rows - 1;
  const lines = [];
  for (let y = last; y >= Math.max(0, last - 200) && lines.length < settings.card_lines; y--) {
    const text = buffer.getLine(y)?.translateToString(true) ?? "";
    if (text.trim() !== "") lines.unshift(text);
  }
  return lines;
}

// Ctrl's button holds for the next key, or until its next tap after a double tap.
let ctrl = CTRL_OFF;
function setCtrl(next) {
  ctrl = next;
  const button = keyRow.querySelector('[value="Control"]');
  button.classList.toggle("on", ctrl.state !== "off");
  button.classList.toggle("held", ctrl.state === "held");
  button.setAttribute("aria-pressed", String(ctrl.state !== "off"));
}

// What the field holds before the typed text. The keyboard's backspace changes a field only while
// it has text to take, and no word of the keyboard's goes over a line end.
const FIELD_START = "\n".repeat(200);
// The most characters the field keeps, as while an editor takes keys without an Enter.
const MOST_KEPT = 5000;

// Takes what the keyboard types. A phone's keyboard sends no key for a letter: it changes the text
// of a field, and may change it again as it corrects a word. The field outlives each terminal, so
// that the keyboard stays open and keeps the word it composes.
const field = document.createElement("textarea");
field.className = "terminal-field";
field.setAttribute("aria-label", "Terminal input");
field.setAttribute("autocapitalize", "off");
field.setAttribute("autocorrect", "off");
field.spellcheck = false;
let fieldText = "";
let composing = false;
// The composed text that a fresh start took out of the field: the keyboard may still hold it, and
// write it again with the next letter.
let dropped = "";
function startField() {
  const composed = composing && field.value.startsWith(FIELD_START);
  dropped = composed ? field.value.slice(FIELD_START.length) : "";
  fieldText = FIELD_START;
  field.value = FIELD_START;
  keepCaretAtEnd();
}
// A field that changes while the keyboard writes in it loses the place of the word it composes.
const startSoon = () => setTimeout(startField, 0);

// The shell's cursor does not follow the field's caret, which a slide on the space bar moves.
function keepCaretAtEnd() {
  const end = field.value.length;
  const { selectionStart: from, selectionEnd: to } = field;
  if (!composing && from === to && to !== end) field.setSelectionRange(end, end);
}

// Everything typed goes to the shell here: ghostty-web's keys, and the field's text.
function type(data) {
  hideMenus();
  entry?.term.scrollToBottom();
  sendInput(data);
}
function withCtrl(data) {
  if (ctrl.state === "off") return data;
  setCtrl(ctrlUsed(ctrl));
  return controlOf(data);
}
// A key the row or a real keyboard sends may change the shell's line: the field starts afresh, so
// that the keyboard corrects no word from before it.
function typeKey(data) {
  type(data.length === 1 ? withCtrl(data) : data);
  startField();
}

function paste(text) {
  if (!text || entry === null) return;
  hideMenus();
  if (runsAtOnce(text, entry.term.hasBracketedPaste())) {
    field.blur();
    send({ type: "ask_paste", text });
  } else {
    pasteInto(entry.term, text);
  }
}

field.addEventListener("input", () => {
  const again = FIELD_START + dropped;
  // One letter is more likely typed than written again.
  if (dropped.length > 1 && field.value.startsWith(again)) fieldText = again;
  dropped = "";
  const { erased, text, elsewhere } = typedChange(fieldText, field.value, FIELD_START.length);
  fieldText = field.value;
  let fresh = elsewhere;
  if (erased > 0) type(ERASE.repeat(erased));
  if (isPasted(text, erased)) {
    paste(text);
  } else {
    const word = text.replace("\n", "");
    if (word !== "") {
      fresh ||= ctrl.state !== "off";
      type(withCtrl(word));
    }
    if (word !== text) {
      type("\r");
      fresh = true;
    }
  }
  if (field.value.length < FIELD_START.length / 2 || field.value.length > MOST_KEPT) fresh = true;
  if (fresh) startSoon();
});
field.addEventListener("compositionstart", () => composing = true);
field.addEventListener("compositionend", () => {
  composing = false;
  setTimeout(keepCaretAtEnd, 0);
});
field.addEventListener("focus", startField);
field.addEventListener("keydown", (event) => {
  // The page's Escape would leave the screen.
  event.stopPropagation();
  entry?.term.inputHandler.handleKeyDown(event);
});
field.addEventListener("paste", (event) => {
  event.preventDefault();
  paste(event.clipboardData?.getData("text/plain"));
});
document.addEventListener("selectionchange", () => {
  if (document.activeElement === field) keepCaretAtEnd();
}, { signal });

// Presses `key`, by its `KeyboardEvent.key`, which ghostty-web turns into what the shell expects in
// its present mode.
function press(key, ctrlKey = false) {
  entry?.term.inputHandler.handleKeyDown(
    new KeyboardEvent("keydown", { key, code: key, ctrlKey, cancelable: true }),
  );
}
// The field keeps the focus, and the keyboard stays as it is.
keyRow.addEventListener("mousedown", (event) => event.preventDefault(), { signal });
keyRow.addEventListener("click", (event) => {
  const button = /** @type {Element} */ (event.target).closest("button");
  if (button?.value === "Control") {
    setCtrl(ctrlTapped(ctrl, performance.now()));
  } else if (button) {
    const ctrlKey = ctrl.state !== "off";
    setCtrl(ctrlUsed(ctrl));
    press(button.value, ctrlKey);
  }
}, { signal });

// Opens the keyboard. A field that has the focus already, whose keyboard the user closed, needs
// the focus afresh: the page is then as tall as it gets.
let tallest = 0;
let pageWidth = 0;
function openKeyboard() {
  if (document.activeElement === field && innerHeight >= tallest) field.blur();
  field.focus({ preventScroll: true });
}
const measurePage = () => {
  // A phone turned on its side has another height.
  tallest = innerWidth === pageWidth ? Math.max(tallest, innerHeight) : innerHeight;
  pageWidth = innerWidth;
};
measurePage();
addEventListener("resize", measurePage, { signal });

const LONG_PRESS_MS = 450;
// How long after a tap a second one makes a double tap.
const ZOOM_TAP_MS = 300;
// How far a finger may move, in pixels, before its touch is no tap.
const TAP_ROOM = 9;

// Takes the touches over the terminal. A tap opens the keyboard, or the menu of a web address, a
// finger that moves scrolls, and one that rests selects. A double tap zooms a terminal shrunk to
// fit, over which a moving finger then moves the view.
const layer = document.createElement("div");
layer.className = "terminal-touch";
let touch = null;
let resting = 0;
let gliding = 0;
// The tap that waits for a second one, while the terminal can zoom.
let tapping = 0;
// The lines a moving finger has asked for that are no whole line yet.
let partOfLine = 0;

// Scrolls `lines` up, a whole line at a time: between two lines, ghostty-web draws a wrong row
// under the history. A full-screen program has no history here: it gets the arrows, unless they
// would take the terminal from another device.
function scrollUp(lines) {
  if (entry === null) return;
  const { term } = entry;
  partOfLine += lines;
  const whole = Math.trunc(partOfLine);
  partOfLine -= whole;
  if (whole === 0) return;
  if (!term.wasmTerm.isAlternateScreen()) {
    term.scrollToLine(Math.round(term.getViewportY()) + whole);
    return;
  }
  if (entry.sizer.isAway()) return;
  for (let line = 0; line < Math.abs(whole); line++) press(whole > 0 ? "ArrowUp" : "ArrowDown");
}
function glide(speed) {
  let last = performance.now();
  const step = (now) => {
    const elapsed = Math.min(now - last, 50);
    last = now;
    speed *= Math.exp(-elapsed / 325);
    if (Math.abs(speed) < 0.002 || ended) {
      gliding = 0;
      return;
    }
    scrollUp(speed * elapsed);
    gliding = requestAnimationFrame(step);
  };
  gliding = requestAnimationFrame(step);
}

// The height of a line on the screen.
const lineHeight = ({ term, sizer }) => term.renderer.getMetrics().height * sizer.scale();
function cellAt({ term, sizer }, { x, y }) {
  const { left, top } = term.canvas.getBoundingClientRect();
  const scale = sizer.scale();
  const { col, row } = term.selectionManager.pixelToCell((x - left) / scale, (y - top) / scale);
  return { col, absoluteRow: term.selectionManager.viewportRowToAbsolute(row) };
}
function select({ term, drawer }, from, to) {
  const manager = term.selectionManager;
  manager.markCurrentSelectionDirty();
  manager.selectionStart = from;
  manager.selectionEnd = to;
  drawer.draw();
}
// The run of characters under a cell, which a rest selects.
function wordAt({ term }, { col, absoluteRow }) {
  const row = term.buffer.active.getLine(absoluteRow);
  const cells = row ? Array.from(cellsText(row)) : [];
  if ((cells[col] ?? " ") === " ") return null;
  let [from, to] = [col, col];
  while (from > 0 && cells[from - 1] !== " ") from -= 1;
  while (to < cells.length - 1 && cells[to + 1] !== " ") to += 1;
  return [{ col: from, absoluteRow }, { col: to, absoluteRow }];
}
const isBefore = (a, b) =>
  a.absoluteRow < b.absoluteRow || (a.absoluteRow === b.absoluteRow && a.col < b.col);
function extend(opened, [from, to], cell) {
  select(opened, isBefore(cell, from) ? cell : from, isBefore(to, cell) ? cell : to);
}

layer.addEventListener("pointerdown", (event) => {
  if (!event.isPrimary || event.button !== 0 || entry === null) return;
  const glided = gliding !== 0;
  cancelAnimationFrame(gliding);
  gliding = 0;
  partOfLine = 0;
  const at = { x: event.clientX, y: event.clientY };
  touch = {
    // A terminal that takes the place of this one meanwhile has other rows.
    opened: entry,
    start: at,
    last: at,
    time: event.timeStamp,
    speed: 0,
    // A touch that stops the glide, or closes a menu, does no more.
    does: glided || menuShown() ? "nothing" : null,
    word: null,
  };
  hideMenus();
  layer.setPointerCapture(event.pointerId);
  clearTimeout(resting);
  resting = setTimeout(() => {
    if (touch === null || touch.does === "scroll" || entry !== touch.opened) return;
    touch.word = wordAt(entry, cellAt(entry, touch.start));
    touch.does = touch.word ? "select" : "menu";
    if (touch.word) select(entry, touch.word[0], touch.word[1]);
  }, LONG_PRESS_MS);
});
layer.addEventListener("pointermove", (event) => {
  if (touch === null || !event.isPrimary) return;
  const at = { x: event.clientX, y: event.clientY };
  if (touch.does === "select") {
    if (entry === touch.opened) extend(entry, touch.word, cellAt(entry, at));
    return;
  }
  const moved = Math.hypot(at.x - touch.start.x, at.y - touch.start.y);
  if (touch.does !== "scroll") {
    if (moved < TAP_ROOM) return;
    touch.does = "scroll";
    touch.last = at;
    clearTimeout(resting);
  }
  // What the view over a zoomed terminal has no room for scrolls.
  const lines = entry === null
    ? 0
    : -entry.sizer.pan(touch.last.x - at.x, touch.last.y - at.y) / lineHeight(entry);
  const elapsed = Math.max(1, event.timeStamp - touch.time);
  touch.speed = 0.6 * (lines / elapsed) + 0.4 * touch.speed;
  touch.last = at;
  touch.time = event.timeStamp;
  scrollUp(lines);
});
function release(event, taps) {
  if (touch === null || !event.isPrimary) return;
  const { opened, does, start: at, speed, time } = touch;
  touch = null;
  clearTimeout(resting);
  if (does === "scroll" && event.timeStamp - time < 60) {
    // A view over a zoomed terminal stays where the finger leaves it.
    if (!opened.sizer.isZoomed()) glide(speed);
  } else if (entry !== opened) {
    return;
  } else if (does === "select" || does === "menu") {
    showSelectionMenu(at);
  } else if (does === null && taps) {
    if (!entry.sizer.canZoom()) {
      tap(at);
    } else if (tapping === 0) {
      tapping = setTimeout(() => {
        tapping = 0;
        if (entry === opened) tap(at);
      }, ZOOM_TAP_MS);
    } else {
      clearTimeout(tapping);
      tapping = 0;
      const { left, top } = entry.box.getBoundingClientRect();
      entry.sizer.zoomAt({ x: at.x - left, y: at.y - top });
    }
  }
}
function tap(at) {
  const link = addressAt(entry.term, cellAt(entry, at));
  if (link) showLinkMenu(link, at);
  else openKeyboard();
}
layer.addEventListener("pointerup", (event) => release(event, true));
layer.addEventListener("pointercancel", (event) => release(event, false));
// The field keeps the focus, and the keyboard stays: the web view's own long press takes it.
layer.addEventListener("touchstart", (event) => event.preventDefault(), { passive: false });
layer.addEventListener("mousedown", (event) => event.preventDefault());
layer.addEventListener("click", (event) => event.stopPropagation());
layer.addEventListener("wheel", (event) => {
  event.preventDefault();
  if (entry !== null) {
    scrollUp(-entry.sizer.pan(event.deltaX, event.deltaY) / lineHeight(entry));
  }
}, { passive: false });
// The menu of a computer's web view.
layer.addEventListener("contextmenu", (event) => {
  event.preventDefault();
  event.stopPropagation();
});

// The web address at a cell, or `null`. A program can print one that nobody sees.
function addressAt(term, { col, absoluteRow }) {
  const links = webLinksAt(term, absoluteRow, () => {}, () => {});
  const found = links.find(({ range: { start, end } }) =>
    (start.y < absoluteRow || start.x <= col) && (absoluteRow < end.y || col <= end.x)
  );
  if (!found) return null;
  const { start, end } = found.range;
  const cells = [];
  for (let y = start.y; y <= end.y; y++) {
    const row = term.buffer.active.getLine(y);
    const last = y === end.y ? end.x : row.length - 1;
    for (let x = y === start.y ? start.x : 0; x <= last; x++) cells.push(row.getCell(x));
  }
  const background = Number.parseInt(color("--terminal-bg").slice(1), 16);
  return isConcealed(cells, background) ? null : found.target.web;
}

const menus = [menu, linkMenu];
const menuShown = () => menus.some((shown) => shown.hasAttribute("data-shown"));
function hideMenus() {
  for (const shown of menus) {
    shown.removeAttribute("data-shown");
    shown.inert = true;
  }
  if (entry?.term.selectionManager.selectionStart) select(entry, null, null);
}
// Shows a menu over what is between `top` and `bottom`, else under it.
function showMenu(shown, left, top, bottom) {
  const room = screen.getBoundingClientRect();
  const gap = 10;
  let y = top - shown.offsetHeight - gap;
  if (y < room.top + 4) y = Math.min(bottom + gap, room.bottom - shown.offsetHeight - 4);
  const x = Math.min(Math.max(left, room.left + 8), room.right - shown.offsetWidth - 8);
  shown.style.top = `${y - room.top}px`;
  shown.style.left = `${x - room.left}px`;
  shown.inert = false;
  shown.toggleAttribute("data-shown", true);
}
// Without a selection, the menu stands over the finger.
function showSelectionMenu(finger) {
  const { term, sizer } = entry;
  const position = term.selectionManager.getSelectionCoords();
  const copy = /** @type {HTMLElement} */ (menu.querySelector('[value="copy"]'));
  copy.hidden = position === null;
  if (position === null) {
    showMenu(menu, finger.x, finger.y - 12, finger.y + 12);
    return;
  }
  const canvas = term.canvas.getBoundingClientRect();
  const { width } = term.renderer.getMetrics();
  const height = lineHeight(entry);
  showMenu(
    menu,
    canvas.left + position.startCol * width * sizer.scale(),
    canvas.top + position.startRow * height,
    canvas.top + (position.endRow + 1) * height,
  );
}
let link = "";
function showLinkMenu(url, finger) {
  link = url;
  linkMenu.querySelector(".menu-address").textContent = url;
  showMenu(linkMenu, finger.x, finger.y - 12, finger.y + 12);
}
function selectScreen(opened) {
  const { term } = opened;
  const absolute = (row) => term.selectionManager.viewportRowToAbsolute(row);
  select(
    opened,
    { col: 0, absoluteRow: absolute(0) },
    { col: term.cols - 1, absoluteRow: absolute(term.rows - 1) },
  );
}
for (const shown of menus) {
  shown.addEventListener("mousedown", (event) => event.preventDefault(), { signal });
  shown.addEventListener("click", (event) => {
    // ghostty-web lets go of the selection on a click beside its canvas.
    event.stopPropagation();
    const button = /** @type {Element} */ (event.target).closest("button");
    if (!button || entry === null) return;
    const text = entry.term.getSelection();
    const address = link;
    if (button.value === "all") {
      selectScreen(entry);
      showSelectionMenu({ x: 0, y: 0 });
      return;
    }
    hideMenus();
    // The empty rows under the text are no text.
    if (button.value === "copy") send({ type: "copy", text: text.replace(/\n+$/, "") });
    else if (button.value === "paste") send({ type: "paste" });
    else if (button.value === "open") send({ type: "open_url", url: address });
    else if (button.value === "copy_link") send({ type: "copy", text: address });
  }, { signal });
}

// The app counts what the page has not taken yet, and drops the output past a limit.
let taken = 0;
function countTaken(length) {
  taken += length;
  if (taken < settings.taken_step) return;
  send({ type: "taken", length: taken });
  taken = 0;
}

// Acts on one message from the app.
function receive(message) {
  if (message.type === "library") {
    window.yetackGhostty = libraryFrom(message.source);
    start();
  } else if (message.type === "output") {
    const { offset, data = "", size = null } = message;
    countTaken(data.length);
    takeOutput(offset, bytes(data), size);
  } else if (message.type === "screen") {
    showKept(message);
  } else if (message.type === "paste") {
    paste(message.text);
  } else if (message.type === "paste_lines" && entry !== null) {
    pasteInto(entry.term, message.text);
  } else if (message.type === "command") {
    command = message.text;
    offerCommand();
  }
}

if (screen && keyRow && menu && linkMenu && behindNote) {
  // In front of the menus.
  screen.prepend(layer, field, sizeNote.note);
  startField();
  sizes.observe(screen);
  if (window.yetackGhostty) start();
  else send({ type: "library" });
  for (let message = await dioxus.recv(); message; message = await dioxus.recv()) {
    try {
      receive(message);
    } catch (error) {
      send({ type: "problem", text: `${message.type}: ${error}` });
      // It may have written a part of the output.
      if (entry !== null) fallBehind();
    }
  }
}
ended = true;
listening.abort();
sizes.disconnect();
for (const timer of [settling, linesTimer, restarting, offering, resting, tapping]) {
  clearTimeout(timer);
}
cancelAnimationFrame(gliding);
for (const opened of [entry, next]) if (opened !== null) dispose(opened);
layer.remove();
field.remove();
sizeNote.note.remove();
