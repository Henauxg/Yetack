// The chat's scroll logic that needs no page: `chat_scroll.rs` puts this file in front of
// `chat_scroll.js`, in one script, and `chat_scroll_shift_test.js` tests it.
// deno-lint-ignore-file no-unused-vars

// How far Chromium moved the view alone, when the distance to the bottom changed by `moved` after
// older rows of `grown` px came. The rest is the user's scroll, at most a `view`.
const shiftOf = (grown, moved, view) => {
  // A move of less than a view can be the user's scroll alone.
  const least = Math.max(view, grown - view);
  return grown >= view && moved >= least && moved <= grown + view ? grown : 0;
};
// The first row an open run shows under `line`, or the first one that row shows when it is open too.
const firstInside = (line, rowsAttribute, entryClass) => {
  const rows = `[${rowsAttribute}]`;
  const next = line.nextElementSibling;
  // The rows of a run of work stand beside its entry, those of a run of reads in it.
  const beside = next === null || next.classList.contains(entryClass) ? null : next;
  const first = (line.querySelector(rows) ?? beside?.querySelector(rows))?.firstElementChild;
  return first ? firstInside(first, rowsAttribute, entryClass) ?? first : null;
};
