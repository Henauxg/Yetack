if (!window.yetackDevicePixel) {
  window.yetackDevicePixel = true;
  const set = () =>
    document.documentElement.style.setProperty("--device-px", `${1 / devicePixelRatio}px`);
  // A move to a screen of another scale may leave the page's size as it was: the query on the
  // present ratio says when it changes. A zoom for another DPI resizes the page.
  const watch = () => {
    set();
    matchMedia(`(resolution: ${devicePixelRatio}dppx)`).addEventListener("change", watch, {
      once: true,
    });
  };
  watch();
  addEventListener("resize", set);
}
