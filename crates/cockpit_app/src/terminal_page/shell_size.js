// deno-lint-ignore-file no-unused-vars -- each app joins this file in front of its script.
// Keeps a terminal at the size its shell writes for. Another device may have given that size, and
// the terminal then shows whole in its box, shrunk until it fits, or at its usual size under a view
// that moves over it.

// The scale at which `content` shows whole in `room`. It never grows past its usual size.
const wholeScale = (content, room) =>
  Math.min(1, room.width / content.width, room.height / content.height);

// Keeps a view of the size of `room` over `content`.
function viewWithin({ x, y }, content, room) {
  const within = (at, last) => Math.min(Math.max(0, at), Math.max(0, last));
  return {
    x: within(x, content.width - room.width),
    y: within(y, content.height - room.height),
  };
}

const sameSize = (a, b) => a.cols === b.cols && a.rows === b.rows;

// Keeps `term`, open in `box`.
// - `roomFor` returns where the terminal's `content`, in pixels, may show in the box, as
//   `{ top, width, height }`, while it has another device's size: whole, or `zoomed`.
// - `sendSize` tells the daemon the size the box has room for. The daemon answers with the shell's.
// - `tell` hears that size while it is another device's, and `null` once it is not.
function sizeKeeperFor(term, box, { roomFor, sendSize, tell }) {
  // The size the box has room for, and the shell's. The shell's stays `null` with a daemon that
  // does not tell it: the terminal then has the box's.
  let own = null;
  let shell = null;
  // The sizes the daemon has not answered yet, oldest first. The shell may be about to take them.
  let asked = [];
  // Whether the shell takes those sizes: this window just opened it, or it took an older one.
  let leads = false;
  // Whether the terminal shows at another device's size, and how.
  let away = false;
  let zoomed = false;
  let scale = 1;
  let view = { x: 0, y: 0 };
  let zooming = 0;
  const { canvas } = term;
  canvas.style.transformOrigin = "0 0";
  const bar = document.createElement("div");
  bar.className = "terminal-pan";
  bar.hidden = true;
  box.append(bar);

  const content = () => {
    const { width, height } = term.renderer.getMetrics();
    return { width: term.cols * width, height: term.rows * height };
  };
  const place = () => {
    if (!away || leads) {
      zoomed = false;
      scale = 1;
      canvas.style.transform = "";
      bar.hidden = true;
      return;
    }
    const whole = content();
    const { top, ...room } = roomFor(whole, zoomed);
    // A box out of the page, or too small for the strip.
    if (room.width <= 0 || room.height <= 0) return;
    const least = wholeScale(whole, room);
    zoomed &&= least < 1;
    scale = zoomed ? 1 : least;
    view = zoomed ? viewWithin(view, whole, room) : { x: 0, y: 0 };
    canvas.style.transform = `translate(${-view.x}px, ${top - view.y}px) scale(${scale})`;
    bar.hidden = !zoomed || whole.width <= room.width;
    bar.style.width = `${(room.width * room.width) / whole.width}px`;
    bar.style.transform = `translateX(${(view.x * room.width) / whole.width}px)`;
  };
  const settle = () => {
    away = shell !== null && own !== null && !sameSize(shell, own);
    // The strip has its words first: the terminal shows beside or under it.
    if (!away || asked.length === 0) tell(away ? shell : null);
    place();
  };
  const ask = () => {
    if (shell !== null) asked.push(own);
    sendSize(own);
  };
  // The box changed: a terminal that has another device's size shows whole in it.
  const follow = () => {
    if (away) place();
  };

  return {
    follow,
    // The box has room for `size`.
    fit(size) {
      if (own === null || !sameSize(own, size)) {
        own = size;
        if (shell === null) resizeTo(term, own);
        ask();
      }
      // Until the daemon answers, a terminal at the box's last size stays as it is.
      follow();
    },
    // The kept output shows, up to where the shell writes for `size`: `null` from a daemon that
    // tells no size later. It is `fresh` when this window just opened the terminal.
    replayed(size, fresh) {
      shell = size;
      asked = [];
      if (shell !== null && own !== null && !sameSize(shell, own)) {
        leads = fresh;
        ask();
      }
      settle();
    },
    // The shell writes for `size` from here on.
    take(size) {
      shell = size;
      // The answer to an older size leaves the next ones to come. Another size is another device's.
      asked = asked.slice((asked.findIndex((one) => sameSize(one, size)) + 1) || asked.length);
      leads = asked.length > 0;
      resizeTo(term, size);
      settle();
    },
    // Whether another device leads the terminal, so that a key sent from here takes its size.
    isAway: () => away && !leads,
    // How large the terminal shows, over its usual size.
    scale: () => scale,
    isZoomed: () => zoomed,
    // Whether the terminal is too large for its box at its usual size.
    canZoom: () => away && (zoomed || scale < 1),
    // Brings the terminal to its usual size, with what is at `x`, `y` in the box in place, or
    // shows it whole again.
    zoomAt({ x, y }) {
      const { top: from } = roomFor(content(), zoomed);
      zoomed = !zoomed;
      const { top: to } = roomFor(content(), zoomed);
      view = { x: x / scale - x, y: (y - from) / scale - (y - to) };
      box.classList.add("zooming");
      clearTimeout(zooming);
      zooming = setTimeout(() => box.classList.remove("zooming"), ZOOM_MS);
      place();
    },
    // Moves the view over a zoomed terminal, and returns how much of `down` it had no room for.
    pan(right, down) {
      if (!zoomed) return down;
      const { x, y } = view;
      view = { x: x + right, y: y + down };
      place();
      return down - (view.y - y);
    },
    dispose: () => clearTimeout(zooming),
  };
}
// Past the style sheet's transition of a zoom.
const ZOOM_MS = 250;

// The strip that says the terminal has another device's size. Its button calls `use`. Returns the
// strip, and `show`, which takes that size, or `null` to hide the strip.
function sizeNoteFor(use) {
  const note = document.createElement("div");
  note.className = "size-note";
  note.contentEditable = "false";
  note.inert = true;
  const words = document.createElement("span");
  words.className = "size-words";
  words.role = "status";
  const button = document.createElement("button");
  button.type = "button";
  button.textContent = "Use this screen";
  button.title = "Give the terminal the size of this screen. Typing does it too.";
  note.append(words, button);
  // The terminal keeps the focus and its selection.
  for (const type of ["mousedown", "dblclick", "contextmenu"]) {
    note.addEventListener(type, (event) => {
      event.preventDefault();
      event.stopPropagation();
    });
  }
  button.addEventListener("click", (event) => {
    event.stopPropagation();
    use();
  });
  return {
    note,
    show(size) {
      note.inert = size === null;
      note.toggleAttribute("data-shown", size !== null);
      // A strip that leaves keeps its words.
      if (size === null) return;
      const cells = document.createElement("span");
      cells.className = "size-cells";
      cells.textContent = `${size.cols} × ${size.rows}`;
      words.replaceChildren("Sized for another device", cells);
    },
  };
}
