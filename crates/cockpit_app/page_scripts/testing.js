/// <reference lib="deno.ns" />
// What the tests of the page scripts share. They import neither `node:` modules, whose types would
// change the page scripts' timers in the type check, nor packages, which CI would download.

/**
 * Loads a page script's top-level functions. A page script is no module, since the app runs it
 * whole with `document::eval`: this runs its text in a function that returns the functions named.
 * It needs Deno's permission to read the file.
 * @param {URL} url
 * @param {string[]} names
 * @returns {Promise<Record<string, any>>}
 */
export async function loadPageScript(url, ...names) {
  const source = await Deno.readTextFile(url);
  return new Function(`${source}\nreturn { ${names.join(", ")} };`)();
}

const SHOWN_WHOLE = { depth: Infinity, iterableLimit: Infinity, strAbbreviateSize: Infinity };

/**
 * Throws unless `actual` and `expected` print alike, which shows strings with their escapes.
 * @param {unknown} actual
 * @param {unknown} expected
 * @param {string} [message]
 */
export function assertEquals(actual, expected, message = "") {
  const shownActual = Deno.inspect(actual, SHOWN_WHOLE);
  const shownExpected = Deno.inspect(expected, SHOWN_WHOLE);
  if (shownActual !== shownExpected) {
    throw new Error(`${message}\n  actual:   ${shownActual}\n  expected: ${shownExpected}`);
  }
}
