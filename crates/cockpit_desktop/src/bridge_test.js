/// <reference lib="deno.ns" />
import { assertEquals } from "./ui/page_script_testing.js";

const source = await Deno.readTextFile(new URL("./bridge.js", import.meta.url));
const COMPOSER = "composer";

/** Runs the script in a page that has only a composer, and returns what types in it. */
async function pageWith(mode, composerText) {
  const sent = [];
  const listeners = [];
  const received = [
    {
      composer_id: COMPOSER,
      answer_keys: [],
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
    addEventListener: (name, run) => name === "keydown" && listeners.push(run),
    getSelection: () => null,
    hasFocus: () => true,
  };
  const window = { addEventListener: () => {} };
  const run = new Function(
    "dioxus",
    "document",
    "window",
    "Element",
    `return (async () => {${source}\n})();`,
  );
  // The script reads its modes until the app closes.
  run(dioxus, document, window, class {});
  await new Promise((resolve) => setTimeout(resolve, 0));
  const composer = {
    id: COMPOSER,
    tagName: "TEXTAREA",
    value: composerText,
    closest: () => null,
    matches: () => false,
  };
  return (key, repeat) => {
    let prevented = false;
    const preventDefault = () => prevented = true;
    const event = { key, repeat, target: composer, preventDefault, stopPropagation: () => {} };
    listeners.forEach((listener) => listener(event));
    const keys = sent.filter((message) => message.type === "key").map((message) => message.key);
    return { keys, prevented };
  };
}

Deno.test("a held Enter answers a question card once", async () => {
  const press = await pageWith({ answer_enter: true }, "");

  assertEquals(press("Enter", false), { keys: ["Enter"], prevented: true });
  assertEquals(press("Enter", true), { keys: ["Enter"], prevented: true });
  assertEquals(press("Enter", false), { keys: ["Enter", "Enter"], prevented: true });
});
