/// <reference lib="deno.ns" />
import { assertEquals, loadPageScript } from "../../../cockpit_app/page_scripts/testing.js";

const { shiftOf } = await loadPageScript(
  new URL("./chat_scroll_shift.js", import.meta.url),
  "shiftOf",
);

Deno.test("a move by about the height of the older rows is a shift, with the scroll of the user in it", () => {
  assertEquals(shiftOf(4680, 4680, 800), 4680);
  assertEquals(shiftOf(4680, 4920, 800), 4680, "a scroll up");
  assertEquals(shiftOf(4680, 4440, 800), 4680, "a scroll down");
  assertEquals(shiftOf(4440, 4680, 466), 4440, "a notch of more than half a view");
  assertEquals(shiftOf(1100, 1200, 800), 1100, "few rows");
  assertEquals(shiftOf(600, 840, 466), 600, "few rows, in a low view");
});

Deno.test("a scroll by the user is no shift", () => {
  assertEquals(shiftOf(4680, 240, 800), 0);
  assertEquals(shiftOf(4680, -4680, 800), 0, "down");
  assertEquals(shiftOf(4680, 12000, 800), 0, "to the top");
  assertEquals(shiftOf(0, 240, 800), 0, "no older rows came");
  assertEquals(shiftOf(800, 480, 800), 0, "as many rows as a view");
  assertEquals(shiftOf(1100, 750, 800), 0, "few rows");
});
