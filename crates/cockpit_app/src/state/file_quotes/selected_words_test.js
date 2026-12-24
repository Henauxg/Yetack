/// <reference lib="deno.ns" />
import {
  assertEquals,
  loadPageScript,
} from "../../../../cockpit_desktop/src/ui/page_script_testing.js";

const { selectedWords } = await loadPageScript(
  new URL("./selected_words.js", import.meta.url),
  "selectedWords",
);

const ROWS = [
  { line: 7, text: "let tide = 1;" },
  { line: null, text: "let old = 2;" },
  { line: 8, text: "" },
  { line: 9, text: "let port = 3;" },
];

Deno.test("a part of one line keeps where it starts and ends", () => {
  assertEquals(selectedWords(ROWS.slice(0, 1), 4, 8), {
    first: 7,
    last: 7,
    start: 4,
    end: 8,
    text: "tide",
  });
});

Deno.test("several lines leave out the removed ones", () => {
  assertEquals(selectedWords(ROWS, 4, 8), {
    first: 7,
    last: 9,
    start: 4,
    end: 8,
    text: "tide = 1;\n\nlet port",
  });
});

Deno.test("a line the selection only touches is left out", () => {
  assertEquals(selectedWords([ROWS[0], ROWS[3]], 0, 0).last, 7);
  assertEquals(selectedWords([ROWS[0], ROWS[3]], ROWS[0].text.length, 3).first, 9);
});

Deno.test("removed lines and blanks alone are no words of the file", () => {
  assertEquals(selectedWords(ROWS.slice(1, 2), 0, 5), null);
  assertEquals(selectedWords(ROWS.slice(2, 3), 0, 0), null);
});
