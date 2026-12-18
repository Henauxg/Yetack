const settings = await dioxus.recv();
const byId = (id) => document.getElementById(id);
const width = (element) => element.getBoundingClientRect().width;
// The pane's size in the splitter's unit, from its width in pixels.
const size = (splitter, paneWidth) => {
  const app = byId(settings.app_id);
  return splitter.unit === "share" ? paneWidth / width(app) : paneWidth;
};
const place = (splitter, value) => {
  const app = byId(settings.app_id);
  if (app !== null) {
    app.style.setProperty(
      splitter.property,
      splitter.unit === "share" ? String(value) : `${value}px`,
    );
  }
};
const commit = (splitter) => {
  const pane = byId(splitter.pane_id);
  if (byId(settings.app_id) === null || pane === null) {
    return;
  }
  const value = size(splitter, width(pane));
  place(splitter, value);
  dioxus.send({ pane: splitter.pane, value });
};
const splitterOf = (target) =>
  target instanceof Element
    ? settings.splitters.find((splitter) => splitter.splitter_id === target.id)
    : undefined;
// +1 when a move of the pointer to the right widens the pane.
const growth = (splitter) => splitter.pane_side === "left" ? 1 : -1;
let drag = null;
let frame = 0;
const follow = () => {
  frame = 0;
  if (drag !== null) {
    const paneWidth = drag.startWidth + growth(drag.splitter) * (drag.x - drag.startX);
    place(drag.splitter, size(drag.splitter, paneWidth));
  }
};
document.addEventListener("pointerdown", (event) => {
  const splitter = splitterOf(event.target);
  const pane = splitter === undefined ? null : byId(splitter.pane_id);
  if (
    splitter === undefined || event.button !== 0 || byId(settings.app_id) === null || pane === null
  ) {
    return;
  }
  // Without this, the drag selects the chat's text. The focus it would give is given here, so
  // that the arrow keys move the splitter after a click.
  event.preventDefault();
  // `splitterOf` found a splitter, which is the element pressed.
  const element = /** @type {HTMLElement} */ (event.target);
  element.focus({ preventScroll: true });
  element.setPointerCapture(event.pointerId);
  drag = {
    pointer: event.pointerId,
    element,
    splitter,
    startX: event.clientX,
    startWidth: width(pane),
    x: event.clientX,
    moved: false,
  };
  drag.element.classList.add("dragging");
  document.documentElement.classList.add("splitting");
});
document.addEventListener("pointermove", (event) => {
  if (drag === null || event.pointerId !== drag.pointer) {
    return;
  }
  drag.x = event.clientX;
  drag.moved = true;
  if (frame === 0) {
    frame = requestAnimationFrame(follow);
  }
});
const end = (event) => {
  if (drag === null || event.pointerId !== drag.pointer) {
    return;
  }
  cancelAnimationFrame(frame);
  follow();
  const { element, splitter, moved } = drag;
  drag = null;
  // Measured while `splitting` still turns the transitions off: with them on, the last move would
  // start one and the pane would measure its width before the move.
  if (moved) {
    commit(splitter);
  }
  element.classList.remove("dragging");
  document.documentElement.classList.remove("splitting");
};
document.addEventListener("pointerup", end);
document.addEventListener("pointercancel", end);
document.addEventListener("keydown", (event) => {
  const splitter = splitterOf(event.target);
  const direction = { ArrowLeft: -1, ArrowRight: 1 }[event.key];
  const pane = splitter === undefined ? null : byId(splitter.pane_id);
  const plain = !event.ctrlKey && !event.altKey && !event.metaKey && !event.shiftKey;
  if (
    splitter === undefined || direction === undefined || !plain || byId(settings.app_id) === null ||
    pane === null
  ) {
    return;
  }
  event.preventDefault();
  // A step is immediate, as a drag is: the commit measures the pane, and a transition would give
  // its width before the step.
  const root = document.documentElement;
  root.classList.add("splitting");
  place(splitter, size(splitter, width(pane)) + growth(splitter) * direction * splitter.key_step);
  commit(splitter);
  requestAnimationFrame(() => {
    if (drag === null) {
      root.classList.remove("splitting");
    }
  });
});
await new Promise(() => {});
