document.title = "Yetack";
window.yetackBack = () => {
  const buttons = /** @type {HTMLElement[]} */ ([...document.querySelectorAll("[data-back]")]);
  const open = buttons.filter((button) => !button.closest("[inert]"));
  const last = open.at(-1);
  if (!last) return false;
  last.click();
  return true;
};
document.addEventListener("keydown", (event) => {
  if (event.key === "Escape") window.yetackBack();
});
document.addEventListener("visibilitychange", () => {
  if (document.visibilityState === "visible") dioxus.send(true);
});
