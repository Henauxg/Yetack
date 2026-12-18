const source = await dioxus.recv();
const settings = await dioxus.recv();
const url = URL.createObjectURL(new Blob([source], { type: "text/javascript" }));
const ghostty = await import(url);
URL.revokeObjectURL(url);
// Each terminal has a ghostty-web instance of its own: the library gives a new terminal a closed
// one's memory without zeroing it, and the closed one's text would show in it
// (coder/ghostty-web#141). An instance takes a few milliseconds to load, so the next one loads
// ahead.
let spare = await ghostty.Ghostty.load();
let loading = false;
// Loads that failed in a row. Past a few, the page loads no more instances.
let loadFailures = 0;
const MAX_LOAD_FAILURES = 3;
// Whether `place` waits for an instance, and the terminal it then shows without the focus.
let placeOnLoad = false;
let unfocusedOnLoad = null;
const send = (message) => dioxus.send(message);
const css = getComputedStyle(document.documentElement);
const color = (name, fallback) => css.getPropertyValue(name).trim() || fallback;
const terminals = new Map();
const key = (agent, terminal) => `${agent}:${terminal}`;
const bytes = (base64) => Uint8Array.from(atob(base64), (character) => character.charCodeAt(0));

// How many times each terminal started again, after a gap or a failure. Past a few, it stays as it
// is, rather than asking the daemon for its output again and again. A screen that draws clears it.
const restarts = new Map();
const MAX_RESTARTS = 3;
// The output the daemon keeps of each terminal, in bytes, as `terminal.attach` answers it.
const KEPT_BYTES = 512 * 1024;
// A new terminal's history: bytes, not lines (coder/ghostty-web#140).
let scrollbackBytes = settings.scrollback_bytes;
// The largest size the kept output replays at. Any client can give the PTY a size, and
// ghostty-web would hold a cell for each of a 65535 by 65535 screen. A real pane is far smaller.
const MAX_COLS = 1000;
const MAX_ROWS = 500;
// The terminal that starts again, while it did not have the focus.
let unfocused = null;
// The rows whose `path:line` references the app is finding, by the id of the request.
const linkAnswers = new Map();
let linkAsks = 0;

// Pastes `text` through `term.paste`, which brackets it for a shell that asks. Without its
// escapes, the text cannot end the paste early with a bracket's end, after which the shell would
// run the rest as typed.
function pasteInto(term, text) {
  if (text) {
    term.paste(text.replaceAll("\x1b", ""));
    term.scrollToBottom();
  }
}

// Writes output without moving a view the user scrolled up. ghostty-web goes to the bottom at
// each write, so this moves the view back up by the lines the write pushed into the scrollback.
// At the bottom, or less than a line above it, which looks the same, the view follows the output.
function writeKeepingView(term, data) {
  const up = term.getViewportY();
  if (up < 1) {
    term.write(data);
    return;
  }
  const before = term.getScrollbackLength();
  const top = before - Math.floor(up);
  const shown = viewText(term, top, up);
  term.write(data);
  const after = term.getScrollbackLength();
  const pushed = after - before + droppedLines(term, top, up, shown, Math.max(0, before - after));
  pushedLines.set(term, (pushedLines.get(term) ?? 0) + pushed);
  term.scrollToLine(up + pushed);
  // A wheel scroll still under way aims at lines counted from the old bottom: its target moves
  // too, unless it heads for the bottom.
  if (term.scrollAnimationFrame !== undefined && term.targetViewportY > 0) {
    term.targetViewportY += pushed;
  }
}

// The lines output pushed into each terminal's scrollback under a view kept up, for a scrollbar
// drag to keep its lines too.
const pushedLines = new WeakMap();

// How many lines to compare to find the view's lines again.
const VIEW_TEXT_LINES = 3;

// The text of scrollback line `index`, with the cells `rowText` would show as spaces.
function lineText(term, index) {
  const cells = term.getScrollbackLine(index) ?? [];
  const text = cells.map(({ codepoint: code }) => {
    const shown = code >= 32 && code <= 0x10ffff && (code < 0xd800 || code > 0xdfff);
    return shown ? String.fromCodePoint(code) : " ";
  });
  return text.join("").trimEnd();
}

// The text of the first lines the view shows, from scrollback line `top`: `VIEW_TEXT_LINES` of
// them, or fewer when the view is fewer lines up.
function viewText(term, top, up) {
  const count = Math.min(VIEW_TEXT_LINES, Math.floor(up));
  return Array.from({ length: count }, (_, line) => lineText(term, top + line));
}

// How many of the oldest lines the write dropped. ghostty-web drops them a page at a time once
// the scrollback is full, so the view's lines are that many lines earlier. At least `least` lines
// went: the lines the scrollback lost. Starting there, blank or repeated lines can match a wrong
// place only within the lines the write pushed. When the view's own lines are gone too, this
// returns `top`, all the lines before the view.
function droppedLines(term, top, up, shown, least) {
  for (let dropped = least; dropped <= top; dropped++) {
    // Comparing the first line alone rules out most places, at a third of the cost.
    if (lineText(term, top - dropped) !== shown[0]) {
      continue;
    }
    const found = viewText(term, top - dropped, up);
    if (found.every((line, index) => line === shown[index])) {
      return dropped;
    }
  }
  return top;
}

