const settings = await dioxus.recv();
let watched = null;
let wide = null;
let settled = null;
const settle = () => {
  const root = document.documentElement;
  root.setAttribute(settings.settling_attribute, "");
  clearTimeout(settled);
  settled = setTimeout(
    () => root.removeAttribute(settings.settling_attribute),
    settings.settling_ms,
  );
};
const sizes = new ResizeObserver(() => {
  if (watched === null) {
    return;
  }
  const now = watched.getBoundingClientRect().width >= settings.room;
  if (now !== wide) {
    const app = document.getElementById(settings.app_id);
    if (wide === null || app?.classList.contains(settings.switching_class)) {
      settle();
    }
    wide = now;
    dioxus.send(now);
  }
});
// The stage outlives the chat's changes: the script observes it again only when the window draws
// it anew.
const attach = () => {
  const stage = document.getElementById(settings.stage_id);
  if (stage === watched) {
    return;
  }
  sizes.disconnect();
  watched = stage;
  if (stage !== null) {
    sizes.observe(stage);
  }
};
new MutationObserver(attach).observe(document.body, { childList: true, subtree: true });
attach();
