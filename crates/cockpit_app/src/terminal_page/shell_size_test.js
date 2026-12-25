/// <reference lib="deno.ns" />
import {
  assertEquals,
  loadPageScript,
} from "../../../cockpit_desktop/src/ui/page_script_testing.js";

const { sizeKeeperFor, sizeNoteFor, viewWithin, wholeScale } = await loadPageScript(
  new URL("./shell_size.js", import.meta.url),
  "sizeKeeperFor",
  "sizeNoteFor",
  "viewWithin",
  "wholeScale",
);

const PHONE = { cols: 50, rows: 40 };
const DESKTOP = { cols: 100, rows: 30 };

// A terminal in a box of 500 by 800 pixels, each cell 10 by 20 of them, whose strip is 50 high.
function opened(roomFor) {
  const element = () => ({ style: {}, classList: { add() {}, remove() {} }, append() {} });
  // What the script finds in the page, and in the script joined after it.
  Object.assign(globalThis, {
    document: { createElement: element },
    resizeTo: (term, { cols, rows }) => Object.assign(term, { cols, rows }),
  });
  const term = {
    cols: 80,
    rows: 24,
    canvas: element(),
    renderer: { getMetrics: () => ({ width: 10, height: 20 }) },
  };
  const sent = [];
  const told = [];
  // The strip is 50 high once it has its words, as a strip that wraps them on a narrow screen.
  const room = { top: 20, width: 500, height: 780 };
  const sizer = sizeKeeperFor(term, element(), {
    roomFor: (_content, zoomed) => roomFor?.(zoomed) ?? { ...room },
    sendSize: ({ cols }) => sent.push(cols),
    tell: (size) => {
      told.push(size?.cols ?? null);
      if (size !== null) Object.assign(room, { top: 50, height: 750 });
    },
  });
  return { sizer, term, room, sent, told, transform: () => term.canvas.style.transform };
}

Deno.test("a terminal shows whole, and never larger than usual", () => {
  const room = { width: 500, height: 800 };

  assertEquals(wholeScale({ width: 1000, height: 800 }, room), 0.5);
  assertEquals(wholeScale({ width: 500, height: 3200 }, room), 0.25);
  assertEquals(wholeScale({ width: 100, height: 100 }, room), 1);
});

Deno.test("a view stays over its terminal, and at the start of one that has room", () => {
  const content = { width: 1000, height: 600 };
  const room = { width: 500, height: 800 };

  assertEquals(viewWithin({ x: 900, y: 40 }, content, room), { x: 500, y: 0 });
  assertEquals(viewWithin({ x: -5, y: -5 }, content, room), { x: 0, y: 0 });
});

Deno.test("a terminal that another device sized shows whole once the daemon says so", () => {
  const { sizer, term, sent, told, transform } = opened();

  sizer.fit(PHONE);
  sizer.replayed(DESKTOP);
  const before = [...told];
  sizer.take(DESKTOP);

  assertEquals(sent, [50, 50], "again once attached, for the daemon to answer");
  assertEquals(before, [], "the shell may be about to take the size sent");
  assertEquals(told, [100]);
  assertEquals(term.cols, 100);
  assertEquals(transform(), "translate(0px, 50px) scale(0.5)");
});

Deno.test("a terminal is away while another device leads it", () => {
  const { sizer } = opened();
  sizer.fit(PHONE);
  sizer.replayed(DESKTOP, true);
  const opening = sizer.isAway();
  sizer.take(DESKTOP);
  const led = sizer.isAway();
  sizer.take(PHONE);

  assertEquals([opening, led, sizer.isAway()], [false, true, false]);
});

Deno.test("a terminal that takes this screen's size shows as usual", () => {
  const { sizer, term, told, transform } = opened();
  sizer.fit(PHONE);
  sizer.replayed(DESKTOP);
  sizer.take(DESKTOP);

  sizer.take(PHONE);

  assertEquals(told, [100, null]);
  assertEquals([term.cols, sizer.scale(), transform()], [50, 1, ""]);
});

Deno.test("a screen that changes size asks before its terminal changes", () => {
  const { sizer, term, told } = opened();
  sizer.fit(PHONE);
  sizer.replayed(PHONE);
  const turned = { cols: 90, rows: 20 };

  sizer.fit(turned);
  const asked = [term.cols, [...told]];
  sizer.take(turned);

  assertEquals(asked, [50, [null]], "no strip until the daemon answers");
  assertEquals([term.cols, told], [90, [null, null]]);
});

