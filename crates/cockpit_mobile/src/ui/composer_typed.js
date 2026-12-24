const id = await dioxus.recv();
const field = /** @type {HTMLTextAreaElement | null} */ (document.getElementById(id));
if (field) {
  const listening = new AbortController();
  const { signal } = listening;
  let wasInWord = false;
  // Says where the caret is, while it is in a "/" word and once as it leaves one.
  const tell = () => {
    const { value: text, selectionStart: caret } = field;
    const isIn = document.activeElement === field && caret === field.selectionEnd &&
      /(^|\s)\/[^\s/]*$/.test(text.slice(0, caret));
    if (isIn || wasInWord) dioxus.send({ text, caret: isIn ? caret : null });
    wasInWord = isIn;
  };
  field.addEventListener("input", tell, { signal });
  field.addEventListener("blur", tell, { signal });
  document.addEventListener("selectionchange", tell, { signal });
  await dioxus.recv();
  listening.abort();
}
