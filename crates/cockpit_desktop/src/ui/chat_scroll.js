const settings = await dioxus.recv();
let box = null;
let column = null;
let agent = null;
// At the bottom, the view follows new entries; scrolled up, it keeps the first entry whose top is
// in view, `anchor`, at the same height.
let following = true;
// An older page that adds rows to an open run sets `anchor.held`, a row that then stays in place
// instead: the new rows above it take their real heights only as they are drawn. A scroll by the
// user or a click on a fold clears it.
let anchor = null;
// The first row inside the anchor, when the anchor is the line of an open run, and its height in
// the view. An older page can add rows between the two.
let inside = null;
let reported = "";
let reportedView = "";
// The agent and first items drawn when the chat last asked for older messages.
let reportedNearTop = "";
// The height of the older rows that came within the last frames, and how many times some came.
let grown = 0;
let growths = 0;
// The column's height and the first items drawn, at the last change.
let heightKnown = 0;
let firstKnown = "";
// The scroll position the script set last. Its own scroll leaves the anchor as it was: measured
// again, the anchor would drift by the rounding of each correction.
let corrected = null;
// The fold button the user clicked to fold its row, and its height in the view, kept until the
// user scrolls. The anchor alone keeps the entry's top in place, so a row that folds far below
// it would leave the view.
let pinned = null;
// Each agent's place, kept while another agent shows.
const places = new Map();
// The user scrolled while the chat drew its rows, naming no agent yet: once it names its agent,
// that scroll holds, in place of the agent's place from before.
let scrolledWhileDrawing = false;
let wheeledUpAt = -Infinity;
// The distance to the bottom at the last scroll `record` saw, moved by the corrections since.
let gapSeen = 0;
// The last distance to the bottom the script saw. Another one at a change of the content is a
// scroll whose event has not come yet.
let gapKnown = 0;
// A user scroll that `settle` saw before its event came.
let scrollPending = false;
// Takes the distance to the bottom as it is, without a scroll by the user.
const knowGap = () => {
  scrollPending = false;
  gapSeen = gapBelow();
  gapKnown = gapSeen;
};
const boxTop = () => box.getBoundingClientRect().top;
const gapBelow = () => column.getBoundingClientRect().bottom - box.getBoundingClientRect().bottom;
// An entry's wrapper has padding past the entry: its last element shows the entry, after the
// "New" divider when it has one.
const shown = (entry) => entry.lastElementChild;
// WebKit skips the layout of an entry out of view and gives it a placeholder height, which its
// content overflows, over the entries below: the wrapper ends where the entry ends on screen.
const bottomOf = (entry, element) =>
  Math.min(element.getBoundingClientRect().bottom, entry.getBoundingClientRect().bottom);
