//! The app's one tooltip, in place of the system's: it shows the `title` of the element under the
//! pointer, in the app's look. Each sentence takes its own line, and the first is bold when more
//! follow.
//!
//! The script blanks the `title` while the pointer is on its element, so the system draws no
//! tooltip of its own, and puts it back when the pointer leaves. Watching the attribute meanwhile
//! keeps a change from the app: a new text shows at once, and a removed or blank one stays so. A
//! blank `title` shows nothing and hides the titles around it, as the system's tooltip does.

use dioxus::prelude::*;

/// Installs the script once per window. Its listeners outlive the hook.
pub fn use_tooltips() {
    use_hook(|| {
        // Nothing comes back: the script answers no message.
        let _ = document::eval(SCRIPT);
    });
}

/// Delays and margins in milliseconds and pixels. `SHOW_DELAY` is about the system's. Within
/// `CHAIN_MS` of a hidden tooltip, the next one shows at once, as the pointer runs along a toolbar.
/// A shown tooltip checks every `GONE_CHECK_MS` that its element is still in the page: removing it
/// under a still pointer sends no pointer event.
const SCRIPT: &str = r#"
if (!window.yetackTooltips) {
  window.yetackTooltips = true;
  const SHOW_DELAY = 500;
  const CHAIN_MS = 300;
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
    const lines = words.split(/(?<=[.!?])\s+(?=\S)/).flatMap((line) => line.split("\n")).filter((line) => line.trim() !== "");
    lines.forEach((line, index) => {
      const part = document.createElement(index === 0 && lines.length > 1 ? "b" : "span");
      part.textContent = line;
      content.appendChild(part);
    });
    if (shortcut !== null) {
      const keys = document.createElement("span");
      keys.className = "key-hint";
      keys.textContent = shortcut[2];
      content.lastChild.append(" ", keys);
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
    tip.style.setProperty("--arrow-x", `${Math.round(Math.min(Math.max(middle - left, 14), width - 14))}px`);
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
    const chained = performance.now() - hiddenAt < CHAIN_MS;
    timer = setTimeout(show, chained ? 0 : SHOW_DELAY);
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
    if (anchor !== null && (event.relatedTarget === null || !anchor.contains(event.relatedTarget))) {
      leave();
    }
  }, true);
  // A click, a key, a scroll that moves the anchor or the window going away puts the tooltip away
  // until the next hover.
  for (const name of ["pointerdown", "keydown", "wheel"]) {
    document.addEventListener(name, () => { clearTimeout(timer); timer = null; hide(); }, true);
  }
  document.addEventListener("scroll", (event) => {
    if (anchor !== null && event.target.contains?.(anchor)) {
      hide();
    }
  }, true);
  window.addEventListener("blur", () => leave());
}
"#;
