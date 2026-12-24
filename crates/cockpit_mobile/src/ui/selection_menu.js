// deno-lint-ignore-file no-unused-vars -- joined in front of the scripts that show the menu.

// Places a selection's menu, in the layer that holds it: over the selection's first line, else
// under its last one past Android's handles, else in the middle of the view. `lines` are the
// selection's boxes, and `view` is the one it scrolls in. No line hides it.
function placeSelectionMenu(menu, layer, view, lines) {
  menu.toggleAttribute("data-shown", lines.length > 0);
  if (lines.length === 0) return;
  const handles = 34;
  const { offsetWidth: width, offsetHeight: height } = menu;
  const [first, last] = [lines[0], lines[lines.length - 1]];
  let top = first.top - height - 8;
  if (top < view.top + 4) top = last.bottom + handles;
  if (top + height > view.bottom - 4) top = (view.top + view.bottom - height) / 2;
  const left = Math.min(Math.max(first.left, layer.left + 8), layer.right - width - 8);
  menu.style.top = `${top - layer.top}px`;
  menu.style.left = `${left - layer.left}px`;
}

function linesOf(range) {
  return [...range.getClientRects()].filter((rect) => rect.width > 0 && rect.height > 0);
}
