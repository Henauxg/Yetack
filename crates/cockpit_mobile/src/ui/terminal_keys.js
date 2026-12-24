// deno-lint-ignore-file no-unused-vars -- joined in front of terminal.js, which uses these.
// What a phone's terminal decides without its page: what the keyboard and the row of keys send the
// shell, when the terminal asks for its output again, and which addresses it offers. `deno test`
// loads this file alone.

const ERASE = "\x7f";
const LINE_END = /[\r\n]/;

const isHighHalf = (unit) => /[\ud800-\udbff]/.test(unit ?? "");
const isLowHalf = (unit) => /[\udc00-\udfff]/.test(unit ?? "");
const countCharacters = (text) => Array.from(text).length;

// What brings the shell from the field's text `before` to `after`: the keyboard changes the word it
// composes, and corrects one, in the field alone. `erased` characters go from the end, then `text`
// comes. The first `start` units are the field's own line ends, which no shell may get. A change
// among them, or in front of a line end, is typed where the shell's cursor is: at the end. The
// field then holds another text than the shell's line, which `elsewhere` says.
function typedChange(before, after, start) {
  const longest = Math.min(before.length, after.length);
  let same = 0;
  while (same < longest && before[same] === after[same]) same += 1;
  if (isHighHalf(before[same - 1])) same -= 1;
  let kept = 0;
  while (kept < longest - same && before.at(-1 - kept) === after.at(-1 - kept)) kept += 1;
  if (kept > 0 && isLowHalf(before.at(-kept))) kept -= 1;
  const rest = after.slice(same);
  if (same >= start && (kept === 0 || !LINE_END.test(rest))) {
    return { erased: countCharacters(before.slice(same)), text: rest, elsewhere: false };
  }
  const text = after.slice(same, after.length - kept);
  const gone = before.slice(same, before.length - kept);
  return { erased: text === "" ? countCharacters(gone) : 0, text, elsewhere: kept > 0 };
}

// Whether `text`, which came at once, is a paste: a key types no line end with other text. A
// keyboard may end a word it corrects with Enter, which `erased` characters go before.
function isPasted(text, erased) {
  const corrects = erased > 0 && /^[^\r\n]*\n$/.test(text);
  return text.length > 1 && LINE_END.test(text) && !corrects;
}

// Whether the shell would run a paste as it comes: only a bracketed paste waits for Enter.
const runsAtOnce = (text, bracketed) => !bracketed && LINE_END.test(text);

// The control character of `key`, a character typed with Ctrl. A key without one stays as it is.
function controlOf(key) {
  if (/^[a-z@[\\\]^_]$/i.test(key)) {
    return String.fromCharCode(key.toUpperCase().charCodeAt(0) & 31);
  }
  return { " ": "\0", "/": "\x1f", "?": ERASE }[key] ?? key;
}

// Ctrl's button: `once` holds it for the next key, `held` until the next tap.
const DOUBLE_TAP_MS = 350;
const CTRL_OFF = { state: "off", at: -Infinity };

function ctrlTapped(ctrl, now) {
  if (ctrl.state === "off") return { state: "once", at: now };
  if (ctrl.state === "once" && now - ctrl.at < DOUBLE_TAP_MS) return { state: "held", at: now };
  return CTRL_OFF;
}

const ctrlUsed = (ctrl) => ctrl.state === "once" ? CTRL_OFF : ctrl;

// What to do with `length` bytes of output from byte `offset`, for a terminal that shows the bytes
// up to `end`: write them `from` a byte on, nothing, or ask for the kept output after a gap.
function outputStep(end, offset, length) {
  if (offset > end) return { does: "lost", from: 0 };
  if (offset + length <= end) return { does: "nothing", from: 0 };
  return { does: "write", from: end - offset };
}

// The kept output is up to 512 KB. After a few restarts in a row, a terminal waits for the output
// to rest, however long, rather than ask for it again and again.
const RESTARTS_IN_A_ROW = 3;
const IN_A_ROW_MS = 10_000;
const SHORT_REST = { rest: 250, longest: 1000 };
const LONG_REST = { rest: 2000, longest: Infinity };
// Only the user asks again for an output that could not be drawn a few times.
const NO_RESTART = { rest: Infinity, longest: Infinity };

// How long the output rests before a restart, given when the last ones were and how many draws of
// the kept output failed in a row.
function restPlan(restarts, now, failedDraws = 0) {
  if (failedDraws >= RESTARTS_IN_A_ROW) return NO_RESTART;
  const recent = restarts.filter((at) => now - at < IN_A_ROW_MS);
  return recent.length < RESTARTS_IN_A_ROW ? SHORT_REST : LONG_REST;
}

// How long to wait from `now`, as output just came, for a terminal behind since `lostAt`.
const restartWait = ({ rest, longest }, lostAt, now) =>
  Math.max(0, Math.min(rest, lostAt + longest - now));

// How long a command waits for the shell's prompt, once the output has rested for `rested` ms. A
// shell turns the bracketed paste on at its prompt, and off for what it runs, such as a question of
// its start-up files. One that has none gets the command after a while.
const PROMPT_WAIT_MS = 5000;
const commandWait = (bracketed, rested) => bracketed ? 0 : Math.max(0, PROMPT_WAIT_MS - rested);

// Whether one of `cells`, ghostty-web's, hides its character. An unset background is 0, which shows
// as `background`.
const isConcealed = (cells, background) =>
  cells.some((cell) => {
    const behind = cell.getBgColor();
    const color = cell.getFgColor();
    return cell.isInvisible() || color === behind || (behind === 0 && color === background);
  });
