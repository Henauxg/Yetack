// deno-lint-ignore-file no-unused-vars -- joined in front of each app's script, which uses it.
// What a selection in a file view quotes. Both apps draw a line as a `.diff-row`, with its number
// in the file as it is now in `data-line` and its text in a `.line-text`.

// The row that holds `node`, in the element `scroll` that scrolls the file.
function fileRowOf(scroll, node) {
  const element = node instanceof Element ? node : node.parentElement;
  const row = element?.closest(".diff-row");
  return row && scroll.contains(row) ? /** @type {HTMLElement} */ (row) : null;
}

// `null` for a diff's removed line, which has no number in the file as it is now.
function fileLineOf(row) {
  return row?.dataset.line ? Number(row.dataset.line) : null;
}

function fileTextOf(row) {
  return row.querySelector(".line-text");
}

// How many UTF-16 units of the line's text come before a point of its row. The number and the sign
// stand before the text.
function fileOffsetIn(row, node, offset) {
  const text = fileTextOf(row);
  if (!text) return 0;
  const range = document.createRange();
  range.selectNodeContents(text);
  const side = range.comparePoint(node, offset);
  if (side !== 0) return side < 0 ? 0 : text.textContent.length;
  range.setEnd(node, offset);
  return range.toString().length;
}

// The page's selection when it is one of the file's text, with its `quote`: `null` when it holds
// removed lines alone.
function fileSelection(scroll) {
  const selection = document.getSelection();
  if (!selection || selection.isCollapsed || selection.rangeCount === 0) return null;
  const range = selection.getRangeAt(0);
  const [first, last] = [
    fileRowOf(scroll, range.startContainer),
    fileRowOf(scroll, range.endContainer),
  ];
  const text = selection.toString();
  if (!first || !last || text.trim() === "") return null;
  const all = [...scroll.querySelectorAll(".diff-row")];
  const rows = all.slice(all.indexOf(first), all.indexOf(last) + 1)
    .map((row) => ({ line: fileLineOf(row), text: fileTextOf(row)?.textContent ?? "" }));
  const start = fileOffsetIn(first, range.startContainer, range.startOffset);
  const end = fileOffsetIn(last, range.endContainer, range.endOffset);
  return { range, text, quote: selectedWords(rows, start, end) };
}

// `rows` are the ones the selection touches: each has its text, and its number in the file as it is
// now, `null` for a diff's removed line. The selection starts at `start` in the first row's text
// and ends at `end` in the last one's. `null`: it holds no word of the file.
function selectedWords(rows, start, end) {
  const parts = rows.map(({ line, text }, at) => {
    const from = at === 0 ? start : 0;
    const to = at === rows.length - 1 ? end : text.length;
    return { line, from, to, text: text.slice(from, to) };
  });
  // A selection can end before the first character of a line, or start after the last one.
  if (parts.length > 1 && parts.at(-1).to === 0) parts.pop();
  if (parts.length > 1 && parts[0].from > 0 && parts[0].text === "") parts.shift();
  const lines = parts.filter(({ line }) => line !== null);
  const text = lines.map((part) => part.text).join("\n");
  if (text.trim() === "") return null;
  const [first, last] = [lines[0], lines.at(-1)];
  return { first: first.line, last: last.line, start: first.from, end: last.to, text };
}
