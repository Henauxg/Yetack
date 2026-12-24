const id = await dioxus.recv();
await new Promise((resolve) => requestAnimationFrame(resolve));
const element = document.getElementById(id);
const active = document.activeElement;
if (
  element !== null && active !== null && element.contains(active) &&
  active.closest("[inert]") !== null
) {
  element.focus({ preventScroll: true });
}
