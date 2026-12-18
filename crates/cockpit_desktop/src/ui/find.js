const settings = await dioxus.recv();
const highlights = typeof CSS !== "undefined" && "highlights" in CSS &&
  typeof Highlight === "function";
const scratch = document.createRange();
// An offset kept from an earlier search may be past the end of a text that changed since.
const within = (node, offset) =>
  Math.min(offset, node.nodeType === Node.TEXT_NODE ? node.length : node.childNodes.length);
// -1 when the point (b, bOffset) is before (a, aOffset), 0 when they are the same, 1 after.
const order = (a, aOffset, b, bOffset) => {
  scratch.setStart(a, within(a, aOffset));
  scratch.collapse(true);
  return scratch.comparePoint(b, within(b, bOffset));
};
const pointOf = (stop) =>
  stop.range === undefined
    ? { node: stop.chip, offset: 0 }
    : { node: stop.range.startContainer, offset: stop.range.startOffset };
const pointAfter = (element) => {
  scratch.setStartAfter(element);
  return { node: scratch.startContainer, offset: scratch.startOffset };
};
// The first stop at or after `point`, or the stops' count when every stop is before it.
const firstFrom = (stops, point) => {
  let low = 0;
  let high = stops.length;
  while (low < high) {
    const middle = (low + high) >> 1;
    const at = pointOf(stops[middle]);
    if (order(point.node, point.offset, at.node, at.offset) < 0) {
      low = middle + 1;
    } else {
      high = middle;
    }
  }
  return low;
};
// A match's range is static: thousands of live ranges would each follow every change of the page.
// A page that changed since the search may cut it short.
const measure = document.createRange();
const rectOf = (stop) => {
  if (stop.range === undefined) {
    return stop.chip.getBoundingClientRect();
  }
  try {
    measure.setStart(stop.range.startContainer, stop.range.startOffset);
    measure.setEnd(stop.range.endContainer, stop.range.endOffset);
    return measure.getBoundingClientRect();
  } catch {
    return new DOMRect();
  }
};
const elementOf = (stop) =>
  stop.range === undefined ? stop.chip : stop.range.startContainer.parentElement;
function* outerRects(element) {
  for (let box = element; box !== null; box = box.parentElement) {
    yield box.getBoundingClientRect();
  }
}
const placeOf = (stop) => placed(rectOf(stop), outerRects(elementOf(stop)));
// The piece of text that holds the character at `at`, or the one before it at the `end` of a match.
const locate = (pieces, at, end) => {
  let low = 0;
  let high = pieces.length - 1;
  while (low < high) {
    const middle = (low + high + 1) >> 1;
    if (pieces[middle].start <= at - (end ? 1 : 0)) {
      low = middle;
    } else {
      high = middle - 1;
    }
  }
  return pieces[low];
};
const escaped = (text) => text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
// Scrolls the boxes that cut `rect` sideways, such as a wide code block, until it shows.
const showSideways = (element, rect, last) => {
  for (let box = element; box !== null; box = box.parentElement) {
    if (
      box.scrollWidth > box.clientWidth + 1 &&
      ["auto", "scroll"].includes(getComputedStyle(box).overflowX)
    ) {
      const edges = box.getBoundingClientRect();
      const margin = settings.view_margin_px;
      if (rect.left < edges.left + margin || rect.right > edges.right - margin) {
        box.scrollLeft += rect.left - edges.left - edges.width / 3;
      }
    }
    if (box === last) {
      return;
    }
  }
};

const NO_MATCHES = { starts: [], ends: [], pieces: [], ranges: [] };

class Finder {
  constructor(pane) {
    this.pane = pane;
    this.want = { open: false, agent: null, query: "", match_case: false, target: "" };
    this.stops = [];
    // Where every match is in the searched text, past the count's cap too, and their ranges.
    this.matches = NO_MATCHES;
    this.capped = false;
    this.current = -1;
    // Where the current stop is, so that a search after the page changed finds it again.
    this.point = null;
    // A fold the find clicked open, until its content shows.
    this.opening = null;
    // The chips of folds that did not open when clicked: the find does not click them again.
    this.unopened = new WeakSet();
    this.scrollNext = false;
    // Whether the scroll that waits goes into a fold backwards, on its last match.
    this.scrollBackward = false;
    // Whether the find showed its current match since it started without a scroll: until then, a
    // step first shows that match when it is out of view, rather than going past it.
    this.seen = false;
    this.timer = null;
    this.reported = "";
    this.root = null;
    this.scroller = null;
    // The ranges each of the find's highlights holds, by the highlight's name.
    this.painted = new Map();
    // The frame that brings the highlight up to date with the view.
    this.frame = null;
  }

