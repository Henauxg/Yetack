const field_id = await dioxus.recv();
const text = await dioxus.recv();
const focus = await dioxus.recv();
const field =
  /** @type {HTMLInputElement | HTMLTextAreaElement | null} */ (document.getElementById(field_id));
if (field !== null) {
  if (focus) {
    field.focus();
  }
  const start = field.selectionStart;
  const end = field.selectionEnd;
  const before = field.value.slice(0, start);
  const after = field.value.slice(end);
  const typed = (before === "" || /\s$/.test(before) ? "" : " ") + text +
    (after === "" || /^\s/.test(after) ? "" : " ");
  // Not typing's "insertText": the undo history would join the text to the keys typed just
  // before or after it.
  const inputType = "insertReplacementText";
  field.dispatchEvent(
    new InputEvent("beforeinput", { bubbles: true, cancelable: true, data: typed, inputType }),
  );
  field.setRangeText(typed, start, end, "end");
  field.dispatchEvent(new InputEvent("input", { bubbles: true, data: typed, inputType }));
}
