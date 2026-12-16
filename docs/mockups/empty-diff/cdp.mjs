// A connection to the demo's page over its debug port: `run(expression)` evaluates page code
// (await allowed) and returns its JSON value; `shot(file, clip)` saves a screenshot.
import { writeFileSync } from "node:fs";

export async function connect(port) {
  const pages = await (await fetch(`http://127.0.0.1:${port}/json`)).json();
  const ws = new WebSocket(pages.find((p) => p.type === "page").webSocketDebuggerUrl);
  await new Promise((r) => ws.addEventListener("open", r));
  let id = 0;
  const send = (method, params) =>
    new Promise((res) => {
      const i = ++id;
      ws.addEventListener("message", function h(e) {
        const m = JSON.parse(e.data);
        if (m.id === i) {
          ws.removeEventListener("message", h);
          res(m);
        }
      });
      ws.send(JSON.stringify({ id: i, method, params }));
    });
  const run = async (expression) => {
    const r = await send("Runtime.evaluate", { expression: `(async () => { ${expression} })()`, awaitPromise: true, returnByValue: true });
    if (r.result.exceptionDetails) throw new Error(r.result.exceptionDetails.exception?.description ?? JSON.stringify(r.result.exceptionDetails));
    return r.result.result.value;
  };
  const shot = async (file, clip) => {
    const s = await send("Page.captureScreenshot", clip ? { format: "png", clip: { ...clip, scale: 1 } } : { format: "png" });
    writeFileSync(file, Buffer.from(s.result.data, "base64"));
  };
  return { send, run, shot, close: () => ws.close() };
}
