/// <reference lib="deno.ns" />
import {
  assertEquals,
  loadPageScript,
} from "../../../cockpit_desktop/src/ui/page_script_testing.js";

const {
  typedChange,
  isPasted,
  runsAtOnce,
  controlOf,
  CTRL_OFF,
  ctrlTapped,
  ctrlUsed,
  outputStep,
  restPlan,
  restartWait,
  commandWait,
  isConcealed,
} = await loadPageScript(
  new URL("./terminal_keys.js", import.meta.url),
  "typedChange",
  "isPasted",
  "runsAtOnce",
  "controlOf",
  "CTRL_OFF",
  "ctrlTapped",
  "ctrlUsed",
  "outputStep",
  "restPlan",
  "restartWait",
  "commandWait",
  "isConcealed",
);

const START = "\n".repeat(8);
const change = (before, after) => typedChange(START + before, START + after, START.length);

// The line a shell shows after the changes from each text of the field to the next.
function shellLine(fields) {
  let line = [];
  fields.reduce((before, after) => {
    const { erased, text } = change(before, after);
    line = [...line.slice(0, line.length - erased), ...text];
    return after;
  }, "");
  return line.join("");
}

Deno.test("a composed word reaches the shell letter by letter, once", () => {
  assertEquals(change("ca", "car"), { erased: 0, text: "r", elsewhere: false });
  assertEquals(shellLine(["c", "ca", "car", "carg", "cargo", "cargo "]), "cargo ");
});

Deno.test("a corrected word takes the place of the one typed", () => {
  assertEquals(change("git stauts", "git status "), { erased: 3, text: "tus ", elsewhere: false });
  assertEquals(shellLine(["teh", "the ", "the cat", "a"]), "a");
});

Deno.test("a letter typed inside the line keeps what follows it", () => {
  assertEquals(shellLine(["git stat", "git -v stat", "git stat"]), "git stat");
});

Deno.test("a character of two units is erased and typed whole", () => {
  assertEquals(change("a\u{1f600}", "a").erased, 1);
  assertEquals(change("a\u{1f600}", "a\u{1f601}"), {
    erased: 1,
    text: "\u{1f601}",
    elsewhere: false,
  });
  // Both end with the same low half.
  assertEquals(change("\u{1f600}", "\u{1fa00}").text, "\u{1fa00}");
});

Deno.test("the keyboard's backspace on an empty line erases one character", () => {
  assertEquals(typedChange(START, START.slice(1), START.length), {
    erased: 1,
    text: "",
    elsewhere: false,
  });
});

// The field with the caret moved `back` units from its end, and `text` typed there.
const typedBack = (line, back, text) => {
  const field = START + line;
  const at = field.length - back;
  return typedChange(field, field.slice(0, at) + text + field.slice(at), START.length);
};

Deno.test("no line end of the field reaches the shell, wherever the caret is", () => {
  const line = "rm -rf /tmp/x";
  for (let back = line.length + 1; back <= line.length + START.length; back++) {
    assertEquals(typedBack(line, back, "a"), { erased: 0, text: "a", elsewhere: true }, `${back}`);
    assertEquals(typedBack(line, back, "ab "), { erased: 0, text: "ab ", elsewhere: true });
  }
  for (let back = 1; back <= START.length; back++) {
    assertEquals(typedBack("", back, "l"), { erased: 0, text: "l", elsewhere: true }, `${back}`);
  }
});

Deno.test("Enter with the caret elsewhere sends Enter alone", () => {
  for (const back of [2, 5, 7]) {
    assertEquals(typedBack("abcde", back, "\n"), { erased: 0, text: "\n", elsewhere: true });
  }
});

Deno.test("a backspace among the field's line ends erases one character", () => {
  const field = START + "abc";
  const after = field.slice(0, 4) + field.slice(5);
  assertEquals(typedChange(field, after, START.length), { erased: 1, text: "", elsewhere: true });
});

Deno.test("a letter typed inside a pasted text pastes none of it again", () => {
  assertEquals(typedBack("make\nrm x\nls", 9, "e"), { erased: 0, text: "e", elsewhere: true });
});

Deno.test("only text with a line end among other text is a paste", () => {
  const pasted = (text) => isPasted(text, 0);
  assertEquals(["\n", "cargo test ", "ls\n", "a\nb"].map(pasted), [false, false, true, true]);
  assertEquals(isPasted("tus\n", 3), false, "a word corrected as Enter ends it");
  assertEquals(isPasted("tus\nls\n", 3), true);
});

