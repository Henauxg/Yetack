# The Android app: handoff

Written on 2026-12-26, for an agent on another computer that goes on with the Android app. It says what `main` does not: what was decided, what is left and in which order, what nobody tried, and the traps.

This branch, `docs/mobile-handoff`, is not for `main`, which holds no mockups. Work on branches of your own, from `origin/main`. When the state changes, update this page here: merge `main` in, never force-push, and keep private names, hosts and paths out, since the repository is public.

Read first, from `main`: [AGENTS.md](../../AGENTS.md) and [develop.md](../standards/develop.md) (how to work), [architecture.md](../architecture.md) ("How the apps share the work" and "Mobile app"), [development.md](../development.md) ("The mobile app", "CI"), and the phone's entries near the end of [todos.md](../todos.md).

## Where it stands

Everything built is on `main`. No branch of the phone's work is open.

The maintainer has never installed the app. They will once the phone's work is done, so no merge waits for a trial on their phone. What to try there is collected [below](#to-try-on-a-real-phone).

On `main` since the last handoff of 2026-12-22:

| What | Commit |
|---|---|
| The tabs list only the files the user opened | `4e45118c` |
| The app starts again when its web view ends, and serves images by address | `1d200dc8` |
| Start an agent, resume a session | `1a3ca511` |
| Move and fork a conversation, from a refused Resume too | `3cea6646` |
| Notes go after 8 seconds, but for errors | `7575eec7` |
| The agent menu has the desktop's row actions | `f7df6366` |
| An MCP sign-in names its site before it opens, in both apps | `ae15869d` |
| The agent map | `7729a91f` |
| Quote the lines of a file, in both apps | `abaa3738` |
| A terminal on two devices follows the client typed on last | `444d992c` |
| CI lints the Android code and builds the APK | `6e8913f3` |
| jni 0.22, for the Keystore and the clipboard | `822246f5`, `ea6c5cbb` |
| `just mobile-apk-github`: the APK built on GitHub, signed on your computer | `d1f58b82` |
| Dictation | `5dfa5f54` |
| The new agent form is kept when Android ends the app | `a9027154` |
| The phone keeps its preferences: projects, grouping, filter, open files | `44efa829` |
| A banner when another agent needs the user, while the app is open | `1d2c0eb3` |
| "Notifications" in the agent menu mutes one agent's banner | `1fbd9646` |
| The projects' page and a page for each: name, color, rules, Keep, Delete | `493325b5` |
| Images and the "/" commands in the new agent form | `39d4d57b` |
| The chat's "/" list closes once a dictation changes the message | `a9c1252d` |
| A terminal shown at the size its shell writes for, on both apps | `d7606cc8` |
| The pages of the profiles and the model servers | `0aaa1b13` |
| The Letters field in "Add a profile", in both apps, and the width of the port field in "Add a server" | `54cc78da` |
| The order of the profiles, and their copy to another machine | `d742b8bd` |
| The app lock, and the Settings page | `05e5cca2` |

## What is left

Nothing here is agreed as the next step: ask the maintainer which one comes first. Ask before a design change too, with your recommendation, and make a mockup first for a new screen.

| | What | First |
|---|---|---|
| 1 | Notifications in the background: the maintainer can live without them for now | a measure of the battery |

1. **Notifications in the background.** The banner shows only while the app is open. Android ends the link of an app behind others within minutes.
   - A foreground service could hold the link. Android 14 asks each service for a type. `specialUse` fits a link that stays, and `dataSync` is limited to 6 hours a day once the app targets Android 15. A permanent notification comes with it.
   - Android's pages do not say whether such a service keeps the network while the phone sleeps (Doze). An app exempt from the battery optimization does.
   - Nobody measured what it costs. The app sends a keepalive to each server every 15 seconds, and each daemon a ping every 30: on mobile data that would keep waking the radio, so the interval has to grow first.
   - The maintainer said on 2026-12-25 that no notification while the phone is locked is fine for now.

