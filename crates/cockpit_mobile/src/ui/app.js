document.title = "Yetack";
window.yetackBack = () => {
  // As Android's own menu does, back first lets go of the text selected in the chat or a file.
  const selection = document.getSelection();
  const { anchorNode: anchor } = selection;
  const holder = anchor instanceof Element ? anchor : anchor?.parentElement;
  const inReach = holder?.closest(".quotable, .code-lines") && !holder.closest("[inert]");
  if (inReach && !selection.isCollapsed) {
    selection.removeAllRanges();
    return true;
  }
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
  dioxus.send(document.visibilityState === "visible");
});
// A device pixel in CSS pixels, on which the spinner's squares fall. A move to a screen of another
// scale may leave the page's size as it was: the query on the present ratio says when it changes.
// A zoom for another DPI resizes the page.
const setDevicePixel = () =>
  document.documentElement.style.setProperty("--device-px", `${1 / devicePixelRatio}px`);
const watchDevicePixel = () => {
  setDevicePixel();
  matchMedia(`(resolution: ${devicePixelRatio}dppx)`).addEventListener("change", watchDevicePixel, {
    once: true,
  });
};
watchDevicePixel();
addEventListener("resize", setDevicePixel);
