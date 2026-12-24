const [selector, page_attribute] = await dioxus.recv();
const page = document.activeElement?.closest(`[${page_attribute}]`) ?? null;
const row = page?.querySelector(selector) ?? document.querySelector(selector);
let list = row?.parentElement ?? null;
while (list !== null && !["auto", "scroll"].includes(getComputedStyle(list).overflowY)) {
  list = list.parentElement;
}
if (row !== null && list !== null) {
  const box = row.getBoundingClientRect();
  const view = list.getBoundingClientRect();
  if (box.top < view.top) {
    list.scrollTop -= view.top - box.top;
  } else if (box.bottom > view.bottom) {
    list.scrollTop += Math.min(box.bottom - view.bottom, box.top - view.top);
  }
}
