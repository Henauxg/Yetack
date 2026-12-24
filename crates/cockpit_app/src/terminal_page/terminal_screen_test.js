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
// and returns what reaches the daemon. As ghostty-web, the terminal emits its first answer in the
// write and holds the next one.
function replayed(output, sizes, fresh) {
  const sent = [];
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
    sendSize: ({ cols, rows }) => sent.push(["size", cols, rows]),
  };
  const type = (data) => sent.push(["type", data]);
  tellAnswersApart(term, type, (data) => {
    if (!entry.replaying.on || entry.replaying.answers) entry.sendAnswer(data);
  });
  // The fake reads text where ghostty-web reads bytes: a string has no `subarray`.
  const data = { length: output.length, subarray: (from, to) => output.slice(from, to) };
  replay(entry, 0, data, sizes, fresh);
  return { sent, size: [term.cols, term.rows], replaying: entry.replaying };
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

// The daemon would give the shell the other client's size once the user types here.
Deno.test("a screen written at another client's size tells the daemon its own", () => {
  const { sent, size } = replayed(QUERY, at(120, 40), false);

  assertEquals(sent, [["size", 60, 30]]);
  assertEquals(size, [60, 30]);
});
