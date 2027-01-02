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
  /** The mobile app's ghostty-web module, once a terminal loaded it. */
  yetackGhostty?: Promise<any>;
  /** The phone's speech recognizer: the mobile app's `android/Speech.kt`, or the demo's. */
  yetackSpeech?: SpeechRecognizer;
  /** Takes what that recognizer says: the mobile app's `ui/dictation.js`. */
  yetackHeard?: (event: SpeechEvent) => void;
  /** Android's side of the app lock: the mobile app's `android/AppLock.kt`, or the demo's. */
  yetackLock?: {
    ask(title: string): void;
    guard(on: boolean): void;
    uncover(number: number): void;
    openSettings(): void;
  };
  /** Takes what that side says, as `app_lock.rs` reads it: the mobile app's `ui/lock.js`. */
  yetackLockSaid?: (event: { type: string; [field: string]: unknown }) => void;
}

/** What `speech.rs` reads, and how loud the voice is, from 0 to 1, which stays in the page. */
type SpeechEvent = { type: "level"; level: number } | { type: string; [field: string]: unknown };
type SpeechRecognizer = {
  recognizes(): boolean;
  support(service: boolean): void;
  listen(session: number, engine: string, language: string): void;
  stop(): void;
  cancel(): void;
  download(language: string): void;
  openSettings(): void;
};

/** The mobile app's `ui/caret_text.js`, in front of `ui/dictation.js`. */
declare function aroundCaret(
  value: string,
  caret: { start: number | null; end: number | null } | null,
): [string, string];

// The pure scripts that the Rust code joins in front of the scripts that use them.

/**
 * `cockpit_app`'s `terminal_page/osc8_filter.js`: takes the OSC 8 hyperlinks out of a terminal's
 * output, a write at a time.
 */
declare function osc8Filter(): {
  filter(data: string | Uint8Array): string | Uint8Array;
  reset(): void;
};

/**
 * `cockpit_app`'s `terminal_page/shell_size.js` and `terminal_page/terminal_screen.js`: what the terminals of both apps do with
 * ghostty-web, in front of `terminal_pane.js` and `terminal.js`, whose `send` it calls. `Term` and
 * the instances behind it are ghostty-web's, which has no types here.
 */
declare function send(message: unknown): void;
declare const pushedLines: WeakMap<object, number>;
declare function bytes(base64: string): Uint8Array;
declare function pasteInto(term: any, text: string | undefined): void;
declare function writeKeepingView(term: any, data: string | Uint8Array): void;
declare function cellsText(row: any): string;
declare function webLinksAt(
  term: any,
  y: number,
  open: (url: string) => void,
  hover: (title: string) => void,
): {
  text: string;
  range: { start: { x: number; y: number }; end: { x: number; y: number } };
  target: { web: string };
  activate: (event: MouseEvent) => void;
  hover: (on: boolean) => void;
}[];
type ShellSize = { cols: number; rows: number };
declare function resizeTo(term: any, size: ShellSize): void;
type SizeKeeper = {
  follow(): void;
  fit(size: ShellSize): void;
  replayed(size: ShellSize | null, fresh: boolean): void;
  take(size: ShellSize): void;
  isAway(): boolean;
  scale(): number;
  isZoomed(): boolean;
  canZoom(): boolean;
  zoomAt(point: { x: number; y: number }): void;
  pan(right: number, down: number): number;
  dispose(): void;
};
type Extent = { width: number; height: number };
declare function wholeScale(content: Extent, room: Extent): number;
declare function sizeKeeperFor(
  term: any,
  box: HTMLElement,
  app: {
    roomFor(content: Extent, zoomed: boolean): Extent & { top: number };
    sendSize(size: ShellSize): void;
    tell(size: ShellSize | null): void;
  },
): SizeKeeper;
declare function sizeNoteFor(use: () => void): {
  note: HTMLElement;
  show(size: ShellSize | null): void;
};
declare function replay(
  entry: {
    term: any;
    replaying: { on: boolean; answers: boolean };
    hyperlinks: { reset(): void };
    sendAnswer(data: string): void;
    sizer: SizeKeeper;
  },
  start: number,
  data: Uint8Array,
  sizes: { offset: number; size: ShellSize }[],
  fresh: boolean,
  tells: boolean,
): void;
declare function tellAnswersApart(
  term: any,
  type: (data: string) => void,
  answer: (data: string) => void,
): void;
declare function scrollbarFor(term: any, box: HTMLElement): () => void;
declare function openIn(
  term: any,
  box: HTMLElement,
): [string, EventListenerOrEventListenerObject, boolean | AddEventListenerOptions | undefined][];
declare function drawerFor(term: any, box: HTMLElement, holder?: HTMLElement): {
  draw(): void;
  show(on: boolean): void;
  dispose(): void;
};

