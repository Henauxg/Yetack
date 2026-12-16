// Writes mockup.html from capture.mjs's versions, with the app's style.css inline. A version shows
// alone with its key after # in the address; the bar at the bottom switches.
// node build.mjs <style.css> <captured.json> <out.html>
import { readFileSync, writeFileSync } from "node:fs";

const [, , cssPath, capturedPath, outPath] = process.argv;
const css = readFileSync(cssPath, "utf8");
const captured = JSON.parse(readFileSync(capturedPath, "utf8"));
const labels = [
  ["today", "Today"],
  ["link", "The link alone"],
  ["list", "A: the commits that changed the file"],
  ["shown", "B: the last change, shown right away"],
];

const html = `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>Yetack mockup: an empty Diff</title>
<style>
${css}
</style>
<style>
/* The mockup's own: the window's size, and the bar that switches versions. */
html, body { width: ${captured.width}px; height: ${captured.height}px; overflow: hidden; }
*, *::before, *::after { animation: none !important; transition: none !important; }
.mockup-switch { position: fixed; bottom: 6px; left: 50%; transform: translateX(-50%); z-index: 1000; display: flex; gap: 4px; padding: 4px; border-radius: 10px; background: rgba(20, 20, 20, 0.92); border: 1px solid var(--line-control); font: 12px var(--sans); }
.mockup-switch button { padding: 4px 10px; border-radius: 6px; border: 0; background: transparent; color: var(--muted); cursor: pointer; }
.mockup-switch button.on { background: var(--line-divider); color: var(--text); }
.mockup-version { display: none; }
.mockup-version.shown { display: contents; }

/* What the versions add to the file view. */
.empty-diff-link { font-family: var(--sans); }
.empty-diff { display: flex; flex-direction: column; gap: 10px; padding: 12px; font-family: var(--sans); }
.empty-diff .diff-rows { font-family: var(--mono); }
.empty-diff-head { display: flex; align-items: flex-start; gap: 10px; padding: 12px 14px; border: 1px solid var(--line); border-radius: 8px; background: var(--well); }
.empty-diff-icon { flex: none; display: inline-flex; color: var(--green); }
.empty-diff-title { font-size: 13.5px; font-weight: 600; color: var(--text-soft); }
.empty-diff-sub { margin-top: 3px; font-size: 12.5px; color: var(--dim); }
.empty-diff-label { margin-top: 6px; padding: 0 8px; font-size: 11px; letter-spacing: 0.04em; text-transform: uppercase; color: var(--dim); }
.empty-diff-commits { display: flex; flex-direction: column; gap: 1px; margin-top: -4px; }
.empty-diff-commits .history-row { cursor: pointer; }
.empty-diff-commits .history-row:hover { background: var(--selected); }
.empty-diff-chevron { flex: none; display: inline-flex; color: var(--faint); }
.empty-diff-line { display: flex; align-items: center; gap: 8px; margin: 0; font-size: 13px; color: var(--text-soft); }
.empty-diff-card { overflow: hidden; border: 1px solid var(--line); border-radius: 8px; }
.empty-diff-body { margin: 0; padding: 8px 12px; border-bottom: 1px solid var(--line); font-size: 12.5px; color: var(--muted); }
</style>
</head>
<body>
<div class="mockup-switch">
${labels.map(([key, label]) => `  <button data-key="${key}">${label}</button>`).join("\n")}
</div>
${labels.map(([key]) => `<div class="mockup-version" data-key="${key}">${captured.versions[key]}</div>`).join("\n")}
<script>
const show = (key) => {
  for (const node of document.querySelectorAll(".mockup-version")) node.classList.toggle("shown", node.dataset.key === key);
  for (const node of document.querySelectorAll(".mockup-switch button")) node.classList.toggle("on", node.dataset.key === key);
};
document.querySelector(".mockup-switch").addEventListener("click", (event) => {
  const key = event.target.dataset?.key;
  if (key) location.hash = key;
});
addEventListener("hashchange", () => show(location.hash.slice(1) || "today"));
show(location.hash.slice(1) || "today");
</script>
</body>
</html>
`;
writeFileSync(outPath, html);
console.log("wrote", outPath, html.length, "bytes");