// The searches below find where the view's edge `y` falls among the entries in two steps. The
// page lays out an entry's wrapper even when it skips the entry's content, but reading the
// position of anything inside a skipped entry lays that content out: in a chat of 1600 entries,
// a search over the shown elements makes a scroll frame last about 100 ms. So the search runs
// over the wrappers, and only the entries at the edge, laid out already, are read inside.
// The first entry whose wrapper starts at or below `y`. Wrappers come in order, and each entry
// starts no higher than its wrapper, so every entry from it on starts at or below `y`.
const firstStartingBelow = (entries, y) => {
  let low = 0;
  let high = entries.length;
  while (low < high) {
    const middle = (low + high) >> 1;
    if (entries[middle].getBoundingClientRect().top < y) {
      low = middle + 1;
    } else {
      high = middle;
    }
  }
  return low;
};
// Moves `index` back over the entries before it that `stays` keeps: the entries at the edge.
const backWhile = (entries, index, stays) => {
  let at = index;
  while (at > 0 && stays(entries[at - 1])) {
    at -= 1;
  }
  return at;
};
// The first entry whose bottom is lower than `below` pixels under the view's top.
const firstInView = (below = 0) => {
  const entries = column.getElementsByClassName(settings.entry_class);
  const top = boxTop();
  const limit = top + below;
  const low = backWhile(entries, firstStartingBelow(entries, limit), (entry) => {
    const element = shown(entry);
    return element === null || bottomOf(entry, element) > limit;
  });
  const entry = entries[low];
  const element = entry === undefined ? null : shown(entry);
  return element === null ? null : { id: entry.id, top: element.getBoundingClientRect().top - top };
};
// The subagent calls held before the first loaded message, which older messages arrive below.
const isEarly = (entry) => entry.closest(`[${settings.early_attribute}]`) !== null;
// The first entry past those calls.
const firstLate = (entries) => {
  for (const entry of entries) {
    if (!isEarly(entry)) {
      return entry;
    }
  }
  return null;
};
// The entry the view keeps in place: the first one whose top is below the view's top, even past
// its bottom when one row fills the view. The chat keeps its distance from the bottom, so a row
// that changes height moves only the rows above it. A row cut by the view's top folds as it comes
// into view, and must not count.
const anchorInView = () => {
  const entries = column.getElementsByClassName(settings.entry_class);
  const top = boxTop();
  const low = backWhile(entries, firstStartingBelow(entries, top), (entry) => {
    const element = shown(entry);
    return element === null || element.getBoundingClientRect().top >= top;
  });
  // A held subagent call opened to fill the view keeps its own place: the entry past it can be far
  // below, and older messages arrive between the two.
  const cut = low > 0 ? entries[low - 1] : undefined;
  const cutElement = cut === undefined ? null : shown(cut);
  const nextElement = entries[low] === undefined ? null : shown(entries[low]);
  if (
    cutElement !== null && isEarly(cut) && bottomOf(cut, cutElement) > top &&
    (nextElement === null ||
      nextElement.getBoundingClientRect().top >= box.getBoundingClientRect().bottom)
  ) {
    return { id: cut.id, top: cutElement.getBoundingClientRect().top - top };
  }
  // At the very top, the held subagent calls come first. Older messages arrive below them, so the
  // first entry past them stays in place while it shows: the view then moves down as they come.
  const late = entries[low] !== undefined && isEarly(entries[low]) ? firstLate(entries) : null;
  const lateElement = late === null ? null : shown(late);
  const entry = lateElement !== null &&
      lateElement.getBoundingClientRect().top < box.getBoundingClientRect().bottom
    ? late
    : entries[low];
  const element = entry === undefined ? null : shown(entry);
  return element === null
    ? firstInView()
    : { id: entry.id, top: element.getBoundingClientRect().top - top };
};
const noteInside = () => {
  const line = following || anchor === null ? null : document.getElementById(anchor.id);
  const element = line === null
    ? null
    : firstInside(line, settings.group_rows_attribute, settings.entry_class);
  inside = element === null
    ? null
    : { element, top: element.getBoundingClientRect().top - boxTop() };
};
// The last entry whose top is above the view's bottom.
const lastInView = () => {
  const entries = column.getElementsByClassName(settings.entry_class);
  const bottom = box.getBoundingClientRect().bottom;
  const low = backWhile(entries, firstStartingBelow(entries, bottom), (entry) => {
    const element = shown(entry);
    return element === null || element.getBoundingClientRect().top >= bottom;
  });
  return low === 0 ? null : entries[low - 1];
};
// The view holds one of the subagent calls held before the first loaded message, as after a
// reveal of one or while one opened fills it. Older messages would arrive below the view and leave
// it near the top, so the chat asks for none while it does.
const holdsEarly = () => {
  const entry = following || anchor === null ? null : document.getElementById(anchor.id);
  return entry !== null && isEarly(entry);
};
// Where older messages arrive: below the subagent calls held before the first loaded message, or
// at the column's top.
const olderTop = () => {
  const held = column.querySelector(`[${settings.early_attribute}]`)?.lastElementChild ?? null;
  return held === null ? column.getBoundingClientRect().top : held.getBoundingClientRect().bottom;
};
// An entry's id ends with its item's: see `entry_id`.
const itemOf = (entry) =>
  entry === null ? null : Number(entry.id.slice(entry.id.lastIndexOf("-") + 1));
