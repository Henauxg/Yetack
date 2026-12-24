// Keeps a menu opened at the pointer (`fits-window`) and its submenus inside the window by their
// measured size: CSS places a menu at the pointer and a submenu beside its row. The
// fit runs before the menu is drawn, and again when its rows change its size.
const MENU_MARGIN = 8;
// The gap between a menu and its submenu, and a submenu's least width, as the style sheet sets them.
const SUBMENU_GAP = 9;
const SUBMENU_MIN_WIDTH = 180;
const FITTED_MENUS = ".popover.fits-window, .fits-window .popover.submenu";
const clamp = (value, low, high) => Math.max(low, Math.min(value, high));
const fitMenu = (menu) => {
  if (!menu.isConnected) {
    return;
  }
  const bottom = window.innerHeight - MENU_MARGIN;
  const right = window.innerWidth - MENU_MARGIN;
  menu.style.removeProperty("max-height");
  menu.style.removeProperty("max-width");
  menu.style.removeProperty("overflow-y");
  menu.style.removeProperty("top");
  menu.style.removeProperty("left");
  if (menu.offsetHeight > bottom - MENU_MARGIN) {
    menu.style.maxHeight = `${bottom - MENU_MARGIN}px`;
    menu.style.overflowY = "auto";
  }
  const [width, height] = [menu.offsetWidth, menu.offsetHeight];
  if (menu.classList.contains("submenu")) {
    // From the menu's place, not its drawn box, which its opening animation still scales.
    const anchor = menu.offsetParent;
    const owner = anchor?.offsetParent;
    if (anchor == null || owner == null) {
      return;
    }
    const place = getComputedStyle(owner);
    const anchorTop = parseFloat(place.top) + owner.clientTop + anchor.offsetTop - owner.scrollTop;
    const anchorLeft = parseFloat(place.left) + owner.clientLeft + anchor.offsetLeft;
    const top = anchorTop + menu.offsetTop;
    menu.style.top = `${clamp(top, MENU_MARGIN, bottom - height) - anchorTop}px`;
    // Beside the menu on the side with more room, narrower to fit it: its labels end with "…".
    // Over the menu, which would cover the row that opened it, only past its least width.
    const besideRight = anchorLeft + menu.offsetLeft;
    const roomRight = right - besideRight;
    const roomLeft = anchorLeft - SUBMENU_GAP - MENU_MARGIN;
    const onRight = width <= roomRight || roomRight >= roomLeft;
    const room = onRight ? roomRight : roomLeft;
    if (width > room && room >= SUBMENU_MIN_WIDTH) {
      menu.style.maxWidth = `${room}px`;
    }
    const shown = menu.offsetWidth;
    const left = onRight ? besideRight : anchorLeft - SUBMENU_GAP - shown;
    menu.style.left = `${clamp(left, MENU_MARGIN, right - shown) - anchorLeft}px`;
    return;
  }
  const place = getComputedStyle(menu);
  const top = parseFloat(place.top);
  const left = parseFloat(place.left);
  menu.style.top = `${clamp(top, MENU_MARGIN, bottom - height)}px`;
  menu.style.left = `${clamp(left, MENU_MARGIN, right - width)}px`;
  // An open submenu moves with its menu.
  menu.querySelectorAll(".popover.submenu").forEach(fitMenu);
};
// It also gives the first fit of a menu observed, before it is drawn.
const menuSizes = new ResizeObserver((entries) =>
  entries.forEach((entry) => fitMenu(entry.target))
);
new MutationObserver((changes) => {
  for (const change of changes) {
    for (const node of change.addedNodes) {
      if (!(node instanceof Element)) {
        continue;
      }
      const menus = node.matches(FITTED_MENUS) ? [node] : [];
      menus.push(...node.querySelectorAll(FITTED_MENUS));
      menus.forEach((menu) => menuSizes.observe(menu));
    }
  }
}).observe(document.body, { childList: true, subtree: true });
window.addEventListener("resize", () => document.querySelectorAll(FITTED_MENUS).forEach(fitMenu));
