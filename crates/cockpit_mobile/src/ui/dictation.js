// The way between the app and the phone's speech recognizer, which android/Speech.kt reaches.
const speech = window.yetackSpeech;
window.yetackHeard = (event) => {
  if (event.type !== "level") {
    dioxus.send(event);
    return;
  }
  // Many times a second: it does not go through the app.
  for (const bars of document.querySelectorAll(".speech-level")) {
    /** @type {HTMLElement} */ (bars).style.setProperty("--level", `${event.level}`);
  }
};
const read = (id) => {
  const field =
    /** @type {HTMLInputElement | HTMLTextAreaElement | null} */ (document.getElementById(id));
  if (!field) return null;
  const hasCaret = document.activeElement === field;
  // It closes the keyboard, which first puts the word it was at in the field.
  field.blur();
  const caret = hasCaret ? { start: field.selectionStart, end: field.selectionEnd } : null;
  return aroundCaret(field.value, caret);
};
dioxus.send({ type: "available", recognizes: speech?.recognizes() ?? false });
while (speech) {
  const command = await dioxus.recv();
  switch (command.type) {
    case "begin":
      dioxus.send({ type: "opened", session: command.session, text: read(command.id) });
      speech.support(command.service);
      break;
    case "support":
      speech.support(command.service);
      break;
    case "listen":
      speech.listen(command.session, command.engine, command.language);
      break;
    case "stop":
      speech.stop();
      break;
    case "cancel":
      speech.cancel();
      break;
    case "download":
      speech.download(command.language);
      break;
    case "settings":
      speech.openSettings();
      break;
  }
}