Deno.test("a screen that changes size twice before the daemon answers shows no strip", () => {
  const { sizer, told, transform } = opened();
  const [narrow, narrower] = [{ cols: 45, rows: 40 }, { cols: 40, rows: 40 }];
  sizer.fit(PHONE);
  sizer.replayed(PHONE);

  sizer.fit(narrow);
  sizer.fit(narrower);
  sizer.take(narrow);
  const first = [[...told], transform()];
  sizer.take(narrower);

  assertEquals(first, [[null], ""], "the last answer is still to come");
  assertEquals([told, transform()], [[null, null], ""]);
});

Deno.test("a screen that changes size twice still learns that another device leads", () => {
  const { sizer, told } = opened();
  sizer.fit(PHONE);
  sizer.replayed(PHONE);

  sizer.fit({ cols: 45, rows: 40 });
  sizer.fit({ cols: 40, rows: 40 });
  sizer.take(DESKTOP);

  assertEquals(told, [null, 100]);
});

Deno.test("a terminal that just opened keeps its usual size until the daemon answers", () => {
  const { sizer, transform } = opened();
  sizer.fit({ cols: 50, rows: 10 });

  sizer.replayed({ cols: 80, rows: 24 }, true);
  const before = [transform(), sizer.scale()];
  sizer.take(DESKTOP);

  assertEquals(before, ["", 1]);
  assertEquals(transform(), "translate(0px, 50px) scale(0.5)", "another device took it at once");
});

Deno.test("a terminal beside the strip that a zoom takes under it shows its first rows", () => {
  const { sizer, transform } = opened((zoomed) => (
    { top: zoomed ? 50 : 0, width: 500, height: zoomed ? 350 : 400 }
  ));
  sizer.fit({ cols: 50, rows: 20 });
  sizer.replayed(DESKTOP);
  sizer.take(DESKTOP);

  const whole = transform();
  sizer.zoomAt({ x: 100, y: 150 });
  const zoomed = transform();
  sizer.pan(0, -1000);

  assertEquals(whole, "translate(0px, 0px) scale(0.5)");
  assertEquals(zoomed, "translate(-100px, -150px) scale(1)", "the point clicked stays");
  assertEquals(transform(), "translate(-100px, 50px) scale(1)", "under the strip");
});

Deno.test("a terminal follows its box at once, and stays as it is in a box without room", () => {
  const { sizer, room, transform } = opened();
  sizer.fit(PHONE);
  sizer.replayed(DESKTOP);
  sizer.take(DESKTOP);

  Object.assign(room, { width: 250 });
  sizer.follow();
  const narrow = transform();
  // As out of the page.
  Object.assign(room, { top: 0, width: -15, height: 0 });
  sizer.follow();
  sizer.take({ cols: 118, rows: 30 });

  assertEquals(narrow, "translate(0px, 50px) scale(0.25)");
  assertEquals([transform(), sizer.scale()], [narrow, 0.25]);
});

// ghostty-web ends a selection as the document hears the button come up, also over the strip.
Deno.test("the strip keeps presses from the terminal, and lets a release through", () => {
  const listeners = new Map();
  const element = () => ({
    append() {},
    addEventListener: (type, listener) => listeners.set(type, listener),
  });
  Object.assign(globalThis, { document: { createElement: element } });
  sizeNoteFor(() => {});
  const stops = (type) => {
    let stopped = false;
    listeners.get(type)?.({ preventDefault() {}, stopPropagation: () => stopped = true });
    return stopped;
  };

  assertEquals([stops("mousedown"), stops("mouseup")], [true, false]);
});

Deno.test("with a daemon that tells no size, the terminal has the screen's", () => {
  const { sizer, term, sent, told } = opened();

  sizer.fit(PHONE);
  sizer.replayed(null);
  sizer.fit(DESKTOP);

  assertEquals([term.cols, sent, told], [100, [50, 100], [null]]);
});

Deno.test("a zoom keeps the point under the finger, and a drag moves the view to its edge", () => {
  const { sizer, transform } = opened();
  sizer.fit(PHONE);
  sizer.replayed(DESKTOP);
  sizer.take(DESKTOP);

  const whole = sizer.pan(30, 10);
  sizer.zoomAt({ x: 200, y: 250 });
  const zoomed = transform();
  const left = sizer.pan(1000, 40);
  const moved = transform();
  sizer.zoomAt({ x: 0, y: 0 });

  assertEquals(whole, 10, "nothing to move over: the finger scrolls");
  assertEquals(zoomed, "translate(-200px, 50px) scale(1)", "30 rows fit the height");
  assertEquals([left, moved], [40, "translate(-500px, 50px) scale(1)"]);
  assertEquals(transform(), "translate(0px, 50px) scale(0.5)");
});
