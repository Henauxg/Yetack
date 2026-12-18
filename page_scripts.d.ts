// What the scripts the apps run in their pages find there: the object Dioxus gives each script
// that `document::eval` runs, and the globals the scripts put on `window`.

declare const dioxus: {
  /** Waits for the next value that Rust sends the script. */
  recv(): Promise<any>;
  /** Sends a value to Rust, which reads it as JSON. */
  send(value: unknown): void;
};

interface Window {
  // Each is set once its script's listeners are on the page: a script that runs again adds none.
  agentsCockpitDialogHeight?: boolean;
  agentsCockpitFolds?: boolean;
  agentsCockpitKeptRows?: boolean;
  yetackTooltips?: boolean;
  /** Whether the performance box's frame monitor runs: it stops at the next frame once false. */
  yetackPerf?: boolean;
  /** Presses the mobile app's top way back, and says whether there was one. */
  yetackBack?: () => boolean;
}

// The pure scripts that the Rust code joins in front of the scripts that use them.

/** `ui/osc8_filter.js`: takes the OSC 8 hyperlinks out of a terminal's output, a write at a time. */
declare function osc8Filter(): {
  filter(data: string | Uint8Array): string | Uint8Array;
  reset(): void;
};