// The link under the pointer, found as ghostty-web finds the one a click opens. Its hovered
// link would keep one that output or a scroll moved from under the pointer.
async function linkUnder(term, event) {
  const { canvas, renderer, linkDetector, wasmTerm } = term;
  if (!canvas || !renderer || !linkDetector || !wasmTerm) {
    return null;
  }
  const rect = canvas.getBoundingClientRect();
  const col = Math.floor((event.clientX - rect.left) / renderer.charWidth);
  const row = Math.floor((event.clientY - rect.top) / renderer.charHeight);
  const scrollback = wasmTerm.getScrollbackLength();
  const up = Math.max(0, Math.floor(term.getViewportY()));
  const line = up > 0 && row < up ? scrollback - up + row : scrollback + row - up;
  // A scan the pointer's move started marks the row before its links come, which waits on the
  // app: this lookup scans the row again and waits for them.
  linkDetector.scannedRows?.delete(line);
  const link = await linkDetector.getLinkAt(col, line);
  return link?.target ?? null;
}

// Runs a row of the right-click menu that only the page can run, then gives the terminal the
// focus back.
function act(term, action) {
  if (action === "copy" && term.hasSelection()) {
    send({ type: "copy", text: term.getSelection() });
  } else if (action === "clear") {
    term.scrollToBottom();
    // Ctrl+L.
    term.input("\x0c", true);
  } else if (action === "select_all") {
    term.selectAll();
  } else if (action === "paste") {
    navigator.clipboard.readText().then(
      (text) => pasteInto(term, text),
      (error) => send({ type: "paste_refused", text: String(error) }),
    );
  }
  term.focus();
}

// A row's text, one code point per cell, so that a character's place is its column. A wide
// character fills its second cell too, so that the path after it still starts after a letter.
// `null` past the buffer.
function rowText(term, y) {
  const row = term.buffer.active.getLine(y);
  return row ? cellsText(row) : null;
}

// The text of `row`, a ghostty-web buffer line, as `rowText` gives it.
function cellsText(row) {
  let text = "";
  // The wide character before this cell, whose second cell this is.
  let wide = null;
  for (let x = 0; x < row.length; x++) {
    const cell = row.getCell(x);
    const code = cell?.getCodepoint() ?? 0;
    const shown = code >= 32 && code <= 0x10ffff && (code < 0xd800 || code > 0xdfff);
    const character = shown ? String.fromCodePoint(code) : null;
    text += character ?? (cell?.getWidth() === 0 && wide !== null ? wide : " ");
    wide = cell?.getWidth() === 2 ? character : null;
  }
  return text;
}

// A web address, as ghostty-web's own link provider finds one, and the characters that end a
// sentence after it rather than belong to it.
const WEB_ADDRESS = /https?:\/\/[\w\-.~:\/?#@!$&*+,;=%]+/gi;
const ADDRESS_CHARACTER = /[\w\-.~:\/?#@!$&*+,;=%]/;
const TRAILING_PUNCTUATION = /[.,;!?)\]]+$/;
// The most rows above or below its row that an address is followed over.
const MAX_ADDRESS_ROWS = 40;

// Whether an address that reaches the end of row `above` goes on at the start of row `below`.
// Claude Code writes a long address as full rows ended by newlines, each an OSC 8 link: two full
// rows join when both edges are links. ghostty-web says no scrollback row is wrapped, so there
// two full rows of address characters join.
function runsOn(above, below) {
  if (below.wrapped) {
    return true;
  }
  const edges = ADDRESS_CHARACTER.test(above.cells.at(-1) ?? "") &&
    ADDRESS_CHARACTER.test(below.cells[0] ?? "");
  return edges && (below.inScrollback || (above.linkedEnd && below.linkedStart));
}

// The web addresses in `rows`, consecutive rows as `addressRow` gives them. Each comes with its
// first and last cells as `{ x, y }`, `y` being the row's index.
function webAddresses(rows) {
  const found = [];
  let cells = [];
  let places = [];
  const scan = () => {
    const text = cells.join("");
    for (const match of text.matchAll(WEB_ADDRESS)) {
      const url = match[0].replace(TRAILING_PUNCTUATION, "");
      if (url.length > "https://".length) {
        found.push({ url, start: places[match.index], end: places[match.index + url.length - 1] });
      }
    }
    cells = [];
    places = [];
  };
  rows.forEach((row, y) => {
    if (y > 0 && !runsOn(rows[y - 1], row)) {
      scan();
    }
    row.cells.forEach((cell, x) => {
      // A space takes the place of a character of two UTF-16 units, which no address holds, so
      // a text index is a cell index.
      cells.push(cell.length === 1 ? cell : " ");
      places.push({ x, y });
    });
  });
  scan();
  return found;
}

// Row `y` as `webAddresses` takes it, read once, or `null` past the buffer. `plain`: it holds a
// character an address cannot, so no address runs through it from the row before to the next.
function addressRow(term, y) {
  const row = term.buffer.active.getLine(y);
  if (!row) {
    return null;
  }
  const cells = Array.from(cellsText(row));
  return {
    cells,
    wrapped: row.isWrapped,
    inScrollback: y < term.getScrollbackLength(),
    linkedStart: (row.getCell(0)?.getHyperlinkId() ?? 0) > 0,
    linkedEnd: (row.getCell(row.length - 1)?.getHyperlinkId() ?? 0) > 0,
    plain: cells.some((cell) => !ADDRESS_CHARACTER.test(cell)),
  };
}

// The web addresses on row `y`, followed over the rows they run on, as ghostty-web's links.
function webLinksAt(term, y, open, hover) {
  const row = addressRow(term, y);
  if (row === null) {
    return [];
  }
  const rows = [row];
  let top = y;
  while (top > 0 && y - top < MAX_ADDRESS_ROWS && !(top < y && rows[0].plain)) {
    const above = addressRow(term, top - 1);
    if (above === null || !runsOn(above, rows[0])) {
      break;
    }
    rows.unshift(above);
    top--;
  }
  for (
    let below = y + 1;
    below - y <= MAX_ADDRESS_ROWS && !(below > y + 1 && rows.at(-1).plain);
    below++
  ) {
    const next = addressRow(term, below);
    if (next === null || !runsOn(rows.at(-1), next)) {
      break;
    }
    rows.push(next);
  }
  return webAddresses(rows)
    .filter(({ start, end }) => start.y + top <= y && y <= end.y + top)
    .map(({ url, start, end }) => ({
      text: url,
      range: { start: { x: start.x, y: start.y + top }, end: { x: end.x, y: end.y + top } },
      target: { web: url },
      activate: (event) => {
        if (event.ctrlKey || event.metaKey) {
          open(url);
        }
      },
      hover: (on) => hover(on ? url : ""),
    }));
}

