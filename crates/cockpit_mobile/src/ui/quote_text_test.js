/// <reference lib="deno.ns" />
import {
  assertEquals,
  loadPageScript,
} from "../../../cockpit_desktop/src/ui/page_script_testing.js";

const { nearestPlace, packText, placeInPacked } = await loadPageScript(
  new URL("./quote_text.js", import.meta.url),
  "nearestPlace",
  "packText",
  "placeInPacked",
);

Deno.test("a passage that moved is found at its nearest place", () => {
  const text = "the tide, then the tide, then the tide";

  assertEquals(nearestPlace(text, "the tide", 14), 15);
  assertEquals(nearestPlace(text, "the tide", 0), 0);
  assertEquals(nearestPlace(text, "the tide", 90), 30);
  assertEquals(nearestPlace(text, "the moon", 0), -1);
});

Deno.test("a sent quote is found whatever its lines", () => {
  const text = "Found it.\nThe harbour table\nhas the same cache.";
  const packed = packText(text);
  const [start, end] = placeInPacked(packed, "The harbour  table has\nthe same cache");

  assertEquals(text.slice(start, end), "The harbour table\nhas the same cache");
  assertEquals(placeInPacked(packed, "another table"), null);
  assertEquals(placeInPacked(packed, " \n"), null);
});
