// The find's logic that needs no page: `find.rs` puts this file in front of `find.js`, in one
// script, and `find_stops_test.js` tests it. A rect here is anything with `top`, `bottom`,
// `width` and `height`, and the stops and matches are in the page's order.
// deno-lint-ignore-file no-unused-vars

// Where each match of `pattern`, a global regular expression, starts and ends in `text`: all of
// them, past the count's cap too, since the find highlights those near the view wherever they are.
const matchesIn = (text, pattern) => {
  const starts = [];
  const ends = [];
  for (const match of text.matchAll(pattern)) {
    starts.push(match.index);
    ends.push(match.index + match[0].length);
  }
  return { starts, ends };
};

// The find's stops: the `matchCount` matches, as `{ match }` with the match's index, and in their
// place among them each closed fold's chip, as `count` stops `{ chip, index }`. A chip is
// `{ chip, before, count }`, where `before` is how many matches come before it. The stops stop at
// `max`, and `capped` says whether there are more.
const stopsOf = (matchCount, chips, max) => {
  const stops = [];
  let next = 0;
  const add = (stop) => {
    if (stops.length < max) {
      stops.push(stop);
    }
  };
  for (const { chip, before, count } of chips) {
    for (; next < before; next += 1) {
      add({ match: next });
    }
    for (let index = 0; index < count; index += 1) {
      add({ chip, index });
    }
  }
  for (; next < matchCount; next += 1) {
    add({ match: next });
  }
  const total = chips.reduce((sum, { count }) => sum + count, matchCount);
  return { stops, capped: total > max };
};

// The first index from `low` up to `high` whose value, by `valueAt`, is `past` the place sought,
// or `high` when none is.
const firstPast = (low, high, valueAt, past) => {
  while (low < high) {
    const middle = (low + high) >> 1;
    if (past(valueAt(middle))) {
      high = middle;
    } else {
      low = middle + 1;
    }
  }
  return low;
};

// Where a stop is, from its own `rect` or, when that is empty, from the first of `outers` that is
// not, the rects of the boxes around it from the nearest out. A chat entry far from the view skips
// its rendering (its `content-visibility`), and what it holds measures as an empty rect at 0.
const placed = (rect, outers) => {
  if (rect.height > 0 || rect.width > 0) {
    return rect;
  }
  for (const outer of outers) {
    if (outer.height > 0) {
      return outer;
    }
  }
  return rect;
};

// The first of the `count` stops whose bottom, by `rectAt`, is below `top`.
const firstBelow = (count, rectAt, top) => firstPast(0, count, rectAt, (rect) => rect.bottom > top);

// The stops near the view, as indices [first, last): those of the `count` stops whose rect, by
// `rectAt`, crosses the view from `top` to `bottom` widened by `margin` on each side. Past `cap`,
// those in the view first, then as many above as below. Binary searches find the edges, so they
// measure few stops.
const nearView = (count, rectAt, top, bottom, margin, cap) => {
  const first = firstPast(0, count, rectAt, (rect) => rect.bottom > top - margin);
  const shownFirst = firstPast(first, count, rectAt, (rect) => rect.bottom > top);
  const shownLast = firstPast(shownFirst, count, rectAt, (rect) => rect.top >= bottom);
  const last = firstPast(shownLast, count, rectAt, (rect) => rect.top >= bottom + margin);
  if (last - first <= cap) {
    return [first, last];
  }
  if (shownLast - shownFirst >= cap) {
    return [shownFirst, shownFirst + cap];
  }
  const room = cap - (shownLast - shownFirst);
  const below = Math.min(last - shownLast, room - Math.min(shownFirst - first, room >> 1));
  const above = Math.min(shownFirst - first, room - below);
  return [shownFirst - above, shownLast + below];
};

const sameRange = (a, b) =>
  a.startContainer === b.startContainer && a.startOffset === b.startOffset &&
  a.endContainer === b.endContainer && a.endOffset === b.endOffset;
