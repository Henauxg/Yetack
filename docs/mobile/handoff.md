# The Android app: handoff

This branch, `docs/mobile-handoff`, carries what an agent on another computer needs to go on with the Android app. It is not for `main`: the repository keeps mockups out of `main` (AGENTS.md, step 2 and step 6). Take what you need from it on your own branch, and leave this branch as it is.

Read first, from `main`: [AGENTS.md](../../AGENTS.md) (how to work), [docs/architecture.md](../architecture.md) ("How the apps share the work" and "Mobile app"), [docs/development.md](../development.md) ("The mobile app", "Driving the app on Windows").

## What is on `main`

The phone app is the crate `crates/cockpit_mobile`. It shares the state with the desktop app through `cockpit_app` and the sessions through `cockpit_link`.

- The first slice: the agents list, the machines, adding a server, the host key questions, the phone's SSH key, the demo, the APK build.
- The shared-state work:
  - Machine 0, the config file and `local::THIS` moved to the desktop.
  - `cockpit_link` runs every session of both apps.
  - The architecture review's findings are done: `ui.selection`, `ui.shown`, `state::follow_up`, the chat's row model in `cockpit_app`, the `sample` feature, the MCP sign-in loop.
- - The chat, in slices:
  1. Reading an agent's chat (`chat_view.rs`, `ui/agent_page.rs`): messages, Claude's Markdown, call lines, runs of work folded into one line, turn ends, the working line, older messages.
  2. The composer (`composer_view.rs`, `ui/composer.rs`): Send or Stop, when Claude reads a message sent during a turn, the model, effort and mode sheets, the notes over every screen.
  3. The cards (`ui/cards.rs`): approvals, plans, questions, and an answered request as one line.
  4. The exited bar with Resume, the sign-in card, and the slash menu.
  5. The messages Claude has not read yet, the jump to the latest messages with its count, and Stop on one call (`waiting_view.rs`, `ui/waiting.rs`, `ui/chat_scroll.rs`).
  6. Quotes with comments (`quotes_view.rs`, `ui/quotes.rs`, `ui/quotes.js`).
  7. Images in the chat, the full-screen viewer, and the composer's + (`ui/images.rs`, `ui/attachments.rs`, `ui/pick_images.js`).
  8. Files, diffs and tabs (`files_view.rs`, `file_view.rs`, `tabs_view.rs`, `ui/files.rs`, `ui/file.rs`, `ui/tabs.rs`).
  9. The list of a typed "/" word (`ui/slash_list.rs`).
  10. The chat's ⋮ menu, the tasks, running work and messages, and the MCP servers (`blocks_view.rs`, `mcp_view.rs`, `ui/agent_menu.rs`, `ui/blocks.rs`, `ui/mcp.rs`, `ui/mcp_sign_in.rs`).
  11. An agent's terminals, with the keys a phone lacks (`terminal_view.rs`, `terminal_feed.rs`, `ui/terminal.rs`, `ui/terminal.js`, `ui/terminal_keys.js`). The daemon sends the phone only the output of the terminal it shows (`terminal.attach` and `terminal.detach`).
- The messages not sent yet outlive the app (`unsent.rs`), and the app starts afresh when Android opens it twice in one process (`android/MainActivity.kt`).

