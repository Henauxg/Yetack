# Inside `nix develop`, or from a plain terminal: nix develop -c just <recipe>
# The shared recipes, such as `docs` and `check-python`, are in `docs/standards/just/`. Those here replace the ones of the same name.
import 'docs/standards/just/rust.just'
import 'docs/standards/just/python.just'

# The mobile app's features and dictation's GPU module have builds of their own.
cargo_scope := "--workspace"

# The dev shell's rustfmt is the nightly one, and it has no rustup.
cargo_fmt := if env("IN_NIX_SHELL", "") == "" { "cargo +nightly fmt" } else { "cargo fmt" }

# Adds the standard's lints, and makes Cargo's own warnings errors too, such as the one for an unused dependency.
deny_warnings := "--config \"build.warnings='deny'\" -- -D warnings " + clippy_lints

# Lists the recipes.
default:
    @just --list

# The Linux daemons build first, so that the ones the app carries come from its own commit.

# Runs the app, which also starts the local background service when the config asks for it.
run: linux-daemon speech-dlls
    cargo run --release -p cockpit_desktop

# Runs the app with dictation on the GPU too, as releases build it (docs/development.md).
run-gpu: linux-daemon (speech-dlls "release" "gpu")
    cargo run --release -p cockpit_desktop --features gpu

# On Wayland, the desktop finds a window's icon through a desktop entry named after the app ID:
# GTK 3 cannot send the icon itself, and a build from source installs no entry. The entry stays
# out of the app menu, since a build from source puts no `yetack-desktop` on the PATH. It gives
# the icon's path: KWin does not find the icon by name in the user's folder.

# Gives a build from source its window icon on Wayland: a desktop entry, out of the app menu, and the icon.
[linux]
desktop-entry:
    #!/usr/bin/env sh
    set -eu
    data="${XDG_DATA_HOME:-$HOME/.local/share}"
    icon="$data/icons/hicolor/scalable/apps/yetack.svg"
    install -Dm644 crates/cockpit_desktop/assets/yetack.svg "$icon"
    mkdir -p "$data/applications"
    {
        grep -v '^Icon=' contrib/yetack-desktop.desktop
        printf 'Icon=%s\n' "$icon"
        echo NoDisplay=true
    } > "$data/applications/yetack-desktop.desktop"
    echo "installed $data/applications/yetack-desktop.desktop: restart the app to see its icon"

# The Rust toolchain's own linker builds the static Linux daemons on any host, Windows included.
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER := "rust-lld"
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER := "rust-lld"

# Needs the targets: rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl. The
# app's "Update" and "Add a server" send a server the daemon for its CPU, and the server then
# builds nothing. A loop's status is its last command's, so each failed copy stops the recipe at
# once: `run` would otherwise start the app beside an older daemon.

# Builds the static Linux daemons for x86_64 and aarch64 beside the app's debug and release builds.
[unix]
linux-daemon: says-without-sccache
    cargo build --release --locked --target x86_64-unknown-linux-musl --target aarch64-unknown-linux-musl -p yetack --bin yetack
    for cpu in x86_64 aarch64; do for profile in debug release; do mkdir -p "target/$profile" && cp "target/$cpu-unknown-linux-musl/release/yetack" "target/$profile/yetack-$cpu-linux" || exit 1; done; done

# Builds the static Linux daemons for x86_64 and aarch64 beside the app's debug and release builds.
[windows]
linux-daemon: says-without-sccache
    cargo build --release --locked --target x86_64-unknown-linux-musl --target aarch64-unknown-linux-musl -p yetack --bin yetack
    foreach ($cpu in 'x86_64', 'aarch64') { foreach ($profile in 'debug', 'release') { New-Item -ErrorAction Stop -ItemType Directory -Force "target/$profile" | Out-Null; Copy-Item -ErrorAction Stop "target/$cpu-unknown-linux-musl/release/yetack" "target/$profile/yetack-$cpu-linux" } }

# As in the Windows zip. On Linux the app finds its libraries by the path built into it.
# Copies the speech library's DLLs into target/<profile>/speech, where the app looks for them.
[windows]
speech-dlls profile="release" features="": says-without-sccache
    powershell.exe -NoLogo -ExecutionPolicy Bypass -File contrib/transcribe/speech-dlls.ps1 {{profile}} {{features}}