/** The mobile app's `ui/terminal_keys.js`: a terminal's logic with no page, for `terminal.js`. */
declare const ERASE: string;
declare function typedChange(
  before: string,
  after: string,
  start: number,
): { erased: number; text: string; elsewhere: boolean };
declare function isPasted(text: string, erased: number): boolean;
declare function runsAtOnce(text: string, bracketed: boolean): boolean;
declare function controlOf(key: string): string;
type HeldCtrl = { state: string; at: number };
declare const CTRL_OFF: HeldCtrl;
declare function ctrlTapped(ctrl: HeldCtrl, now: number): HeldCtrl;
declare function ctrlUsed(ctrl: HeldCtrl): HeldCtrl;
declare function outputStep(
  end: number,
  offset: number,
  length: number,
): { does: string; from: number };
type RestPlan = { rest: number; longest: number };
declare const RESTARTS_IN_A_ROW: number;
declare const SHORT_REST: RestPlan;
declare const LONG_REST: RestPlan;
declare const NO_RESTART: RestPlan;
declare function restPlan(restarts: number[], now: number, failedDraws?: number): RestPlan;
declare function restartWait(plan: RestPlan, lostAt: number, now: number): number;
declare function commandWait(bracketed: boolean, rested: number): number;
declare function isConcealed(cells: any[], background: number): boolean;

/** `ui/chat_scroll_shift.js`: the chat's scroll logic that needs no page, in front of
 * `chat_scroll.js`. */
declare function shiftOf(grown: number, moved: number, view: number): number;
declare function firstInside(
  line: Element,
  rowsAttribute: string,
  entryClass: string,
): Element | null;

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

/** The mobile app's `ui/image_fit.js`: what the page does with an image, in front of `pick_images.js`. */
declare function typeOf(bytes: Uint8Array): string;
declare function goesAsItIs(
  image: { type: string; size: number; width: number; height: number },
  limits: { types: string[]; max_bytes: number; max_pixels: number },
): boolean;
declare function withRetries<Read>(
  read: () => Promise<Read>,
  times: number,
  waitMs: number,
): Promise<Read>;
declare function fittedSize(
  width: number,
  height: number,
  longest: number,
): { width: number; height: number };

/** The mobile app's `ui/zoom.js`: the geometry of a zoomed image, in front of `image_zoom.js`. */
type Point = { x: number; y: number };
type Zoom = { scale: number; x: number; y: number };
declare const UNZOOMED: Zoom;
/** `width` and `height`: the frame. `picture`: what the image draws in its middle. */
type ZoomFrame = {
  width: number;
  height: number;
  picture?: { width: number; height: number };
};
declare function zoomMoved(
  zoom: Zoom,
  from: Point,
  to: Point,
  factor: number,
  frame: ZoomFrame,
): Zoom;
declare function distanceOf(a: Point, b: Point): number;
declare function zoomDragged(
  zoom: Zoom,
  before: Point[],
  now: Point[],
  frame: ZoomFrame,
): Zoom;

/** The mobile app's `ui/row_places.js`: the places of a list's rows, in front of `row_drag.js`. */
type RowBox = { top: number; bottom: number };
declare function edgeScroll(view: RowBox, startY: number, y: number): number;
declare function dragWithin(boxes: RowBox[], from: number, by: number): number;
declare function placeAfter(boxes: RowBox[], from: number, by: number): number;
declare function rowAfter(rows: HTMLElement[], from: number, to: number): HTMLElement | undefined;
declare function movesFor(boxes: RowBox[], from: number, to: number): number[];

/**
 * `cockpit_app`'s `state/file_quotes/selected_words.js`: what a selection in a file view quotes, in
 * front of both apps' file scripts.
 */
declare function selectedWords(
  rows: { line: number | null; text: string }[],
  start: number,
  end: number,
): { first: number; last: number; start: number; end: number; text: string } | null;
declare function fileRowOf(scroll: Element, node: Node): HTMLElement | null;
declare function fileLineOf(row: Element | null): number | null;
declare function fileTextOf(row: Element): Element | null;
declare function fileSelection(scroll: Element): {
  range: Range;
  text: string;
  quote: ReturnType<typeof selectedWords>;
} | null;

/** The mobile app's `ui/selection_menu.js`, in front of `ui/quotes.js` and `ui/file_quotes.js`. */
declare function placeSelectionMenu(
  menu: HTMLElement,
  layer: DOMRect,
  view: DOMRect,
  lines: DOMRect[],
): void;
declare function linesOf(range: Range): DOMRect[];

/** The mobile app's `ui/quote_text.js`, in front of `ui/quotes.js`. */
declare function nearestPlace(text: string, raw: string, start: number): number;
type PackedText = { packed: string; offsets: number[] };
declare function packText(text: string): PackedText;
declare function placeInPacked(text: PackedText, wanted: string): [number, number] | null;
