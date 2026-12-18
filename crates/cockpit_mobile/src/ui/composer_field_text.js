const [id, text] = await dioxus.recv();
const field =
  /** @type {HTMLInputElement | HTMLTextAreaElement | null} */ (document.getElementById(id));
if (field && field.value !== text) {
  field.value = text;
  field.setSelectionRange(text.length, text.length);
}
