const field_id = await dioxus.recv();
const field =
  /** @type {HTMLInputElement | HTMLTextAreaElement | null} */ (document.getElementById(field_id));
if (field !== null && document.activeElement !== field) {
  field.focus();
  field.setSelectionRange(field.value.length, field.value.length);
}
