const [selector, field_id] = await dioxus.recv();
await new Promise((resolve) => requestAnimationFrame(resolve));
const active = document.activeElement;
if (active === null || active === document.body || active.closest(selector) !== null) {
  document.getElementById(field_id)?.focus({ preventScroll: true });
}
