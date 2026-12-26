// A made-up question for the demo, where the page has none: the fingerprint always passes.
window.yetackLock ??= {
  ask: () => {
    const passed = { type: "answered", passed: true, secure: true };
    setTimeout(() => window.yetackLockSaid?.(passed), 500);
  },
  guard: () => {},
  uncover: () => {},
  openSettings: () => {},
};