  // The element the find searches and the box that scrolls it, once the page shows what the app
  // asked for.
  where() {
    if (this.pane === "chat") {
      const box = document.getElementById(settings.chat_scroll_id);
      // The chat names its agent once it draws all its rows.
      if (
        box === null || box.dataset.agent !== String(this.want.agent) ||
        box.firstElementChild === null
      ) {
        return null;
      }
      return { root: box.firstElementChild, scroller: box };
    }
    const body =
      document.querySelector(`[${settings.file_view_attribute}][${settings.active_attribute}]`)
        ?.querySelector(`.${settings.file_body_class}`) ?? null;
    if (body === null || body.querySelector(`.${settings.file_loading_class}`) !== null) {
      return null;
    }
    return { root: body, scroller: body };
  }

  set(want) {
    const query = want.query !== this.want.query || want.match_case !== this.want.match_case;
    const target = want.agent !== this.want.agent || want.target !== this.want.target ||
      want.open !== this.want.open;
    this.want = want;
    if (!want.open || want.query === "") {
      this.clear();
      return;
    }
    if (query || target) {
      this.point = null;
      this.opening = null;
      // A new text goes to its first match from the view. Another agent or file, or a find that
      // opens again, keeps its place.
      this.scrollNext = query && !target;
      this.scrollBackward = false;
      this.seen = this.scrollNext;
    }
    this.schedule(0);
  }

  schedule(delay) {
    if (this.timer !== null) {
      if (delay > 0) {
        return;
      }
      clearTimeout(this.timer);
    }
    this.timer = setTimeout(() => guarded(() => this.run()), delay);
  }

  // Whether a change of the page may change what the find finds.
  concerns(record) {
    if (!this.want.open || this.want.query === "") {
      return false;
    }
    if (this.root === null || !this.root.isConnected) {
      return true;
    }
    const node = record.target;
    const element = node instanceof Element ? node : node.parentElement;
    if (element === null || element.closest(`.${settings.skip_class}`) !== null) {
      return false;
    }
    return this.root.contains(node) || node.contains(this.root);
  }

  clear() {
    if (this.timer !== null) {
      clearTimeout(this.timer);
      this.timer = null;
    }
    this.stops = [];
    this.matches = NO_MATCHES;
    this.current = -1;
    this.point = null;
    this.opening = null;
    this.root = null;
    this.scroller = null;
    this.paint();
    this.reported = "";
  }