To-dos that wait, as the maintainer said: "Find in the chat", and marking the lines a new read of a file changed. Dictation gives Android's recognizer no names from the project: see on a real phone whether it needs them.

## What the maintainer decided

Do not ask these again.

- **Parity.** A feature that both apps could have is designed and built for both at the same time. The agent menu aims at everything the desktop's row menu has.
- **Navigation.** No bottom bar. A tap on an agent opens its chat, whose top bar has back, the title, the tabs and a menu.
- **Selection.** The phone selects an agent only while its page is open, and asks a server only for what a screen shows.
- **Files.** The tabs list only the files the user opened. Lines are quoted in code by a long press, in prose by Android's text selection, with a way to switch.
- **Moving a conversation** uses layout B of its mockup, and the agent map layout A.
- **An MCP sign-in** shows the site's host first, then one tap opens it.
- **A terminal** asks the keyboard not to learn, and keeps its suggestions. On two devices, the client typed on last sets the size and answers the shell's queries.
- **Dictation** uses Android's own recognizer, to see whether that is enough. It listens on the phone when it can, and asks once before it uses the speech service, which may send the voice to its maker. The microphone is in all four fields: the message, a quote's comment, a question's "Other" and a new agent's first message. The words go straight in the message, and the tools give way to a cross, the level and a tick (layout B).
- **APKs** are signed on the maintainer's computer with its debug key. No signing key goes to GitHub.
- **Notifications.** A banner only when an agent needs the user, not when it finishes. On or off for each agent, in its menu. None in the background for now.
- **Projects.** A list, then a page for each project (layout A). Delete asks first. The desktop's order by a drag is left out.
- **Profiles.** A list for each machine, then a page for each profile (layout A), with a line between its parts. A switch, "Use a custom model server", shows the menu of servers. The phone also adds, starts, stops and removes model servers.
- **The order of the profiles** has a page of its own, where a handle drags each profile (layout A). Each app keeps its own order.
- **The copy of the profiles** shows the machine they come from, and takes their letters too, in both apps.
- **The app lock** is on from the first start, and off with the reason shown on a phone without a PIN. It locks after 1 minute away by default. The preview in the recent apps is blank while it is on. Turning it off asks for the fingerprint or the PIN. It covers only the screen: the SSH key asks for nothing. It is on a Settings page, opened by a gear on the agents list (layout A).
- **CI's APK** is thrown away: that job only checks.

## To try on a real phone

The emulator and the demo stood in for all of this. On the maintainer's phone, once the work is done:

- The first start: the app makes its SSH key, in the secure chip if the phone has one. The emulator has none.
- The app lock: the fingerprint and the PIN, a return after a minute away, the preview in the recent apps, and turning it off. It was tried on the emulator with Android 14 only. Android 9 and 10 ask on another page, and up to Android 12 the lock also refuses screenshots.
- Log in to a real server, send a message, send another during a turn, stop, resume.
- Start an agent, move a conversation, and sign in to an MCP server, on a real server.
- The banner: another agent asks while a chat, a file or a form is open. The swipe up, and Open.
- Projects, the grouping and open files after Android ended the app.
- An image from the phone's gallery in a new agent's first message, and the "/" list with the phone's own keyboard.
- Profiles: add one, sign in with each kind of login, change a field with the phone's own keyboard and go back, and start and stop a model server.
- The order of the profiles: drag one by its handle. A handle is near the right edge, where Android's back gesture starts. Drag one past the end of a list that scrolls.
- Copy the profiles from one real server to another.
- The long press on a project's name. A new rule with the phone's own keyboard up.
- Dictation: the question before the speech service, Android's own permission, a language to download, words after typed text, Send and Start pressed while it listens, French, and names from a project.
- The long press on an agent's row and on a file's line. The shortened foot under a diff while a quote waits.
- A terminal with the phone's own keyboard, paste, and the same terminal open on a computer. No keyboard but Google's was ever tried.
- An update installed over the app keeps the key and the servers. On the emulator, it did across the update from jni 0.21 to 0.22.4.

