const SHOW_DELAY = 500;
const CHAIN_MS = 300;

// How long the pointer rests on `element` before its tooltip shows, `sinceHidden` after the last one
// went. The file tree's rows touch: chained, their tooltips would follow the pointer down the list.
const showDelay = (element, sinceHidden) =>
  sinceHidden < CHAIN_MS && element.closest(".tree-row") === null ? 0 : SHOW_DELAY;

if (!window.yetackTooltips) {
  window.yetackTooltips = true;
  const GONE_CHECK_MS = 200;
  const GAP = 8;
  const EDGE = 8;
  const tip = document.createElement("div");
  tip.className = "app-tooltip";
  tip.setAttribute("role", "tooltip");
  // The lines, in a box of their own that cuts a text too tall for the window.
  const content = document.createElement("div");
  content.className = "app-tooltip-text";
  tip.appendChild(content);
  document.body.appendChild(tip);
  let anchor = null;
  // The title the anchor had when the pointer came, put back when it leaves.
  let saved = null;
  let timer = null;
  let goneCheck = null;
  let hiddenAt = 0;
  // The script takes the records of its own changes at once: those left are the app's.
  const watcher = new MutationObserver(() => {
    if (anchor === null) {
      return;
    }
    const text = anchor.getAttribute("title");
    if (text === null || text === "") {
      // The app removed or blanked it: nothing is put back.
      saved = null;
      leave();
      return;
    }
    saved = text;
    blank();
    if (tip.classList.contains("shown")) {
      if (fill(text)) {
        place();
      } else {
        hide();
      }
    }
  });
  const blank = () => {
    anchor.setAttribute("title", "");
    watcher.takeRecords();
  };
  // One line per sentence: a period, a question or an exclamation mark, then a space.
  // A shortcut at the end, as in "New agent (Ctrl+N)", shows as a key cap.
  const SHORTCUT = /^([\s\S]*\S)\s*\(((?:[A-Za-z]+\+)+\S+|F\d{1,2}|Esc|Enter)\)$/;
  // Whether the text has anything to show.
  const fill = (text) => {
    content.replaceChildren();
    const shortcut = text.match(SHORTCUT);
    const words = shortcut === null ? text : shortcut[1];
    const lines = words.split(/(?<=[.!?])\s+(?=\S)/).flatMap((line) => line.split("\n")).filter((
      line,
    ) => line.trim() !== "");
    lines.forEach((line, index) => {
      const part = document.createElement(index === 0 && lines.length > 1 ? "b" : "span");
      part.textContent = line;
      content.appendChild(part);
    });
    if (shortcut !== null) {
      const keys = document.createElement("span");
      keys.className = "key-hint";
      keys.textContent = shortcut[2];
      /** @type {Element} */ (content.lastChild).append(" ", keys);
    }
    return lines.length > 0;
  };
  // Below the anchor if it fits, else above it if it fits there, else on the roomier side, cut to
  // that room. Kept inside the window. The arrow points at the anchor's middle.
  const place = () => {
    const box = anchor.getBoundingClientRect();
    tip.style.left = "0px";
    tip.style.top = "0px";
    tip.style.maxHeight = "";
    const width = tip.offsetWidth;
    const full = tip.offsetHeight;
    const roomBelow = window.innerHeight - EDGE - GAP - box.bottom;
    const roomAbove = box.top - GAP - EDGE;
    const below = full <= roomBelow || (full > roomAbove && roomBelow >= roomAbove);
    const room = Math.max(Math.floor(below ? roomBelow : roomAbove), 0);
    if (full > room) {
      tip.style.maxHeight = `${room}px`;
    }
    const height = tip.offsetHeight;
    const middle = box.left + box.width / 2;
    const left = Math.min(Math.max(middle - width / 2, EDGE), window.innerWidth - width - EDGE);
    const top = below ? box.bottom + GAP : box.top - GAP - height;
    tip.style.left = `${Math.round(left)}px`;
    tip.style.top = `${Math.round(top)}px`;
    tip.style.setProperty(
      "--arrow-x",
      `${Math.round(Math.min(Math.max(middle - left, 14), width - 14))}px`,
    );
    tip.classList.toggle("above", !below);
  };
  const show = () => {
    timer = null;
    if (anchor === null || saved === null || !anchor.isConnected || !fill(saved)) {
      return;
    }
    place();
    tip.classList.add("shown");
    clearInterval(goneCheck);
    goneCheck = setInterval(() => {
      if (anchor === null || !anchor.isConnected) {
        leave();
      }
    }, GONE_CHECK_MS);
  };
  const hide = () => {
    clearInterval(goneCheck);
    goneCheck = null;
    if (tip.classList.contains("shown")) {
      hiddenAt = performance.now();
    }
    tip.classList.remove("shown");
  };
  const leave = () => {
    clearTimeout(timer);
    timer = null;
    hide();
    if (anchor !== null && saved !== null && anchor.getAttribute("title") === "") {
      anchor.setAttribute("title", saved);
      watcher.takeRecords();
    }
    watcher.disconnect();
    anchor = null;
    saved = null;
  };
  const enter = (element) => {
    leave();
    anchor = element;
    saved = element.getAttribute("title");
    blank();
    watcher.observe(element, { attributes: true, attributeFilter: ["title"] });
    timer = setTimeout(show, showDelay(element, performance.now() - hiddenAt));
  };
  // On a move too: the app may give a title to the element under a still pointer, as the terminal
  // does for a link.
  const point = (event) => {
    const element = event.target.closest?.("[title]") ?? null;
    if (element === anchor) {
      return;
    }
    if (element === null || element.getAttribute("title") === "") {
      leave();
      return;
    }
    enter(element);
  };
  document.addEventListener("pointerover", point, true);
  document.addEventListener("pointermove", point, true);
  document.addEventListener("pointerout", (event) => {
    if (
      anchor !== null && (event.relatedTarget === null || !anchor.contains(event.relatedTarget))
    ) {
      leave();
    }
  }, true);
  // A click, a key, a scroll that moves the anchor or the window going away puts the tooltip away
  // until the next hover.
  for (const name of ["pointerdown", "keydown", "wheel"]) {
    document.addEventListener(name, () => {
      clearTimeout(timer);
      timer = null;
      hide();
    }, true);
  }
  document.addEventListener("scroll", (event) => {
    if (anchor !== null && /** @type {Node} */ (event.target).contains?.(anchor)) {
      hide();
    }
  }, true);
  window.addEventListener("blur", () => leave());
}
