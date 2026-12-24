const element_id = await dioxus.recv();
const tab = document.getElementById(element_id);
let row = tab?.parentElement ?? null;
while (row !== null && !["auto", "scroll"].includes(getComputedStyle(row).overflowX)) {
  row = row.parentElement;
}
if (tab !== null && row !== null) {
  const box = tab.getBoundingClientRect();
  const view = row.getBoundingClientRect();
  if (box.left < view.left) {
    row.scrollLeft -= view.left - box.left;
  } else if (box.right > view.right) {
    row.scrollLeft += Math.min(box.right - view.right, box.left - view.left);
  }
}