# As in the Windows zip. On Linux the app finds its libraries by the path built into it.
# Copies the speech library's DLLs into target/<profile>/speech, where the app looks for them.
[unix]
speech-dlls profile="release" features="":
    @true

# The script builds the app alone, as `run` does: built with the daemon, the two would unify their
# features and build the app twice.
# Builds the daemon program and the app in release mode.
[windows]
build: speech-dlls
    cargo build --release -p yetack

# Builds the daemon program and the app in release mode.
[unix]
build: says-without-sccache
    cargo build --release -p yetack -p cockpit_desktop

# Runs what CI runs on this system, and checks the format, the docs' build, the Python and shell scripts and the files the docs name.
check: check-rust check-js test-js check-python shellcheck check-docs

# Runs the workspace's tests.
test: says-without-sccache
    cargo test -q --workspace --locked
    cargo test -q -p cockpit_client --features russh --locked
    cargo test -q -p cockpit_mobile --features app --locked

# The app without dictation, the SSH client in the process and the mobile app's window hold code that
# the workspace's build leaves out.

# Runs clippy as CI does, and finds unused dependencies.
clippy: needs-rust-1-100 says-without-sccache
    cargo clippy -q --workspace --all-targets --locked {{ deny_warnings }}
    cargo clippy -q -p cockpit_desktop --no-default-features --all-targets --locked {{ deny_warnings }}
    cargo clippy -q -p cockpit_client --features russh --all-targets --locked {{ deny_warnings }}
    cargo clippy -q -p cockpit_mobile --features app --all-targets --locked {{ deny_warnings }}

# Needs the Rust target and the NDK's compiler: see "The mobile app" in docs/development.md.

# Runs clippy on the mobile app's Android code.
clippy-android: needs-rust-1-100 says-without-sccache
    cargo clippy -q -p cockpit_mobile --features app --target aarch64-linux-android --locked {{ deny_warnings }}

# Dictation's crate builds transcribe.cpp and ggml from C++, which takes minutes in a new worktree.
# Without it, the app builds without the `voice` feature, so code behind it is left out.

# Runs `check` without dictation and the docs' build: the usual check, unless the change touches dictation.
check-fast: fmt-check clippy-fast test-fast check-js test-js check-python shellcheck check-docs

# Runs the workspace's tests without dictation.
test-fast: says-without-sccache
    cargo test -q --workspace --exclude cockpit_voice --exclude cockpit_desktop --locked
    cargo test -q -p cockpit_desktop --no-default-features --locked
    cargo test -q -p cockpit_client --features russh --locked
    cargo test -q -p cockpit_mobile --features app --locked

# Runs clippy without dictation.
clippy-fast: needs-rust-1-100 says-without-sccache
    cargo clippy -q --workspace --exclude cockpit_voice --exclude cockpit_desktop --all-targets --locked {{ deny_warnings }}
    cargo clippy -q -p cockpit_desktop --no-default-features --all-targets --locked {{ deny_warnings }}
    cargo clippy -q -p cockpit_client --features russh --all-targets --locked {{ deny_warnings }}
    cargo clippy -q -p cockpit_mobile --features app --all-targets --locked {{ deny_warnings }}

# `merge_loop.py` runs these two when main moved after every check passed (docs/standards/just/README.md).

# Checks a finished branch again once it holds the newer main: `check-fast` without the tests.
check-merge: fmt-check clippy-fast check-js check-python shellcheck check-docs

# Runs one crate's tests, with the features `test-fast` gives it.
test-crate crate: says-without-sccache
    cargo test -q -p {{ crate }} --locked {{ if crate == "cockpit_desktop" { "--no-default-features" } else if crate == "cockpit_client" { "--features russh" } else if crate == "cockpit_mobile" { "--features app" } else { "" } }}

# deno.json sets what they check. Deno must be the dev shell's version, which CI installs too.

# Lints the scripts the apps run in their pages and checks their types, and checks the format of the scripts and the style sheets.
check-js:
    deno lint -q
    deno check -q crates
    deno fmt -q --check

