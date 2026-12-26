// Passes the app's commands to android/AppLock.kt, and its events to the app. A computer's window
// has no such lock.
const lock = window.yetackLock;
window.yetackLockSaid = (event) => dioxus.send(event);
for (;;) {
  const command = await dioxus.recv();
  switch (command.type) {
    case "ask":
      lock?.ask(command.title);
      break;
    case "guard":
      lock?.guard(command.on);
      break;
    case "uncover":
      // Once the page has drawn what the return to the app changed.
      requestAnimationFrame(() => requestAnimationFrame(() => lock?.uncover(command.number)));
      break;
    case "settings":
      lock?.openSettings();
      break;
  }
}
