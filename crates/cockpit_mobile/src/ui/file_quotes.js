const { page, menu, settle } = await dioxus.recv();
const scroll = document.getElementById(page);
const actions = document.getElementById(menu);
if (scroll && actions) {
  const listening = new AbortController();
  const { signal } = listening;
  let words = false;
  let picking = false;

  const lineAt = (/** @type {Node} */ node) => fileLineOf(fileRowOf(scroll, node));

  const showMenu = () => {
    const found = fileSelection(scroll);
    // Edits without line numbers, and removed lines, can only be copied.
    for (const button of actions.querySelectorAll("button")) {
      button.hidden = button.value !== "copy" && !found?.quote;
    }
    placeSelectionMenu(
      actions,
      actions.parentElement.getBoundingClientRect(),
      scroll.getBoundingClientRect(),
      found ? linesOf(found.range) : [],
    );
  };
  let settling = 0;
  const settleMenu = () => {
    // It stays out of the way while the selection's ends are dragged and the file scrolls.
    actions.removeAttribute("data-shown");
    clearTimeout(settling);
    settling = setTimeout(showMenu, settle);
  };
  document.addEventListener("selectionchange", settleMenu, { signal });
  scroll.addEventListener("scroll", settleMenu, { passive: true, signal });

  // Android's long press.
  scroll.addEventListener("contextmenu", (event) => {
    const line = lineAt(/** @type {Node} */ (event.target));
    if (words || line === null) {
      // Android shows its own menu over a selection unless the page takes this event.
      if (fileSelection(scroll)) event.preventDefault();
      return;
    }
    event.preventDefault();
    dioxus.send({ type: "pick", line });
  }, { signal });
  scroll.addEventListener("click", (event) => {
    const target = /** @type {Element} */ (event.target);
    // A quote's number opens its comment.
    if (target.closest("button")) return;
    const line = lineAt(target);
    if (picking && line !== null) dioxus.send({ type: "tap", line });
  }, { signal });
  // A press on the menu would clear the selection.
  actions.addEventListener("mousedown", (event) => event.preventDefault(), { signal });
  actions.addEventListener("click", (event) => {
    const button = /** @type {Element} */ (event.target).closest("button");
    const found = fileSelection(scroll);
    if (!button || !found) return;
    if (button.value === "copy") dioxus.send({ type: "copy", text: found.text });
    else if (found.quote) dioxus.send({ type: button.value, ...found.quote });
    document.getSelection().removeAllRanges();
  }, { signal });

  const selectLines = (first, last) => {
    const rows = [...scroll.querySelectorAll(".diff-row[data-line]")].filter((row) => {
      const line = fileLineOf(row);
      return first <= line && line <= last;
    });
    if (rows.length === 0) return;
    const [start, end] = [fileTextOf(rows[0]), fileTextOf(rows[rows.length - 1])];
    document.getSelection().setBaseAndExtent(start, 0, end, end.childNodes.length);
  };

  // Keeps the lines being commented in view while the field and the keyboard open.
  let commented = null;
  let revealUntil = 0;
  const reveal = () => {
    if (commented === null || performance.now() > revealUntil) return;
    scroll.querySelector(`.diff-row[data-line="${commented}"]`)
      ?.scrollIntoView({ block: "nearest", inline: "nearest", behavior: "instant" });
  };
  const resizes = new ResizeObserver(reveal);
  resizes.observe(scroll);

  for (let next = await dioxus.recv(); next; next = await dioxus.recv()) {
    if (next.type === "select") {
      // The lines take a selection once the page shows them as text.
      requestAnimationFrame(() => selectLines(next.first, next.last));
      continue;
    }
    ({ words, picking } = next);
    if (next.commented !== null && next.commented !== commented) {
      revealUntil = performance.now() + 1000;
    }
    commented = next.commented;
    reveal();
  }
  listening.abort();
  resizes.disconnect();
  clearTimeout(settling);
}