// Notes the height of older rows that just came, for `undoShift`.
const noteGrowth = () => {
  const height = column.getBoundingClientRect().height;
  const first = box.getAttribute(settings.drawn_from_attribute);
  const by = height - heightKnown;
  // `shiftOf` finds no shift by less than a view.
  if (first !== firstKnown && by >= box.clientHeight) {
    grown = by;
    growths += 1;
    const growth = growths;
    let frames = settings.shift_frames;
    const wait = () => {
      frames -= 1;
      if (growths !== growth) {
        return;
      }
      if (frames > 0) {
        requestAnimationFrame(wait);
      } else {
        grown = 0;
      }
    };
    requestAnimationFrame(wait);
  }
  heightKnown = height;
  firstKnown = first;
};
const undoShift = () => {
  const shift = shiftOf(grown, gapBelow() - gapKnown, box.clientHeight);
  if (shift > 0) {
    grown = 0;
    box.scrollTop += shift;
  }
};
const report = () => {
  if (agent === null || box === null) {
    return;
  }
  const now = `${agent} ${following}`;
  if (now !== reported) {
    reported = now;
    dioxus.send({ type: "at_bottom", agent: Number(agent), at_bottom: following });
  }
  // An entry with no more than `reveal_top_px` pixels in view at the top does not count.
  const top = itemOf(firstInView(settings.reveal_top_px));
  const bottom = itemOf(lastInView());
  const view = `${agent} ${following} ${top} ${bottom}`;
  if (view !== reportedView) {
    reportedView = view;
    dioxus.send({ type: "in_view", agent: Number(agent), at_bottom: following, top, bottom });
  }
  // Without the mark, as while a page is on its way, the app refuses the ask: it waits for the mark.
  if (
    !box.hasAttribute(settings.loads_older_attribute) ||
    boxTop() - olderTop() >= settings.near_top_screens * box.clientHeight ||
    holdsEarly()
  ) {
    reportedNearTop = "";
    return;
  }
  const nearTop = `${agent} ${box.getAttribute(settings.drawn_from_attribute)}`;
  if (nearTop !== reportedNearTop) {
    reportedNearTop = nearTop;
    dioxus.send({ type: "near_top", agent: Number(agent) });
  }
};
// After a scroll by the user: where the view now is.
const record = () => {
  if (corrected !== null && box.scrollTop === corrected) {
    corrected = null;
    return;
  }
  corrected = null;
  pinned = null;
  undoShift();
  const wheelingUp = performance.now() - wheeledUpAt < settings.wheel_up_ms;
  const gap = gapBelow();
  // A scroll event that moved nothing comes from the browser, such as a clamp to a shorter chat.
  const moved = scrollPending || Math.abs(gap - gapKnown) > settings.rounding_px;
  scrollPending = false;
  // A scroll up leaves the bottom, however short: an arrow key or the scrollbar sends no wheel.
  const leaving = gap > gapSeen + settings.rounding_px;
  const nearing = gap < gapSeen - settings.rounding_px;
  gapSeen = gap;
  gapKnown = gap;
  following = !leaving && (nearing || !wheelingUp) && gap <= settings.bottom_threshold_px;
  anchor = following ? null : anchorInView();
  noteInside();
  if (agent === null && moved) {
    scrolledWhileDrawing = true;
  }
  report();
};
// After the content changed: back to the bottom, or the pinned button or the anchor back at its
// height.
const settle = () => {
  undoShift();
  // The user scrolled, and its event has not come yet: the correction keeps that scroll. `record`
  // decides from `gapSeen` once the event comes.
  const gap = gapBelow();
  const scrolled = gap - gapKnown;
  if (Math.abs(scrolled) > settings.rounding_px) {
    scrollPending = true;
    pinned = null;
    if (following && scrolled > 0) {
      following = false;
      anchor = anchorInView();
      gapKnown = gap;
      return;
    }
    // A scroll up moves the anchor down by as much.
    if (anchor !== null) {
      const row = anchor.held;
      anchor = {
        ...anchor,
        top: anchor.top + scrolled,
        held: row && { ...row, top: row.top + scrolled },
      };
    }
  }
  let delta = gap;
  const held = !following && anchor?.held?.element.isConnected ? anchor.held : null;
  if (pinned !== null && !pinned.element.isConnected) {
    pinned = null;
  }
  if (!following && pinned !== null) {
    delta = pinned.element.getBoundingClientRect().top - boxTop() - pinned.top;
  } else if (held !== null) {
    delta = held.element.getBoundingClientRect().top - boxTop() - held.top;
  } else if (!following) {
    const entry = anchor === null ? null : document.getElementById(anchor.id);
    const element = entry === null ? null : shown(entry);
    if (element === null) {
      anchor = anchorInView();
      gapKnown = gap;
      return;
    }
    delta = element.getBoundingClientRect().top - boxTop() - anchor.top;
  }
  if (Math.abs(delta) >= 1) {
    box.scrollTop += delta;
    // The user's scroll event comes with this one, as a single event: `record` must see it.
    corrected = scrollPending ? null : box.scrollTop;
  }
  if (!following && pinned !== null) {
    anchor = anchorInView();
  } else if (held !== null) {
    anchor = { ...anchorInView(), held };
  }
  const after = gapBelow();
  gapSeen += after - gap;
  gapKnown = after;
};
// Another agent's entries replace the chat's: keep the place of the one that leaves, and go back
// to the place of the one that comes, or to its bottom. A chat that draws only some of its
// agent's entries names no agent, so the place waits for all of them.
const changed = () => {
  if (box === null) {
    return;
  }
  const shownAgent = box.dataset.agent ?? null;
  const olderCame = box.getAttribute(settings.drawn_from_attribute) !== firstKnown;
  if (olderCame && shownAgent === agent && !following && inside !== null) {
    anchor = { ...anchor, held: anchor?.held ?? inside };
  }
  noteGrowth();
  if (shownAgent !== agent) {
    const scrolledMeanwhile = agent === null && scrolledWhileDrawing;
    scrolledWhileDrawing = false;
    if (agent !== null) {
      places.set(agent, { following, anchor });
    }
    agent = shownAgent;
    grown = 0;
    knowGap();
    if (!scrolledMeanwhile) {
      pinned = null;
      const place = places.get(agent);
      const kept = place !== undefined && !place.following && place.anchor !== null &&
        document.getElementById(place.anchor.id) !== null;
      following = !kept;
      anchor = kept ? place.anchor : null;
    }
  }
  settle();
  noteInside();
  report();
};
const mutations = new MutationObserver(changed);
const resizes = new ResizeObserver(changed);
// A wheel turned up over `target` scrolls a box inside the chat, such as a folded message, until
// that box reaches its top.
const scrollsInside = (target) => {
  let element = target;
  while (element instanceof Element && element !== box) {
    if (element.scrollTop > 0 && ["auto", "scroll"].includes(getComputedStyle(element).overflowY)) {
      return true;
    }
    element = element.parentElement;
  }
  return false;
};
// The chat's box comes and goes with the selected agent.
const attach = () => {
  const found = document.getElementById(settings.chat_scroll_id);
  if (found === box) {
    return;
  }
  mutations.disconnect();
  resizes.disconnect();
  box = found;
  column = box === null ? null : box.firstElementChild;
  if (box === null || column === null) {
    box = null;
    return;
  }
  box.addEventListener("scroll", record, { passive: true });
  box.addEventListener("wheel", (event) => {
    if (event.deltaY < 0 && !scrollsInside(event.target)) {
      wheeledUpAt = performance.now();
      // Before the first scroll of the notch, a change of the content would take the chat back down.
      if (following && box.scrollHeight > box.clientHeight) {
        following = false;
        anchor = anchorInView();
        noteInside();
      }
    } else if (event.deltaY > 0) {
      // A wheel turned down can take the chat back to its bottom, where it follows again.
      wheeledUpAt = -Infinity;
      // At the bottom already, the wheel scrolls nothing, and no scroll event comes.
      if (!following && gapBelow() <= 1) {
        following = true;
        pinned = null;
        anchor = null;
        report();
      }
    }
  }, { passive: true });
  mutations.observe(box, {
    childList: true,
    subtree: true,
    characterData: true,
    attributeFilter: [settings.loads_older_attribute, settings.drawn_from_attribute],
  });
  resizes.observe(column);
  resizes.observe(box);
  knowGap();
  changed();
};
new MutationObserver(attach).observe(document.body, { childList: true, subtree: true });
attach();
const jump = () => {
  if (box === null) {
    return;
  }
  knowGap();
  following = true;
  pinned = null;
  anchor = null;
  settle();
  report();
};
// Scrolls an entry to `place` (see `RevealPlace`) and highlights it for a moment. The entry is the
// anchor: the entries that come into view take their real height after the scroll, and the
// first one in view would move the entry by as much.
const reveal = (entryId, place) => {
  const entry = document.getElementById(entryId);
  const element = entry === null ? null : shown(entry);
  if (box === null || element === null) {
    return;
  }
  const height = element.getBoundingClientRect().height;
  const above = place === "top"
    ? settings.reveal_top_px
    : Math.max(settings.reveal_top_px, (box.clientHeight - height) / 2);
  box.scrollTop += element.getBoundingClientRect().top - boxTop() - above;
  corrected = box.scrollTop;
  knowGap();
  pinned = null;
  following = gapBelow() <= settings.bottom_threshold_px;
  anchor = following ? null : { id: entry.id, top: element.getBoundingClientRect().top - boxTop() };
  noteInside();
  // An entry that comes into view overlaps the others until the next frame lays it out.
  requestAnimationFrame(() => requestAnimationFrame(report));
  element.classList.remove(settings.revealed_class);
  // Restarts the animation when the same entry is revealed again.
  void element.offsetWidth;
  element.classList.add(settings.revealed_class);
  element.addEventListener(
    "animationend",
    () => element.classList.remove(settings.revealed_class),
    { once: true },
  );
};
// The find scrolls the chat by `delta` to bring a match into view. The match's entry is the anchor,
// as for a reveal.
document.addEventListener(settings.find_reveal_event, (event) => {
  const entry = document.getElementById(event.detail.entry_id);
  const element = entry === null ? null : shown(entry);
  if (box === null || element === null) {
    return;
  }
  box.scrollTop += event.detail.delta;
  corrected = box.scrollTop;
  knowGap();
  pinned = null;
  following = gapBelow() <= settings.bottom_threshold_px;
  anchor = following ? null : { id: entry.id, top: element.getBoundingClientRect().top - boxTop() };
  noteInside();
  requestAnimationFrame(() => requestAnimationFrame(report));
});
document.addEventListener("click", (event) => {
  if (!(event.target instanceof Element)) {
    return;
  }
  if (event.target.closest(`#${settings.jump_button_id}`) !== null) {
    jump();
    return;
  }
  // A row the user unfolds above the held one grows down, not up out of the view.
  if (
    anchor?.held && event.target.closest(`#${settings.chat_scroll_id} [aria-expanded]`) !== null
  ) {
    anchor = anchorInView();
  }
  // A held subagent call's fold stays where it is, open or closed: at the top, the anchor is the
  // entry past those calls, which would move the call up as it opens.
  const held = event.target.closest(
    `#${settings.chat_scroll_id} [${settings.early_attribute}] [aria-expanded]`,
  );
  if (held !== null && box !== null && !following) {
    pinned = { element: held, top: held.getBoundingClientRect().top - boxTop() };
    return;
  }
  // A row that unfolds grows below its anchor, where the user reads on.
  const fold = event.target.closest(`#${settings.chat_scroll_id} .${settings.fold_button_class}`);
  if (fold !== null && box !== null && !following) {
    pinned = fold.getAttribute("aria-expanded") === "true"
      ? { element: fold, top: fold.getBoundingClientRect().top - boxTop() }
      : null;
  }
});
// While a dialog or a menu is open, End is theirs.
let keysBlocked = false;
(async () => {
  for (;;) {
    const command = await dioxus.recv();
    if (command.type === "jump") {
      jump();
    } else if (command.type === "reveal") {
      reveal(command.entry_id, command.place);
    } else if (command.type === "keys_blocked") {
      keysBlocked = command.blocked;
    }
  }
})();
// End in the file view scrolls the file.
document.addEventListener("keydown", (event) => {
  const target = event.target;
  const typing = target instanceof HTMLInputElement || target instanceof HTMLTextAreaElement ||
    target instanceof HTMLSelectElement ||
    (target instanceof HTMLElement && target.isContentEditable);
  const inFileView = target instanceof Element &&
    target.closest(`[${settings.file_view_attribute}], [${settings.page_attribute}]`) !== null;
  const recording = target instanceof Element &&
    target.closest(`[${settings.records_keys_attribute}]`) !== null;
  if (
    event.key !== "End" || typing || inFileView || recording || keysBlocked || event.ctrlKey ||
    event.metaKey || event.altKey || event.shiftKey
  ) {
    return;
  }
  event.preventDefault();
  jump();
});
await new Promise(() => {});
