/// <reference lib="deno.ns" />
import { assertEquals, loadPageScript } from "../../../cockpit_app/page_scripts/testing.js";

const { matchesIn, stopsOf, firstBelow, placed, nearView, sameRange } = await loadPageScript(
  new URL("./find_stops.js", import.meta.url),
  "matchesIn",
  "stopsOf",
  "firstBelow",
  "placed",
  "nearView",
  "sameRange",
);

// Stop `index` on a row of its own, 10 px high, from the page's top at 0.
const row = (index) => ({ top: 10 * index, bottom: 10 * index + 8, width: 6, height: 8 });
// What a stop in a chat entry that skips its rendering measures.
const empty = { top: 0, bottom: 0, width: 0, height: 0 };

Deno.test("the matches near the view are found past the count's cap", () => {
  // 15,000 matches, one per row, and a view on rows 12,000 to 12,100.
  const matches = matchesIn("ab ".repeat(15_000), /a/gu);
  const { stops, capped } = stopsOf(matches.starts.length, [], 10_000);

  assertEquals(matches.starts.length, 15_000);
  assertEquals([stops.length, capped], [10_000, true]);
  assertEquals(nearView(matches.starts.length, row, 120_000, 121_000, 0, 300), [12_000, 12_100]);
});

Deno.test("a match's start and end are where the text has it", () => {
  assertEquals(matchesIn("Alpha beta ALPHA", /alpha/giu), { starts: [0, 11], ends: [5, 16] });
  assertEquals(matchesIn("beta", /alpha/gu), { starts: [], ends: [] });
});

Deno.test("a closed fold's chip stands for its matches in its place, up to the cap", () => {
  const chips = [{ chip: "fold", before: 2, count: 3 }];
  const all = [
    { match: 0 },
    { match: 1 },
    { chip: "fold", index: 0 },
    { chip: "fold", index: 1 },
    { chip: "fold", index: 2 },
    { match: 2 },
  ];

  assertEquals(stopsOf(3, chips, 10), { stops: all, capped: false });
  assertEquals(stopsOf(3, chips, 6), { stops: all, capped: false });
  assertEquals(stopsOf(3, chips, 4), { stops: all.slice(0, 4), capped: true });
  assertEquals(stopsOf(0, [], 4), { stops: [], capped: false });
});

Deno.test("a stop in an entry that skips its rendering is where its entry is", () => {
  const entry = { top: 900, bottom: 980, width: 600, height: 80 };

  assertEquals(placed(row(3), [entry]), row(3));
  assertEquals(placed(empty, [empty, entry, row(0)]), entry);
  assertEquals(placed(empty, [empty]), empty);
});

Deno.test("the find starts from the first stop below the view's top, past skipped entries", () => {
  // Stops 0 to 4 are above the view, 5 to 9 in it, and 10 to 19 in an entry below it that skips its
  // rendering.
  const own = (index) => index < 5 ? row(index - 50) : index < 10 ? row(index + 10) : empty;
  const entry = { top: 2_000, bottom: 2_400, width: 600, height: 400 };
  const place = (index) => placed(own(index), [entry]);

  assertEquals(firstBelow(20, place, 100), 5);
  assertEquals(firstBelow(20, place, 3_000), 20);
  assertEquals(firstBelow(0, place, 100), 0);
});

Deno.test("the stops near the view are those within the margin, the shown ones first", () => {
  // A view on rows 100 to 110.
  assertEquals(nearView(10_000, row, 1_000, 1_100, 100, 300), [90, 120]);
  // More rows in the view than the cap: the first ones.
  assertEquals(nearView(10_000, row, 1_000, 5_000, 1_000, 300), [100, 400]);
  // More near the view than the cap: as many above as below.
  assertEquals(nearView(10_000, row, 1_000, 2_000, 2_000, 300), [0, 300]);
  // Fewer above than half the room: the rest below.
  assertEquals(nearView(10_000, row, 100, 1_100, 2_000, 300), [0, 300]);
  assertEquals(nearView(10_000, row, 99_800, 100_800, 2_000, 300), [9_780, 10_000]);
  assertEquals(nearView(0, row, 0, 100, 100, 300), [0, 0]);
  assertEquals(nearView(5, row, -1_000, -500, 100, 300), [0, 0]);
  assertEquals(nearView(5, row, 1_000, 2_000, 100, 300), [5, 5]);
});

Deno.test("the window measures few stops", () => {
  let measured = 0;
  const counted = (index) => {
    measured += 1;
    return row(index);
  };

  nearView(10_000, counted, 1_000, 1_100, 100, 300);

  assertEquals(measured < 80, true);
});

Deno.test("two ranges are the same when their ends are", () => {
  const node = {};
  const other = {};
  const range = (start, end, startContainer = node) => ({
    startContainer,
    startOffset: start,
    endContainer: node,
    endOffset: end,
  });

  assertEquals(sameRange(range(1, 4), range(1, 4)), true);
  assertEquals(sameRange(range(1, 4), range(1, 5)), false);
  assertEquals(sameRange(range(1, 4), range(2, 4)), false);
  assertEquals(sameRange(range(1, 4), range(1, 4, other)), false);
});
