// deno-lint-ignore-file no-unused-vars -- joined in front of quotes.js, which uses these.
// Where a quote's text is in an entry's text. No page is needed here, so `deno test` can load it.

// The place of `raw` nearest to `start`, as when the entry's text moved. -1: it is gone.
function nearestPlace(text, raw, start) {
  let best = -1;
  for (let at = text.indexOf(raw); at !== -1; at = text.indexOf(raw, at + 1)) {
    if (best !== -1 && Math.abs(at - start) >= Math.abs(best - start)) break;
    best = at;
  }
  return best;
}

// `text` without its white space, and where each of its characters was.
function packText(text) {
  const offsets = [];
  let packed = "";
  for (let at = 0; at < text.length; at += 1) {
    if (/\s/.test(text[at])) continue;
    packed += text[at];
    offsets.push(at);
  }
  return { packed, offsets };
}

// The start and end of `wanted` in a packed text, whatever white space each has: a sent quote's
// lines are laid out anew. `null`: it is not there.
function placeInPacked({ packed, offsets }, wanted) {
  const sought = wanted.replace(/\s+/g, "");
  const start = sought === "" ? -1 : packed.indexOf(sought);
  return start === -1 ? null : [offsets[start], offsets[start + sought.length - 1] + 1];
}
