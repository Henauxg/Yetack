/// <reference lib="deno.ns" />
import { assertEquals, loadPageScript } from "../../../cockpit_app/page_scripts/testing.js";

// The script puts its listeners on a page that has none yet: this one has them.
Object.assign(globalThis, { window: { yetackTooltips: true } });
const { showDelay } = await loadPageScript(new URL("./tooltip.js", import.meta.url), "showDelay");

const button = { closest: () => null };
const treeRow = { closest: (selector) => selector === ".tree-row" ? treeRow : null };

Deno.test("a tooltip right after another one shows at once", () => {
  assertEquals([showDelay(button, 1000), showDelay(button, 10)], [500, 0]);
});

Deno.test("each row of the file tree waits, right after another row's tooltip too", () => {
  assertEquals([showDelay(treeRow, 1000), showDelay(treeRow, 10)], [500, 500]);
});
