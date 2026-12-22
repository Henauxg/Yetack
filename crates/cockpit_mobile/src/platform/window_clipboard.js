let text = "";
try {
  // Missing where the page is not a secure context.
  text = await navigator.clipboard.readText();
} catch (error) {
  console.warn("cannot read the clipboard:", error);
}
dioxus.send(text);
