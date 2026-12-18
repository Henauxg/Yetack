// Takes the OSC 8 hyperlinks out of a terminal's output and keeps their text: once a ghostty-web
// 0.4.0 terminal holds one, a resize can hang its next update forever (coder/ghostty-web#240).
// The app joins this script in front of the one that uses it.
//
// A link opens and closes with the same marker, `ESC ] 8 ; params ; URI`, which BEL or `ESC \`
// ends. Any other ESC, CAN or SUB ends it too, as in the terminal's own parser. Output comes a
// write at a time, so a marker can be cut anywhere. Only the first three units of one wait for the
// next write. Its other units are dropped as they come, so a marker that never ends holds nothing,
// and hides the output after it as the terminal would. 0x9D, the 8-bit OSC, is no marker: in
// UTF-8 output it is part of a character.
// deno-lint-ignore no-unused-vars -- the script joined after this one calls it.
function osc8Filter() {
  const ESC = 0x1b;
  const BEL = 0x07;
  const CAN = 0x18;
  const SUB = 0x1a;
  const BACKSLASH = 0x5c;
  // `ESC ] 8 ;`.
  const MARKER = Uint8Array.of(ESC, 0x5d, 0x38, 0x3b);
  const MARKER_TEXT = "\x1b]8;";
  // How many units of a marker's start ended the last write, held back.
  let held = 0;
  // Within a marker, and after an ESC in it.
  let inside = false;
  let escaped = false;
  return {
    // Returns `data`, a string or UTF-8 bytes, without the markers, in the same representation.
    // The units that mark them are ASCII, which no UTF-8 or UTF-16 character holds in its parts.
    /** @param {string | Uint8Array} data */
    filter(data) {
      // What comes out, in order: `[from, to]` ranges of `data`, and counts of held units.
      const pieces = [];
      let from = -1;
      const endRun = (to) => {
        if (from !== -1) {
          pieces.push([from, to]);
          from = -1;
        }
      };
      for (let index = 0; index < data.length; index++) {
        const unit = typeof data === "string" ? data.charCodeAt(index) : data[index];
        if (inside) {
          if (!escaped) {
            if (unit === ESC) {
              escaped = true;
            } else if (unit === BEL || unit === CAN || unit === SUB) {
              inside = false;
            }
            continue;
          }
          inside = false;
          escaped = false;
          if (unit === BACKSLASH) {
            continue;
          }
          // The ESC starts another sequence.
          held = 1;
        }
        if (held > 0) {
          if (unit === MARKER[held]) {
            held += 1;
            if (held === MARKER.length) {
              held = 0;
              inside = true;
            }
            continue;
          }
          pieces.push(held);
          held = 0;
        }
        if (unit === ESC) {
          endRun(index);
          held = 1;
        } else if (from === -1) {
          from = index;
        }
      }
      endRun(data.length);
      if (pieces.length === 1 && Array.isArray(pieces[0])) {
        const [start, end] = pieces[0];
        if (start === 0 && end === data.length) {
          return data;
        }
      }
      if (typeof data === "string") {
        return pieces
          .map((piece) =>
            typeof piece === "number" ? MARKER_TEXT.slice(0, piece) : data.slice(piece[0], piece[1])
          )
          .join("");
      }
      const parts = pieces.map((piece) =>
        typeof piece === "number" ? MARKER.subarray(0, piece) : data.subarray(piece[0], piece[1])
      );
      const out = new Uint8Array(parts.reduce((total, part) => total + part.length, 0));
      let at = 0;
      for (const part of parts) {
        out.set(part, at);
        at += part.length;
      }
      return out;
    },
    // Forgets a marker or the start of one: the output that comes next starts afresh.
    reset() {
      held = 0;
      inside = false;
      escaped = false;
    },
  };
}
