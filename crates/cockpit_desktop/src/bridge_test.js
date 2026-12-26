/// <reference lib="deno.ns" />
import { assertEquals } from "../../cockpit_app/page_scripts/testing.js";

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

/** Runs the script in a page. Returns what it sent, how to give it an event, and its live mode. */
async function runBridge(given) {
  const mode = { bindings: [], answer_letters: [], map_answers: [], ...given };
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
      map_page_prefix: "map-",
      page_attribute: "data-page",
    },
    mode,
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
  return { sent, dispatch, mode };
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
  const { sent, dispatch } = await runBridge({ answer_letters: ["y", "n"] });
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

Deno.test("a held Y or N answers one card, in the chat, the composer and the map", async () => {
  const { sent, dispatch } = await runBridge({
    answer_letters: ["y", "n"],
    map_answers: ["map-1"],
  });
  const card = new FakeElement({ dataset: { waitingItem: "5" } });
  const map = { getAttribute: () => "map-1" };
  const targets = [
    new FakeElement({ dataset: {} }),
    new FakeElement({ dataset: {} }, { "[data-waiting-item]": card }),
    new FakeElement({ id: COMPOSER, tagName: "TEXTAREA", value: "" }),
    new FakeElement({ dataset: {} }, { "[data-page]": map }),
  ];
  for (const [place, target] of targets.entries()) {
    for (const key of ["y", "N"]) {
      const before = sent.length;
      const prevented = [false, true, true, false].map((repeat) =>
        dispatch("keydown", { key, repeat, target })
      );
      assertEquals(prevented, [true, true, true, true], `no ${key} is typed in place ${place}`);
      assertEquals(sent.slice(before).map((message) => message.key), [key, key]);
    }
  }
});

Deno.test("the rest of a held Y or N types nothing once no card waits", async () => {
  const { sent, dispatch, mode } = await runBridge({ answer_letters: ["y", "n"] });
  const target = new FakeElement({ id: COMPOSER, tagName: "TEXTAREA", value: "" });
  const typed = (key, repeat) => !dispatch("keydown", { key, repeat, target });

  assertEquals(typed("n", false), false, "the press answers the last card");
  mode.answer_letters = [];
  assertEquals([typed("n", true), typed("n", true)], [false, false]);
  assertEquals([typed("n", false), typed("n", true)], [true, true], "a new press types");
  assertEquals(sent.filter((message) => message.type === "key").length, 1);
});

Deno.test("a letter the waiting card does not take is typed in the composer", async () => {
  // An approval its program cannot give just once: Y does nothing to it.
  const { sent, dispatch } = await runBridge({ answer_letters: ["n"] });
  const target = new FakeElement({ id: COMPOSER, tagName: "TEXTAREA", value: "" });

  assertEquals(dispatch("keydown", { key: "y", target }), false);
  assertEquals(sent.filter((message) => message.type === "key"), []);
  assertEquals(dispatch("keydown", { key: "n", target }), true);
  assertEquals(sent.filter((message) => message.type === "key").length, 1);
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
