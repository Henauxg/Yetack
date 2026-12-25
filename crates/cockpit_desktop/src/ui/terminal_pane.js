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
// The connection each live terminal is on, by its name.
let connections = new Map();
const key = (agent, terminal) => `${agent}:${terminal}`;

// When each terminal started again lately, after a gap or a failure. Past a few in a row, it waits
// rather than ask the daemon for its output again and again.
const restarts = new Map();
const MAX_RESTARTS = 3;
// The restart that waits, for a terminal that started again too often.
const waitingRestarts = new Map();
const IN_A_ROW_MS = 10_000;
// The output the daemon keeps of each terminal, in bytes, as `terminal.attach` answers it.
const KEPT_BYTES = 512 * 1024;
// A new terminal's history: bytes, not lines (coder/ghostty-web#140).
let scrollbackBytes = settings.scrollback_bytes;
// The terminal that starts again, while it did not have the focus.
let unfocused = null;
// The rows whose `path:line` references the app is finding, by the id of the request.
const linkAnswers = new Map();
let linkAsks = 0;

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

// The text of row `y`, as `cellsText` gives it, or `null` past the buffer.
function rowText(term, y) {
  const row = term.buffer.active.getLine(y);
  return row ? cellsText(row) : null;
}

// Starts a terminal again from the output the daemon kept, unless it did too often. After a gap it
// then waits its turn, since no more output may come to show that it is behind. After a failure it
// stays as it is: the same output would fail again.
function restart(entry, afterGap) {
  const now = performance.now();
  const recent = (restarts.get(entry.name) ?? []).filter((at) => now - at < IN_A_ROW_MS);
  if (recent.length >= MAX_RESTARTS) {
    if (afterGap && !waitingRestarts.has(entry.name)) {
      const wait = recent[0] + IN_A_ROW_MS - now;
      waitingRestarts.set(
        entry.name,
        setTimeout(() => {
          waitingRestarts.delete(entry.name);
          restart(entry, true);
        }, wait),
      );
    }
    return;
  }
  restarts.set(entry.name, [...recent, now]);
  startAgain(entry);
}

// Has a new screen take the place of a terminal's.
function startAgain(entry) {
  // Without the focus, it does not take it from the composer.
  unfocused = entry.box.contains(document.activeElement) ? null : entry.name;
  try {
    forget(entry);
    place();
  } finally {
    unfocused = null;
  }
}

// Writes output that starts at byte `offset`, past what the terminal shows already, then takes the
// size the shell writes for after it, `null` when it stays the same. Before the kept output came, it
// waits. After a gap, the terminal starts again from the kept output.
function write(entry, offset, data, size) {
  if (terminals.get(entry.name) !== entry) {
    return;
  }
  if (entry.end === null) {
    if (entry.lost) {
      return;
    }
    entry.pending.push([offset, data, size]);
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
    restart(entry, true);
    return;
  }
  const end = offset + data.length;
  if (end > entry.end) {
    writeKeepingView(entry.term, data.subarray(Math.max(0, entry.end - offset)));
    entry.end = end;
    entry.scrollbar();
  }
  // A size from before the kept output's end is an old one.
  if (size !== null && end === entry.end) {
    entry.sizer.take(size);
  }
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
    // `undefined` for a box without width or height.
    const size = entry.box.isConnected ? entry.fit.proposeDimensions() : undefined;
    if (size === undefined) {
      // Hidden before its first fit, it could show the output that waits much later, as live:
      // the shell would get answers to queries that stopped waiting. It attaches again instead.
      if (!entry.fitted) {
        lose(entry);
      }
      return;
    }
    entry.sizer.fit(size);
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
        restart(entry, false);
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
  try {
    replay(entry, message.offset, data, message.sizes, fresh, message.tells_sizes);
    entry.scrollbar();
  } finally {
    // The output that waited goes on even if the screen fails to draw.
    for (const [offset, waited, size] of pending) {
      write(entry, offset, waited, size);
    }
  }
}

// The shortcuts the app keeps in a terminal, as its settings set them. Ctrl stands for Cmd on
// macOS too, as in the page's other script.
let shortcuts = null;
const isShortcut = (event, shortcut) =>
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

// The strip at the box's right that ghostty-web's fit leaves to the scrollbar.
const SCROLLBAR_ROOM = 15;
// Where a terminal that has another device's size shows in its box: beside the strip that says so
// when it is narrow enough, else under it.
function roomBesideNote(box, note, content, zoomed) {
  const width = box.clientWidth - SCROLLBAR_ROOM;
  const height = box.clientHeight;
  const scale = zoomed ? 1 : wholeScale(content, { width, height });
  const beside = content.width * scale <= note.offsetLeft;
  const top = beside ? 0 : note.offsetTop + note.offsetHeight;
  return { top, width, height: height - top };
}

