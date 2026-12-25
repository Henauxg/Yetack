/// <reference lib="deno.ns" />
import {
  assertEquals,
  loadPageScript,
} from "../../../cockpit_desktop/src/ui/page_script_testing.js";

const { replay, tellAnswersApart } = await loadPageScript(
  new URL("./terminal_screen.js", import.meta.url),
  "replay",
  "tellAnswersApart",
);

// A terminal that answers a query in its output as ghostty-web does, before `write` returns.
function fakeTerminal() {
  let emit = (_data) => {};
  return {
    onData: (listener) => {
      emit = listener;
    },
    write(data) {
      if (data === "broken") {
        throw new Error("a write failed");
      }
      if (data.includes("\x1b[6n")) {
        emit("\x1b[1;3R");
      }
    },
    press: (key) => emit(key),
  };
}

Deno.test("the answers to the shell's queries are told from the keys typed", () => {
  const term = fakeTerminal();
  const sent = [];
  const type = (data) => sent.push(["type", data]);
  const answer = (data) => sent.push(["answer", data]);
  tellAnswersApart(term, type, answer);

  term.press("l");
  term.write("$ \x1b[6n");
  term.press("s");
  term.write("$ ");

  assertEquals(sent, [["type", "l"], ["answer", "\x1b[1;3R"], ["type", "s"]]);
});

Deno.test("keys typed after a write that failed are still keys", () => {
  const term = fakeTerminal();
  const sent = [];
  const type = (data) => sent.push(["type", data]);
  const answer = (data) => sent.push(["answer", data]);
  tellAnswersApart(term, type, answer);

  let failed = false;
  try {
    term.write("broken");
  } catch {
    failed = true;
  }
  term.press("l");

  assertEquals([failed, sent], [true, [["type", "l"]]]);
});

// Replays `output`, written at `sizes`, in a terminal of 60 by 30 wired as the apps wire theirs,
// from a daemon that `tells` the sizes to come. Returns what reaches the daemon and the terminal's
// size. As ghostty-web, the terminal emits its first answer in the
// write and holds the next one.
function replayed(output, sizes, fresh, tells = true) {
  const sent = [];
  const kept = [];
  const held = ["\x1b[0n"];
  const term = Object.assign(fakeTerminal(), {
    cols: 60,
    rows: 30,
    resize(cols, rows) {
      Object.assign(term, { cols, rows });
    },
    wasmTerm: { readResponse: () => held.shift() ?? null },
  });
  const entry = {
    term,
    replaying: { on: false, answers: false },
    hyperlinks: { reset() {} },
    sendAnswer: (data) => sent.push(["answer", data]),
    sizer: { replayed: (size) => kept.push(size) },
  };
  const type = (data) => sent.push(["type", data]);
  tellAnswersApart(term, type, (data) => {
    if (!entry.replaying.on || entry.replaying.answers) entry.sendAnswer(data);
  });
  // The fake reads text where ghostty-web reads bytes: a string has no `subarray`.
  const data = { length: output.length, subarray: (from, to) => output.slice(from, to) };
  replay(entry, 0, data, sizes, fresh, tells);
  return { sent, kept, size: [term.cols, term.rows], replaying: entry.replaying };
}

const QUERY = "$ \x1b[6n";
const at = (cols, rows) => [{ offset: 0, size: { cols, rows } }];

// Windows' pseudo console holds a new shell until it learns where the cursor is.
Deno.test("the first screen of a new terminal answers the queries in it, and types nothing", () => {
  const { sent, replaying } = replayed(QUERY, at(60, 30), true);

  assertEquals(sent, [["answer", "\x1b[1;3R"], ["answer", "\x1b[0n"]]);
  assertEquals(replaying, { on: false, answers: false });
});

Deno.test("a screen shown again leaves its old queries unanswered", () => {
  const { sent } = replayed(QUERY, at(60, 30), false);

  assertEquals(sent, []);
});

Deno.test("a screen written at another device's size keeps it", () => {
  const { size, kept } = replayed(QUERY, at(120, 40), false);

  assertEquals(size, [120, 40]);
  assertEquals(kept, [{ cols: 120, rows: 40 }]);
});

// Nothing would say when that size changes.
Deno.test("a screen from a daemon that tells no size later has the pane's", () => {
  const { size, kept } = replayed(QUERY, at(120, 40), false, false);

  assertEquals(size, [60, 30]);
  assertEquals(kept, [null]);
});
