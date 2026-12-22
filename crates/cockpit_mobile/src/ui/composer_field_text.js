const [id, text, caret] = await dioxus.recv();
const field =
  /** @type {HTMLInputElement | HTMLTextAreaElement | null} */ (document.getElementById(id));
if (field && field.value !== text) {
  field.value = text;
  field.setSelectionRange(caret ?? text.length, caret ?? text.length);
}
