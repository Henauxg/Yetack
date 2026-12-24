/// <reference lib="deno.ns" />
import {
  assertEquals,
  loadPageScript,
} from "../../../cockpit_desktop/src/ui/page_script_testing.js";

const { aroundCaret } = await loadPageScript(
  new URL("./caret_text.js", import.meta.url),
  "aroundCaret",
);

Deno.test("dictated words go at the caret, and in the place of a selection", () => {
  assertEquals(aroundCaret("Run it twice", { start: 6, end: 6 }), ["Run it", " twice"]);
  assertEquals(aroundCaret("Run it twice", { start: 4, end: 6 }), ["Run ", " twice"]);
  assertEquals(aroundCaret("Run it", { start: 0, end: 0 }), ["", "Run it"]);
});

Deno.test("without a caret, dictated words go at the end", () => {
  assertEquals(aroundCaret("Run it", null), ["Run it", ""]);
  assertEquals(aroundCaret("Run it", { start: null, end: null }), ["Run it", ""]);
});