// Starts a terminal again from the output the daemon kept, unless it did too often.
function restart(entry) {
  const count = restarts.get(entry.name) ?? 0;
  if (count >= MAX_RESTARTS) {
    return;
  }
  restarts.set(entry.name, count + 1);
  // Without the focus, it does not take it from the composer.
  unfocused = entry.box.contains(document.activeElement) ? null : entry.name;
  try {
    forget(entry);
    place();
  } finally {
    unfocused = null;
  }
}

// Writes output that starts at byte `offset`, past what the terminal shows already. Before the
// kept output came, it waits. After a gap, the terminal starts again from the kept output.
function write(entry, offset, data) {
  if (terminals.get(entry.name) !== entry) {
    return;
  }
  if (entry.end === null) {
    if (entry.lost) {
      return;
    }
    entry.pending.push([offset, data]);
    entry.waiting += data.length;
    // Before its first fit, as while its box keeps changing size, a terminal would keep a busy
    // shell's output without end. Past what the daemon keeps, a new attach at that fit gives as
    // much.
    if (!entry.fitted && entry.waiting > KEPT_BYTES) {
      lose(entry);
    }
    return;
  }
  if (offset > entry.end) {
    restart(entry);
    return;
  }
  const end = offset + data.length;
  if (end <= entry.end) {
    return;
  }
  writeKeepingView(entry.term, data.subarray(Math.max(0, entry.end - offset)));
  entry.end = end;
  entry.scrollbar();
}

// Drops the kept output and the output that waits with it, before the terminal's first fit, and
// has the page attach again at that fit. The output that comes meanwhile is dropped too. A fresh
// screen dropped here keeps the next one fresh, since nothing answered its queries.
function lose(entry) {
  entry.lost = true;
  entry.freshLost ||= entry.screen?.fresh === true;
  entry.screen = null;
  entry.pending = [];
  entry.waiting = 0;
  entry.hyperlinks.reset();
}

// Fits the terminal to its box once the box stops changing size. The pane grows as it opens, and
// a fit at each step would give the shell several sizes, each of which makes it redraw.
function fitWhenSettled(entry) {
  clearTimeout(entry.settle);
  entry.settle = setTimeout(() => {
    if (!entry.box.isConnected || entry.box.clientWidth === 0) {
      // Hidden before its first fit, it could show the output that waits much later, as live:
      // the shell would get answers to queries that stopped waiting. It attaches again instead.
      if (!entry.fitted) {
        lose(entry);
      }
      return;
    }
    entry.fit.fit();
    entry.fitted = true;
    if (entry.lost) {
      entry.lost = false;
      entry.attach();
    }
    try {
      showWaitingScreen(entry);
    } catch (error) {
      send({ type: "problem", text: `screen: ${error}` });
      if (terminals.get(entry.name) === entry) {
        restart(entry);
      }
    }
  }, settings.settle_ms);
}

// Shows the kept output that came, once the terminal has the pane's size: before its first fit,
// it has ghostty-web's 80 by 24, and the output would wrap there.
function showWaitingScreen(entry) {
  if (!entry.fitted || entry.screen === null) {
    return;
  }
  const message = entry.screen;
  entry.screen = null;
  const fresh = message.fresh || entry.freshLost;
  entry.freshLost = false;
  const data = bytes(message.data);
  entry.end = message.offset + data.length;
  const pending = entry.pending.splice(0);
  entry.waiting = 0;
  let drawn = false;
  try {
    replay(entry, message.offset, data, message.sizes, fresh);
    entry.scrollbar();
    drawn = true;
  } finally {
    // The output that waited goes on even if the screen fails to draw.
    for (const [offset, waited] of pending) {
      write(entry, offset, waited);
    }
  }
  // Only a terminal that drew all of it, and did not start again on a gap, starts its count over.
  if (drawn && terminals.get(entry.name) === entry) {
    restarts.delete(entry.name);
  }
}

// Gives the terminal `size`, unless it has it or it is out of bounds.
function resizeTo(term, size) {
  const fits = size.cols >= 1 && size.rows >= 1 && size.cols <= MAX_COLS && size.rows <= MAX_ROWS;
  if (fits && (size.cols !== term.cols || size.rows !== term.rows)) {
    term.resize(size.cols, size.rows);
  }
}

// Takes the answers to queries that ghostty-web still holds: a write emits at most 256 bytes of
// them, and the next write would send the rest to the shell. With `keep`, they go to the shell
// now, after the ones the writes emitted; without it, they go nowhere.
function takeAnswers(entry, keep) {
  const wasm = entry.term.wasmTerm;
  if (typeof wasm?.readResponse !== "function") {
    send({
      type: "problem",
      text: "ghostty-web has no response reader to take a replay's answers",
    });
    return;
  }
  let answer = wasm.readResponse();
  while (answer !== null) {
    if (keep) {
      entry.sendInput(answer);
    }
    answer = wasm.readResponse();
  }
}

