const frame = document.getElementById(await dioxus.recv());
const image = frame?.firstElementChild;
if (image instanceof HTMLImageElement) {
  const DOUBLE_TAP_SCALE = 2.5;
  const DOUBLE_TAP_MS = 300;
  // A finger that moves less than this, in pixels, taps.
  const TAP_SLOP = 10;
  const DOUBLE_TAP_SLOP = 40;

  const fingers = new Map();
  let zoom = UNZOOMED;
  let press = null;
  let lastTap = null;

  const size = () => {
    const { clientWidth: width, clientHeight: height } = frame;
    const { naturalWidth, naturalHeight } = image;
    // As the style sheet's `scale-down` draws it.
    const fit = Math.min(1, width / naturalWidth, height / naturalHeight);
    // An image not decoded yet has no size.
    const picture = naturalWidth > 0
      ? { width: naturalWidth * fit, height: naturalHeight * fit }
      : undefined;
    return { width, height, picture };
  };
  const pointOf = (event) => {
    const { left, top } = frame.getBoundingClientRect();
    return { x: event.clientX - left, y: event.clientY - top };
  };
  const show = (next) => {
    zoom = next;
    image.style.transform = `translate(${zoom.x}px, ${zoom.y}px) scale(${zoom.scale})`;
  };
  const tapped = (tap) => {
    const isSecond = lastTap !== null && tap.at - lastTap.at < DOUBLE_TAP_MS &&
      distanceOf(tap.point, lastTap.point) < DOUBLE_TAP_SLOP;
    lastTap = isSecond ? null : tap;
    if (isSecond) {
      // The style sheet animates the zoom of a double tap alone: a drag follows the finger.
      image.classList.add("settling");
      show(
        zoom.scale > 1 ? UNZOOMED : zoomMoved(zoom, tap.point, tap.point, DOUBLE_TAP_SCALE, size()),
      );
    }
  };

  frame.addEventListener("pointerdown", (event) => {
    const point = pointOf(event);
    fingers.set(event.pointerId, point);
    frame.setPointerCapture(event.pointerId);
    press = fingers.size === 1 ? { point, at: event.timeStamp } : null;
  });
  frame.addEventListener("pointermove", (event) => {
    if (!fingers.has(event.pointerId)) {
      return;
    }
    const point = pointOf(event);
    if (press !== null && distanceOf(press.point, point) < TAP_SLOP) {
      return;
    }
    press = null;
    const before = [...fingers.values()];
    fingers.set(event.pointerId, point);
    if (before.length <= 2) {
      image.classList.remove("settling");
      show(zoomDragged(zoom, before, [...fingers.values()], size()));
    }
  });
  frame.addEventListener("pointerup", (event) => {
    fingers.delete(event.pointerId);
    if (press !== null && event.timeStamp - press.at < DOUBLE_TAP_MS) {
      tapped(press);
    }
    press = null;
  });
  frame.addEventListener("pointercancel", (event) => {
    fingers.delete(event.pointerId);
    press = null;
  });
  // The phone turned: the image covers its new frame.
  new ResizeObserver(() => show(zoomMoved(zoom, UNZOOMED, UNZOOMED, 1, size()))).observe(frame);
}
