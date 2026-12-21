const id = await dioxus.recv();
const focus = (frames) => {
  const field = /** @type {HTMLTextAreaElement | null} */ (document.getElementById(id));
  if (!field) return;
  if (field.closest("[inert]")) {
    if (frames > 0) requestAnimationFrame(() => focus(frames - 1));
    return;
  }
  field.focus();
  field.setSelectionRange(field.value.length, field.value.length);
};
focus(10);
