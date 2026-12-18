const { field_id, text, caret } = await dioxus.recv();
for (let frame = 0; frame < 30; frame++) {
  const field =
    /** @type {HTMLInputElement | HTMLTextAreaElement | null} */ (document.getElementById(
      field_id,
    ));
  if (field !== null) {
    field.value = text;
    field.selectionStart = field.selectionEnd = caret ?? text.length;
    break;
  }
  await new Promise((resolve) => requestAnimationFrame(resolve));
}
