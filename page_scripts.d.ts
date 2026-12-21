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
  yetackDevicePixel?: boolean;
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

/** `ui/find_stops.js`: the find's logic that needs no page, in front of `find.js`. */
type FindRect = { top: number; bottom: number; width: number; height: number };
declare function matchesIn(text: string, pattern: RegExp): { starts: number[]; ends: number[] };
declare function stopsOf<Chip>(
  matchCount: number,
  chips: { chip: Chip; before: number; count: number }[],
  max: number,
): { stops: { match?: number; chip?: Chip; index?: number; range?: StaticRange }[]; capped: boolean };
declare function firstPast<Value>(
  low: number,
  high: number,
  valueAt: (index: number) => Value,
  past: (value: Value) => boolean,
): number;
declare function placed(rect: FindRect, outers: Iterable<FindRect>): FindRect;
declare function firstBelow(count: number, rectAt: (index: number) => FindRect, top: number): number;
declare function nearView(
  count: number,
  rectAt: (index: number) => FindRect,
  top: number,
  bottom: number,
  margin: number,
  cap: number,
): [number, number];
declare function sameRange(a: AbstractRange, b: AbstractRange): boolean;

/** The mobile app's `ui/quote_text.js`, in front of `ui/quotes.js`. */
declare function nearestPlace(text: string, raw: string, start: number): number;
type PackedText = { packed: string; offsets: number[] };
declare function packText(text: string): PackedText;
declare function placeInPacked(text: PackedText, wanted: string): [number, number] | null;
