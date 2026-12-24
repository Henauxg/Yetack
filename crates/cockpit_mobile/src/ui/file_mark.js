// Shows the line a link names in the middle of the screen. The file of the top screen comes last.
const row = [...document.querySelectorAll(".file-scroll .diff-row.marked")].at(-1);
const scroll = row?.closest(".file-scroll");
if (row && scroll) {
  const line = row.getBoundingClientRect();
  const box = scroll.getBoundingClientRect();
  scroll.scrollTop += line.top - box.top - (box.height - line.height) / 2;
}