  search(root) {
    const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT, {
      acceptNode: (node) =>
        node.parentElement === null || node.parentElement.closest(settings.skip_selector) !== null
          ? NodeFilter.FILTER_REJECT
          : NodeFilter.FILTER_ACCEPT,
    });
    // The text of the root, a new line between its blocks so that no match runs across two.
    const pieces = [];
    let text = "";
    let block = null;
    for (let node = walker.nextNode(); node !== null; node = walker.nextNode()) {
      const own = node.parentElement.closest(settings.block_selector);
      if (own !== block) {
        text += "\n";
        block = own;
      }
      pieces.push({ node, start: text.length });
      text += /** @type {Text} */ (node).data;
    }
    const pattern = new RegExp(escaped(this.want.query), this.want.match_case ? "gu" : "giu");
    this.matches = { ...matchesIn(text, pattern), pieces, ranges: [] };
    const count = this.matches.starts.length;
    // A closed fold's chip counts as its matches, where the fold is.
    const chips = this.pane === "chat"
      ? [...root.querySelectorAll(`.${settings.chip_class}`)].map((chip) => ({
        chip,
        before: firstPast(
          0,
          count,
          (index) => this.matchRange(index),
          (range) => order(chip, 0, range.startContainer, range.startOffset) >= 0,
        ),
        count: Number(chip.textContent) || 0,
      }))
      : [];
    const { stops, capped } = stopsOf(count, chips, settings.max_matches);
    this.capped = capped;
    for (const stop of stops) {
      if (stop.match !== undefined) {
        stop.range = this.matchRange(stop.match);
      }
    }
    return stops;
  }

  // The range of the find's match `index`, made when first asked for: past the count's cap, the
  // find needs only those near the view.
  matchRange(index) {
    const { starts, ends, pieces, ranges } = this.matches;
    if (ranges[index] === undefined) {
      const start = locate(pieces, starts[index], false);
      const end = locate(pieces, ends[index], true);
      ranges[index] = new StaticRange({
        startContainer: start.node,
        startOffset: starts[index] - start.start,
        endContainer: end.node,
        endOffset: ends[index] - end.start,
      });
    }
    return ranges[index];
  }

  // The top of the pane's view that nothing covers: the file's find box covers the file's top.
  viewTop(scroller) {
    const top = scroller.getBoundingClientRect().top;
    const cover = this.pane === "chat" ? null : document.getElementById(settings.file_box_id);
    return Math.max(top, cover?.getBoundingClientRect().bottom ?? top) + settings.view_margin_px;
  }

  pick(scroller) {
    const stops = this.stops;
    // A fold the find clicked open: its first match, or its last when the find went backwards.
    // Once that is decided, the fold is the user's: one closed by hand stays closed.
    if (this.opening !== null) {
      const { chip, line, backward, since } = this.opening;
      if (chip.isConnected && performance.now() - since < settings.open_wait_ms) {
        const waiting = stops.findIndex((stop) => stop.chip === chip);
        if (waiting !== -1) {
          return waiting;
        }
      }
      if (chip.isConnected) {
        this.unopened.add(chip);
      }
      this.opening = null;
      if (stops.length > 0 && line.isConnected) {
        this.scrollNext = true;
        this.scrollBackward = backward;
        if (backward) {
          // A fold's content sits beside its line, or where the line's `aria-controls` names.
          const fold = document.getElementById(line.getAttribute("aria-controls") ?? "") ??
            line.parentElement;
          const end = firstFrom(stops, pointAfter(fold));
          return Math.max(end - 1, 0);
        }
        const start = firstFrom(stops, pointAfter(line));
        return start < stops.length ? start : 0;
      }
    }
    if (stops.length === 0) {
      return -1;
    }
    if (this.point !== null && this.point.node.isConnected) {
      const at = firstFrom(stops, this.point);
      return at < stops.length ? at : 0;
    }
    // From the view: the first stop whose bottom is below the view's top. When the count stopped
    // before the view, no stop is current, rather than one far above.
    const below = firstBelow(
      stops.length,
      (index) => placeOf(stops[index]),
      this.viewTop(scroller),
    );
    if (below < stops.length) {
      return below;
    }
    return this.capped ? -1 : 0;
  }

  run() {
    this.timer = null;
    if (!this.want.open || this.want.query === "") {
      return;
    }
    const found = this.where();
    if (found === null) {
      return;
    }
    this.update(found);
    if (this.scrollNext) {
      const backward = this.scrollBackward;
      this.scrollNext = false;
      this.scrollBackward = false;
      this.reveal(found.scroller, backward);
    }
    this.report();
  }

  // Searches the page as it is, and finds the current stop in it again.
  update(found) {
    this.root = found.root;
    this.scroller = found.scroller;
    this.stops = this.search(found.root);
    this.current = this.pick(found.scroller);
    const here = this.stops[this.current];
    this.point = here === undefined ? null : pointOf(here);
    this.paint();
  }

  step(forward) {
    if (!this.want.open || this.want.query === "") {
      return;
    }
    const found = this.where();
    if (found === null) {
      return;
    }
    // A change of the page waits to be searched, such as a fold the find just opened: the step
    // starts from what the page shows now.
    if (this.timer !== null) {
      clearTimeout(this.timer);
      this.timer = null;
      this.update(found);
      this.scrollNext = false;
      this.scrollBackward = false;
    }
    const count = this.stops.length;
    // While a fold opens, its matches are not on the page yet: the step would click it again.
    if (count === 0 || (this.opening !== null && this.opening.chip.isConnected)) {
      this.report();
      return;
    }
    const here = this.stops[this.current];
    if (!this.seen && here !== undefined && !this.inView(found.scroller, here)) {
      this.reveal(found.scroller);
      this.report();
      return;
    }
    this.opening = null;
    this.current = this.current < 0
      ? (forward ? 0 : count - 1)
      : (this.current + (forward ? 1 : count - 1)) % count;
    this.point = pointOf(this.stops[this.current]);
    this.paint();
    this.reveal(found.scroller, !forward);
    this.report();
  }

  paint() {
    if (this.pane === "chat") {
      document.querySelectorAll(`.${settings.chip_class}[${settings.current_attribute}]`)
        .forEach((chip) => chip.removeAttribute(settings.current_attribute));
    }
    if (!highlights) {
      return;
    }
    const here = this.stops[this.current];
    this.highlight(`find-${this.pane}-current`, here?.range === undefined ? [] : [here.range], 1);
    this.paintNear();
    if (here?.chip !== undefined) {
      here.chip.setAttribute(settings.current_attribute, "");
    }
  }

  // Highlights the other matches near the view only: with WebKitGTK's compositing off, the paint
  // after a highlight with thousands of ranges near the view takes seconds.
  paintNear() {
    if (!highlights) {
      return;
    }
    const ranges = [];
    const count = this.matches.starts.length;
    if (this.scroller !== null && this.scroller.isConnected && count > 0) {
      const { top, bottom } = this.scroller.getBoundingClientRect();
      const [first, last] = nearView(
        count,
        (index) => placeOf({ range: this.matchRange(index) }),
        top,
        bottom,
        (bottom - top) * settings.highlight_margin_views,
        settings.max_highlighted,
      );
      const current = this.stops[this.current]?.match;
      for (let index = first; index < last; index += 1) {
        if (index !== current) {
          ranges.push(this.matchRange(index));
        }
      }
    }
    this.highlight(`find-${this.pane}`, ranges, 0);
  }

  // The view moved: the highlight follows it at the next frame.
  follow() {
    if (this.frame === null && this.matches.starts.length > 0) {
      this.frame = requestAnimationFrame(() =>
        guarded(() => {
          this.frame = null;
          this.paintNear();
        })
      );
    }
  }

  // A new highlight repaints what it covers, even with the same ranges, so these keep the old one.
  highlight(name, ranges, priority) {
    const painted = this.painted.get(name) ?? [];
    if (
      ranges.length === painted.length && ranges.every((range, at) => sameRange(range, painted[at]))
    ) {
      return;
    }
    this.painted.set(name, ranges);
    if (ranges.length === 0) {
      CSS.highlights.delete(name);
      return;
    }
    const highlight = new Highlight(...ranges);
    highlight.priority = priority;
    CSS.highlights.set(name, highlight);
  }

  // Brings the current stop into view: opens the fold that holds it, on its last match when the
  // find goes `backward`, and the folded row that cuts it, then scrolls.
  reveal(scroller, backward = false) {
    const here = this.stops[this.current];
    // A stop the page took away since the search: the next search finds the current one again.
    if (here === undefined || !elementOf(here)?.isConnected) {
      return;
    }
    this.seen = true;
    if (here.chip !== undefined) {
      // The chip sits in the fold's button, or beside it on the fold's line.
      const line = here.chip.closest("button[aria-expanded]") ?? here.chip.parentElement;
      const control = line.matches('[aria-expanded="false"]')
        ? line
        : line.querySelector(':scope > [aria-expanded="false"]');
      if (control !== null && this.opening === null && !this.unopened.has(here.chip)) {
        this.opening = { chip: here.chip, line, backward, since: performance.now() };
        control.click();
        // A fold that never opens lets the find go on.
        setTimeout(() => this.schedule(0), settings.open_wait_ms);
      }
      this.scrollTo(scroller, here);
      return;
    }
    // A folded row's clip cuts the match: its fold button, beside the clip, unfolds the row.
    const cut = elementOf(here).closest(settings.clip_selector);
    if (cut !== null) {
      const rect = rectOf(here);
      const edges = cut.getBoundingClientRect();
      if (rect.top < edges.top || rect.bottom > edges.bottom) {
        cut.parentElement?.querySelector(`:scope > .${settings.fold_button_class}`)?.click();
        // The row grows over its transition: the match takes its place at its end.
        cut.addEventListener("transitionend", () => guarded(() => this.scrollTo(scroller, here)), {
          once: true,
        });
      }
    }
    this.scrollTo(scroller, here);
  }

  inView(scroller, stop) {
    const rect = rectOf(stop);
    const bottom = scroller.getBoundingClientRect().bottom - settings.view_margin_px;
    return rect.top >= this.viewTop(scroller) && rect.bottom <= bottom;
  }

  scrollTo(scroller, stop) {
    if (stop.range !== undefined && !stop.range.startContainer.isConnected) {
      return;
    }
    if (!this.inView(scroller, stop)) {
      const rect = rectOf(stop);
      const top = this.viewTop(scroller);
      const bottom = scroller.getBoundingClientRect().bottom - settings.view_margin_px;
      const delta = rect.top - (top + (bottom - top) * settings.reveal_at);
      const entry = this.pane === "chat"
        ? elementOf(stop).closest(`.${settings.entry_class}`)
        : null;
      if (entry !== null) {
        // The chat's scroll script keeps the entry in place as the entries above it take their
        // real height.
        document.dispatchEvent(
          new CustomEvent(settings.reveal_event, { detail: { entry_id: entry.id, delta } }),
        );
      } else {
        scroller.scrollTop += delta;
      }
    }
    showSideways(elementOf(stop), rectOf(stop), scroller);
  }

  report() {
    const message = {
      pane: this.pane,
      agent: this.want.agent,
      query: this.want.query,
      match_case: this.want.match_case,
      current: this.current < 0 ? null : this.current + 1,
      total: this.stops.length,
      folded: this.stops.filter((stop) => stop.chip !== undefined).length,
      capped: this.capped,
    };
    const key = JSON.stringify(message);
    if (key !== this.reported) {
      this.reported = key;
      dioxus.send(message);
    }
  }
}

