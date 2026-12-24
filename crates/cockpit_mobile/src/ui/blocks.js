// Puts a card at the top of its screen's scroll. A card that unfolds first needs its whole height,
// so that the scroll can reach it.
const { scroll: scrollId, card: cardId, smooth } = await dioxus.recv();
const scroll = document.getElementById(scrollId);
const card = document.getElementById(cardId);
if (scroll && card) {
  const unfolding = [...card.querySelectorAll(".chat-fold")].flatMap((fold) =>
    fold.getAnimations()
  );
  await Promise.allSettled(unfolding.map((animation) => animation.finished));
  const { paddingTop } = getComputedStyle(scroll);
  const top = card.getBoundingClientRect().top - scroll.getBoundingClientRect().top;
  const still = matchMedia("(prefers-reduced-motion: reduce)").matches;
  scroll.scrollBy({
    top: top - parseFloat(paddingTop),
    behavior: smooth && !still ? "smooth" : "instant",
  });
}