// Writes the kept output `data`, which starts at byte `start`, at the sizes the shell wrote each
// part for, then gives the terminal the pane's size again: each cursor move lands, and each line
// wraps, where it did. Without `sizes`, from a daemon that predates them, it all goes in at the
// pane's size. The PTY learns of no size the replay takes, and the shell gets the answers to the
// output's queries only for a `fresh` terminal.
function replay(entry, start, data, sizes, fresh) {
  const term = entry.term;
  const pane = { cols: term.cols, rows: term.rows };
  const at = (offset) => Math.min(data.length, Math.max(0, offset - start));
  const parts = sizes.length === 0
    ? [{ from: 0, size: pane }]
    : sizes.map(({ offset, size }, index) => ({ from: index === 0 ? 0 : at(offset), size }));
  entry.replaying.on = true;
  entry.replaying.answers = fresh;
  // The kept output starts the terminal's output afresh.
  entry.hyperlinks.reset();
  try {
    for (const [index, part] of parts.entries()) {
      const to = parts[index + 1]?.from ?? data.length;
      resizeTo(term, part.size);
      // ghostty-web throws on an empty write, as when the shell has written nothing yet.
      if (to > part.from) {
        term.write(data.subarray(part.from, to));
      }
    }
  } finally {
    // A terminal that fails here and may not start again still takes the keys typed.
    try {
      resizeTo(term, pane);
      takeAnswers(entry, fresh);
    } finally {
      entry.replaying.on = false;
      entry.replaying.answers = false;
    }
  }
  // The PTY keeps the size another client gave it, or the one it opened with, until told.
  const last = sizes.at(-1)?.size;
  if (last !== undefined && (last.cols !== pane.cols || last.rows !== pane.rows)) {
    entry.sendSize(pane);
  }
}

// The scrollbar's thumb is never shorter than this, in pixels.
const MIN_THUMB = 20;

// ghostty-web paints its scrollbar on its canvas, over the last column, where the pointer keeps
// the text's shape, and its fit leaves the strip at the canvas's right empty. The pane draws a
// scrollbar of its own in that strip instead, styled as the app's other scrollbars. Returns a
// function that redraws the thumb, at most once per frame.
function scrollbarFor(term, box) {
  const bar = document.createElement("div");
  bar.className = "terminal-scrollbar";
  bar.hidden = true;
  const thumb = document.createElement("div");
  thumb.className = "terminal-scrollbar-thumb";
  bar.append(thumb);
  box.append(bar);
  if (
    typeof term.renderer?.renderScrollbar === "function" &&
    typeof term.handleMouseDown === "function"
  ) {
    term.renderer.renderScrollbar = () => {};
    // Its click handler takes the presses on the last column, where its scrollbar no longer shows.
    box.removeEventListener("mousedown", term.handleMouseDown, { capture: true });
  } else {
    send({
      type: "problem",
      text: "ghostty-web has no painted scrollbar or click handler to turn off",
    });
  }
  let frame = 0;
  const update = () => {
    frame = 0;
    const scrollback = term.getScrollbackLength();
    bar.hidden = scrollback === 0;
    if (scrollback === 0) {
      return;
    }
    const track = bar.clientHeight;
    const size = Math.min(
      track,
      Math.max(MIN_THUMB, (track * term.rows) / (scrollback + term.rows)),
    );
    // How many lines the view is above the end.
    const up = Math.min(scrollback, Math.max(0, term.getViewportY()));
    thumb.style.height = `${size}px`;
    thumb.style.transform = `translateY(${(track - size) * (1 - up / scrollback)}px)`;
  };
  const later = () => {
    if (frame === 0) {
      frame = requestAnimationFrame(update);
    }
  };
  // The terminal keeps the focus.
  bar.addEventListener("mousedown", (event) => event.preventDefault());
  // ghostty-web clears the selection on a click outside its canvas.
  bar.addEventListener("click", (event) => event.stopPropagation());
  // A press on the track brings the thumb's middle under the pointer.
  bar.addEventListener("pointerdown", (event) => {
    if (event.button !== 0 || event.target === thumb) {
      return;
    }
    const rect = bar.getBoundingClientRect();
    const room = rect.height - thumb.offsetHeight;
    if (room <= 0) {
      return;
    }
    const along = (event.clientY - rect.top - thumb.offsetHeight / 2) / room;
    term.scrollToLine(
      Math.round((1 - Math.min(1, Math.max(0, along))) * term.getScrollbackLength()),
    );
  });
  thumb.addEventListener("pointerdown", (event) => {
    if (event.button !== 0) {
      return;
    }
    const startY = event.clientY;
    const startUp = term.getViewportY();
    const startPushed = pushedLines.get(term) ?? 0;
    thumb.setPointerCapture(event.pointerId);
    bar.classList.add("dragging");
    const end = () => {
      thumb.removeEventListener("pointermove", move);
      thumb.removeEventListener("lostpointercapture", end);
      bar.classList.remove("dragging");
    };
    const move = (moved) => {
      // A box taken out of the page mid-drag loses the capture without telling the thumb.
      if (!thumb.hasPointerCapture(moved.pointerId)) {
        end();
        return;
      }
      const room = bar.clientHeight - thumb.offsetHeight;
      if (room > 0) {
        // The lines output pushed in since the drag began stay where they are.
        const pushed = (pushedLines.get(term) ?? 0) - startPushed;
        const lines = ((moved.clientY - startY) * term.getScrollbackLength()) / room;
        term.scrollToLine(Math.round(startUp + pushed - lines));
      }
    };
    thumb.addEventListener("pointermove", move);
    thumb.addEventListener("lostpointercapture", end);
  });
  term.onScroll(later);
  term.onResize(later);
  later();
  return later;
}

// The pane's shortcut, as the app's settings set it. Ctrl stands for Cmd on macOS too, as in
// the page's other script.
let shortcut = null;
const isShortcut = (event) =>
  shortcut !== null &&
  (event.ctrlKey || event.metaKey) === shortcut.ctrl &&
  event.altKey === shortcut.alt &&
  event.shiftKey === shortcut.shift &&
  (event.key.length === 1 ? event.key.toLowerCase() : event.key) === shortcut.key;

