/// <reference lib="deno.ns" />
import {
  assertEquals,
  loadPageScript,
} from "../../../cockpit_desktop/src/ui/page_script_testing.js";

const { edgeScroll, dragWithin, placeAfter, rowAfter, movesFor } = await loadPageScript(
  new URL("./row_places.js", import.meta.url),
  "edgeScroll",
  "dragWithin",
  "placeAfter",
  "rowAfter",
  "movesFor",
);

// Two tall rows and a short one, 10 apart.
const boxes = [{ top: 0, bottom: 100 }, { top: 110, bottom: 210 }, { top: 220, bottom: 260 }];

Deno.test("a dragged row stays within its list", () => {
  assertEquals(dragWithin(boxes, 0, 500), 160);
  assertEquals(dragWithin(boxes, 1, -500), -110);
  assertEquals(dragWithin(boxes, 1, 20), 20);
});

Deno.test("a row takes the place of each one whose middle its edge passes", () => {
  const places = [0, 59, 61, 139, 141].map((by) => placeAfter(boxes, 0, by));

  assertEquals(places, [0, 0, 1, 1, 2]);
  assertEquals([-59, -61].map((by) => placeAfter(boxes, 1, by)), [1, 0]);
});

Deno.test("the list scrolls for a finger that goes toward an edge, near it", () => {
  const view = { top: 100, bottom: 700 };
  const from = (startY, y) => Math.sign(edgeScroll(view, startY, y));

  assertEquals([from(400, 150), from(400, 400), from(400, 650)], [-1, 0, 1]);
  assertEquals([from(400, 200), from(400, 600)], [0, 0]);
  // Taken near an edge.
  assertEquals([from(680, 670), from(680, 690)], [0, 1]);
  assertEquals([from(120, 130), from(120, 110)], [0, -1]);
});

Deno.test("a row drops before the next one that is still in the page", () => {
  const rows = [true, true, false, true].map((isConnected, id) => ({ id, isConnected }));

  assertEquals([0, 1, 2, 3].map((to) => rowAfter(rows, 0, to)?.id), [1, 3, 3, undefined]);
});

Deno.test("the other rows make room, and the dragged one ends where they left it", () => {
  assertEquals(movesFor(boxes, 0, 2), [160, -110, -110]);
  assertEquals(movesFor(boxes, 2, 0), [50, 50, -220]);
  assertEquals(movesFor(boxes, 1, 1), [0, 0, 0]);
});
