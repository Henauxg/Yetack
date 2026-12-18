const settings = await dioxus.recv();
if (!window.agentsCockpitKeptRows) {
  window.agentsCockpitKeptRows = true;
  const px = (value) => `${Math.ceil(value)}px`;
  const cardOf = (list) => list.closest(`.${settings.card_class}`);
  const keptRows = (list) =>
    Array.from(list.children).slice(0, Number(list.getAttribute(settings.attribute)));
  const marked = () => {
    const blocks = document.getElementById(settings.blocks_id);
    return blocks === null ? [] : Array.from(blocks.querySelectorAll(`[${settings.attribute}]`))
      .filter((list) => cardOf(list) !== null);
  };
  // The height `parent` takes around `children` stacked in a column, `inner` among them counted
  // `innerHeight` tall. It adds up the parts: a shrunk card's height and overflow fall short.
  const columnHeight = (parent, children, inner = null, innerHeight = 0) => {
    const style = getComputedStyle(parent);
    const edges = ["paddingTop", "paddingBottom", "borderTopWidth", "borderBottomWidth"]
      .reduce((sum, edge) => sum + parseFloat(style[edge]), 0);
    const gap = parseFloat(style.rowGap) || 0;
    return children.reduce(
      (sum, child) => sum + (child === inner ? innerHeight : child.getBoundingClientRect().height),
      edges,
    ) +
      gap * Math.max(0, children.length - 1);
  };
  // The cards with a least height, which they lose with their list.
  const sized = new Set();
  const measure = (list) => {
    const card = cardOf(list);
    const kept = Math.ceil(columnHeight(list, keptRows(list)));
    let height = kept;
    for (let element = list; element !== card; element = element.parentElement) {
      const parent = element.parentElement;
      height = columnHeight(parent, Array.from(parent.children), element, height);
    }
    const listMin = px(kept);
    const cardMin = px(height);
    if (list.style.minHeight !== listMin) {
      list.style.minHeight = listMin;
    }
    if (card.style.minHeight !== cardMin) {
      card.style.minHeight = cardMin;
    }
    sized.add(card);
  };
  const sizes = new ResizeObserver(() => marked().forEach(measure));
  let watched = [];
  // The chat changes the page at every streamed word. Observing an element measures it once, so
  // the script observes the elements again only when they change.
  const attach = () => {
    const lists = marked();
    const cards = lists.map(cardOf);
    sized.forEach((card) => {
      if (!cards.includes(card)) {
        card.style.minHeight = "";
        sized.delete(card);
      }
    });
    const next = lists.flatMap((list) => {
      const measured = keptRows(list);
      for (let element = list; element !== cardOf(list); element = element.parentElement) {
        measured.push(...element.parentElement.children);
      }
      return measured;
    });
    if (
      next.length === watched.length && next.every((element, index) => element === watched[index])
    ) {
      return;
    }
    sizes.disconnect();
    next.forEach((element) => sizes.observe(element));
    watched = next;
  };
  new MutationObserver(attach).observe(document.body, { childList: true, subtree: true });
  attach();
}