// Takes the instance loaded ahead, and loads the next one. `null` while none is ready.
function takeInstance() {
  const instance = spare;
  spare = null;
  loadSpare();
  return instance;
}

// Loads the next instance, unless one is ready or loading, or the last loads failed. A `place`
// that waited for it runs again once it ends.
function loadSpare() {
  if (spare !== null || loading || loadFailures >= MAX_LOAD_FAILURES) {
    return;
  }
  loading = true;
  ghostty.Ghostty.load().then(
    (instance) => {
      spare = instance;
      loadFailures = 0;
    },
    (error) => {
      loadFailures += 1;
      send({ type: "problem", text: `loading a ghostty-web instance: ${error}` });
    },
  ).finally(() => {
    loading = false;
    if (placeOnLoad) {
      placeOnLoad = false;
      unfocused = unfocusedOnLoad;
      unfocusedOnLoad = null;
      try {
        place();
      } finally {
        unfocused = null;
      }
    }
  });
}

// Opens `term` in `box`, and returns the listeners ghostty-web put on the document meanwhile:
// `dispose` leaves two of them, which would keep the closed terminal and its memory alive.
// `open` would also focus the terminal, on a timer that fires once the box shows, even for a
// terminal that starts again while the user types elsewhere. `place` gives the focus instead.
function openIn(term, box) {
  const added = [];
  const add = document.addEventListener;
  document.addEventListener = function (type, listener, options) {
    added.push([type, listener, options]);
    return add.call(this, type, listener, options);
  };
  const focus = term.focus;
  term.focus = () => {};
  try {
    term.open(box);
  } finally {
    document.addEventListener = add;
    term.focus = focus;
  }
  return added;
}

// ghostty-web draws each terminal on every frame, from `open` to `dispose`, even when nothing
// changed, and with WebKitGTK's compositing off each frame repaints the whole window. A terminal
// draws instead when it changes: at the next frame after a write, a resize, a scroll or a
// selection; on every frame for a moment after a key or the mouse, which start ghostty-web's
// smooth scroll and a selection's drag; and at the cursor's blinks.
const BUSY_MS = 300;
// While it blinks, ghostty-web shows and hides the cursor every 530 ms.
const BLINK_MS = 530;
const DRAWN_ON_CALL = [
  "write",
  "resize",
  "scrollLines",
  "scrollPages",
  "scrollToTop",
  "scrollToBottom",
  "scrollToLine",
  "select",
  "selectAll",
  "selectLines",
  "clearSelection",
];

// Takes the drawing of `term`, open in `box`, from ghostty-web. The cursor blinks only while the
// window has the focus and the focus is in the terminal: an idle terminal draws nothing otherwise.
function drawerFor(term, box) {
  let frame = 0;
  let busyUntil = 0;
  // A mouse button went down in the terminal: a drag goes on outside it until the button is up.
  let held = false;
  let shown = true;
  let disposed = false;
  let blink = 0;
  // ghostty-web's loop draws once as it starts: stopping it at once draws one frame.
  const drawNow = () => {
    term.startRenderLoop();
    cancelAnimationFrame(term.animationFrameId);
  };
  const onFrame = () => {
    frame = 0;
    if (!shown || disposed) {
      return;
    }
    drawNow();
    if (held || performance.now() < busyUntil) {
      frame = requestAnimationFrame(onFrame);
    }
  };
  const draw = () => {
    if (frame === 0 && shown && !disposed) {
      frame = requestAnimationFrame(onFrame);
    }
  };
  const busy = () => {
    busyUntil = performance.now() + BUSY_MS;
    draw();
  };
  const release = () => {
    held = false;
    window.removeEventListener("mouseup", release, { capture: true });
    window.removeEventListener("blur", release);
    busy();
  };
  const stopBlinking = () => {
    clearTimeout(blink);
    clearInterval(blink);
    blink = 0;
    term.options.cursorBlink = false;
  };
  // The blink starts over as the option turns on: drawing half a period after it shows each of
  // its flips.
  const startBlinking = () => {
    if (term.options.cursorBlink) {
      return;
    }
    term.options.cursorBlink = true;
    blink = setTimeout(() => {
      blink = setInterval(draw, BLINK_MS);
    }, BLINK_MS / 2);
  };
  // The focus also moves between the terminal's own elements: the blink follows once it settles.
  const followFocus = () =>
    setTimeout(() => {
      if (disposed) {
        return;
      }
      if (document.hasFocus() && box.contains(document.activeElement)) {
        startBlinking();
      } else {
        stopBlinking();
      }
      draw();
    }, 0);
  cancelAnimationFrame(term.animationFrameId);
  stopBlinking();
  for (const type of ["keydown", "wheel", "mousemove", "mouseleave"]) {
    box.addEventListener(type, busy, { capture: true, passive: true });
  }
  // A window that loses the focus during a drag may never see its button come up.
  box.addEventListener("mousedown", () => {
    held = true;
    busy();
    window.addEventListener("mouseup", release, { capture: true });
    window.addEventListener("blur", release);
  }, { capture: true, passive: true });
  box.addEventListener("focusin", followFocus);
  box.addEventListener("focusout", followFocus);
  window.addEventListener("focus", followFocus);
  window.addEventListener("blur", followFocus);
  for (const name of DRAWN_ON_CALL) {
    if (typeof term[name] !== "function") {
      send({ type: "problem", text: `ghostty-web has no ${name} to draw after` });
      continue;
    }
    const call = term[name].bind(term);
    term[name] = (...args) => {
      const result = call(...args);
      draw();
      return result;
    };
  }
  draw();
  return {
    draw,
    // A terminal out of the page draws nothing, and still takes writes. A box taken out of the page
    // with the focus in it may get no `focusout`: the blink follows the focus again here.
    show(on) {
      if (on === shown) {
        return;
      }
      shown = on;
      if (on) {
        draw();
      } else {
        cancelAnimationFrame(frame);
        frame = 0;
      }
      followFocus();
    },
    dispose() {
      disposed = true;
      cancelAnimationFrame(frame);
      frame = 0;
      clearTimeout(blink);
      clearInterval(blink);
      window.removeEventListener("focus", followFocus);
      window.removeEventListener("blur", followFocus);
      window.removeEventListener("mouseup", release, { capture: true });
      window.removeEventListener("blur", release);
    },
  };
}

