const id = await dioxus.recv();
const heightEvent = await dioxus.recv();
const leavingClass = await dioxus.recv();
const settings = await dioxus.recv();
const clip = document.getElementById(id);
const body = /** @type {HTMLElement | undefined} */ (clip?.firstElementChild);
if (body) {
  const token = (name) => getComputedStyle(document.documentElement).getPropertyValue(name).trim();
  const millis = (name) => {
    const value = token(name);
    const number = parseFloat(value);
    if (Number.isNaN(number)) {
      return 0;
    }
    return value.endsWith("ms") ? number : number * 1000;
  };
  let height = body.offsetHeight;
  let running = null;
  const resize = new ResizeObserver(() => {
    if (!clip.isConnected) {
      resize.disconnect();
      return;
    }
    const to = body.offsetHeight;
    if (Math.abs(to - height) < 1) {
      return;
    }
    // A running animation goes on from where it is.
    const from = running === null ? height : clip.offsetHeight;
    running?.cancel();
    running = null;
    height = to;
    const grows = to > from;
    const duration = millis(grows ? settings.grow_duration : settings.shrink_duration);
    if (duration > 0 && clip.closest(`.${leavingClass}`) === null) {
      const animation = clip.animate(
        [{ height: `${from}px` }, { height: `${to}px` }],
        { duration, easing: token(grows ? settings.grow_easing : settings.shrink_easing) },
      );
      animation.onfinish = () => {
        if (running === animation) {
          running = null;
        }
      };
      running = animation;
    }
    // Sent from here, after the animation starts: an observer of the element's own size sees
    // the new content's full height first in this frame.
    clip.dispatchEvent(new Event(heightEvent, { bubbles: true }));
  });
  resize.observe(body);
}
