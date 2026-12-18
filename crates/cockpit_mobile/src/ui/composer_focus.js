const id = await dioxus.recv();
const focus = (frames) => {
  const field = document.getElementById(id);
  if (!field) return;
  if (field.closest("[inert]")) {
    if (frames > 0) requestAnimationFrame(() => focus(frames - 1));
    return;
  }
  field.focus();
};
focus(10);
