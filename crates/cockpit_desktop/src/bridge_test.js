/// <reference lib="deno.ns" />
import { assertEquals } from "./ui/page_script_testing.js";

const source = await Deno.readTextFile(new URL("./bridge.js", import.meta.url));
const COMPOSER = "composer";

/** Stands for an element of the page. `closest` gives what each selector finds from it. */
class FakeElement {
  /** The selectors that match it, each alone. @type {string[]} */
  marks = [];

  /** @param {Record<string, unknown>} properties */
  constructor(properties, closest = {}) {
    Object.assign(this, { tagName: "DIV", id: "", ...properties });
    this.closest = (selector) => closest[selector] ?? null;
  }

  matches(selector) {
    return selector.split(", ").some((one) => this.marks.includes(one));
  }

  hasAttribute() {
    return false;
  }
}

/** Runs the script in a page, and returns what it sent and how to give it an event. */
async function runBridge(mode) {
  const sent = [];
  const listeners = [];
  const received = [
    {
      composer_id: COMPOSER,
      answer_keys: ["y", "n"],
      sidebar_keys: [],
      title_field_ids: [],
      find_field_ids: [],
      map_keys: [],
    },
    { bindings: [], map_answers: [], ...mode },
  ];
  const dioxus = {
    recv: () => received.length > 0 ? Promise.resolve(received.shift()) : new Promise(() => {}),
    send: (message) => sent.push(message),
  };
  const document = {
    addEventListener: (name, run) => listeners.push({ name, run }),
    getSelection: () => null,
    hasFocus: () => true,
  };
  const window = { addEventListener: () => {} };
  const run = new Function(
    "dioxus",
    "document",
    "window",
    "Element",
    "HTMLElement",
    `return (async () => {${source}\n})();`,
  );
  // The script reads its modes until the app closes.
  run(dioxus, document, window, FakeElement, FakeElement);
  await new Promise((resolve) => setTimeout(resolve, 0));
  const dispatch = (name, event) => {
    let prevented = false;
    const preventDefault = () => prevented = true;
    const whole = { ...event, preventDefault, stopPropagation: () => {} };
    listeners.filter((listener) => listener.name === name).forEach(({ run }) => run(whole));
    return prevented;
  };
  return { sent, dispatch };
}

Deno.test("a held Enter answers a question card once", async () => {
  const { sent, dispatch } = await runBridge({ answer_enter: true });
  const target = new FakeElement({ id: COMPOSER, tagName: "TEXTAREA", value: "" });
  const press = (repeat) => {
    const prevented = dispatch("keydown", { key: "Enter", repeat, target });
    return { prevented, keys: sent.filter((message) => message.type === "key").length };
  };

  assertEquals(press(false), { prevented: true, keys: 1 });
  assertEquals(press(true), { prevented: true, keys: 1 });
  assertEquals(press(false), { prevented: true, keys: 2 });
});

Deno.test("the keys on a waiting card answer that card, whichever waits last", async () => {
  // The last card to wait is an approval, which takes no Enter, digit or arrow.
  const { sent, dispatch } = await runBridge({ answer_letters: true });
  const card = new FakeElement({ dataset: { waitingItem: "7" }, marks: ["[data-question-item]"] });
  const onCard = new FakeElement({ dataset: {} }, {
    "[data-waiting-item]": card,
    ".question-card": card,
  });
  const approval = new FakeElement({ dataset: { waitingItem: "5" } });
  const onApproval = new FakeElement({ dataset: {} }, { "[data-waiting-item]": approval });
  const press = (key, target, repeat = false) => {
    const before = sent.length;
    dispatch("keydown", { key, repeat, target });
    return sent.slice(before).map((message) => [message.key, message.card]);
  };

  assertEquals(press("Enter", onCard), [["Enter", 7]]);
  assertEquals(press("Enter", onCard, true), [], "held, it answers once");
  assertEquals(press("2", onCard), [["2", 7]]);
  assertEquals(press("ArrowRight", onCard), [["ArrowRight", 7]]);
  assertEquals(press("y", onCard), [], "a question takes no letter, and the approval stays");
  assertEquals(press("n", onApproval), [["n", 5]]);
  assertEquals(press("Enter", onApproval), []);
  const page = new FakeElement({ dataset: {} });
  assertEquals(press("Enter", page), []);
  assertEquals(press("y", page), [["y", null]]);
});

Deno.test("an approval with the focus takes its letters while a question waits last", async () => {
  const { sent, dispatch } = await runBridge({
    answer_enter: true,
    answer_numbers: true,
    question_tabs: true,
  });
  const card = new FakeElement({ dataset: { waitingItem: "5" } });
  const target = new FakeElement({ dataset: {} }, { "[data-waiting-item]": card });
  for (const key of ["y", "Enter", "1", "ArrowLeft"]) {
    dispatch("keydown", { key, target });
  }

  const keys = sent.filter((message) => message.type === "key");
  assertEquals(keys.map((message) => [message.key, message.card]), [["y", 5]]);
});

Deno.test("Enter on a button or a link presses it, and answers no question", async () => {
  const { sent, dispatch } = await runBridge({ answer_enter: true, send_again: true });
  const press = (marks) => {
    const target = new FakeElement({ dataset: {}, marks });
    const prevented = dispatch("keydown", { key: "Enter", target });
    return { prevented, keys: sent.filter((message) => message.type === "key").length };
  };

  assertEquals(press(["button"]), { prevented: false, keys: 0 });
  assertEquals(press(["a[href]"]), { prevented: false, keys: 0 });
  assertEquals(press([]), { prevented: true, keys: 1 });
});

Deno.test("a tab the mouse pressed gives the focus to its question card", async () => {
  const { dispatch } = await runBridge({});
  let focused = 0;
  const card = new FakeElement({ focus: () => focused += 1 });
  const tab = new FakeElement({}, { "[data-question-item]": card });
  const buttons = "button.question-tab, button.option-row, button.next-question";
  const label = new FakeElement({}, { [buttons]: tab });

  dispatch("click", { target: label, detail: 1 });
  assertEquals(focused, 1);
  dispatch("click", { target: label, detail: 0 });
  assertEquals(focused, 1, "a press from the keyboard keeps the focus on the tab");
  dispatch("click", { target: new FakeElement({}), detail: 1 });
  assertEquals(focused, 1, "elsewhere, a click moves nothing");
});
