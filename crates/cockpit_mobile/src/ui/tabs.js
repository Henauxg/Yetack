// Dioxus takes a closed card out at once, and the others take its room. Each one slides from where
// it was, so that nothing jumps.
const grid = [...document.querySelectorAll(".tab-cards")].at(-1);
if (grid) {
  const places = new Map();
  const cards = () => /** @type {HTMLElement[]} */ ([...grid.children]);
  const remember = () => {
    places.clear();
    for (const card of cards()) places.set(card, [card.offsetLeft, card.offsetTop]);
  };
  const slide = () => {
    const style = getComputedStyle(grid);
    const duration = parseFloat(style.getPropertyValue("--motion-in"));
    const easing = style.getPropertyValue("--ease-out");
    for (const card of cards()) {
      const [left, top] = places.get(card) ?? [card.offsetLeft, card.offsetTop];
      const [x, y] = [left - card.offsetLeft, top - card.offsetTop];
      if (x || y) {
        card.animate([{ transform: `translate(${x}px, ${y}px)` }, { transform: "none" }], {
          duration,
          easing,
        });
      }
    }
    remember();
  };
  remember();
  // Both observers go with the grid.
  new MutationObserver(slide).observe(grid, { childList: true });
  new ResizeObserver(remember).observe(grid);
}