// The terminal's entry, made on first use. `null` while no instance is ready for a new one.
function terminalFor(agent, terminal) {
  const found = terminals.get(key(agent, terminal));
  if (found !== undefined) {
    return found;
  }
  const instance = takeInstance();
  if (instance === null) {
    return null;
  }
  const box = document.createElement("div");
  box.className = "terminal-box";
  const term = new ghostty.Terminal({
    ghostty: instance,
    fontSize: 13,
    fontFamily: color("--mono", "monospace"),
    // The drawer turns the blink on while the terminal has the focus.
    cursorBlink: false,
    scrollback: scrollbackBytes,
    theme: {
      background: "#121212",
      foreground: "#d8d8d8",
      cursor: color("--teal", "#2dd4bf"),
      selectionBackground: "rgba(45, 212, 191, 0.35)",
    },
  });
  const fit = new ghostty.FitAddon();
  term.loadAddon(fit);
  const documentListeners = openIn(term, box);
  const drawer = drawerFor(term, box);
  // Every paste goes through `pasteInto`.
  // ghostty-web's other paste path, on the box itself, sends it as typed keys: the shell would run
  // each line of a pasted text as it comes.
  box.addEventListener("paste", (event) => {
    event.preventDefault();
    event.stopImmediatePropagation();
    pasteInto(term, event.clipboardData?.getData("text/plain"));
  }, { capture: true });
  // A right-click opens the app's menu, with the link under the pointer, rather than
  // ghostty-web's empty one.
  box.addEventListener("contextmenu", (event) => {
    event.preventDefault();
    event.stopImmediatePropagation();
    const spot = {
      x: Math.round(event.clientX),
      y: Math.round(event.clientY),
      selection: term.hasSelection(),
    };
    linkUnder(term, event)
      .catch(() => null)
      .then((link) => send({ type: "menu", agent, terminal, ...spot, link }));
  }, { capture: true });
  // ghostty-web selects the cell under a click and copies it as the button comes up. A click that
  // gives the terminal the focus would then replace what the user copied with one character. Only
  // a double-click copies one cell: its word, which may hold one character.
  const selection = term.selectionManager;
  if (typeof selection?.copyToClipboard === "function") {
    let clicks = 0;
    box.addEventListener("mousedown", (event) => {
      clicks = event.detail;
    }, { capture: true });
    const copy = selection.copyToClipboard.bind(selection);
    selection.copyToClipboard = (text) => {
      const { selectionStart: start, selectionEnd: end } = selection;
      const oneCell = start && end && start.col === end.col &&
        start.absoluteRow === end.absoluteRow;
      return oneCell && clicks !== 2 ? Promise.resolve() : copy(text);
    };
  } else {
    send({
      type: "problem",
      text: "ghostty-web has no selection copy to keep a click from copying",
    });
  }
  // What the keyboard sends the shell, keys and an input method's text, brings the view back to
  // the bottom, where it shows what was typed. Keys that send nothing, as Cmd+C, leave the view
  // where it is. So do the answers to the shell's queries, which ghostty-web sends another way.
  const input = term.inputHandler;
  if (typeof input?.onDataCallback === "function") {
    const typed = input.onDataCallback;
    input.onDataCallback = (data) => {
      term.scrollToBottom();
      typed(data);
    };
  } else {
    send({ type: "problem", text: "ghostty-web has no input callback to bring the view down on" });
  }
  // While the kept output replays, the PTY keeps the pane's size. ghostty-web answers the queries
  // the output holds, such as the cursor's place, and the shell reads those answers as typed: only
  // the answers to a fresh terminal's queries reach it, since older ones were answered long ago.
  const replaying = { on: false, answers: false };
  const sendInput = (data) => send({ type: "input", agent, terminal, data });
  term.onData((data) => {
    if (!replaying.on || replaying.answers) {
      sendInput(data);
    }
  });
  const sendSize = ({ cols, rows }) => send({ type: "resize", agent, terminal, cols, rows });
  term.onResize((size) => {
    if (!replaying.on) {
      sendSize(size);
    }
  });
  term.onTitleChange((title) => send({ type: "title", agent, terminal, title }));
  // The pane's shortcut shows and hides it from inside the terminal too. Unlike xterm.js,
  // ghostty-web skips a key the handler returns `true` for.
  term.attachCustomKeyEventHandler((event) => {
    if (event.type === "keydown" && isShortcut(event)) {
      event.preventDefault();
      send({ type: "toggle" });
      return true;
    }
    // Ctrl+Shift+C copies, as in Linux terminals. ghostty-web would send it as Ctrl+C, which
    // stops the command that runs. Its letter is found as ghostty-web finds it, and AltGr, which
    // is Ctrl+Alt on Windows, still types its character.
    const ascii = event.key.length === 1 && event.key.charCodeAt(0) < 128;
    const letterC = ascii ? event.key.toLowerCase() === "c" : event.code === "KeyC";
    if (event.type === "keydown" && event.ctrlKey && event.shiftKey && !event.altKey && letterC) {
      event.preventDefault();
      if (term.hasSelection()) {
        send({ type: "copy", text: term.getSelection() });
      }
      return true;
    }
    return false;
  });
  // ghostty-web opens its web links with `window.open`, which the window ignores: the app opens
  // the web ones in the browser, and the others are no links. The pointer over a link shows
  // where it leads, which a program's own link may hide behind other text.
  const providers = term.linkDetector?.providers;
  if (providers === undefined) {
    send({ type: "problem", text: "ghostty-web has no link providers to open in the browser" });
  }
  // ghostty-web 0.4.0 gives every OSC 8 cell the id 1, and caches a link that starts on one under
  // that id: another OSC 8 link would take that link's address. Each link is cached by its range.
  const detector = term.linkDetector;
  if (detector?.linkCache instanceof Map) {
    detector.cacheLink = (link) => {
      const { start, end } = link.range;
      detector.linkCache.set(`${start.y}:${start.x}-${end.y}:${end.x}`, link);
    };
  } else {
    send({ type: "problem", text: "ghostty-web has no link cache to key by range" });
  }
  // Once a terminal holds an OSC 8 link, a resize can hang ghostty-web for good
  // (coder/ghostty-web#240): every write, ghostty-web's own ones too, leaves the links' markers out
  // and keeps their text. Those links gave no address anyway.
  const hyperlinks = osc8Filter();
  const writeAll = term.write.bind(term);
  term.write = (data, callback) => {
    const kept = hyperlinks.filter(data);
    // ghostty-web throws on an empty write.
    if (kept.length > 0) {
      writeAll(kept, callback);
    }
  };
  // A reflow moves the text from under the links ghostty-web keeps.
  const resize = term.resize.bind(term);
  term.resize = (cols, rows) => {
    resize(cols, rows);
    term.linkDetector?.invalidateCache();
  };
  // ghostty-web's web addresses stop at the end of their row: the provider below follows them
  // over the rows they run on.
  const rowAddresses =
    providers?.findIndex((provider) => provider instanceof ghostty.UrlRegexProvider) ?? -1;
  if (rowAddresses === -1) {
    send({ type: "problem", text: "ghostty-web has no web address provider to replace" });
  } else {
    providers.splice(rowAddresses, 1);
  }
  for (const provider of providers ?? []) {
    const provide = provider.provideLinks.bind(provider);
    provider.provideLinks = (y, callback) =>
      provide(y, (links) => {
        const web = (links ?? []).filter((link) => /^https?:\/\//i.test(link.text)).map((link) => ({
          ...link,
          target: { web: link.text },
          activate: (event) => {
            if (event.ctrlKey || event.metaKey) {
              send({ type: "open_url", url: link.text });
            }
          },
          hover: (on) => {
            box.title = on ? link.text : "";
          },
        }));
        callback(web.length === 0 ? undefined : web);
      });
  }
  term.registerLinkProvider({
    provideLinks(y, callback) {
      const links = webLinksAt(
        term,
        y,
        (url) => send({ type: "open_url", url }),
        (title) => {
          box.title = title;
        },
      );
      callback(links.length === 0 ? undefined : links);
    },
  });
  // `path:line` references, which the app finds as in the chat. A Ctrl+click opens the file view.
  term.registerLinkProvider({
    provideLinks(y, callback) {
      const text = rowText(term, y);
      if (text === null || !text.includes(":")) {
        callback(undefined);
        return;
      }
      const id = ++linkAsks;
      linkAnswers.set(id, (links) => {
        // Output that changed the row meanwhile would give the old text's links.
        if (rowText(term, y) !== text) {
          callback(undefined);
          return;
        }
        // A reference that a soft wrap cuts would name the wrong file or line.
        const buffer = term.buffer.active;
        const wrapped = buffer.getLine(y).isWrapped;
        const wrapsOn = buffer.getLine(y + 1)?.isWrapped ?? false;
        const cells = Array.from(text);
        const found = links
          .filter((link) =>
            !(wrapped && link.start === 0) && !(wrapsOn && link.end === cells.length)
          )
          .map((link) => ({
            text: cells.slice(link.start, link.end).join(""),
            range: { start: { x: link.start, y }, end: { x: link.end - 1, y } },
            target: { file: { path: link.path, line: link.line } },
            activate: (event) => {
              if (event.ctrlKey || event.metaKey) {
                send({ type: "open_file", agent, path: link.path, line: link.line });
              }
            },
          }));
        callback(found.length === 0 ? undefined : found);
        // The answer may come after the pointer stopped: its underline would wait for the next draw.
        drawer.draw();
      });
      send({ type: "links", id, agent, terminal, text });
    },
  });
  const scrollbar = scrollbarFor(term, box);
  const name = key(agent, terminal);
  const attach = () => send({ type: "attach", agent, terminal });
  const entry = {
    name,
    drawer,
    term,
    fit,
    box,
    scrollbar,
    sendSize,
    sendInput,
    replaying,
    attach,
    hyperlinks,
    documentListeners,
    // Whether the terminal took the pane's size once, and the kept output that waits for it.
    fitted: false,
    screen: null,
    end: null,
    // The output that waits for the kept output to show, and its size in bytes.
    pending: [],
    waiting: 0,
    // Whether output was dropped before the first fit: the terminal attaches again then. And
    // whether a fresh screen went with it, so that the next one counts as fresh.
    lost: false,
    freshLost: false,
    settle: null,
    observer: null,
  };
  entry.observer = new ResizeObserver(() => {
    fitWhenSettled(entry);
    scrollbar();
  });
  entry.observer.observe(box);
  terminals.set(name, entry);
  attach();
  return entry;
}

