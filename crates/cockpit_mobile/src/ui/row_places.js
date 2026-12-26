// The places of a list's rows while one is dragged, which needs no page: `profile_order.rs` puts
// this file in front of `row_drag.js`, in one script, and `row_places_test.js` tests it. A box is
// the top and the bottom of a row before the drag.
// deno-lint-ignore-file no-unused-vars

// The list scrolls while the finger is this near its edge, in pixels, by so much a frame.
const EDGE = 56;
const SCROLL_STEP = 8;

// How far the list, seen between the top and the bottom of `view`, scrolls in a frame for a finger
// at `y`. A row taken near an edge does not scroll the list until the finger goes toward that edge.
const edgeScroll = (view, startY, y) => {
  if (y < startY && y < view.top + EDGE) {
    return -SCROLL_STEP;
  }
  return y > startY && y > view.bottom - EDGE ? SCROLL_STEP : 0;
};

// How far the row at `from` goes for a finger that went `by`: no further than its list.
const dragWithin = (boxes, from, by) =>
  Math.min(
    boxes[boxes.length - 1].bottom - boxes[from].bottom,
    Math.max(boxes[0].top - boxes[from].top, by),
  );

// The place that the row at `from` takes once moved `by`. The edge that leads counts: the middle
// of a tall row never passes that of a short last one.
const placeAfter = (boxes, from, by) => {
  const edge = by > 0 ? boxes[from].bottom + by : boxes[from].top + by;
  return boxes.filter((box, at) => at !== from && (box.top + box.bottom) / 2 < edge).length;
};

// The row that the one at `from` stands before once it has the place `to`, if any. A row that left
// the page during the drag does not count.
const rowAfter = (rows, from, to) =>
  rows.filter((_, at) => at !== from).slice(to).find((row) => row.isConnected);

// How far each row stands from where it was, once the row at `from` has the place `to`.
const movesFor = (boxes, from, to) => {
  const gap = boxes.length > 1 ? boxes[1].top - boxes[0].bottom : 0;
  const room = boxes[from].bottom - boxes[from].top + gap;
  return boxes.map((_, at) => {
    if (at === from) {
      return to > from ? boxes[to].bottom - boxes[from].bottom : boxes[to].top - boxes[from].top;
    }
    if (at > from && at <= to) {
      return -room;
    }
    return at < from && at >= to ? room : 0;
  });
};
