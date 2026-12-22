/// <reference lib="deno.ns" />
import {
  assertEquals,
  loadPageScript,
} from "../../../cockpit_desktop/src/ui/page_script_testing.js";

const { osc8Filter } = await loadPageScript(
  new URL("./osc8_filter.js", import.meta.url),
  "osc8Filter",
);
const encoder = new TextEncoder();
const decoder = new TextDecoder();

const LINK = "see \x1b]8;;https://example.test/guide\x07the guide\x1b]8;;\x07 now";
const LINK_ST = "\x1b]8;id=note-1;https://example.test/a?b=c\x1b\\a note\x1b]8;;\x1b\\.";
// Each unit of a marker's start, cut anywhere, and characters of several UTF-8 bytes, 0x9D
// among them (U+275D is E2 9D 9D).
const MIXED = "❝ \x1b]8;;https://example.test/é\x07café 日本\x1b]8;;\x1b\\" +
  " \x1b[1mbold\x1b[0m \x1b]0;a title\x07\u{1f49d}\r\n";
const MIXED_OUT = "❝ café 日本 \x1b[1mbold\x1b[0m \x1b]0;a title\x07\u{1f49d}\r\n";

// Writes `writes` through one filter, as strings, and as bytes decoded at the end.
function run(writes) {
  const text = osc8Filter();
  const bytes = osc8Filter();
  const outText = writes.map((write) => text.filter(write));
  const outBytes = writes.map((write) => bytes.filter(encoder.encode(write)));
  for (const out of outText) {
    assertEquals(typeof out, "string");
  }
  for (const out of outBytes) {
    assertEquals(out instanceof Uint8Array, true);
  }
  const joined = outText.join("");
  const total = outBytes.reduce((sum, out) => sum + out.length, 0);
  const all = new Uint8Array(total);
  let at = 0;
  for (const out of outBytes) {
    all.set(out, at);
    at += out.length;
  }
  assertEquals(decoder.decode(all), joined);
  return joined;
}

Deno.test("a link ended by BEL keeps its text", () => {
  assertEquals(run([LINK]), "see the guide now");
});

Deno.test("a link ended by ESC \\ keeps its text", () => {
  assertEquals(run([LINK_ST]), "a note.");
});

Deno.test("a link cut anywhere between two writes keeps its text", () => {
  for (const [input, output] of [[LINK, "see the guide now"], [LINK_ST, "a note."]]) {
    for (let cut = 0; cut <= input.length; cut++) {
      assertEquals(run([input.slice(0, cut), input.slice(cut)]), output, `cut at ${cut}`);
    }
  }
});

Deno.test("UTF-8 output cut at every byte between two writes keeps each byte", () => {
  const input = encoder.encode(MIXED);
  const expected = encoder.encode(MIXED_OUT);
  for (let cut = 0; cut <= input.length; cut++) {
    const filter = osc8Filter();
    const first = filter.filter(input.subarray(0, cut));
    const second = filter.filter(input.subarray(cut));
    assertEquals([...first, ...second], [...expected], `cut at ${cut}`);
  }
});

Deno.test("output one unit per write keeps its text", () => {
  assertEquals(run([...MIXED]), MIXED_OUT);
  const filter = osc8Filter();
  const out = [...encoder.encode(MIXED)].flatMap((byte) => [...filter.filter(Uint8Array.of(byte))]);
  assertEquals(out, [...encoder.encode(MIXED_OUT)]);
});

Deno.test("other OSC sequences and escapes stay", () => {
  const others = [
    "\x1b]0;a title\x07",
    "\x1b]2;a title\x1b\\",
    "\x1b]52;c;aGVsbG8=\x07",
    "\x1b]133;A\x07prompt$ \x1b]133;B\x07",
    "\x1b]80;not a link\x07",
    "\x1b]8\x07",
    "\x1b[31mred\x1b[0m\x1b\x1b[2J\x1bP+q544e\x1b\\",
  ];
  for (const other of others) {
    assertEquals(run([other]), other);
    for (let cut = 0; cut <= other.length; cut++) {
      assertEquals(run([other.slice(0, cut), other.slice(cut)]), other, `cut at ${cut}`);
    }
  }
});

Deno.test("plain and UTF-8 output comes back as it went in", () => {
  const filter = osc8Filter();
  const text = "plain text, café, 日本語, ❝❞ \u{1f49d}\r\n";
  assertEquals(filter.filter(text), text);
  const bytes = encoder.encode(text);
  assertEquals(bytes.includes(0x9d), true);
  assertEquals(filter.filter(bytes), bytes);
  assertEquals(filter.filter(""), "");
  assertEquals(filter.filter(new Uint8Array()).length, 0);
});

Deno.test("a link that never ends drops the output until its end comes", () => {
  const filter = osc8Filter();
  assertEquals(filter.filter("before \x1b]8;;https://example.test/"), "before ");
  const chunk = "x".repeat(64 * 1024);
  for (let count = 0; count < 16; count++) {
    assertEquals(filter.filter(chunk), "");
    assertEquals(filter.filter(encoder.encode(chunk)).length, 0);
  }
  assertEquals(filter.filter("\x07after"), "after");
});

Deno.test("another escape, CAN or SUB ends a link, as in the terminal's parser", () => {
  assertEquals(run(["\x1b]8;;https://example.test/\x1b[31mred"]), "\x1b[31mred");
  assertEquals(run(["\x1b]8;;https://example.test/\x1b]8;;https://example.test/\x07a"]), "a");
  assertEquals(run(["\x1b]8;;https://example.test/\x18text"]), "text");
  assertEquals(run(["\x1b]8;;https://example.test/\x1atext"]), "text");
});

Deno.test("a reset forgets a link and the start of one", () => {
  const filter = osc8Filter();
  assertEquals(filter.filter("\x1b]8;;https://example.test/"), "");
  filter.reset();
  assertEquals(filter.filter("text"), "text");
  assertEquals(filter.filter("more\x1b]"), "more");
  filter.reset();
  assertEquals(filter.filter("8;;plain"), "8;;plain");
  assertEquals(filter.filter("a\x1b"), "a");
  assertEquals(filter.filter("[1mb"), "\x1b[1mb");
});

// How long the bundled ghostty-web gets for the repro, which takes well under a second.
const REPRO_TIMEOUT_MS = 10_000;

Deno.test("ghostty-web resizes a screen of links through the filter (coder/ghostty-web#240)", async () => {
  const worker = new Worker(new URL("./osc8_filter_test_worker.js", import.meta.url).href, {
    type: "module",
  });
  const resized = [];
  let timer;
  try {
    const result = await new Promise((resolve) => {
      timer = setTimeout(() => resolve({ timeout: true }), REPRO_TIMEOUT_MS);
      worker.onmessage = ({ data }) => {
        if (data.resized) {
          resized.push(data.resized);
        } else {
          resolve(data);
        }
      };
      worker.onerror = (event) => {
        event.preventDefault();
        resolve({ error: event.message });
      };
    });
    assertEquals(result, { done: true }, `resized to ${resized.join(", ") || "nothing"}`);
    assertEquals(resized, ["40x15", "57x22", "286x15", "120x40"]);
  } finally {
    clearTimeout(timer);
    worker.terminate();
  }
});