// Drops a terminal's screen and frees its instance. The entry goes first, so a terminal whose
// dispose throws is not met again.
function forget(entry) {
  terminals.delete(entry.name);
  for (const [screen, name] of shownIn) {
    if (name === entry.name) {
      shownIn.delete(screen);
    }
  }
  clearTimeout(entry.settle);
  entry.drawer.dispose();
  entry.observer.disconnect();
  entry.box.remove();
  try {
    entry.term.dispose();
  } catch (error) {
    send({ type: "problem", text: `dispose: ${error}` });
  }
  for (const [type, listener, options] of entry.documentListeners) {
    document.removeEventListener(type, listener, options);
  }
  // A WebView2 page holds 124 instances. The closed one's memory frees, so loads may work again.
  loadFailures = 0;
  loadSpare();
}

// Only the terminals in `drawn` draw.
function drawOnly(drawn) {
  for (const entry of terminals.values()) {
    entry.drawer.show(drawn.has(entry));
  }
}

// The terminal each screen showed last, by the screen's id.
const shownIn = new Map();
// Puts the terminal each dock shows in that dock's screen. Only these terminals keep drawing.
function place() {
  const drawn = new Set();
  for (const id of settings.screen_ids) {
    const entry = placeIn(id);
    if (entry !== null) {
      drawn.add(entry);
    }
  }
  drawOnly(drawn);
}
// Puts the terminal that the screen `id` names into that screen. A terminal that shows there anew
// takes the focus.
function placeIn(id) {
  const screen = document.getElementById(id);
  if (screen === null) {
    // The dock closed: the terminal it shows next takes the focus, even the same one.
    shownIn.delete(id);
    return null;
  }
  const agent = Number(screen.dataset.agent);
  const terminal = Number(screen.dataset.terminal);
  if (!terminal) {
    screen.replaceChildren();
    shownIn.delete(id);
    return null;
  }
  const entry = terminalFor(agent, terminal);
  if (entry === null) {
    // Another terminal left on screen meanwhile would take the keys typed.
    screen.replaceChildren();
    shownIn.delete(id);
    placeOnLoad = true;
    unfocusedOnLoad = unfocused ?? unfocusedOnLoad;
    return null;
  }
  // A terminal that moves to another dock takes the focus, as one that shows anew does.
  const moved = entry.box.parentElement !== screen;
  if (moved) {
    screen.replaceChildren(entry.box);
  }
  const now = key(agent, terminal);
  if (now !== shownIn.get(id) || moved) {
    shownIn.set(id, now);
    fitWhenSettled(entry);
    if (now !== unfocused) {
      requestAnimationFrame(() => entry.term.focus());
    }
  }
  return entry;
}
new MutationObserver(place).observe(document.body, {
  childList: true,
  subtree: true,
  attributes: true,
  attributeFilter: ["data-terminal"],
});
place();

