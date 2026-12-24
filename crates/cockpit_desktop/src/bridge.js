const settings = await dioxus.recv();
let mode = {
  answer_letters: [],
  map_answers: [],
  answer_numbers: false,
  answer_enter: false,
  question_tabs: false,
  palette: false,
  dialog: false,
  bindings: [],
  talk: null,
  dictating: false,
  enter_stops: null,
};
const send = (message) => dioxus.send(message);
// The talk key's binding while it is down: its release, or the window's blur, stops the
// dictation it holds. Kept from the press, since the mode may drop the talk key meanwhile.
let talking = null;
// An Enter that stopped a dictation is down: its repeats send nothing, even once the text is in.
let enterStopped = false;
// The Y or N whose press last answered a card, until another key is pressed: its repeats type
// nothing, even once no card waits.
let answeredWith = "";
// The sidebar row or machine header that has the focus, as the app names it.
const sidebarItem = (element) => {
  const data = element?.dataset;
  if (data?.rowAgent !== undefined) {
    return { kind: "agent", id: Number(data.rowAgent) };
  }
  if (data?.headMachine !== undefined) {
    return { kind: "machine", id: Number(data.headMachine) };
  }
  if (data?.headProject !== undefined) {
    return { kind: "project", id: data.headProject };
  }
  return null;
};
// The field besides the message that has the focus and takes dictation, as the app names it: a
// quote's comment, a page's prompt, or a question's "Other" answer.
const dictationField = (element) => {
  if (element === null) {
    return null;
  }
  if (element.id === settings.comment_field_id) {
    return "comment";
  }
  if (element instanceof Element && element.hasAttribute(settings.dictates_attribute)) {
    const page = pageOf(element);
    return page === null ? null : { prompt: page };
  }
  const data = element.dataset;
  if (data?.answerItem !== undefined) {
    return { answer: { item: Number(data.answerItem), asked: Number(data.answerAsked) } };
  }
  return null;
};
(async () => {
  for (;;) {
    mode = await dioxus.recv();
  }
})();
window.addEventListener("focus", () => send({ type: "focus", focused: true }));
window.addEventListener("blur", () => {
  send({ type: "focus", focused: false });
  // A key that comes up in another window sends no keyup here.
  enterStopped = false;
  if (talking !== null) {
    talking = null;
    send({ type: "talk", action: "blur" });
  }
});
// The mouse's back (3) and forward (4) buttons go through the file view's history over the file
// view and the files pane. Nowhere do they leave the page, as the web view would.
const BACK_BUTTON = 3;
const FORWARD_BUTTON = 4;
const sideButton = (event) => event.button === BACK_BUTTON || event.button === FORWARD_BUTTON;
for (const name of ["mousedown", "auxclick"]) {
  document.addEventListener(name, (event) => {
    if (sideButton(event)) {
      event.preventDefault();
    }
  });
}
document.addEventListener("mouseup", (event) => {
  if (!sideButton(event)) {
    return;
  }
  event.preventDefault();
  const over = event.target instanceof Element &&
    event.target.closest(`[${settings.file_view_attribute}], #${settings.files_pane_id}`) !== null;
  if (over) {
    send({ type: "file_history", travel: event.button === FORWARD_BUTTON ? "forward" : "back" });
  }
});
// A window that opens behind another gets no blur.
send({ type: "focus", focused: document.hasFocus() });
// A menu that takes the focus remembers where it took it from, for Esc to give it back. A menu
// opened from another keeps the first one's.
document.addEventListener("focusin", (event) => {
  if (!(event.target instanceof Element) || !event.target.matches('[role="menu"][data-own-keys]')) {
    return;
  }
  const from = event.relatedTarget;
  if (!(from instanceof Element) || from.closest('[role="menu"]') === null) {
    Reflect.set(window, settings.menu_focus_key, from);
  }
});
// Undo and redo in text fields. WebKitGTK binds no key to its own, which also goes out of step
// when the app writes a field's text, so the script keeps a history per field.
const textInputTypes = ["text", "search", "url", "email"];
// The key of the page of a dock that holds `element`, or null.
const pageOf = (element) => {
  const page = element instanceof Element ? element.closest(`[${settings.page_attribute}]`) : null;
  return page === null ? null : page.getAttribute(settings.page_attribute);
};
/**
 * @param {EventTarget | null} element
 * @returns {element is HTMLInputElement | HTMLTextAreaElement}
 */
