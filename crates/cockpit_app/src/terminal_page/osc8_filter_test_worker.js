/// <reference lib="deno.ns" />
// For `osc8_filter_test.js`: the repro of coder/ghostty-web#240 in the bundled ghostty-web, its
// output through the filter, a few bytes per write. Posts each resize it got through, then `done`
// or the error. A hang never ends, so the test runs this in a worker it can stop.
import { loadPageScript } from "../../../cockpit_desktop/src/ui/page_script_testing.js";

const self_ = /** @type {Worker} */ (/** @type {unknown} */ (self));
try {
  const { osc8Filter } = await loadPageScript(
    new URL("./osc8_filter.js", import.meta.url),
    "osc8Filter",
  );
  // Imported by its URL, so that the type check leaves the bundle alone.
  const ghostty = await import(
    new URL("../../assets/ghostty-web/ghostty-web.js", import.meta.url).href
  );
  const instance = await ghostty.Ghostty.load();
  const term = instance.createTerminal(100, 30);
  let output = "";
  for (let line = 0; line < 200; line++) {
    output += `Line ${line} \x1b]8;;https://example.com/item/${line}\x07` +
      `link-${line}-very-long-label-for-wrapping\x1b]8;;\x07 ${"x".repeat(60)}\r\n`;
  }
  const bytes = new TextEncoder().encode(output);
  const filter = osc8Filter();
  const WRITE_BYTES = 97;
  for (let at = 0; at < bytes.length; at += WRITE_BYTES) {
    const kept = filter.filter(bytes.subarray(at, at + WRITE_BYTES));
    if (kept.length > 0) {
      term.write(kept);
    }
  }
  for (const [cols, rows] of [[40, 15], [57, 22], [286, 15], [120, 40]]) {
    term.resize(cols, rows);
    term.update();
    self_.postMessage({ resized: `${cols}x${rows}` });
  }
  self_.postMessage({ done: true });
} catch (error) {
  self_.postMessage({ error: String(error) });
}