# The tests of the page scripts are `*_test.js` files beside them, which deno.json finds. They read
# the scripts and ghostty-web from the files, and import nothing from the network.

# Runs the tests of the scripts the apps run in their pages.
test-js:
    deno test -q --allow-read=crates

# Checks the shell scripts in contrib/, and the ones the app runs on a server.
[unix]
shellcheck:
    shellcheck -s sh contrib/update-daemon.sh contrib/install-daemon.sh contrib/release/build.sh contrib/release/install.sh contrib/release/speech-libs.sh contrib/readme-screenshot.sh contrib/mobile-screenshots.sh contrib/mockup-stylesheet.sh contrib/android/build-apk.sh contrib/android/github-apk.sh crates/cockpit_desktop/src/server_daemon_receive.sh crates/cockpit_desktop/src/server_daemon_probe.sh

# Checks the shell scripts, on Linux only.
[windows]
shellcheck:
    @echo "shellcheck runs on Linux only"

# A path in backticks names a file when it ends with one of the repository's paths, such as
# `ui/transcript.js`. The standard's copy is left out: its examples name files of no project.

# Checks that the files the docs name exist.
[unix]
check-docs:
    #!/usr/bin/env sh
    set -eu
    files=$(git ls-files)
    missing=$(grep -ohE '`[A-Za-z0-9_./-]+\.(rs|js|css|sh|md|nix|toml)`' AGENTS.md README.md CONTRIBUTING.md docs/*.md crates/*/AGENTS.md | tr -d '`' | sed -E 's#^(\.\.?/)+##' | sort -u | while read -r path; do printf '%s\n' "$files" | grep -qE "(^|/)$(printf '%s' "$path" | sed 's/[.]/[.]/g')$" || echo "$path"; done)
    [ -z "$missing" ] || { printf 'The docs name files that do not exist:\n%s\n' "$missing" >&2; exit 1; }

# Checks the files the docs name, on Linux only.
[windows]
check-docs:
    @echo "the docs' check runs on Linux only"

# Prints an app's style sheet (desktop or mobile), for a mockup.
mockup-stylesheet app="desktop":
    @sh contrib/mockup-stylesheet.sh {{ app }}

# Formats the code: the Rust with nightly rustfmt, the page scripts and the style sheets with Deno, the Python with ruff.
fmt: fmt-rust fmt-python
    deno fmt -q

# The service's agents stop with it and resume at its next start. On a server, nothing starts it
# again by itself.

# Stops this machine's background service, so that the app's next start runs the fresh build.
[unix]
service-restart:
    #!/usr/bin/env sh
    set -eu
    lock=$(readlink -m "${XDG_STATE_HOME:-$HOME/.local/state}/yetack/serve.lock")
    holder() {
        find /proc/[0-9]*/fd -maxdepth 1 -type l -printf '%l\t%p\n' 2>/dev/null |
            awk -F '\t' -v lock="$lock" '$1 == lock { split($2, parts, "/"); print parts[3]; exit }'
    }
    pid=$(holder)
    if [ -z "$pid" ]; then
        echo "no background service runs here"
        exit 0
    fi
    kill -TERM "$pid"
    tries=0
    while [ -n "$(holder)" ]; do
        tries=$((tries + 1))
        if [ "$tries" -gt 30 ]; then
            echo "the service, pid $pid, did not stop within 30 seconds" >&2
            exit 1
        fi
        sleep 1
    done
    echo "the service stopped; the app's next start runs the new build"

# The commit must be on GitHub. The binary's path defaults to ~/.local/bin/yetack.

# Updates a server's daemon to this checkout's commit.
[unix]
update-server host binary="":
    #!/usr/bin/env sh
    set -eu
    binary='{{ binary }}'
    if [ -z "$binary" ]; then
        binary="$(ssh '{{ host }}' 'echo "$HOME"')/.local/bin/yetack"
    fi
    exec ssh '{{ host }}' sh -s -- --commit "$(git rev-parse HEAD)" --binary "$binary" <contrib/update-daemon.sh

# The tree must be committed: the files are built from HEAD, in an Ubuntu 24.04 container.

