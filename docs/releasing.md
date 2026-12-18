# Releasing

How to publish a release of Yetack, for example `0.1.0`.
A release has up to nine files:

| File | What it is |
| --- | --- |
| `yetack-0.1.0-x86_64-linux` | The daemon and command line for Linux x86_64, static: it runs on any distribution |
| `yetack-0.1.0-aarch64-linux` | The same for ARM servers |
| `yetack_0.1.0_amd64.deb` | The app for Ubuntu 24.04 and newer, and Debian 13, with the daemon beside it |
| `yetack-0.1.0-1.x86_64.rpm` | The same files as the `.deb`, for Fedora and openSUSE |
| `yetack-desktop-0.1.0-x86_64-linux.tar.gz` | The app for any other Linux x86_64 with glibc 2.39 or newer, with the daemon and an `install.sh` |
| `yetack-desktop-0.1.0-windows-x64.zip` | The app for Windows, with its speech library in `speech\` and the Linux daemons for x86_64 and aarch64 beside it, when a Windows machine is at hand. The Windows app's update downloads it and unpacks it |
| `yetack-desktop-0.1.0-windows-x64.exe` | The app of the zip alone, which the update of a Windows app of 0.5.0 or before downloads with the Linux daemons |
| `yetack.service` | The systemd user service that runs the daemon on a server |
| `SHA256SUMS` | The checksum of each file |

The Windows zip and app are built on Windows. The other files are built in Docker, on Linux or on Windows. A release can go out without them: the README sends Windows users to [install-from-source.md](./install-from-source.md) until a release has one, and the Windows app's update says the release has no Windows app.

Each app comes with its speech library, transcribe.cpp, as shared libraries: the DLLs in the zip's `speech\` folder, and the `.so` files in `/usr/lib/yetack` in the `.deb` and the `.rpm`, and in `lib/` in the tarball.
Releases build the app with the `gpu` feature, which adds ggml's Vulkan module (`ggml-vulkan.dll`, `libggml-vulkan.so`) to the library's files, so that dictation runs on a dedicated GPU where there is one.

The release builds in Ubuntu 24.04, which has `libxdo.so.3`. Newer distributions renamed it `libxdo.so.4`, and a program built against `.so.3` does not start there. So the tarball and the `.rpm` carry their own libxdo, which Dioxus's menus link and the app never calls. The app's HTTPS requests go through rustls, with ring for its cryptography, and no OpenSSL. Both are compiled into the app, so their fixes reach users only with a Yetack release. CI runs `cargo deny check advisories` on each push and each Monday (`.github/workflows/advisories.yml`). When it reports an advisory for `rustls`, `rustls-webpki`, `rustls-platform-verifier` or `ring`, update the crate and make a release soon after, even one with nothing else in it.

## 1. Set the version

1. On `main`, set `version` under `[workspace.package]` in [Cargo.toml](../Cargo.toml).
2. Run `cargo check -q --workspace`, which writes the new version into `Cargo.lock`.
3. If the protocol's messages changed since the last release, check that the protocol version in [crates/cockpit_protocol/src/session.rs](../crates/cockpit_protocol/src/session.rs) changed too.
4. Check the release against the current Claude Code. Update Claude Code (`claude update`), then run the app from this checkout. Start an agent, and take it through a turn with a command, an approval, a question, a plan, a message sent while it works, and a stop. When each shows as it should, set the tested version in [crates/cockpit_app/src/state/claude_code_version.rs](../crates/cockpit_app/src/state/claude_code_version.rs) to the version `claude --version` prints. The app shows a note on each agent whose Claude Code is newer than that version.
5. Run `just check`, then commit: `git commit -am "Release 0.1.0"`.
6. Push `main`, start the Release check workflow on it (`gh workflow run release-check.yml`, or the Actions tab's "Run workflow"), and wait for it to pass. It checks that the Linux app finds its speech library in the tarball's layout, and builds the Windows app with its speech DLLs, kept as an artifact.
7. Tag and push:

   ```sh
   git tag -a v0.1.0 -m "Yetack 0.1.0"
   git push origin main v0.1.0
   ```

## 2. Build the Windows zip, if you can

Skip this step when no Windows machine is at hand. The zip holds the app, its speech library's DLLs in `speech\`, and the static Linux daemons, `yetack-x86_64-linux` and `yetack-aarch64-linux`, which the app's "Update" and "Add a server" send to servers. `just linux-daemon` builds them and copies them beside the app. It needs the musl targets once: `rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl`.

`YETACK_PACKAGE` tells the app that it comes from the zip, so it updates itself from later releases. That update downloads the zip and `SHA256SUMS`, and unpacks every file of the zip beside the app. It refuses a zip that lacks the app (`yetack-desktop.exe`), one of the two daemons, or `speech\transcribe.dll`: the zip would keep its old daemon, which servers refuse, or lose dictation. Build the zip with `tar` as below, which writes the names with `/` and the zip's directory as the update reads it. The start after an update deletes the `.old` files of the app, the daemons, `LICENSE` and the files of `speech\`: a new file at the zip's top needs its name in the list of the files an update replaces, in `self_update.rs`.

The apps of 0.5.0 and before download the app alone, `yetack-desktop-<version>-windows-x64.exe`, with both Linux daemons. So the release keeps that file and the daemons, and `SHA256SUMS` lists them. Such an app updates to a program without `speech\`, which then offers in Settings' Voice tab to download dictation's files from its own release's zip.

The speech model's C++ builds with clang, whose code takes 13 to 20% less CPU than Microsoft's compiler's ([voice/investigation.md](voice/investigation.md)). It needs LLVM (`winget install LLVM.LLVM`), cmake, the Vulkan SDK (`winget install KhronosGroup.VulkanSDK`, then a new PowerShell, which has its `VULKAN_SDK` variable), and a PowerShell with Visual Studio's x64 build tools: run `Launch-VsDevShell.ps1 -Arch amd64 -HostArch amd64`, in Visual Studio's `Common7\Tools` folder. Without the five `$env:` lines on clang below, Microsoft's compiler builds it, and the app works the same, a little slower. The last of them, `TRANSCRIBE_CMAKE_ARGS`, adds the flags that two of ggml's CPU modules need with clang ([contrib/transcribe/clang-cl.cmake](../contrib/transcribe/clang-cl.cmake)).

On the Windows machine, in that PowerShell, in a checkout of the repository:

```powershell
git fetch --tags
git checkout v0.1.0
$env:YETACK_PACKAGE = "zip"
$env:Path = "C:\Program Files\LLVM\bin;$env:Path"
$env:CMAKE_GENERATOR = "NMake Makefiles"
$env:CC = "clang-cl"
$env:CXX = "clang-cl"
# The inner quotes keep a folder name with spaces in one argument.
$env:TRANSCRIBE_CMAKE_ARGS = "-DCMAKE_PROJECT_INCLUDE=""$PWD\contrib\transcribe\clang-cl.cmake"""
powershell -ExecutionPolicy Bypass -File contrib\transcribe\speech-dlls.ps1 release gpu
just linux-daemon
$version = "0.1.0"
$zip = "target\windows-zip"
Remove-Item -Recurse -Force $zip -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force "$zip\speech", dist | Out-Null
Copy-Item target\release\yetack-desktop.exe, target\release\yetack-x86_64-linux, target\release\yetack-aarch64-linux, LICENSE $zip
Copy-Item target\release\speech\*.dll "$zip\speech"
# tar writes the zip's folder names with /, as the format wants. Compress-Archive writes \.
tar -a -c -f "dist\yetack-desktop-$version-windows-x64.zip" -C $zip yetack-desktop.exe yetack-x86_64-linux yetack-aarch64-linux LICENSE speech
Copy-Item target\release\yetack-desktop.exe "dist\yetack-desktop-$version-windows-x64.exe"
```

If you build the Linux files on another machine, copy the zip and the app into `dist/` of its checkout.

## 3. Build the Linux files

On Linux, with the tag checked out:

```sh
nix develop -c just release
```

On Windows, start Docker Desktop, open Git Bash in the checkout of step 2, and run `just release`. The recipe is a shell script, and `just` finds no shell to run it from PowerShell.

The recipe refuses a tree with uncommitted changes. It builds `HEAD` inside an Ubuntu 24.04 container ([contrib/release/Dockerfile](../contrib/release/Dockerfile), [contrib/release/build.sh](../contrib/release/build.sh)), writes the Linux files to `dist/`, and writes `SHA256SUMS` for every file there, the Windows zip and app included. It replaces the Linux files of an earlier run, keeps this version's zip and Windows app, and refuses to run while `dist/` holds any other file, such as an older zip.

The first run takes about ten minutes. Later runs reuse two Docker volumes, `yetack-release-registry` and `yetack-release-target-24.04`, and still rebuild every crate of the repository. The build volume is named after the image's Ubuntu, so objects built for one release never link in another.

The app inside the `.deb` knows the commit it was built from. Its "Update" button sends the package's `/usr/bin/yetack` to a server, which then builds nothing.

## 4. Check the files

1. Install the `.deb` on Ubuntu or Debian (`sudo apt install ./dist/yetack_0.1.0_amd64.deb`), start the app, and open Settings: the About section, at the end of the General tab, says "Version 0.1.0", and the Voice tab shows the dictation settings, not a line on why dictation is off.
   Then install the `.rpm` on Fedora (`sudo dnf install ./dist/yetack-0.1.0-1.x86_64.rpm`), and the tarball on another distribution such as Arch (`./install.sh` in its folder), and check the same.
2. Copy `dist/yetack-0.1.0-x86_64-linux` to a server and run it with `--version`. Do the same with `dist/yetack-0.1.0-aarch64-linux` on an ARM server, or in an ARM container (`docker run --rm --platform linux/arm64 -v "$PWD/dist:/dist" alpine /dist/yetack-0.1.0-aarch64-linux --version`).
   From Git Bash on Windows, run the x86_64 daemon in WSL (`wsl ./dist/yetack-0.1.0-x86_64-linux --version`). The ARM container needs a Windows path, and `MSYS_NO_PATHCONV=1` so that Git Bash leaves the container's paths alone: `MSYS_NO_PATHCONV=1 docker run --rm --platform linux/arm64 -v "$(pwd -W)/dist:/dist" alpine /dist/yetack-0.1.0-aarch64-linux --version`.
3. If there is a Windows zip, unzip it on Windows and start the app. Settings' Voice tab shows the dictation settings, not a line on why dictation is off. `grep windows-x64 dist/SHA256SUMS` shows two lines, the zip's and the app's: the Windows app's update needs the first, and the update of an app of 0.5.0 or before the second.

## 5. Publish

Write the release notes in a file outside the repository: what changed, and the Claude Code version the release was tested with, which you set in step 1. Then, from the checkout's root:

```sh
version=0.1.0
zip="dist/yetack-desktop-$version-windows-x64.zip"
exe="dist/yetack-desktop-$version-windows-x64.exe"
gh release create "v$version" --title "Yetack $version" --notes-file <notes file> \
    "dist/yetack-$version-x86_64-linux" "dist/yetack-$version-aarch64-linux" \
    "dist/yetack_${version}_amd64.deb" \
    "dist/yetack-$version-1.x86_64.rpm" "dist/yetack-desktop-$version-x86_64-linux.tar.gz" \
    dist/yetack.service dist/SHA256SUMS $(test -e "$zip" && echo "$zip") $(test -e "$exe" && echo "$exe")
```
