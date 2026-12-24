const text = await dioxus.recv();
try {
  await navigator.clipboard.writeText(text);
} catch {
  const field = document.createElement("textarea");
  field.value = text;
  document.body.append(field);
  field.select();
  document.execCommand("copy");
  field.remove();
}