The words and rules both apps show live in `cockpit_app` (`state::composer`, `state::cards`, `state::resume`, `state::sign_in_card`, `render`'s diff words), and the desktop uses them. Keep it so: a sentence the phone needs that the desktop already writes moves there, with its test.

## Decisions the maintainer took

- Navigation: no bottom bar. A tap on an agent opens its chat. The chat's top bar has back, the title, a tabs icon and a menu.
- The phone selects an agent only while its page is open (`SelectionRule::Explicit`).
- The phone shows no git and does not dictate (`ui.shown`). Protocol changes are allowed where they are needed. It asks a server only for what a screen shows.
- `cockpit_link` depends on Dioxus. `MIN_DAEMON_PROTOCOL` is the first release that ships the phone app.
- Machine 0's "no daemon answers" is `Disconnected { retry_at: None }`. "Retry now" stays on an older daemon's card.
- The window build opens links with the `webbrowser` crate, which Dioxus desktop already brings.
- Step 9 of the shared-state work (the service restart out of `daemon_update`) is deferred.
- Taken from reviews and reported to the maintainer, who did not undo them:
  - An edit approval shows at most 40 rows of its change.
  - The phone's "Next" on a question goes to the next unanswered one. The desktop's is unchanged.
  - The sign-in card has the desktop's status row.
  - The slash menu's command rows show their description.

## What is left, in order

No branch of the phone's is open: everything built is on `main`, up to cb3dd6ca.

1. A test against a real server, before anything else. Nothing here has been tried on one: the demo reaches no server and refuses every send. The daemon has to be of the same day as the app: the protocol is 23 since 4e5f075d. On a server you own:
   - Send a message, send another during a turn, stop a turn, and resume an agent.
   - Answer an approval, a question and a plan.
   - Attach a photo, quote a sentence, open a file, and close the app with a message half typed.
   - Open a terminal: a long build, `less` or `vim`, Ctrl+C on a flood such as `yes`, a paste of two lines, and a network lost and back.
   - Sign in to an MCP server, and leave the app while the browser is in front.
   Keep screenshots of a real server out of the repository.
2. A real phone and its keyboard. The emulator has Google's keyboard and a web view of Chromium 113. Another keyboard, such as Samsung's, was never tried, and a terminal depends on it the most.
3. Dictation (mockup 43). The maintainer said "no dictation yet". It needs a proposal first: the desktop recognises speech on the computer itself, and a phone may need another way.
4. Smaller gaps:
   - A refused Resume offers "Try again" only, not "Move to another folder…".
   - An answered approval's card can vanish mid-fold when its call has its own line and an event comes 120 to 160 ms after the answer: the phone has no timer that prunes `cards_leaving`, as the desktop has.
   - The entries on the mobile app in `docs/todos.md` on `main`.

## Questions for the maintainer

- Should the tabs list only the files the user opened? Today opening one file also lists every file the agent changed, as the desktop's side panel does.
- Should the MCP sign-in show the host of its page before it opens it, in both apps? A server chooses that page.
- A terminal has one size: opening it on the phone also narrows it for a desktop that shows it, until the desktop sets its own. Is that acceptable?
- The phone's keyboard may learn what is typed in a terminal, passwords included. A password field would stop that, and the suggestions with it.
- Two apps that show one terminal both answer the queries of its shell, and the shell gets two answers. The review proposes that the daemon takes those of the app that typed or resized last.
- Choices taken from reviews, reported, and open to a veto: a quote's number stands in the right margin, not in the sentence. Back saves a comment being typed, and only the X drops it. A photo of more than 5 megapixels is sent as a JPEG of 2000 pixels at most. Send waits while a photo is read.

## How each slice was done

1. A worktree and a branch from `origin/main` (AGENTS.md, step 1).
2. The approved mockup is the design: no new mockup is needed while a screen has one.
3. A pure view model with its tests (like `chat_view.rs`), then the components, then the CSS from the mockup's `src/`.
4. A look in the phone window: `--demo agents`, a phone's size set through the debugging port, taps through `Input.dispatchMouseEvent` (a script's `.click()` skips focus and `inert`).
5. Format, Clippy with the standard's lints, and the tests of `cockpit_app`, `cockpit_desktop` and `cockpit_mobile --features app`.
6. A review by a separate agent, in report mode, with the `review` and `review-standard` skills and crates/cockpit_desktop/AGENTS.md. Then the fixes, and another pass on them, until a pass finds nothing that matters.
7. A squash merge once the local checks pass. The maintainer asked not to wait for CI: it runs on `main` after the push. Read that run later, and fix what it finds.

## Traps found on the way

- This Dioxus fork writes a `bool` attribute as the text "true" or "false", except for names it knows: write `inert` as `x.then_some(true)`.
- A `key` on an element nested in an `rsx!` template is dropped. To mount an element afresh, put it in a `for` over a list of one.
- `initial_value` sets only the default value: a field the user typed in keeps its text. The composer writes its field through `document::eval` when the app writes the draft.
- In tests, `VirtualDom::wait_for_work` returns only for a render: make the test's root read the signal it waits on.
- A tap on a button takes the focus off a text field, and Android closes the keyboard: the composer's buttons prevent the mouse down.
- On Windows: `cargo +nightly fmt --all -- --config-path docs/standards/rust/rustfmt.toml` (rustfmt.toml is a symlink), `CLIPPY_CONF_DIR=docs/standards/rust` for Clippy, and two daemon tests that make symlinks fail with OS error 1314. Python scripts that edit files must keep each file's line endings.
- The APK build ends with Gradle's daemon, which keeps the output pipe open: a script that waits on that pipe never ends. Check for the APK instead.

- The window's web engine is newer than a phone's. Look at each slice on Android too: the emulator's web view is Chromium 113, and showed faults the window hides.
- The Android app has no command line, so no demo. For a demo build, make `command_line` in `arguments.rs` return `--demo` in a throwaway checkout, and never commit it. `adb` commands need `ANDROID_SERIAL` when several emulators run.
- Check the format of the scripts and style sheets on an export with LF line ends: `git -c core.autocrlf=false -c core.eol=lf archive HEAD deno.json crates`, then `deno fmt --check` there.
- Do not run an Android build beside a desktop build: 32 GB of memory was not enough.

## The mockups

`docs/mockups/mobile/` holds round 3 of the mockups, which the maintainer approved: `index.html` lists them, `frames/` has one picture per screen, `src/` is what builds them (`build.py` inlines it into the pages, `shoot.py` takes the pictures). Their agents, servers and paths are made up.

## Background notes

`docs/mobile/notes/` holds the notes written along the way: the shared-state design and its step table, the protocol versions' design, and the test plan of the first slice. They say what was true when written: check them against the code.
