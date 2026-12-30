# Development

Read [AGENTS.md](../AGENTS.md) first: it says how to develop, and points to the architecture and the coding standard.

## Set up a new clone

Some of the `just` commands and the coding standards come from the git submodule [dev-standards](https://github.com/Henauxg/dev-standards). `just` does not start without it. In a new clone, run:

```sh
git submodule update --init dev-standards
just install-dev-standards   # needs Deno 2.9 or later
```

With Nix, run the second command in the dev shell, which has just and Deno. The dev shell does not start before the first command.
Run both commands again after a pull that changes `dev-standards`, and in a worktree made with `git worktree add`. `just add-worktree <branch>` makes a worktree that is ready to use.
`cargo` builds the app without this setup, but also without the shared settings: a dev build then has the full debug info of the workspace's crates, and a Windows build uses Visual Studio's linker.

## Build and run

After the [setup](#set-up-a-new-clone), everything runs inside the dev shell, which needs Nix 2.27 or later and has stable Rust, nightly rustfmt, clippy, just, shellcheck, Deno, Python and the WebKitGTK libraries:

```sh
nix develop
just             # lists the recipes
just run         # builds the Linux daemons it carries, then builds and runs the app
just check       # the tests, clippy and Deno's checks as CI runs them, the format, the docs' build, shellcheck on the shell scripts, and ruff and ty on the Python scripts
just check-fast  # the same without the docs' build and dictation's crate, which builds C++: the usual check, unless the change touches dictation
just fmt         # formats the code: the Rust, the page scripts, the style sheets and the Python scripts
```

With [direnv](https://direnv.net), run `direnv allow` once in the checkout: the dev shell then loads whenever you enter the folder, with no `nix develop`. [nix-direnv](https://github.com/nix-community/nix-direnv) caches it, so that it loads at once after the first time. Put your own additions in `.envrc.local`, which git ignores.

The recipes run cargo with quiet flags, so the output stays short. [standards/just/](./standards/just/README.md) holds those that all projects share, and the rules for the others.
For a quick build without the tests, run `cargo check -q --workspace --all-targets`.
To see the values of variables in a debugger, build with `CARGO_PROFILE_DEV_DEBUG=full`, as [build_speed.md](./standards/rust/build_speed.md#set-them-up) describes. In this workspace, the first such build compiles only the workspace's own crates again.
After the setup, the coding standard's settings apply on their own. The workspace lints set clippy, together with the shared settings, which `.cargo/config.toml` includes. The root `rustfmt.toml` sets rustfmt, which must be the dev shell's nightly one. The recipes give clippy the rest of the standard's lints, so run `just clippy` or `just clippy-fast` rather than a plain `cargo clippy`.
The Python scripts in `experiments/voice-bench/scripts/` follow [the Python standard](./standards/python/README.md). `just check-python` checks them with ruff and ty, on the computer and in CI. The dev shell has both tools. Outside it, `just check-python`, `just check`, `just check-fast`, `just check-merge` and `just fmt` need [uv](https://docs.astral.sh/uv/) 0.9.17 or later (`winget install astral-sh.uv` on Windows). uv installs ruff and ty in `.python-tools`, which git ignores, on the first run in a checkout.

The scripts the apps run in their pages are `.js` files beside the Rust files that load them with `include_str!`. `just check-js` lints them, checks their types and checks their format with Deno, which the root `deno.json` sets up, and `just fmt` formats them and the style sheets, at 100 columns as rustfmt does. CI installs the dev shell's version of Deno, 2.9.8, so that both format alike, and outside the dev shell, as on Windows, `just check` and `just fmt` need that version too (`winget install DenoLand.Deno --version 2.9.8`). The scripts of dev-standards, such as those of the `implementation` skill and of `just update-standard`, run with Deno too. Deno's lint drops its two rules against `window`, which are for its own runtime: a page's script has a window. The type check reads the scripts as JavaScript with `checkJs`, and `crates/cockpit_app/page_scripts/page_scripts.d.ts` declares the `dioxus` object that Dioxus gives each script and the globals the scripts put on `window`. It is not strict yet: most variables and parameters have no type, and the check finds misspelled properties, wrong calls and DOM elements used as the wrong kind.

`just test-js` runs the page scripts' tests with Deno, and `just check` and CI run it too. A test is a `*_test.js` file beside the script it tests, which the root `deno.json` finds. A page script's pure logic goes in a file of its own that uses no `dioxus`, and the Rust code joins it in front of the script that calls it, with `concat!` of the two `include_str!`s, so that the page still gets one script; `page_scripts.d.ts` declares its functions for the type check, as for `ui/find_stops.js`. A page script is no module, since Dioxus runs it whole, so a test loads its top-level functions with `loadPageScript` from `crates/cockpit_app/page_scripts/testing.js`, which also has an `assertEquals`. The tests import no `node:` module, whose types would change the page scripts' timers in the type check, and no package, which would need the network. They may read the files under `crates/` and nothing else. A test of code that may hang, as ghostty-web's WebAssembly, runs it in a `Worker` and stops the worker on a timeout, as `terminal_page/osc8_filter_test.js` does.

On Wayland, the desktop finds the window's icon through a desktop entry, which a build from source does not install, so KWin and the taskbar show a generic icon. `just desktop-entry` installs one for your user in `~/.local/share`, kept out of the app menu, with the icon. Restart the app to see it. Delete both files before you install a packaged Yetack, whose menu entry this one would hide: `rm ~/.local/share/applications/yetack-desktop.desktop ~/.local/share/icons/hicolor/scalable/apps/yetack.svg`.

Without Nix, install the packages that [install-from-source.md](./install-from-source.md) lists, then `cargo run --release -p cockpit_desktop`.

Dictation's crate, `cockpit_voice`, builds transcribe.cpp from C++ with cmake, which adds a minute or two to a first build. `cargo build -p cockpit_desktop --no-default-features` builds the app without it.
`--features gpu` adds ggml's Vulkan module, as in releases, and needs the Vulkan headers, SPIRV-Headers and glslc (`glslc libvulkan-dev spirv-headers` on Ubuntu 24.04 and newer, the Vulkan SDK on Windows, already in the dev shell). Its first build takes several minutes more, for the shaders. `just run-gpu` runs the app with it. On NixOS the GPU's driver also needs `hardware.graphics.enable`. `VOICE_TEST_PROCESSOR=gpu` has the test below load the model on a dedicated GPU.
`cargo run --release -p cockpit_voice --example dictate -- <models folder>` dictates in a terminal. An ignored test runs the real models on a recording: `VOICE_TEST_MODELS=<models folder> VOICE_TEST_WAV=<16 kHz mono 16-bit WAV> cargo test --release -p cockpit_voice -- --ignored --nocapture`. The app keeps the models in `voice-models` in its state folder.

transcribe.cpp builds as shared libraries: its own, ggml's two, and a CPU module for each level of x86_64 instructions, which the library loads from its own folder. Each build finds them in one place:

| Build | The app | The speech library |
| --- | --- | --- |
| cargo, on Windows | `target\<profile>\yetack-desktop.exe` | `target\<profile>\`, beside the app: `transcribe.dll`, `ggml.dll`, `ggml-base.dll` and the `ggml-cpu-*.dll` files, which transcribe-cpp-sys's build copies there. `just speech-dlls <profile>` copies them into `target\<profile>\speech\` too, as in the zip, and `just run` and `just build` run it. The app takes `speech\` first: after an upgrade of the library, run `just speech-dlls` again, or the old copy there turns dictation off |
| cargo, on Linux | `target/<profile>/yetack-desktop` | `target/<profile>/build/transcribe-cpp-sys-<hash>/out/lib`, or `build/transcribe-cpp-sys/<hash>/out/lib` from Cargo 1.100 (`out/lib64` on Fedora and others), which the build scripts put in the run path of the app, its tests, and the voice crate's tests and examples |
| The Windows zip | `yetack-desktop.exe` | `speech\` beside the app |
| The `.deb` and the `.rpm` | `/usr/bin/yetack-desktop` | `/usr/lib/yetack` |
| The tarball | `yetack-desktop` | `lib/` beside the app, and `~/.local/lib/yetack` once `install.sh` has copied it |
| Nix | `$out/bin/yetack-desktop` | `$out/lib/yetack` |

On Windows the app starts without the DLLs, with dictation off, and Settings' Voice tab says why.
The dev shell turns off `NIX_ENFORCE_PURITY`: its check would drop the paths into `target` from the app's link and its run path.
A build with clang-cl rather than Microsoft's compiler needs `TRANSCRIBE_CMAKE_ARGS` as the release's workflow, `.github/workflows/release-windows.yml`, sets it.

Releases are built as [releasing.md](./releasing.md) says.

## The mobile app

`cockpit_mobile` builds only with its `app` feature, so `cargo check --workspace` passes over it. Name both:

```sh
cargo check -p cockpit_mobile --features app --all-targets
cargo test -p cockpit_mobile --features app
cargo test -p cockpit_mobile --features app -- --ignored   # needs sshd and ssh-keygen
```

`just check` runs clippy on this crate, and its tests except the ignored ones. The [architecture](./architecture.md#mobile-app) says how the crate is split.

- `just mobile` opens the app in a window of a phone's size, with the libraries the desktop app needs. `just mobile --demo` shows made-up servers and agents, and `just mobile --demo machines` opens another scene: `src/demo.rs` lists them. `just mobile --data <folder>` keeps the app's files in that folder.
- `just mobile-screenshots` takes a picture of each scene under Xvfb, in `target/mobile-screenshots/`.
- `just mobile-apk` builds the debug APK, `target/android/yetack-mobile-debug.apk`. [contrib/android/build-apk.sh](../contrib/android/build-apk.sh) says what it needs.
- `just mobile-apk-github` builds that APK on GitHub instead, from the current branch as it is pushed, and signs it here with this computer's debug key, which never leaves it. The phone can then install it over an app this computer signed before: `adb install -r <the APK it names>`. Uninstalling the app first would delete its SSH key and its servers. [contrib/android/github-apk.sh](../contrib/android/github-apk.sh) says what it needs.

To check the Android code without an APK, use a Rust that rustup installed, since the dev shell has no Android target. Add the target once with `rustup target add aarch64-linux-android`. Then give `ring`'s build the NDK's compiler, `<llvm>` being `toolchains/llvm/prebuilt/linux-x86_64/bin` in the NDK:

```sh
CC_aarch64_linux_android=<llvm>/aarch64-linux-android28-clang \
AR_aarch64_linux_android=<llvm>/llvm-ar \
  just clippy-android
```

## CI

CI (`.github/workflows/ci.yml`) runs on each push to `main` and on each pull request, and a newer push to the same branch cancels the older one's run.
It runs without Nix, on Linux and on Windows: it lints with `just clippy`, as `just check` does, and tests the workspace and the mobile app's window with plain cargo.
Two more jobs cover Android: one lints the mobile app for `aarch64-linux-android` with `just clippy-android`, and one builds its APK, to check the Kotlin code, the manifest and the script. The second runs the Mobile APK workflow (`.github/workflows/mobile-apk.yml`), which `just mobile-apk-github` starts too, and throws the APK away.
Before they run a recipe, the Linux job, the Windows job and the Android lint job [set up the clone](#set-up-a-new-clone). The builds of the APK and of a release do not need the setup.
CI's Windows job is the only real Windows test.
To run it on another branch, use `gh workflow run ci.yml --ref <branch>` or the Actions tab's "Run workflow".
The Release workflow (`.github/workflows/release.yml`) runs only when started by hand ([releasing.md](./releasing.md)). It builds the files of a release: the Linux ones in the release's container, and the Windows ones with `.github/workflows/release-windows.yml`. For a release's tag, it also puts them in a draft release. For `main`, it checks before the tag that they build.
[test-and-ci-speed.md](./test-and-ci-speed.md) says how to keep the tests and CI fast.

## Updates

On the first of each month, Dependabot opens pull requests that update the actions, the crates and `flake.lock`, as its settings in `.github/dependabot.yml` say. CI tests the first two. It does not use Nix, so before merging an update of `flake.lock`, run `just check` in its dev shell.

`flake.lock` also decides the version of Deno. When `deno --version` changes in the dev shell, put the new version in `ci.yml` in the same pull request.

`ci.yml` also names the versions of just and uv that it installs. Dependabot updates the action that installs them, but not those versions: change them by hand, to versions that the pinned action has the hashes of. Three jobs install just and Deno, and the Linux job installs uv.

Dependabot leaves Dioxus alone, since it comes from a fork whose hash `flake.nix` also names. CI takes the latest stable Rust by itself.

## Checking Unix code from Windows

The daemon crates have no C dependencies, so their Linux tests build on Windows and run in WSL.

1. Add the target once: `rustup target add x86_64-unknown-linux-musl`.
2. Build the test binaries with `rust-lld` as the linker:

   ```sh
   CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld CARGO_TARGET_DIR=target/musl \
     cargo test --no-run --target x86_64-unknown-linux-musl \
     -p cockpit_daemon -p yetack -p cockpit_client -p cockpit_protocol
   ```

   `cockpit_desktop` does not build this way, because WebKitGTK needs the Linux libraries.
3. Run the test binaries in WSL.

The tests find their programs and scripts through `env!`, which gives Windows paths that Linux reads as relative names.
For the run, replace those paths in the test files with absolute Linux paths, such as the paths of `yetack` and of the update script in `update_daemon.rs`, or the fake `claude` in `e2e.rs`, and don't commit that change.
The `update_daemon` tests fail in about 4 of 10 full runs in WSL, on `main` too, because a start or a stop of the daemon times out over `/mnt/c`.
Run a failing test again on its own.

## Driving the app on Windows

A script can see and act on the demo's real page:

1. Build, then start the demo with its own WebView2 data folder and a debugging port, without showing its window: `WEBVIEW2_USER_DATA_FOLDER=<a scratch folder> WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9333 deno run -A --no-config docs/standards/window_tests/run_hidden_window.ts target/debug/yetack-desktop.exe --demo`.
   The data folder matters when your own app runs: WebView2 keeps one browser per data folder, and that browser keeps the arguments it started with, so the port would not open.
2. Drive it over the Chrome DevTools Protocol from Node 22, which has `fetch` and `WebSocket` built in.
   `http://127.0.0.1:9333/json` lists the page. Then use `Runtime.evaluate`, `Input.dispatchMouseEvent`, `Input.dispatchKeyEvent`, `Input.insertText` and `Page.captureScreenshot`.
   To select text, use `document.createRange` and `getSelection().addRange`.
3. Stop the demo before the next build, because Windows locks a running program's file. To stop it, stop the script.

[standards/window_tests/](./standards/window_tests/README.md) says how to show the window, and lists the limits of a hidden one.

## Claude Code cloud sessions

- `nix develop` fails there, because it cannot download its Rust overlay. Install the desktop's libraries with apt instead: `libwebkit2gtk-4.1-dev libgtk-3-dev libxdo-dev libsoup-3.0-dev libjavascriptcoregtk-4.1-dev`.
- Install just and Deno 2.9.8 without Nix, then [set up the clone](#set-up-a-new-clone).
- Keep the Rust toolchain as new as CI's (`rustup update stable`): a newer clippy in CI can fail a build that passes there.
- To check Windows code, run `rustup target add x86_64-pc-windows-msvc x86_64-pc-windows-gnu`. `cargo clippy --target x86_64-pc-windows-msvc` checks the `cfg(windows)` code, but without the lints that only the recipes add. CI's Windows job applies all of the standard's lints. The tests for the GNU target run under Wine (`apt-get install wine mingw-w64`).
  Wine has no git, cannot open the app's window, show toasts or read symbolic links back. The desktop's GNU test binary needs `WebView2Loader.dll` next to it.
- The disk allowance is small. Use `CARGO_INCREMENTAL=0`, delete `target/*/incremental` and old targets, and never copy the app's binary around.
- To check the screen, run the demo (`yetack-desktop --demo`) under Xvfb with openbox, wmctrl and xdotool, and take screenshots with `import -window root`. Close the window with wmctrl, because xdotool's close aborts GTK.
- An agent started with `isolation: "worktree"` gets a worktree of `main`, so its first step is to check out the working branch. Its next one is to [set up the clone](#set-up-a-new-clone), since a new worktree lacks the copies too.
- Deleting a branch on GitHub returns 403 from these sessions, so the user deletes old branches.

## Updating a server's daemon

[servers.md](./servers.md), "Updating the daemon", says what the app's "Update" button does for the user. The button runs [contrib/update-daemon.sh](../contrib/update-daemon.sh) on the server over SSH, for the commit the app was built from. When the app has the daemon for the server's CPU (x86_64 or aarch64), carried beside it or downloaded from its release, the update sends it, and the script installs it. Otherwise the script builds the daemon on the server, which then needs Rust, git and a checkout of this repository. On a server with Nix, the build runs in the dev shell, which needs Nix 2.27 or later. A Nix build of a tree with uncommitted changes has no commit, so it offers no update. A `cargo` build takes `HEAD`, whatever the tree holds.

A build from source carries the daemons once `just linux-daemon` has run, and `just run` runs it before it starts the app. The recipe cross-builds the static daemon for `x86_64-unknown-linux-musl` and `aarch64-unknown-linux-musl`, and copies them as `yetack-x86_64-linux` and `yetack-aarch64-linux` into `target/debug` and `target/release`, beside the app. The dev shell has both targets. Outside it, add them once with `rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl`. The script checks that the daemon prints the app's release and commit, and refuses another: when you start the app another way, as with `cargo run`, run the recipe again after each commit.

You can also run the script by hand, from a checkout of this repository on your computer:

```sh
ssh <host> sh -s -- --commit <commit> --binary <path> < contrib/update-daemon.sh
```

`<path>` is the absolute path of `yetack` on the server. `--source-dir` names the server's checkout, by its absolute path, when it is not `~/yetack`. In the app's config, `source_dir` per machine does the same. The script builds outside the checkout, and refuses while an agent works, waits for an answer or may hold a scheduled job. Once started, it finishes even when the connection is lost. Running it with `--cancel` makes the update stop before it installs, once its build ends. Once the install has started, `--cancel` says it is too late and exits with 1.

To install a daemon that is already on the server in place of a build, add `--built`:

```sh
ssh <host> sh -s -- --commit <commit> --binary <path> --built <file> --sha256 <sum> --version <text> < contrib/update-daemon.sh
```

Before anything changes, the script checks that `sha256sum <file>` gives `<sum>` and that `<file> --version` prints `yetack <text>`, and exits with 1 otherwise. `yetack --version` prints `yetack <release> (<commit>)`, so `<text>` is `<release> (<commit>)` with the full commit. The script deletes `<file>` when it ends.

Its exit status is:

- 0 when the daemon runs the new version;
- 1 when it failed before anything changed;
- 3 when it refused because of agents;
- 4 when the install or the restart failed;
- 5 when the new daemon did not start and the previous version runs again;
- 6 when another update is running.

The server needs a way to restart the daemon: the `yetack` systemd user service, or a shell script at `~/.config/yetack/start-daemon` that starts the daemon in the background and returns. An install from the app writes that script on a server without a systemd user session. [contrib/yetack.service](../contrib/yetack.service) is an example of the service.

"Add a server" installs a daemon with [contrib/install-daemon.sh](../contrib/install-daemon.sh), the same way: `ssh <host> sh -s -- --built <file> --sha256 <sum> --version <text> < contrib/install-daemon.sh`. It checks the file as the update script does and installs `~/.local/share/yetack/bin/yetack`. With a systemd user session, it writes and starts the `yetack` user service, then prints whether linger is on. Without one, it starts the daemon apart from the SSH session, writes `~/.config/yetack/start-daemon` for later updates, and prints whether the crontab starts the daemon at boot. Either way, it prints where the daemon finds `claude`. With `--check`, it prints only what the daemon needs. It exits with 0 when the daemon runs, 1 when it failed before anything changed, and 4 when the install or the start failed.
