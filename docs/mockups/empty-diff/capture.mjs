// Makes the versions of an empty Diff from the demo app's page, with src/lexer.rs of the parser
// agent shown as if it had no uncommitted change.
// Start the demo with a debug port, then: node capture.mjs <port> <out.json>
import { writeFileSync } from "node:fs";
import { connect } from "./cdp.mjs";

const [, , port, out] = process.argv;
const page = await connect(port);

const value = await page.run(String.raw`
  const wait = (ms) => new Promise((r) => setTimeout(r, ms));
  const clean = (node) => node.outerHTML.replaceAll(/ data-dioxus-id="\d+"/g, "");
  const html = (markup) => {
    const holder = document.createElement("template");
    holder.innerHTML = markup.trim();
    return holder.content.firstElementChild;
  };
  const named = (selector, pattern) =>
    [...document.querySelectorAll(selector)].find((node) => pattern.test(node.title || node.getAttribute("aria-label") || node.textContent.trim()));
  const fileRow = (root, name) =>
    [...root.querySelectorAll(".files-pane .tree-row")].find((row) => row.querySelector(".tree-name-tail")?.textContent === name);

  const agent = [...document.querySelectorAll("*")].find((node) => node.children.length === 0 && node.textContent === "Parser error columns");
  agent.click();
  await wait(600);
  if (!document.querySelector(".files-pane")) {
    named("button", /^Files/).click();
    await wait(800);
  }
  fileRow(document, "lexer.rs").click();
  await wait(1000);
  document.querySelector(".file-view .commit-back")?.click();
  await wait(600);

  named(".file-bar button", /history/i).click();
  await wait(800);
  const logRows = [...document.querySelectorAll(".history-menu .history-row:not(.uncommitted)")].map((row) => {
    const copy = row.cloneNode(true);
    copy.classList.remove("highlighted");
    copy.removeAttribute("role");
    copy.removeAttribute("tabindex");
    return clean(copy);
  });
  [...document.querySelectorAll(".history-menu .history-row")].find((row) => row.textContent.includes("9f8e7d6")).click();
  await wait(1500);
  const bar = document.querySelector(".file-view .commit-bar").cloneNode(true);
  bar.querySelector(".commit-back").remove();
  const commitBar = clean(bar);
  const commitDiff = clean(document.querySelector(".file-view .diff-rows"));
  document.querySelector(".file-view .commit-back").click();
  await wait(1200);

  const app = document.querySelector(".app");
  const check = '<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="12" r="9"></circle><path d="M8.5 12.5l2.5 2.5 4.5-5"></path></svg>';
  const chevron = '<span class="empty-diff-chevron"><svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M9 6l6 6-6 6"></path></svg></span>';
  const rowsOf = (rows, highlighted) =>
    rows.map((row, at) => {
      const node = html(row);
      node.append(html(chevron));
      if (at === highlighted) node.classList.add("highlighted");
      return node.outerHTML;
    }).join("");

  // Each version starts from the page, with lexer.rs out of the changed files.
  const version = (markup) => {
    const copy = app.cloneNode(true);
    fileRow(copy, "lexer.rs")?.remove();
    const changed = [...copy.querySelectorAll(".files-pane .filter-chip")].find((chip) => chip.textContent.startsWith("Changed"));
    if (changed) changed.textContent = "Changed 6";
    const walker = document.createTreeWalker(copy.querySelector(".files-pane"), NodeFilter.SHOW_TEXT);
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      node.textContent = node.textContent.replace("7 changed", "6 changed");
    }
    copy.querySelector(".file-foot").firstElementChild.textContent = "No uncommitted change";
    const body = copy.querySelector(".file-body");
    body.innerHTML = markup;
    return clean(copy);
  };
  const since = '<p class="file-note">Since 9f8e7d6 “Split on every operator”, 5 days ago.</p>';

  return JSON.stringify({
    width: innerWidth,
    height: innerHeight,
    versions: {
      today: version(since + '<p class="file-note">No uncommitted change.</p>'),
      link: version(since + '<p class="file-note">No uncommitted change. <button class="link-button empty-diff-link">Show what 9f8e7d6 changed</button></p>'),
      list: version(
        '<div class="empty-diff">' +
          '<div class="empty-diff-head"><span class="empty-diff-icon">' + check + '</span><div>' +
            '<div class="empty-diff-title">No uncommitted change</div>' +
            '<div class="empty-diff-sub">The file is as its last commit left it, 5 days ago. Pick a commit to see what it changed.</div>' +
          '</div></div>' +
          '<div class="empty-diff-label">Commits that changed the file</div>' +
          '<div class="empty-diff-commits">' + rowsOf(logRows, 0) + '</div>' +
        '</div>'),
      shown: version(
        '<div class="empty-diff">' +
          '<p class="empty-diff-line"><span class="empty-diff-icon">' + check + '</span>No uncommitted change. Below is the last commit that changed the file.</p>' +
          '<div class="empty-diff-card">' + commitBar +
            '<p class="empty-diff-body">Adds % and ^ to the separators, so that "a%b" gives three tokens.</p>' +
            commitDiff +
          '</div>' +
          '<div class="empty-diff-label">Older commits</div>' +
          '<div class="empty-diff-commits">' + rowsOf(logRows.slice(1), -1) + '</div>' +
        '</div>'),
    },
  });
`);
page.close();
writeFileSync(out, value);
const parsed = JSON.parse(value);
console.log("window", parsed.width, "x", parsed.height, Object.entries(parsed.versions).map(([key, markup]) => key + " " + markup.length).join(", "));
