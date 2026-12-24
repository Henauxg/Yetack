const settings = await dioxus.recv();
const pageOf = (element) => {
  const page = element instanceof Element ? element.closest(`[${settings.page_attribute}]`) : null;
  return page === null ? null : page.getAttribute(settings.page_attribute);
};
const isField = (element) =>
  element instanceof HTMLInputElement || element instanceof HTMLTextAreaElement ||
  element instanceof HTMLSelectElement ||
  (element instanceof HTMLElement && element.isContentEditable);
// Backspace in a path field goes up a folder only from the end of its text, with nothing
// selected. Anywhere else it deletes, and the app's handler does not see it.
document.addEventListener("keydown", (event) => {
  const target = event.target;
  if (
    event.key === "Backspace" && target instanceof HTMLInputElement &&
    target.hasAttribute(settings.path_field_attribute) &&
    (target.selectionStart !== target.value.length || target.selectionEnd !== target.value.length)
  ) {
    event.stopPropagation();
  }
}, true);
document.addEventListener("keydown", (event) => {
  const target = event.target;
  const key = event.key;
  // The key that would reload the page never does.
  if (key === settings.page_reload_key) {
    event.preventDefault();
    return;
  }
  // A menu takes its own keys, but Esc, which closes it. A shortcut being recorded takes them all.
  const ownKeys = target instanceof Element &&
    target.closest(`[${settings.own_keys_attribute}]`) !== null;
  const records = target instanceof Element &&
    target.closest(`[${settings.records_keys_attribute}]`) !== null;
  if (event.isComposing || records || (ownKeys && key !== "Escape")) {
    return;
  }
  const page = pageOf(target);
  const field = isField(target);
  const plain = !event.ctrlKey && !event.metaKey && !event.altKey && !event.shiftKey;
  const button = target instanceof Element && target.matches('button, [role="button"]');
  const map = page !== null && page.startsWith(settings.map_page_prefix) && !field && plain &&
    !(key === "Enter" && button) &&
    (settings.map_keys.includes(key) || settings.answer_keys.includes(key.toLowerCase()));
  // An element that Esc closes by itself, such as the first message's palette, takes Esc alone.
  const escape = key === "Escape" &&
    document.querySelector(`[${settings.takes_escape_attribute}]`) === null;
  if (!escape && !map) {
    return;
  }
  if (map) {
    event.preventDefault();
  }
  // Held, Y or N would go on to the next card before it is read, and answer it too.
  if (event.repeat && settings.answer_keys.includes(key.toLowerCase())) {
    return;
  }
  dioxus.send({
    type: "key",
    key,
    ctrl: event.ctrlKey,
    shift: event.shiftKey,
    alt: event.altKey,
    meta: event.metaKey,
    target: field ? "field" : "page",
    page,
  });
});
// A page's prompt goes to the app with the caret, which tells the "/" word being typed, and its
// page.
document.addEventListener("input", (event) => {
  const target = event.target;
  const page = pageOf(target);
  if (
    target instanceof HTMLTextAreaElement && target.hasAttribute(settings.prompt_attribute) &&
    page !== null
  ) {
    dioxus.send({
      type: "prompt_input",
      page,
      text: target.value,
      caret: target.selectionStart ?? target.value.length,
    });
  }
});
document.addEventListener("pointerdown", (event) => {
  dioxus.send({ type: "press", page: pageOf(event.target) });
}, true);
document.addEventListener("paste", (event) => {
  const page = pageOf(event.target);
  if (page === null) {
    return;
  }
  const items = event.clipboardData ? Array.from(event.clipboardData.items) : [];
  for (const item of items) {
    const file = item.kind === "file" && item.type.startsWith("image/") ? item.getAsFile() : null;
    if (file === null) {
      continue;
    }
    const reader = new FileReader();
    reader.onload = () => {
      const url = String(reader.result);
      dioxus.send({
        type: "image",
        media_type: file.type,
        data: url.slice(url.indexOf(",") + 1),
        page,
      });
    };
    reader.readAsDataURL(file);
  }
});
await new Promise(() => {});
