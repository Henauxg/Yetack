// Screenshots each version's file view from mockup.html, in a headless Chromium browser.
// node shoot.mjs <browser executable> <mockup.html> <out folder>
import { spawn } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { connect } from "./cdp.mjs";

const [, , browser, mockup, outDir] = process.argv;
const port = 9400 + Math.floor(Math.random() * 400);
const profile = mkdtempSync(join(tmpdir(), "mockup-shoot-"));
const child = spawn(browser, ["--headless=new", "--disable-gpu", "--hide-scrollbars", `--remote-debugging-port=${port}`, `--user-data-dir=${profile}`, "about:blank"], { stdio: "ignore" });
const wait = (ms) => new Promise((r) => setTimeout(r, ms));

try {
  let page;
  for (let tries = 0; !page; tries++) {
    await wait(300);
    page = await connect(port).catch((error) => (tries > 40 ? Promise.reject(error) : undefined));
  }
  await page.send("Emulation.setDeviceMetricsOverride", { width: 1904, height: 993, deviceScaleFactor: 1, mobile: false });
  const url = pathToFileURL(resolve(mockup)).href;
  for (const key of ["today", "link", "list", "shown"]) {
    await page.send("Page.navigate", { url: `${url}#${key}` });
    await wait(800);
    const box = await page.run(`
      const view = document.querySelector(".mockup-version.shown .file-view").getBoundingClientRect();
      const body = document.querySelector(".mockup-version.shown .file-body");
      const bottom = Math.max(...[...body.querySelectorAll("*")].map((node) => node.getBoundingClientRect().bottom));
      return { x: view.x, y: view.y, width: view.width, height: Math.max(300, bottom - view.y + 24) };
    `);
    await page.shot(join(outDir, `${key}.png`), box);
    console.log("shot", key);
  }
  page.close();
} finally {
  child.kill();
  await wait(500);
  rmSync(profile, { recursive: true, force: true, maxRetries: 5 });
}
