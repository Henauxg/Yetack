// A field's text on each side of its caret, where dictated words go. They take the place of a
// selection. Without a caret, they go at the end.
// deno-lint-ignore no-unused-vars
const aroundCaret = (value, caret) => {
  const start = caret?.start ?? value.length;
  return [value.slice(0, start), value.slice(caret?.end ?? start)];
};