const isTextField = (element) =>
  (element instanceof HTMLTextAreaElement ||
    (element instanceof HTMLInputElement && textInputTypes.includes(element.type))) &&
  !element.readOnly && !element.disabled;
const groupedKinds = [
  "insertText",
  "insertCompositionText",
  "deleteContentBackward",
  "deleteContentForward",
];
const histories = new WeakMap();
const snapshot = (field) => ({
  value: field.value,
  start: field.selectionStart,
  end: field.selectionEnd,
});
const remember = (steps, step) => {
  steps.push(step);
  if (steps.length > settings.undo_steps) {
    steps.shift();
  }
};
// One history per field, and per agent in the composer, whose text area the agents share.
const historyOf = (field) => {
  let scopes = histories.get(field);
  if (scopes === undefined) {
    scopes = new Map();
    histories.set(field, scopes);
  }
  const scope = field.dataset.agent ?? "";
  let history = scopes.get(scope);
  if (history === undefined) {
    history = { undo: [], redo: [], last: snapshot(field), kind: "", at: 0, wroteWord: false };
    scopes.set(scope, history);
  }
  return history;
};
// A text the app wrote since the field's last edit, such as a palette pick, is a step of its own.
const catchUp = (field) => {
  const history = historyOf(field);
  if (field.value !== history.last.value) {
    remember(history.undo, history.last);
    history.redo = [];
    history.last = snapshot(field);
    history.kind = "";
  }
  return history;
};
document.addEventListener("beforeinput", (event) => {
  const field = event.target;
  if (!isTextField(field)) {
    return;
  }
  const history = catchUp(field);
  const kind = event.inputType;
  const now = Date.now();
  // Typing, or deleting, makes one step until a pause, another kind of edit, or a new word once
  // the step holds one.
  const word = /\S/.test(event.data ?? "");
  const newWord = word && history.wroteWord &&
    /\s/.test(field.value.charAt(field.selectionStart - 1));
  const grouped = groupedKinds.includes(kind) && kind === history.kind &&
    now - history.at < settings.undo_pause_ms && !newWord;
  if (!grouped) {
    remember(history.undo, snapshot(field));
    history.wroteWord = false;
  }
  history.wroteWord = history.wroteWord || word;
  history.redo = [];
  history.kind = kind;
  history.at = now;
}, true);
document.addEventListener("input", (event) => {
  if (isTextField(event.target)) {
    historyOf(event.target).last = snapshot(event.target);
  }
}, true);
const undo = (field, redo) => {
  const history = catchUp(field);
  const step = (redo ? history.redo : history.undo).pop();
  if (step === undefined) {
    return;
  }
  remember(redo ? history.undo : history.redo, snapshot(field));
  field.value = step.value;
  field.setSelectionRange(step.start, step.end);
  history.last = snapshot(field);
  history.kind = "";
  // The fields follow the keyboard alone: an input event gives the app the restored text.
  field.dispatchEvent(
    new InputEvent("input", { bubbles: true, inputType: redo ? "historyRedo" : "historyUndo" }),
  );
};
document.addEventListener("keydown", (event) => {
  if (event.isComposing) {
    return;
  }
  const target = /** @type {HTMLElement | null} */ (event.target);
  if (target !== null && target.closest(`[${settings.records_keys_attribute}]`) !== null) {
    return;
  }
  // A key in a page of a dock is the page's: the chat's keys stay out, as under a dialog.
  const page = pageOf(target);
  const covered = mode.dialog || page !== null;
  // Backspace in a path field goes up a folder only from the end of its text, with nothing
  // selected. Anywhere else it deletes, and the app's handler does not see it.
  const pathField = target instanceof Element && target.hasAttribute(settings.path_field_attribute)
    ? /** @type {HTMLInputElement} */ (target)
    : null;
  if (
    event.key === "Backspace" && pathField !== null &&
    (pathField.selectionStart !== pathField.value.length ||
      pathField.selectionEnd !== pathField.value.length)
  ) {
    event.stopPropagation();
    return;
  }
  const composer = target !== null && target.id === settings.composer_id;
  const field = !composer && target !== null &&
    (target.tagName === "INPUT" || target.tagName === "TEXTAREA" || target.tagName === "SELECT" ||
      target.isContentEditable);
  const where = composer ? "composer" : field ? "field" : "page";
  const key = event.key;
  // Esc first cancels a dictation, and drops its text. Nothing else sees it, such as a palette or
  // a dialog it would close.
  if (key === "Escape" && mode.dictating && !event.repeat) {
    event.preventDefault();
    event.stopPropagation();
    talking = null;
    send({ type: "talk", action: "cancel" });
    return;
  }
  const command = event.ctrlKey || event.metaKey;
  const plain = !command && !event.altKey;
  const into = dictationField(target);
  const button = target !== null && target.matches('button, [role="button"]');
  const answer = mode.enter_stops?.answer;
  // Enter stops the dictation, as the talk key does, and the next one sends the message, adds the
  // quote, answers or submits the page's prompt. On the page, a button keeps its Enter. Ctrl+Enter
  // stops a dictation into a page's prompt too, since it would submit it. A dictation into an
  // answer stops with any Enter on its card, except Shift+Enter in a field, which adds a line. It
  // stops with Enter in the composer or on the page too.
  const stops = mode.enter_stops === "message"
    ? !covered && plain && !event.shiftKey && (composer || (where === "page" && !button))
    : mode.enter_stops === "comment"
    ? plain && !event.shiftKey && into === "comment"
    : mode.enter_stops?.prompt !== undefined
    ? !event.altKey && !event.shiftKey && typeof into === "object" &&
      into?.prompt === mode.enter_stops.prompt
    : answer !== undefined && !covered && target !== null &&
      ((target.closest(`[data-question-item="${answer.item}"]`) !== null &&
        !(event.shiftKey && field)) ||
        (plain && !event.shiftKey && (composer || (where === "page" && !button))));
  // The handlers of a field or a card, which would answer or start the agent, see no Enter that
  // stops.
  const own = mode.enter_stops !== "message";
  if (key === "Enter" && stops) {
    event.preventDefault();
    if (own) {
      event.stopPropagation();
    }
    if (!event.repeat) {
      enterStopped = true;
      send({ type: "talk", action: "stop" });
    }
    return;
  }
  if (key === "Enter" && event.repeat && enterStopped) {
    event.preventDefault();
    if (own) {
      event.stopPropagation();
    }
    return;
  }
  const letter = key.length === 1 ? key.toLowerCase() : "";
  if (!event.repeat) {
    answeredWith = "";
  } else if (letter !== "" && letter === answeredWith) {
    event.preventDefault();
    return;
  }
  if (
    command && !event.altKey && (letter === "z" || (letter === "y" && !event.shiftKey)) &&
    isTextField(target)
  ) {
    event.preventDefault();
    undo(target, letter === "y" || event.shiftKey);
    return;
  }
  // The waiting card of the chat that has the focus. The answer keys act on it alone, even when
  // another card has come since: Y and N on an approval or a plan, the others on a question.
  const card = where === "page" && target !== null
    ? /** @type {HTMLElement | null} */ (target.closest("[data-waiting-item]"))
    : null;
  const onQuestion = card !== null && card.matches("[data-question-item]");
  // Left and Right switch questions from the composer, the page itself or the question card.
  // Elsewhere they scroll what has the focus.
  const questionArrow = (card === null ? mode.question_tabs : onQuestion) && !event.shiftKey &&
    (key === "ArrowLeft" || key === "ArrowRight") &&
    (composer || target === null || target === document.body ||
      target.closest(".question-card") !== null);
  const answers = (card === null
    ? mode.answer_letters.includes(letter)
    : !onQuestion && settings.answer_keys.includes(letter)) ||
    ((card === null ? mode.answer_numbers : onQuestion) && /^[1-9]$/.test(key)) ||
    ((card === null ? mode.answer_enter : onQuestion) && key === "Enter") ||
    questionArrow;
  // The arrows on a sidebar row or machine header move the selection and fold the machines.
  const focused = sidebarItem(target);
  if (
    focused !== null && plain && !event.shiftKey && !covered && settings.sidebar_keys.includes(key)
  ) {
    event.preventDefault();
    send({ type: "sidebar_key", key, focused });
    return;
  }
  const text = composer ? /** @type {HTMLTextAreaElement} */ (target).value : "";
  // A command's shortcut, as the Settings page sets it. A key reads as one character in lower
  // case, as the app reads it.
  const pressed = key.length === 1 ? key.toLowerCase() : key;
  // The talk key dictates: its press and its release go to the app, and its repeats nowhere.
  const talk = mode.talk;
  if (
    talk != null && pressed === talk.key && talk.ctrl === command && talk.alt === event.altKey &&
    talk.shift === event.shiftKey && ((where !== "field" && !covered) || into !== null)
  ) {
    event.preventDefault();
    if (!event.repeat && talking === null) {
      talking = talk;
      send({ type: "talk", action: "press", field: into ?? "message" });
    }
    return;
  }
  const bound = mode.bindings.find((binding) =>
    binding.key === pressed && binding.ctrl === command &&
    binding.alt === event.altKey && binding.shift === event.shiftKey
  );
  const titleField = target !== null && settings.title_field_ids.includes(target.id);
  // A block's or a profile card's head moves it with Alt+Up and Alt+Down, rather than the
  // selected agent.
  const moves = event.altKey && !command && !event.shiftKey &&
    (key === "ArrowUp" || key === "ArrowDown");
  if (moves && target !== null && target.closest("[data-own-moves]") !== null) {
    return;
  }
  let take = false;
  if (bound !== undefined) {
    take = bound.reach === "everywhere" ||
      (bound.reach === "page_or_title" && !covered && (where === "page" || titleField)) ||
      (bound.reach === "outside_fields" && where !== "field" && !covered) ||
      (bound.reach === "page" && where === "page" && !covered);
    // Where its command does not reach, F5 runs nothing, and still never reloads the page.
    if (!take && key === settings.page_reload_key) {
      event.preventDefault();
      return;
    }
  } else if (key === "Escape") {
    take = document.querySelector(`[${settings.takes_escape_attribute}]`) === null;
  } else if (key === settings.page_reload_key) {
    // Taken everywhere, whatever its shortcut runs: it never reloads the page.
    take = true;
  } else if (page !== null && page.startsWith(settings.map_page_prefix)) {
    // The map moves and folds with its keys wherever the focus is in its page, but in a text field
    // or in a row's menu. Enter on one of its buttons still presses the button.
    const mapKey = settings.map_keys.includes(key) ||
      (mode.map_answers.includes(page) && settings.answer_keys.includes(letter));
    take = where !== "field" && plain && !event.shiftKey && mapKey &&
      !(target !== null && target.closest("[data-own-keys]") !== null) &&
      !(key === "Enter" && target !== null && target.matches('button, [role="button"]'));
  } else if (
    where === "composer" && event.altKey && !command && !event.shiftKey && key === "Enter"
  ) {
    // Alt+Enter queues the message until the turn ends.
    take = true;
  } else if (where === "composer" && plain) {
    take = (mode.palette &&
      (["ArrowUp", "ArrowDown", "Tab"].includes(key) || (key === "Enter" && !event.shiftKey))) ||
      (text === "" && answers) ||
      (key === "Enter" && !event.shiftKey);
  } else if (
    where === "page" && plain && !covered &&
    // A tree or a menu takes its own keys: Enter or a digit there acts on it, and answers nothing.
    !(target !== null && target.closest("[data-own-keys]") !== null) &&
    (answers || (mode.send_again && key === "Enter" && !event.shiftKey))
  ) {
    // Enter presses the button or opens the link that has the focus.
    take = !(key === "Enter" && target !== null &&
      target.matches('button, a[href], [role="button"]'));
  }
  if (!take) {
    return;
  }
  event.preventDefault();
  // Held, Enter would go past a card's optional questions before they are read, and send it.
  if (key === "Enter" && event.repeat && answers && page === null && text === "") {
    return;
  }
  // Held, Y or N would go on to the next card before it is read, and answer it too.
  if (bound === undefined && settings.answer_keys.includes(letter)) {
    if (event.repeat) {
      return;
    }
    answeredWith = letter;
  }
  // A command's shortcut takes the page's selection with it, which Ctrl+F looks for. A selection
  // longer than the app takes goes as none: cut, it could end in half a character.
  const selected = bound === undefined || where !== "page"
    ? ""
    : document.getSelection()?.toString() ?? "";
  const selection = selected.length > settings.max_selection ? "" : selected;
  send({
    type: "key",
    key,
    ctrl: event.ctrlKey,
    shift: event.shiftKey,
    alt: event.altKey,
    meta: event.metaKey,
    target: where,
    composer_text: text,
    pane: target !== null && target.closest(`[${settings.file_view_attribute}]`) !== null
      ? "file"
      : "chat",
    selection,
    in_find: target !== null && settings.find_field_ids.includes(target.id),
    page,
    card: card === null ? null : Number(card.dataset.waitingItem),
  });
}, true);
// A tab or an option of a question that the mouse pressed gives the focus to its card, so that Enter
// answers the card and does not press it again. A press from the keyboard, whose click counts no
// button, keeps the focus.
document.addEventListener("click", (event) => {
  if (event.detail === 0 || !(event.target instanceof Element)) {
    return;
  }
  const pressed = event.target.closest(
    "button.question-tab, button.option-row, button.next-question",
  );
  const card = pressed?.closest("[data-question-item]");
  if (card instanceof HTMLElement) {
    card.focus({ preventScroll: true });
  }
});
// The talk key's release, or the release of one of its modifiers, stops the dictation it holds.
document.addEventListener("keyup", (event) => {
  if (event.key === "Enter") {
    enterStopped = false;
  }
  const talk = talking;
  if (talk === null) {
    return;
  }
  const released = event.key.length === 1 ? event.key.toLowerCase() : event.key;
  const modifier = (talk.ctrl && (released === "Control" || released === "Meta")) ||
    (talk.alt && released === "Alt") || (talk.shift && released === "Shift");
  if (released === talk.key || modifier) {
    talking = null;
    send({ type: "talk", action: "release" });
  }
}, true);
// The composer's text goes to the app with the caret, which tells the "/" word being typed, and
// so do a page's prompt, with its page, and a quote's comment.
document.addEventListener("input", (event) => {
  const target = /** @type {HTMLInputElement | HTMLTextAreaElement | null} */ (event.target);
  if (target === null) {
    return;
  }
  const caret = target.selectionStart ?? target.value.length;
  if (target instanceof Element && target.hasAttribute(settings.prompt_attribute)) {
    const page = pageOf(target);
    if (page !== null) {
      send({ type: "prompt_input", page, text: target.value, caret });
    }
    return;
  }
  if (target.id === settings.comment_field_id) {
    send({ type: "comment_input", text: target.value, caret });
    return;
  }
  if (target.id !== settings.composer_id) {
    return;
  }
  const agent = Number(target.dataset.agent);
  if (Number.isInteger(agent)) {
    send({ type: "composer_input", agent, text: target.value, caret });
  }
});
// A press outside a page of a dock closes that page's dropdown, as a click beside it in the page
// does.
document.addEventListener("pointerdown", (event) => {
  send({ type: "press", page: pageOf(event.target) });
}, true);
document.addEventListener("paste", (event) => {
  const items = event.clipboardData ? Array.from(event.clipboardData.items) : [];
  const page = pageOf(event.target);
  for (const item of items) {
    if (item.kind !== "file" || !item.type.startsWith("image/")) {
      continue;
    }
    const file = item.getAsFile();
    if (file === null) {
      continue;
    }
    const reader = new FileReader();
    reader.onload = () => {
      const url = String(reader.result);
      send({ type: "image", media_type: file.type, data: url.slice(url.indexOf(",") + 1), page });
    };
    reader.readAsDataURL(file);
  }
});
await new Promise(() => {});
