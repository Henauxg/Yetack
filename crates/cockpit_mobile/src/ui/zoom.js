// The geometry of a zoomed image, which needs no page: `images.rs` puts this file in front of
// `image_zoom.js`, in one script, and `zoom_test.js` tests it. A zoom scales the image from its
// frame's top left corner, then moves it by `x` and `y`. A side of the picture longer than its frame's covers it, and a shorter one stays in
// its middle.
// deno-lint-ignore-file no-unused-vars

const UNZOOMED = { scale: 1, x: 0, y: 0 };
const MAX_SCALE = 8;

// The zoom that brings the image's point under `from` to `to`, `factor` times as large.
const zoomMoved = (zoom, from, to, factor, frame) => {
  const scale = Math.min(MAX_SCALE, Math.max(1, zoom.scale * factor));
  const ratio = scale / zoom.scale;
  const picture = frame.picture ?? frame;
  const kept = (offset, length, drawn) => {
    const least = length - (length + drawn) * scale / 2;
    const most = (drawn - length) * scale / 2;
    return least > most ? length * (1 - scale) / 2 : Math.min(most, Math.max(offset, least));
  };
  return {
    scale,
    x: kept(to.x - (from.x - zoom.x) * ratio, frame.width, picture.width),
    y: kept(to.y - (from.y - zoom.y) * ratio, frame.height, picture.height),
  };
};

const middleOf = (a, b) => ({ x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 });

const distanceOf = (a, b) => Math.hypot(a.x - b.x, a.y - b.y);

// The zoom after one or two fingers went from `before` to `now`: one moves the image, two also
// zoom it around the middle between them.
const zoomDragged = (zoom, before, now, frame) => {
  if (before.length === 1) {
    return zoomMoved(zoom, before[0], now[0], 1, frame);
  }
  const apart = distanceOf(before[0], before[1]);
  const factor = apart > 0 ? distanceOf(now[0], now[1]) / apart : 1;
  return zoomMoved(zoom, middleOf(before[0], before[1]), middleOf(now[0], now[1]), factor, frame);
};