// The grip at the pane's edge sets its height in the bottom panel, its width at the right.
document.addEventListener("pointerdown", (event) => {
  const grip = /** @type {HTMLElement | null} */ (
    event.target instanceof Element ? event.target.closest("[data-terminal-grip]") : null
  );
  if (!grip) {
    return;
  }
  const pane = grip.parentElement;
  const vertical = grip.dataset.terminalGrip === "bottom";
  const start = vertical ? event.clientY : event.clientX;
  const startSize = vertical ? pane.offsetHeight : pane.offsetWidth;
  const clamp = (size) => Math.round(Math.min(settings.max, Math.max(settings.min, size)));
  let size = startSize;
  grip.setPointerCapture(event.pointerId);
  pane.classList.add("resizing");
  const move = (moved) => {
    size = clamp(startSize - ((vertical ? moved.clientY : moved.clientX) - start));
    pane.style.setProperty(vertical ? "height" : "width", `${size}px`);
  };
  const end = () => {
    grip.removeEventListener("pointermove", move);
    pane.classList.remove("resizing");
    send({ type: "size", size });
  };
  grip.addEventListener("pointermove", move);
  grip.addEventListener("pointerup", end, { once: true });
  grip.addEventListener("pointercancel", end, { once: true });
  event.preventDefault();
});

// Acts on one message from the app.
function receive(message) {
  const entry = terminals.get(key(message.agent, message.terminal));
  if (message.type === "output" && entry !== undefined) {
    write(entry, message.offset, bytes(message.data));
  } else if (message.type === "screen" && entry !== undefined && entry.end === null) {
    if (entry.lost) {
      entry.freshLost ||= message.fresh === true;
    } else {
      entry.screen = message;
      showWaitingScreen(entry);
    }
  } else if (message.type === "links") {
    const answer = linkAnswers.get(message.id);
    linkAnswers.delete(message.id);
    answer?.(message.links);
  } else if (message.type === "act" && entry !== undefined) {
    act(entry.term, message.action);
  } else if (message.type === "paste" && entry !== undefined) {
    pasteInto(entry.term, message.text);
    entry.term.focus();
  } else if (message.type === "shortcut") {
    shortcut = message;
  } else if (message.type === "scrollback") {
    scrollbackBytes = message.bytes;
  } else if (message.type === "focus" && entry !== undefined) {
    entry.term.focus();
  } else if (message.type === "live") {
    const live = new Set(message.terminals.map(({ agent, terminal }) => key(agent, terminal)));
    for (const gone of [...terminals.values()].filter((entry) => !live.has(entry.name))) {
      forget(gone);
    }
    for (const name of [...restarts.keys()].filter((name) => !live.has(name))) {
      restarts.delete(name);
    }
  }
}

for (;;) {
  const message = await dioxus.recv();
  const entry = terminals.get(key(message.agent, message.terminal));
  try {
    receive(message);
  } catch (error) {
    // A failed message must not stop the loop. The terminal it was for starts again from the
    // output the daemon kept, unless a gap already started it again.
    send({ type: "problem", text: `${message.type}: ${error}` });
    try {
      if (entry !== undefined && terminals.get(entry.name) === entry) {
        restart(entry);
      }
    } catch (again) {
      send({ type: "problem", text: `restart: ${again}` });
    }
  }
}
