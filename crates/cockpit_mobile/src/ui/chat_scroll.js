const { id, near } = await dioxus.recv();
const scroll = document.getElementById(id);
const chat = /** @type {HTMLElement | null | undefined} */ (scroll?.firstElementChild);
if (scroll && chat) {
  const still = matchMedia("(prefers-reduced-motion: reduce)");
  const listening = new AbortController();
  const { signal } = listening;
  // The chat stays at its end as it grows. Only the reader's own scroll takes it away from there:
  // the browser keeps the lines in view when content comes, which moves the end away too.
  let following = true;
  let jumping = false;
  let touched = false;
  let height = chat.offsetHeight;
  let told = following;
  dioxus.send(told);
  const tell = () => {
    if (following === told) return;
    told = following;
    dioxus.send(told);
  };
  // The scroll runs in reverse: its end is 0, and it counts down from there.
  const fromEnd = () => Math.abs(scroll.scrollTop);
  const toEnd = () => {
    jumping = fromEnd() > 0 && !still.matches;
    scroll.scrollTo({ top: 0, behavior: jumping ? "smooth" : "auto" });
  };
  const take = () => {
    if (!jumping) return;
    jumping = false;
    following = fromEnd() <= near;
    tell();
  };
  scroll.addEventListener("scroll", () => {
    // This event comes before the observer's when the browser moved the chat for new content.
    if (jumping || (following && !touched && chat.offsetHeight !== height)) return;
    following = fromEnd() <= near;
    tell();
  }, { passive: true, signal });
  scroll.addEventListener("scrollend", () => {
    if (jumping) toEnd();
  }, { passive: true, signal });
  for (const input of ["touchstart", "pointerdown", "wheel", "keydown"]) {
    scroll.addEventListener(input, take, { passive: true, signal });
  }
  const touch = (/** @type {TouchEvent} */ event) => {
    touched = event.touches.length > 0;
  };
  for (const change of ["touchstart", "touchend", "touchcancel"]) {
    scroll.addEventListener(change, touch, { passive: true, signal });
  }
  const growth = new ResizeObserver(() => {
    height = chat.offsetHeight;
    if (!following || touched || fromEnd() === 0) return;
    if (jumping) toEnd();
    else scroll.scrollTo({ top: 0, behavior: "instant" });
  });
  growth.observe(chat);
  // Puts a message at the top of the view, or as high as the chat can scroll it, and lights it up.
  const toMessage = (/** @type {string} */ name) => {
    const message = document.getElementById(name);
    if (!message) return;
    jumping = false;
    const room = 12;
    const top = message.getBoundingClientRect().top - scroll.getBoundingClientRect().top;
    scroll.scrollBy({ top: top - room, behavior: "instant" });
    following = fromEnd() <= near;
    tell();
    message.classList.remove("revealed");
    // Starts the animation again for a message shown twice.
    void message.offsetWidth;
    message.classList.add("revealed");
  };
  // Each message moves the chat, until the one that says the page closed.
  for (let next = await dioxus.recv(); next; next = await dioxus.recv()) {
    if (next.message) {
      toMessage(next.message);
      continue;
    }
    following = true;
    tell();
    toEnd();
  }
  listening.abort();
  growth.disconnect();
}
