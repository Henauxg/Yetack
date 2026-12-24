const settings = await dioxus.recv();
const body = document.getElementById(settings.body_id);
const layer = document.getElementById(settings.layer_id);
if (body && layer) {
  const listening = new AbortController();
  const { signal } = listening;
  /** @type {{id: string, first: number, last: number}[]} */
  let marks = [];
  // The lines picked by their numbers: the first one pressed, and the one the pointer is on.
  /** @type {{from: number, to: number} | null} */
  let pick = null;
  let dragging = false;
  // Where the drag started, over the numbers: another control can cover the view's edge.
  let numbersX = 0;

  const replyPlace = /** @type {HTMLElement} */ (layer.querySelector(settings.reply_place));
  const lineAt = (/** @type {Node} */ node) => fileLineOf(fileRowOf(body, node));
  // The words selected in the file, if any.
  const selected = () => {
    const found = fileSelection(body);
    return found?.quote ? found : null;
  };
  // The numbered rows, until the file's text changes: a scroll asks for them at each frame.
  /** @type {{line: number, row: HTMLElement}[] | null} */
  let numbered = null;
  // The rows of the lines from `first` to `last` that show.
  const rowsIn = (first, last) => {
    numbered ??= /** @type {HTMLElement[]} */ ([...body.querySelectorAll(".diff-row[data-line]")])
      .map((row) => ({ line: fileLineOf(row), row }));
    return numbered.filter(({ line }) => first <= line && line <= last).map(({ row }) => row);
  };
  const picked = () =>
    pick === null ? [] : rowsIn(Math.min(pick.from, pick.to), Math.max(pick.from, pick.to));

  // The rows keep the attributes this script gives them until Rust draws them again.
  const shown = { picked: [], quoted: [] };
  const mark = (name, rows) => {
    const now = new Set(rows);
    for (const row of shown[name]) if (!now.has(row)) row.removeAttribute(`data-${name}`);
    for (const row of rows) row.setAttribute(`data-${name}`, "");
    shown[name] = rows;
  };
  const at = (element, x, y) => {
    const area = layer.getBoundingClientRect();
    element.style.left = `${Math.round(x - area.left)}px`;
    element.style.top = `${Math.round(y - area.top)}px`;
    element.dataset.placed = "";
  };
  const away = (element) => {
    delete element.dataset.placed;
  };
  // The view's edges, without the scrollbar.
  const viewOf = () => {
    const { left, top } = body.getBoundingClientRect();
    return { left, top, right: left + body.clientWidth, bottom: top + body.clientHeight };
  };
  const placeReply = (view, rows) => {
    const found = rows.length > 0 ? null : selected();
    const boxes = found
      ? [...found.range.getClientRects()].filter((box) => box.width > 0 && box.height > 0)
      : rows.map((row) => row.getBoundingClientRect());
    // Esc lets go of the picked lines before it does anything else.
    replyPlace.toggleAttribute(settings.takes_escape_attribute, rows.length > 0);
    if (boxes.length === 0 || dragging) {
      away(replyPlace);
      return;
    }
    const [first, last] = [boxes[0], boxes[boxes.length - 1]];
    const { offsetWidth: width, offsetHeight: height } = replyPlace;
    const right = found ? Math.min(last.right, view.right - 8) : view.right - 28;
    const under = last.bottom + 6;
    let y = under + height > view.bottom - 4 ? first.top - height - 6 : under;
    y = Math.min(Math.max(y, view.top + 4), view.bottom - height - 4);
    at(replyPlace, Math.max(right - width, view.left + 8), y);
  };
  const placeEditor = (view, editor, rows) => {
    const { offsetWidth: width, offsetHeight: height } = editor;
    const [first, last] = [rows[0], rows[rows.length - 1]].map((row) =>
      row?.getBoundingClientRect()
    );
    // Beside the lines while the text before it keeps some room, else under them.
    const beside = view.right - view.left - width >= settings.text_room_px;
    let y = view.bottom - height - 8;
    if (first && beside) y = first.top;
    else if (last) y = last.bottom + 6;
    y = Math.min(Math.max(y, view.top + 8), Math.max(view.bottom - height - 8, view.top + 8));
    at(editor, Math.max(view.right - width - 14, view.left + 8), y);
    if (editor.dataset.focused !== undefined) return;
    // A hidden field takes no focus: it takes it once placed, the first time.
    editor.dataset.focused = "";
    const field = editor.querySelector("textarea");
    field?.focus({ preventScroll: true });
    field?.setSelectionRange(field.value.length, field.value.length);
  };
  /** @type {HTMLElement | null} */
  let watched = null;
  const place = () => {
    const view = viewOf();
    const editor = /** @type {HTMLElement | null} */ (layer.querySelector(settings.field));
    const pickedRows = picked();
    mark("picked", pickedRows);
    const quoted = [];
    let below = -Infinity;
    // Stays empty for a quote whose text the file has no more.
    let edited = [];
    for (const { id, first, last } of marks) {
      const rows = rowsIn(first, last);
      quoted.push(...rows);
      const editing = editor?.dataset.quote === id;
      if (editing) edited = rows;
      const pin = /** @type {HTMLElement | null} */ (layer.querySelector(
        `${settings.pin}[data-quote="${id}"]`,
      ));
      if (!pin) continue;
      pin.toggleAttribute("data-editing", editing);
      const box = rows.at(-1)?.getBoundingClientRect();
      if (!box || box.bottom < view.top + 9 || box.top > view.bottom - 9) {
        away(pin);
        continue;
      }
      // Two quotes can end on one line: the second number stands below the first.
      below = Math.max(below + 20, box.bottom - 20);
      at(pin, view.right - 26, below);
      pin.toggleAttribute("data-up", box.top > (view.top + view.bottom) / 2);
    }
    if (editor) placeEditor(view, editor, edited);
    mark("quoted", quoted);
    placeReply(view, pickedRows);
    if (editor !== watched) {
      if (watched) resizes.unobserve(watched);
      if (editor) resizes.observe(editor);
      watched = editor;
    }
  };
  let placing = 0;
  const schedule = () => {
    placing ||= requestAnimationFrame(() => {
      placing = 0;
      place();
    });
  };

  const setPick = (next) => {
    pick = next;
    schedule();
  };
  const reply = () => {
    const rows = picked();
    const found = rows.length > 0 ? null : selected();
    if (rows.length > 0) {
      const lines = rows.map((row) => ({
        number: fileLineOf(row),
        text: fileTextOf(row).textContent,
      }));
      dioxus.send({ type: "lines", lines });
    } else if (found) {
      dioxus.send({ type: "words", ...found.quote });
    } else {
      return false;
    }
    document.getSelection()?.removeAllRanges();
    setPick(null);
    return true;
  };

  body.addEventListener("pointerdown", (event) => {
    const target = /** @type {Element} */ (event.target);
    const line = target.closest(".line-gutter") ? lineAt(target) : null;
    if (event.button !== 0) return;
    const view = viewOf();
    // A press on a scrollbar keeps the pick, to reach a line further away.
    if (event.clientX >= view.right || event.clientY >= view.bottom) return;
    if (line === null) {
      setPick(null);
      return;
    }
    document.getSelection()?.removeAllRanges();
    // As a press on the text does: the view's keys act on this file.
    body.focus({ preventScroll: true });
    dragging = true;
    numbersX = event.clientX;
    setPick({ from: event.shiftKey && pick ? pick.from : line, to: line });
  }, { signal });
  // The press on a number would start a selection of the text.
  body.addEventListener("mousedown", (event) => {
    if (dragging) event.preventDefault();
  }, { signal });
  let pointerY = 0;
  let scrolling = 0;
  // Follows the pointer, and scrolls the file while it is past the view's top or bottom.
  const drag = () => {
    scrolling = 0;
    if (!dragging) return;
    const view = viewOf();
    const past = Math.min(pointerY - view.top, 0) || Math.max(pointerY - view.bottom, 0);
    if (past !== 0) {
      body.scrollTop += Math.sign(past) * Math.min(Math.abs(past), 24);
      scrolling = requestAnimationFrame(drag);
    }
    const y = Math.min(Math.max(pointerY, view.top + 2), view.bottom - 2);
    const line = lineAt(document.elementFromPoint(numbersX, y) ?? body);
    if (line !== null && pick && line !== pick.to) setPick({ from: pick.from, to: line });
  };
  document.addEventListener("pointermove", (event) => {
    if (!dragging) return;
    pointerY = event.clientY;
    if (!scrolling) drag();
  }, { signal });
  for (const name of ["pointerup", "pointercancel"]) {
    document.addEventListener(name, () => {
      if (!dragging) return;
      dragging = false;
      schedule();
    }, { signal });
  }

  // A press on Reply keeps the selection it replies to.
  replyPlace.addEventListener("mousedown", (event) => event.preventDefault(), { signal });
  replyPlace.addEventListener("click", reply, { signal });
  document.addEventListener("keydown", (event) => {
    if (event.isComposing) return;
    if (event.key === "Escape" && pick) {
      // The page's key script leaves this Esc alone, for the attribute on the Reply button.
      event.preventDefault();
      setPick(null);
      return;
    }
    const command = (event.ctrlKey || event.metaKey) && !event.altKey && !event.shiftKey;
    if (command && event.key.toLowerCase() === settings.reply_key && reply()) {
      event.preventDefault();
    }
  }, { capture: true, signal });
  document.addEventListener("copy", (event) => {
    const rows = picked();
    const target = /** @type {Element} */ (event.target);
    const inField = target.closest?.("input, textarea, [contenteditable]");
    if (rows.length === 0 || inField || document.getSelection()?.isCollapsed === false) return;
    event.preventDefault();
    event.clipboardData.setData(
      "text/plain",
      rows.map((row) => fileTextOf(row).textContent).join("\n"),
    );
  }, { signal });

  document.addEventListener("selectionchange", schedule, { signal });
  body.addEventListener("scroll", schedule, { passive: true, signal });
  document.addEventListener(settings.height_event, (event) => {
    if (layer.contains(/** @type {Node} */ (event.target))) place();
  }, { signal });
  const resizes = new ResizeObserver(schedule);
  resizes.observe(body);
  const changes = new MutationObserver(() => {
    numbered = null;
    schedule();
  });
  changes.observe(body, {
    attributeFilter: ["data-line"],
    characterData: true,
    childList: true,
    subtree: true,
  });
  changes.observe(layer, { childList: true });

  for (let next = await dioxus.recv(); next; next = await dioxus.recv()) {
    // From top to bottom: an edit of the file can move one quote's lines past another's.
    marks = next.sort((a, b) => a.last - b.last);
    schedule();
  }
  listening.abort();
  resizes.disconnect();
  changes.disconnect();
  cancelAnimationFrame(placing);
  cancelAnimationFrame(scrolling);
}
