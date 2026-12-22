# ghostty-web

The terminal emulator of the desktop's terminal pane and of the phone's terminal screen: [coder/ghostty-web](https://github.com/coder/ghostty-web) 0.4.0, MIT (see LICENSE).

`ghostty-web.js` is the package's `dist/ghostty-web.js`, unchanged. It holds Ghostty's parser as an inline WebAssembly module, so it needs no other file. The npm tarball's sha512 integrity was `0puDBik2qapbD/QQBW9o5ZHfXnZBqZWx/ctBiVtKZ6ZLds4NYb+wZuw1cRLXZk9zYovIQ908z3rvFhexAvc5Hg==`.

The pane's script uses these private members:

- `Terminal.startRenderLoop()` and `Terminal.animationFrameId`: the pane stops ghostty-web's loop, which draws on every frame, and draws one frame when the terminal changes, by starting the loop and cancelling its next frame. It counts on `render()` drawing the rows that writes, selections and links left dirty, and on `options.cursorBlink` starting the cursor's 530 ms blink over as it turns on.
- `Terminal.linkDetector.providers`, to open the library's own web links in the browser: their `activate` calls `window.open`, which the window ignores.
- Among them, the `UrlRegexProvider` comes out: it finds an address on one row only, and the pane's own provider follows an address over the rows it runs on. OSC 8 links give no address, since `wasmTerm.getHyperlinkUri()` returns `null` in 0.4.0. Once a release gives the address, the OSC 8 provider's links open it.
- `linkDetector.linkCache` and `cacheLink()`, which the pane replaces to key each link by its range: 0.4.0 gives every OSC 8 cell the id 1, and keys a link that starts on one by that id, so a second OSC 8 link took the first one's address. `getLinkAt()` then finds links by range only.
- `linkDetector.invalidateCache()`, which the pane calls after a resize: ghostty-web keeps its links over a reflow.
- `buffer.active.getLine()`'s `isWrapped`, which is `false` for every scrollback row in 0.4.0, and `getCell().getHyperlinkId()`.
- `Terminal.selectionManager`: its `copyToClipboard`, `selectionStart` and `selectionEnd`, so that a click, which selects the cell under it, copies nothing.
- `Terminal.renderer.renderScrollbar()` and `Terminal.handleMouseDown`, which the pane's own scrollbar replaces: ghostty-web paints its scrollbar on the canvas, over the last column, and its click handler on the terminal's box takes the clicks there. The pane's scrollbar reads `getScrollbackLength()`, `getViewportY()` and `rows`, and moves the view with `scrollToLine()`, which counts lines up from the end.
- `Terminal.scrollAnimationFrame` and `Terminal.targetViewportY`, to keep a wheel scroll that is still moving on the same lines as output comes. The pane also counts on `writeInternal()` going to the bottom at each write, and on the scrollback dropping its oldest lines a page at a time: it moves the view back up with `scrollToLine()`, and finds the view's lines again with `getScrollbackLine()`.
- `Terminal.inputHandler.onDataCallback`, which carries only what the keyboard sends (keys and an input method's text), to bring the view back to the bottom when the user types. The answers to the shell's queries go through `processTerminalResponses()` instead.
- `Terminal.wasmTerm.readResponse()`, which returns `null` once no answer is left, to send or drop the answers to a replay's queries past the 256 bytes of them that a write emits. The replay also counts on `write()` emitting its answers through `onData` before it returns.
- `Terminal.canvas`, `renderer.charWidth`, `renderer.charHeight`, `wasmTerm.getScrollbackLength()`, `getViewportY()`, `linkDetector.getLinkAt()` and `linkDetector.scannedRows`, to find the link under a right-click as ghostty-web finds the one a click opens.

The phone's script (`cockpit_mobile`'s `ui/terminal.js`) uses these too:

- `Terminal.inputHandler.handleKeyDown()`, which the script calls with each key of its own field and of the row of keys. The terminal's box is inert: the phone's keyboard types in a field beside it, which outlives each terminal.
- `getCell()`'s `isInvisible()`, `getFgColor()` and `getBgColor()`, to offer no web address that a program hides. An unset background is 0.
- `renderer.metrics` and `renderer.ctx`, to give the cells the font's own width and a taller line. `render()` sets the canvas's size again when it differs from the cells', which happens at each draw when the device's pixels are no whole number of them.
- `Terminal.selectionManager`'s `selectionStart`, `selectionEnd`, `markCurrentSelectionDirty()`, `getSelectionCoords()`, `pixelToCell()` and `viewportRowToAbsolute()`, to select with a finger.
- `wasmTerm.isAlternateScreen()`, to send a full-screen program arrows. The view scrolls by whole lines: between two lines, `render()` draws a wrong row under the history.

Check them when updating the library.

The pane takes the OSC 8 hyperlinks out of every write, live output and replay alike, and keeps their text (`src/terminal_page/osc8_filter.js`): once a terminal holds one, a resize corrupts its pages and the next `update()` can spin forever, throw an out-of-bounds error or drop scrollback ([coder/ghostty-web#240](https://github.com/coder/ghostty-web/issues/240)). It wraps `Terminal.write()`, which the pane and ghostty-web's own `writeln()` and `input()` call, and skips a write left empty, since ghostty-web throws on one. So the OSC 8 provider and the pane's work around OSC 8 links below find none while the filter is in. Once a release fixes the hang, the filter goes, as `docs/todos.md` says.

Each terminal has an instance of its own from `Ghostty.load()`, passed as the `ghostty` option, rather than the one instance `init()` loads for all. ghostty-web 0.4.0 gives a new terminal a closed one's memory without zeroing it, and the closed one's text shows in it ([coder/ghostty-web#141](https://github.com/coder/ghostty-web/issues/141)). Once a release fixes that, the terminals can share one instance again.

The `scrollback` option is a count of bytes for Ghostty, though ghostty-web documents it as lines ([coder/ghostty-web#140](https://github.com/coder/ghostty-web/issues/140)). The script passes the size that the Settings page's Scrollback sets, 10 MB by default (Ghostty's own default). A release that turns lines into bytes itself needs `Scrollback::bytes` changed. On a shared instance, a history past about 1 MB can also crash a terminal made after one of another width ([coder/ghostty-web#210](https://github.com/coder/ghostty-web/issues/210)), which the instance of each terminal avoids.

`Terminal.open()` puts five listeners on the document, and `dispose()` removes three. The terminal's `mouseup` stays, since `dispose()` clears `isOpen` before it checks it, and so does the selection's `mousedown`, an anonymous function. Each keeps the closed terminal alive, and with it its instance's memory. The script records the listeners `open()` adds, and removes them after `dispose()`.

`Terminal.open()` also calls `focus()`, which focuses the terminal again on a timer. The script makes `focus()` do nothing while `open()` runs, and focuses the terminal itself, except one that starts again while the user types elsewhere.
