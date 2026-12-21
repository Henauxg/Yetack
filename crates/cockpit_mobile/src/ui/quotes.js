const { chat, layer, menu, settle } = await dioxus.recv();
const scroll = document.getElementById(chat);
const over = document.getElementById(layer);
const actions = document.getElementById(menu);
if (scroll && over && actions) {
  const listening = new AbortController();
  const { signal } = listening;
  /** @type {{key: string, item: number, start: number, end: number, raw: string, editing: boolean}[]} */
  let marks = [];

  // An entry's text is in the element that names the entry's item.
  const rootOf = (/** @type {Node} */ node) => {
    const element = node instanceof Element ? node : node.parentElement;
    const root = element?.closest("[data-quote-item]");
    return root && scroll.contains(root) ? /** @type {HTMLElement} */ (root) : null;
  };
  // Offsets count UTF-16 units of text, as `Range.toString` does.
  const offsetIn = (root, node, offset) => {
    const before = document.createRange();
    before.setStart(root, 0);
    before.setEnd(node, offset);
    return before.toString().length;
  };
  const rangeIn = (root, start, end) => {
    const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
    const range = document.createRange();
    let seen = 0;
    let started = false;
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      const { length } = /** @type {Text} */ (node).data;
      if (!started && start < seen + length) {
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
  const rangeOf = ({ item, start, end, raw }) => {
    const root = scroll.querySelector(`[data-quote-item="${item}"]`);
    if (!root) return null;
    const range = rangeIn(root, start, end);
    if (range?.toString() === raw) return range;
    const at = nearestPlace(root.textContent, raw, start);
    return at === -1 ? null : rangeIn(root, at, at + raw.length);
  };
  const linesOf = (range) =>
    [...range.getClientRects()].filter((rect) => rect.width > 0 && rect.height > 0);

  // A page that leaves and the one that comes share the document's highlights: each takes back
  // its own ranges alone. A WebView before 105 has no highlights, and shows the numbers.
  const painted = new Map();
  const paint = (name, ranges) => {
    if (!("highlights" in CSS)) return;
    const highlight = CSS.highlights.get(name) ?? new Highlight();
    for (const range of painted.get(name) ?? []) highlight.delete(range);
    for (const range of ranges) highlight.add(range);
    CSS.highlights.set(name, highlight);
    painted.set(name, ranges);
  };

  // The passages your sent messages quote, each in the nearest entry above that holds it.
  const sent = new WeakMap();
  const sentRanges = () => {
    const quotes = scroll.querySelectorAll(".user-bubble .markdown > blockquote");
    if (quotes.length === 0) return [];
    const roots = [...scroll.querySelectorAll("[data-quote-item]")];
    const found = [];
    const packs = new Map();
    const packOf = (root) => {
      if (!packs.has(root)) packs.set(root, packText(root.textContent));
      return packs.get(root);
    };
    for (const quote of quotes) {
      const own = roots.indexOf(rootOf(quote));
      const known = sent.get(quote);
      if (known?.range?.startContainer.isConnected && known.range.toString() === known.text) {
        found.push(known.range);
        continue;
      }
      // A passage not found stays so until older entries load above.
      if (known && !known.range && known.above === own) continue;
      let range = null;
      for (let at = own - 1; at >= 0 && !range; at -= 1) {
        const place = placeInPacked(packOf(roots[at]), quote.textContent);
        range = place && rangeIn(roots[at], place[0], place[1]);
      }
      sent.set(quote, { range, text: range?.toString(), above: own });
      if (range) found.push(range);
    }
    return found;
  };

  // The number stands past the text, on the passage's last line.
  const numbersHigh = 19;
  const place = () => {
    const ranges = marks.map(rangeOf);
    const top = over.getBoundingClientRect().top;
    let below = -Infinity;
    const places = ranges.map((range) => {
      const last = range && linesOf(range).at(-1);
      if (!last) return null;
      below = Math.max(below + numbersHigh, (last.top + last.bottom) / 2 - top);
      return below;
    });
    marks.forEach(({ key }, index) => {
      const number = /** @type {HTMLElement | null} */ (
        over.querySelector(`[data-mark="${CSS.escape(key)}"]`)
      );
      if (!number) return;
      number.toggleAttribute("data-shown", places[index] !== null);
      if (places[index] !== null) number.style.top = `${places[index]}px`;
    });
    paint("quote-pending", ranges.filter(Boolean));
    paint("quote-sent", sentRanges());
  };
  let placing = 0;
  const schedule = () => {
    placing ||= requestAnimationFrame(() => {
      placing = 0;
      place();
      reveal();
    });
  };

  // Keeps the passage being commented in view while the field and the keyboard open.
  let revealUntil = 0;
  const reveal = () => {
    const mark = marks.find(({ editing }) => editing);
    if (!mark || performance.now() > revealUntil) return;
    const range = rangeOf(mark);
    const rect = range?.getBoundingClientRect();
    if (!rect) return;
    const view = scroll.getBoundingClientRect();
    const room = 16;
    const low = rect.bottom - (view.bottom - room);
    const high = rect.top - (view.top + room);
    if (low > 0 || high < 0) {
      scroll.scrollBy({ top: low > 0 ? Math.min(low, high) : high, behavior: "instant" });
    }
  };

  const selected = () => {
    const selection = document.getSelection();
    if (!selection || selection.isCollapsed || selection.rangeCount === 0) return null;
    const range = selection.getRangeAt(0);
    const root = rootOf(range.startContainer);
    if (!root || rootOf(range.endContainer) !== root) return null;
    const text = selection.toString();
    const raw = range.toString();
    return text.trim() === "" || raw === "" ? null : { root, range, text, raw };
  };
  // Over the selection, else under it past Android's handles, else over it in the view's middle.
  const handles = 34;
  const placeMenu = () => {
    const found = selected();
    const lines = found ? linesOf(found.range) : [];
    actions.toggleAttribute("data-shown", lines.length > 0);
    if (lines.length === 0) return;
    const origin = over.getBoundingClientRect();
    const view = scroll.getBoundingClientRect();
    const { offsetWidth: width, offsetHeight: height } = actions;
    const [first, last] = [lines[0], lines[lines.length - 1]];
    let top = first.top - height - 8;
    if (top < view.top + 4) top = last.bottom + handles;
    if (top + height > view.bottom - 4) top = (view.top + view.bottom - height) / 2;
    const left = Math.min(Math.max(first.left, origin.left + 8), origin.right - width - 8);
    actions.style.top = `${top - origin.top}px`;
    actions.style.left = `${left - origin.left}px`;
  };
  let settling = 0;
  const settleMenu = () => {
    clearTimeout(settling);
    settling = setTimeout(placeMenu, settle);
  };
  document.addEventListener("selectionchange", () => {
    // It stays out of the way while the selection's ends are dragged.
    actions.removeAttribute("data-shown");
    settleMenu();
  }, { signal });
  scroll.addEventListener("scroll", () => {
    if (actions.hasAttribute("data-shown")) settleMenu();
  }, { passive: true, signal });
  // Android shows its own menu over a selection unless the page takes this event.
  scroll.addEventListener("contextmenu", (event) => {
    if (selected()) event.preventDefault();
  }, { signal });
  // The page's text that cannot be selected leaves a selection as it is when tapped.
  document.addEventListener("click", ({ target }) => {
    const element = /** @type {Element} */ (target);
    if (!actions.contains(element) && !element.closest(".quotable") && selected()) {
      document.getSelection().removeAllRanges();
    }
  }, { signal });
  // A press on the menu would clear the selection.
  actions.addEventListener("mousedown", (event) => event.preventDefault(), { signal });
  actions.addEventListener("click", (event) => {
    const button = /** @type {Element} */ (event.target).closest("button");
    const found = selected();
    if (!button || !found) return;
    const selection = document.getSelection();
    const { root, range, text, raw } = found;
    if (button.value === "all") {
      selection.selectAllChildren(root);
      return;
    }
    if (button.value === "copy") {
      dioxus.send({ type: "copy", text });
    } else {
      const start = offsetIn(root, range.startContainer, range.startOffset);
      const common = range.commonAncestorContainer;
      const holder = common instanceof Element ? common : common.parentElement;
      dioxus.send({
        type: "reply",
        passage: {
          anchor: { item: Number(root.dataset.quoteItem), start, end: start + raw.length },
          raw,
          text,
          code: holder.closest("pre, code, .io") !== null,
        },
      });
    }
    selection.removeAllRanges();
  }, { signal });

  const resizes = new ResizeObserver(schedule);
  resizes.observe(scroll);
  resizes.observe(over);
  const changes = new MutationObserver((records) => {
    if (records.some(({ target }) => !over.contains(target))) schedule();
  });
  changes.observe(scroll, { childList: true, characterData: true, subtree: true });

  let editing;
  for (let next = await dioxus.recv(); next; next = await dioxus.recv()) {
    marks = next;
    const now = marks.find((mark) => mark.editing)?.key;
    if (now !== undefined && now !== editing) revealUntil = performance.now() + 1000;
    editing = now;
    schedule();
  }
  listening.abort();
  resizes.disconnect();
  changes.disconnect();
  clearTimeout(settling);
  cancelAnimationFrame(placing);
  for (const name of painted.keys()) paint(name, []);
}