const finders = { chat: new Finder("chat"), file: new Finder("file") };
// An error in one find's work is logged and leaves the script running: an uncaught one in the
// loop below would end it, and every later command with it.
const guarded = (work) => {
  try {
    work();
  } catch (error) {
    console.error("The find failed:", error);
  }
};
new MutationObserver((records) =>
  guarded(() => {
    for (const finder of Object.values(finders)) {
      if (records.some((record) => finder.concerns(record))) {
        finder.schedule(settings.rerun_ms);
      }
    }
  })
).observe(document.body, {
  childList: true,
  subtree: true,
  characterData: true,
  attributes: true,
  attributeFilter: ["class", "data-agent"],
});
// The highlights follow a scroll of the find's pane, and a resize of the window.
document.addEventListener("scroll", (event) =>
  guarded(() => {
    for (const finder of Object.values(finders)) {
      if (event.target === finder.scroller) {
        finder.follow();
      }
    }
  }), { capture: true, passive: true });
window.addEventListener(
  "resize",
  () => guarded(() => Object.values(finders).forEach((finder) => finder.follow())),
);
// Enter in a find's field and F3 outside dialogs go to the next match, with Shift to the one
// before.
document.addEventListener("keydown", (event) =>
  guarded(() => {
    if (
      event.defaultPrevented || event.isComposing || event.ctrlKey || event.altKey || event.metaKey
    ) {
      return;
    }
    const target = event.target;
    // A key typed in a terminal is the shell's, F3 included.
    if (target instanceof Element && target.closest(settings.records_keys_selector) !== null) {
      return;
    }
    if (event.key === "Enter" && target instanceof HTMLInputElement) {
      const finder = target.id === settings.chat_field_id
        ? finders.chat
        : target.id === settings.file_field_id
        ? finders.file
        : null;
      if (finder !== null) {
        event.preventDefault();
        finder.step(!event.shiftKey);
      }
      return;
    }
    if (event.key === "F3" && document.querySelector(settings.dialog_selector) === null) {
      const inFile = target instanceof Element &&
        target.closest(`[${settings.file_view_attribute}]`) !== null;
      const { chat, file } = finders;
      const finder = inFile && file.want.open
        ? file
        : chat.want.open
        ? chat
        : file.want.open
        ? file
        : null;
      if (finder !== null) {
        event.preventDefault();
        finder.step(!event.shiftKey);
      }
    }
  }), true);
for (;;) {
  const command = await dioxus.recv();
  const finder = finders[command.pane];
  guarded(() => {
    if (command.type === "find") {
      finder.set(command);
    } else if (command.type === "step") {
      finder.step(command.forward);
    }
  });
}
