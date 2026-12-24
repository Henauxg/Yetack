const field_id = await dioxus.recv();
const text = await dioxus.recv();
const field =
  /** @type {HTMLInputElement | HTMLTextAreaElement | null} */ (document.getElementById(field_id));
if (field !== null) {
  field.focus();
  // The composer's undo history adds a step on beforeinput, as for a key press.
  field.dispatchEvent(
    new InputEvent("beforeinput", {
      bubbles: true,
      cancelable: true,
      data: text,
      inputType: "insertText",
    }),
  );
  const end = field.value.length;
  field.setRangeText(text, end, end, "end");
  field.dispatchEvent(
    new InputEvent("input", { bubbles: true, data: text, inputType: "insertText" }),
  );
}