An app signed with one computer's debug key does not update one signed with another's: `adb` refuses it, and uninstalling deletes the phone's SSH key and its servers. So build the APKs meant for the phone on the maintainer's own computer.

## Build and test it

- **An APK without a local build**: `just mobile-apk-github` on a pushed branch, in about five minutes. `just mobile-apk-github x86_64` gives the emulator's.
- **CI on a branch** runs only when started: `gh workflow run ci.yml --ref <branch>`. It covers `just check-fast` but for the Rust format, `shellcheck` and the docs' check.
- **The demo in the phone's window**: `just mobile --demo <scene>`. It reaches no server, and refuses every send.
- **The demo on Android**: the app has no command line there. On a throwaway branch, make `main.rs` open a scene (`arguments.demo.or(Some(demo::Scene::Terminal))`), push it, and run the recipe above. Never merge it, and delete the branch.
- **The SSH login without a real server**: a small `russh` server on your computer, which the emulator reaches at `10.0.2.2`. It accepts one public key and prints the fingerprint of each login. That is how the Keystore's key was checked across the jni update. The app's debug build lets `adb shell run-as io.github.henauxg.yetack` read and write its files, `servers.json` and `known_hosts` among them.
- **The daemon's `bridge` exists only on Unix**, so a Windows computer cannot serve the app: use Linux or WSL.
- **The app lock on the emulator**: `adb shell locksettings set-pin 1234` sets a PIN, and `adb shell am start -a android.settings.FINGERPRINT_ENROLL` opens the fingerprint setup. `adb emu finger touch 1`, then `adb emu finger remove`, is the finger. Removing the PIN also deletes the fingerprint.
- **The recognizer** is missing on a computer's window, where the demo has a made-up one. The emulator's was not tried.

## Traps found on the way

- This Dioxus fork writes a `bool` attribute as the text "true" or "false", except for names it knows: write `inert` as `x.then_some(true)`.
- wry makes the web view after the activity's first `onStart` and `onResume`. An object made in `onWebViewCreate` misses both, so it reads the activity's `lifecycle` for its first state.
- The page's animation frames wait while the app is behind, and run at the next return. What waits for one frame can then act on the wrong return.
- A `key` on an element nested in an `rsx!` template is dropped. To mount an element afresh, put it in a `for` over a list of one.
- `initial_value` sets only the default value: a field the user typed in keeps its text. The composer writes its field through `document::eval`.
- A script started with `document::eval` may not run yet when a component first shows. What talks to one waits for its signal, as `DictationLanguages` does.
- In tests, `VirtualDom::wait_for_work` returns only for a render: make the test's root read the signal it waits on.
- A tap on a button takes the focus off a text field, and Android closes the keyboard: such buttons prevent the mouse down.
- The window's web engine is newer than a phone's. The emulator's web view was Chromium 113, and showed faults the window hides.
- jni 0.22 clears the exceptions of its own calls and keeps some in its error: `JavaError::take` in `platform/android.rs` reads both. A thread it attaches stays attached unless the call asks otherwise.
- Memory: do not run an Android build beside another build. With 16 GB, one build job at a time, or GitHub's machines.
- Gradle's daemon keeps the build's output pipe open: a script that waits on that pipe never ends. Check for the APK instead.
- On Windows:
  - PowerShell may find no `sh`: `just mobile-apk-github` goes through git's. `just mockup-stylesheet` still calls `sh` itself, so run it from Git Bash.
  - Two daemon tests that make symlinks fail with OS error 1314 without the right to make them.
  - Python scripts that edit files must keep each file's line endings.

## The mockups and the notes

- `docs/mockups/mobile/` holds the approved round 3: `index.html` lists the screens, `frames/` has one picture each, and `src/` builds them (`build.py`, `shoot.py`). Its names and paths are made up. Later mockups replaced some screens: the map, moving, the MCP sign-in, file quotes and dictation. Their choices are above, and the app shows the result. For a new one, `just mockup-stylesheet mobile` prints the app's real style sheet.
- `docs/mobile/notes/` holds the design notes of the first slices. They say what was true when written, and parts are out of date: check them against the code.
