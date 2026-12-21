/// <reference lib="deno.ns" />
import {
  assertEquals,
  loadPageScript,
} from "../../../cockpit_desktop/src/ui/page_script_testing.js";

const { UNZOOMED, zoomMoved, zoomDragged } = await loadPageScript(
  new URL("./zoom.js", import.meta.url),
  "UNZOOMED",
  "zoomMoved",
  "zoomDragged",
);

const frame = { width: 400, height: 800 };

Deno.test("a double tap keeps the point under the finger", () => {
  const point = { x: 100, y: 600 };

  assertEquals(zoomMoved(UNZOOMED, point, point, 2, frame), { scale: 2, x: -100, y: -600 });
});

Deno.test("a dragged image still covers its frame", () => {
  const zoomed = { scale: 2, x: -100, y: -600 };
  const drag = (to) => zoomDragged(zoomed, [{ x: 200, y: 400 }], [to], frame);

  assertEquals(drag({ x: 150, y: 450 }), { scale: 2, x: -150, y: -550 });
  assertEquals(drag({ x: 390, y: 10 }), { scale: 2, x: 0, y: -800 });
  assertEquals(zoomDragged(UNZOOMED, [{ x: 200, y: 400 }], [{ x: 90, y: 90 }], frame), UNZOOMED);
});

Deno.test("a flat picture stays in the middle of its frame", () => {
  const flat = { ...frame, picture: { width: 400, height: 40 } };
  const above = { x: 200, y: 100 };

  // 100 px tall once zoomed, from 350 to 450 in a frame of 800.
  assertEquals(zoomMoved(UNZOOMED, above, above, 2.5, flat), { scale: 2.5, x: -300, y: -600 });
});

Deno.test("two fingers zoom around their middle and move the image", () => {
  const before = [{ x: 150, y: 400 }, { x: 250, y: 400 }];
  const apart = [{ x: 90, y: 400 }, { x: 290, y: 400 }];

  assertEquals(zoomDragged(UNZOOMED, before, apart, frame), { scale: 2, x: -210, y: -400 });
});

Deno.test("a pinch stops at the image's own size and at eight times it", () => {
  const near = [{ x: 199, y: 400 }, { x: 201, y: 400 }];
  const far = [{ x: 0, y: 400 }, { x: 400, y: 400 }];

  assertEquals(zoomDragged(UNZOOMED, near, far, frame).scale, 8);
  assertEquals(zoomDragged({ scale: 2, x: -100, y: -100 }, far, near, frame), UNZOOMED);
});

Deno.test("fingers that start at one point zoom nothing", () => {
  const together = [{ x: 200, y: 400 }, { x: 200, y: 400 }];
  const apart = [{ x: 100, y: 400 }, { x: 300, y: 400 }];

  assertEquals(zoomDragged(UNZOOMED, together, apart, frame), UNZOOMED);
});
