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