Deno.test("a paste with a line end runs at once in a shell without bracketed paste", () => {
  assertEquals(["ls", "make\nmake install", "ls\n"].map((text) => runsAtOnce(text, false)), [
    false,
    true,
    true,
  ]);
  assertEquals(runsAtOnce("make\nmake install", true), false);
});

Deno.test("Ctrl gives a key its control character", () => {
  assertEquals(["c", "C", "[", "_", " ", "/"].map(controlOf), [
    "\x03",
    "\x03",
    "\x1b",
    "\x1f",
    "\0",
    "\x1f",
  ]);
  assertEquals(["é", "1", "ab"].map(controlOf), ["é", "1", "ab"]);
});

Deno.test("Ctrl holds for one key, or after a double tap until the next tap", () => {
  const once = ctrlTapped(CTRL_OFF, 1000);
  const held = ctrlTapped(once, 1200);

  assertEquals([once.state, ctrlUsed(once).state], ["once", "off"]);
  assertEquals([held.state, ctrlUsed(held).state], ["held", "held"]);
  assertEquals(ctrlTapped(held, 1300).state, "off");
  assertEquals(ctrlTapped(once, 2000).state, "off", "a second tap, later, lets it go");
});

Deno.test("output is written once, from the first byte the terminal lacks", () => {
  assertEquals(outputStep(10, 10, 5), { does: "write", from: 0 });
  assertEquals(outputStep(10, 7, 5), { does: "write", from: 3 });
  assertEquals(outputStep(10, 5, 5).does, "nothing");
  assertEquals(outputStep(10, 11, 5).does, "lost");
  assertEquals(outputStep(10, 11, 0).does, "lost", "the mark of dropped output");
  assertEquals(outputStep(10, 10, 0).does, "nothing");
});

// Restarts a terminal whose output never rests and has a gap every 10 ms, for `duration` ms.
function floodRestarts(duration) {
  const restarts = [];
  let lostAt = 0;
  let plan = restPlan(restarts, 0);
  for (let now = 0; now < duration; now += 10) {
    // The next output comes in 10 ms: only a shorter wait ends before it.
    if (restartWait(plan, lostAt, now) < 10) {
      restarts.push(now);
      lostAt = now + 10;
      plan = restPlan(restarts, lostAt);
    }
  }
  return restarts;
}

Deno.test("a flood with gaps restarts a terminal a few times, then waits for its end", () => {
  assertEquals(floodRestarts(60_000).length, 3);
});

Deno.test("a terminal behind restarts once the output rests, or after a second", () => {
  const plan = restPlan([], 0);
  assertEquals(restartWait(plan, 0, 0), 250);
  assertEquals(restartWait(plan, 0, 900), 100);
  assertEquals(restartWait(plan, 0, 1500), 0);
  const after = restPlan([1000, 2000, 3000], 4000);
  assertEquals(restartWait(after, 4000, 60_000), 2000, "it rests longer after a few restarts");
  assertEquals(restPlan([1000, 2000, 3000], 14_000), plan, "old restarts count no more");
});

Deno.test("an output that could not be drawn three times is asked for by the user alone", () => {
  assertEquals(restPlan([], 0, 2), restPlan([], 0));
  assertEquals(restartWait(restPlan([], 60_000, 3), 0, 60_000), Infinity);
});

Deno.test("a command waits for a shell's prompt, or for a while without one", () => {
  assertEquals(commandWait(true, 0), 0);
  assertEquals([0, 3000, 9000].map((rested) => commandWait(false, rested)), [5000, 2000, 0]);
});

Deno.test("a character without a color of its own to stand out in is concealed", () => {
  const cell = (color, behind, invisible = 0) => ({
    getFgColor: () => color,
    getBgColor: () => behind,
    isInvisible: () => invisible,
  });
  const shown = cell(0xd6d6d6, 0);
  assertEquals(isConcealed([shown, shown], 0x111111), false);
  for (const hidden of [cell(0xd6d6d6, 0, 1), cell(0x222222, 0x222222), cell(0x111111, 0)]) {
    assertEquals(isConcealed([shown, hidden], 0x111111), true);
  }
});