# Builds the Linux release files and SHA256SUMS in dist/. On Windows, run it from Git Bash.
release:
    #!/usr/bin/env sh
    set -eu
    dist="$PWD/dist"
    # Docker Desktop takes a Windows path, and Git Bash would rewrite the container's paths.
    if command -v cygpath >/dev/null; then
        export MSYS_NO_PATHCONV=1
        dist=$(cygpath -m "$dist")
    fi
    if [ -n "$(git status --porcelain)" ]; then
        echo "commit or stash your changes first: the release builds HEAD" >&2
        exit 1
    fi
    # This version's Windows zip and app stay in dist/ and go into SHA256SUMS. Any other file
    # would be published with the release, so the recipe refuses it.
    version=$(cargo pkgid --locked -p yetack | sed 's/.*[#@]//')
    : "${version:?could not read the version from Cargo.lock}"
    mkdir -p dist
    for file in dist/*; do
        [ -e "$file" ] || continue
        case "${file#dist/}" in
            "yetack-desktop-$version-windows-x64.zip" | "yetack-desktop-$version-windows-x64.exe") ;;
            yetack-*-x86_64-linux | yetack-*-aarch64-linux | yetack_*_amd64.deb | yetack-*.x86_64.rpm \
                | yetack-desktop-*-x86_64-linux.tar.gz | yetack.service | SHA256SUMS)
                rm -f "$file" ;;
            *)
                echo "$file is not a file of release $version: move it out of dist/ first" >&2
                exit 1 ;;
        esac
    done
    # A release without them leaves the Windows apps with no update.
    for file in "yetack-desktop-$version-windows-x64.zip" "yetack-desktop-$version-windows-x64.exe"; do
        if [ ! -e "dist/$file" ]; then
            echo "dist/ lacks $file: download it from the Release Windows workflow first (docs/releasing.md, step 2)" >&2
            exit 1
        fi
    done
    docker build -q -t yetack-release contrib/release >/dev/null
    # Git for Windows writes CRLF line ends into an archive, as it does on checkout. The packages
    # need LF. tar -m dates every file now: with the commit's dates, cargo would reuse the cached
    # builds of a later commit.
    git -c core.autocrlf=false -c core.eol=lf archive --format=tar HEAD | docker run --rm -i \
        -e YETACK_SOURCE_COMMIT="$(git rev-parse HEAD)" -e OWNER="$(id -u):$(id -g)" \
        -v "$dist:/out" \
        -v yetack-release-registry:/opt/cargo/registry \
        -v yetack-release-target-24.04:/src/target \
        yetack-release sh -c 'tar -xm && exec sh contrib/release/build.sh'
    ls -l dist

# Needs Xvfb, openbox, wmctrl, xdotool and ImageMagick: see the script.

# Retakes the README's pictures, docs/images/<scene>.png, from the scenes of the demo's showcase.
[unix]
readme-screenshot: says-without-sccache
    cargo build -q --release -p cockpit_desktop
    sh contrib/readme-screenshot.sh

# The `app` feature is off in every other build: see "Crates" in docs/architecture.md.

# Runs the mobile app in a window of a phone's size: `just mobile --demo` shows made-up agents.
mobile *args: says-without-sccache
    cargo run -p cockpit_mobile --features app -- {{args}}

# Needs the Android SDK and NDK, a JDK and dx: see the script.

# Builds the mobile app's debug APK, target/android/yetack-mobile-debug.apk.
[unix]
mobile-apk *abis: says-without-sccache
    contrib/android/build-apk.sh {{abis}}

# Needs gh, java and the Android SDK's build tools: see the script. The branch must be pushed.
# PowerShell finds no `sh` on most Windows computers, and git runs an alias with the one it ships.

# Builds the mobile app's debug APK on GitHub, and signs it with this computer's debug key.
mobile-apk-github *abis:
    @git -c alias.sh=!sh sh contrib/android/github-apk.sh {{abis}}

# Needs Xvfb, openbox, wmctrl, xdotool and ImageMagick: see the script.

# Takes a picture of each scene of the mobile app's demo, target/mobile-screenshots/<scene>.png.
[unix]
mobile-screenshots *scenes: says-without-sccache
    cargo build -q -p cockpit_mobile --features app
    contrib/mobile-screenshots.sh {{scenes}}
