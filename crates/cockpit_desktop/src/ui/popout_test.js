/// <reference lib="deno.ns" />
import { assertEquals } from "../../../cockpit_app/page_scripts/testing.js";

const source = await Deno.readTextFile(new URL("./popout.js", import.meta.url));

/** Stands for an element of the window's agent map, and for no field. */
class FakeElement {
  closest(selector) {
    return selector === "[data-page]" ? { getAttribute: () => "map-1" } : null;
  }

  matches() {
    return false;
  }
}

/** Runs the script in a window, and returns what it sent and how to press a key in the map. */
async function runPopout() {
  const sent = [];
  const listeners = [];
  const settings = {
    page_attribute: "data-page",
    map_page_prefix: "map-",
    map_keys: ["ArrowDown"],
    answer_keys: ["y", "n"],
  };
  const dioxus = {
    recv: () => Promise.resolve(settings),
    send: (message) => sent.push(message),
  };
  const document = {
    addEventListener: (name, run) => listeners.push({ name, run }),
    querySelector: () => null,
  };
  class Field {}
  const run = new Function(
    "dioxus",
    "document",
    "Element",
    "HTMLElement",
    "HTMLInputElement",
    "HTMLTextAreaElement",
    "HTMLSelectElement",
    `return (async () => {${source}\n})();`,
  );
  // The script runs until the window closes.
  run(dioxus, document, FakeElement, FakeElement, Field, Field, Field);
  await new Promise((resolve) => setTimeout(resolve, 0));
  const press = (key, repeat) => {
    let prevented = false;
    const event = {
      key,
      repeat,
      target: new FakeElement(),
      preventDefault: () => prevented = true,
    };
    listeners.filter(({ name }) => name === "keydown").forEach(({ run }) => run(event));
    return prevented;
  };
  return { sent, press };
}

Deno.test("a held Y or N answers one card of a window's map, and a held arrow moves on", async () => {
  const { sent, press } = await runPopout();
  const keysOf = (key) => {
    const before = sent.length;
    const prevented = [false, true, true, false].map((repeat) => press(key, repeat));
    assertEquals(prevented, [true, true, true, true]);
    return sent.slice(before).length;
  };

  assertEquals([keysOf("y"), keysOf("N"), keysOf("ArrowDown")], [2, 2, 4]);
});
