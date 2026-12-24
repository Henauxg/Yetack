window.yetackPerf = true;
let last = performance.now();
// A hidden page draws no frame: the first one after it is no long frame.
const shown = () => {
  last = performance.now();
};
document.addEventListener("visibilitychange", shown);
function frame(now) {
  if (!window.yetackPerf) {
    document.removeEventListener("visibilitychange", shown);
    return;
  }
  const gap = now - last;
  last = now;
  if (gap > 120 && !document.hidden) dioxus.send(gap);
  requestAnimationFrame(frame);
}
requestAnimationFrame(frame);
await new Promise(() => {});