// ghostty-web takes the canvas for its usual size when it finds the link under the pointer, and the
// cell of a selection dragged past the canvas.
function mapPointer(term, sizer) {
  const { renderer, canvas, selectionManager } = term;
  Object.defineProperties(renderer, {
    charWidth: { get: () => renderer.getMetrics().width * sizer.scale() },
    charHeight: { get: () => renderer.getMetrics().height * sizer.scale() },
  });
  const pixelToCell = selectionManager.pixelToCell.bind(selectionManager);
  selectionManager.pixelToCell = (x, y) => {
    const event = window.event;
    const past = event?.type === "mousemove" && event.target !== canvas;
    return past ? pixelToCell(x / sizer.scale(), y / sizer.scale()) : pixelToCell(x, y);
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
  // ghostty-web scrolls and selects in listeners of its own: these come first, and take what moves
  // or zooms a terminal that has another device's size.
  box.addEventListener("wheel", (event) => {
    if (!sizer.isZoomed()) {
      return;
    }
    const line = event.deltaMode === WheelEvent.DOM_DELTA_LINE;
    const step = line ? term.renderer.getMetrics().height : 1;
    const down = event.deltaY * step;
    if (sizer.pan(event.deltaX * step, down) !== down || event.deltaX !== 0) {
      event.preventDefault();
      event.stopImmediatePropagation();
    }
  }, { capture: true, passive: false });
  // Over a full-screen program, the wheel's arrows would take the terminal from another device.
  term.attachCustomWheelEventHandler(() => sizer.isAway() && term.wasmTerm.isAlternateScreen());
  box.addEventListener("dblclick", (event) => {
    if (!sizer.canZoom() || event.target !== term.canvas) {
      return;
    }
    event.stopImmediatePropagation();
    term.clearSelection();
    const { left, top } = box.getBoundingClientRect();
    sizer.zoomAt({ x: event.clientX - left, y: event.clientY - top });
  }, { capture: true });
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
      return oneCell && (clicks !== 2 || sizer.canZoom()) ? Promise.resolve() : copy(text);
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
  const sendAnswer = (data) => send({ type: "answer", agent, terminal, data });
  tellAnswersApart(
    term,
    (data) => send({ type: "input", agent, terminal, data }),
    (data) => {
      if (!replaying.on || replaying.answers) {
        sendAnswer(data);
      }
    },
  );
  const sendSize = ({ cols, rows }) => send({ type: "resize", agent, terminal, cols, rows });
  const sizeNote = sizeNoteFor(() => {
    send({ type: "input", agent, terminal, data: "" });
    term.focus();
  });
  box.append(sizeNote.note);
  const sizer = sizeKeeperFor(term, box, {
    roomFor: (content, zoomed) => roomBesideNote(box, sizeNote.note, content, zoomed),
    sendSize,
    tell: sizeNote.show,
  });
  mapPointer(term, sizer);
  term.onTitleChange((title) => send({ type: "title", agent, terminal, title }));
  // The pane's shortcut shows and hides it from inside the terminal too, and the one for a new
  // agent opens a terminal beside this one. Unlike xterm.js, ghostty-web skips a key the handler
  // returns `true` for.
  term.attachCustomKeyEventHandler((event) => {
    if (event.type === "keydown" && shortcuts !== null) {
      if (isShortcut(event, shortcuts.toggle)) {
        event.preventDefault();
        send({ type: "toggle" });
        return true;
      }
      if (isShortcut(event, shortcuts.new_terminal)) {
        event.preventDefault();
        // A key held down opens one terminal, not one after the other.
        if (!event.repeat) {
          send({ type: "new", agent, terminal });
        }
        return true;
      }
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
    sizer,
    sendAnswer,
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
    sizer.follow();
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
  clearTimeout(waitingRestarts.get(entry.name));
  waitingRestarts.delete(entry.name);
  entry.drawer.dispose();
  entry.sizer.dispose();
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
    const { offset, data = "", size = null } = message;
    write(entry, offset, bytes(data), size);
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
  } else if (message.type === "shortcuts") {
    shortcuts = message;
  } else if (message.type === "scrollback") {
    scrollbackBytes = message.bytes;
  } else if (message.type === "focus" && entry !== undefined) {
    entry.term.focus();
  } else if (message.type === "live") {
    const live = new Map(
      message.terminals.map((shown) => [key(shown.agent, shown.terminal), shown.connection]),
    );
    const before = connections;
    connections = live;
    for (const gone of [...terminals.values()].filter((entry) => !live.has(entry.name))) {
      forget(gone);
    }
    for (const name of [...restarts.keys()].filter((name) => !live.has(name))) {
      restarts.delete(name);
    }
    // The daemon takes a new connection for another client: the terminal attaches again.
    for (const entry of [...terminals.values()]) {
      if (before.has(entry.name) && before.get(entry.name) !== live.get(entry.name)) {
        startAgain(entry);
      }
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
        restart(entry, false);
      }
    } catch (again) {
      send({ type: "problem", text: `restart: ${again}` });
    }
  }
}
