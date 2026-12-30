# Releasing

How to publish a release of Yetack, for example `0.1.0`.
A release has nine files:

| File | What it is |
| --- | --- |
| `yetack-0.1.0-x86_64-linux` | The daemon and command line for Linux x86_64, static: it runs on any distribution |
| `yetack-0.1.0-aarch64-linux` | The same for ARM servers |
| `yetack_0.1.0_amd64.deb` | The app for Ubuntu 24.04 and newer, and Debian 13, with the daemon beside it |
| `yetack-0.1.0-1.x86_64.rpm` | The same files as the `.deb`, for Fedora and openSUSE |
| `yetack-desktop-0.1.0-x86_64-linux.tar.gz` | The app for any other Linux x86_64 with glibc 2.39 or newer, with the daemon and an `install.sh` |
| `yetack-desktop-0.1.0-windows-x64.zip` | The app for Windows, with its speech library in `speech\` and the Linux daemons for x86_64 and aarch64 beside it. The Windows app's update downloads it and unpacks it |
| `yetack-desktop-0.1.0-windows-x64.exe` | The app of the zip alone, which the update of a Windows app of 0.5.0 or before downloads with the Linux daemons |
| `yetack.service` | The systemd user service that runs the daemon on a server |
| `SHA256SUMS` | The checksum of each file |

The Release workflow ([.github/workflows/release.yml](../.github/workflows/release.yml)) builds them all on GitHub, and puts them in a draft release.

Each app comes with its speech library, transcribe.cpp, as shared libraries: the DLLs in the zip's `speech\` folder, and the `.so` files in `/usr/lib/yetack` in the `.deb` and the `.rpm`, and in `lib/` in the tarball.
Releases build the app with the `gpu` feature, which adds ggml's Vulkan module (`ggml-vulkan.dll`, `libggml-vulkan.so`) to the library's files, so that dictation runs on a dedicated GPU where there is one.

The release builds in Ubuntu 24.04, which has `libxdo.so.3`. Newer distributions renamed it `libxdo.so.4`, and a program built against `.so.3` does not start there. So the tarball and the `.rpm` carry their own libxdo, which Dioxus's menus link and the app never calls. The app's HTTPS requests go through rustls, with ring for its cryptography, and no OpenSSL. Both are compiled into the app, so their fixes reach users only with a Yetack release. CI runs `cargo deny check advisories` on each push and each Monday (`.github/workflows/advisories.yml`). When it reports an advisory for `rustls`, `rustls-webpki`, `rustls-platform-verifier` or `ring`, update the crate and make a release soon after, even one with nothing else in it.

## 1. Set the version

1. On `main`, pull. If the pull changed `dev-standards`, [set up the clone](./development.md#set-up-a-new-clone) again: otherwise, the commit of step 5 puts the old version back. Then set `version` under `[workspace.package]` in [Cargo.toml](../Cargo.toml).
2. Run `cargo check -q --workspace`, which writes the new version into `Cargo.lock`.
3. If the protocol's messages changed since the last release, check that the protocol version in [crates/cockpit_protocol/src/session.rs](../crates/cockpit_protocol/src/session.rs) changed too.
4. Check the release against the current Claude Code. Update Claude Code (`claude update`), then run the app from this checkout. Start an agent, and take it through a turn with a command, an approval, a question, a plan, a message sent while it works, and a stop. When each shows as it should, set the tested version in [crates/cockpit_app/src/state/claude_code_version.rs](../crates/cockpit_app/src/state/claude_code_version.rs) to the version `claude --version` prints. The app shows a note on each agent whose Claude Code is newer than that version.
5. Run `just check`, then commit: `git commit -am "Release 0.1.0"`.
6. Push `main`, start the Release workflow on it, and wait for it to pass:

   ```sh
   gh workflow run release.yml -f ref=main
   ```

   It builds every file from this commit as step 2 builds them from the tag, so that a build that fails shows before the tag. It drafts no release. It takes about half an hour.
7. Tag and push:

   ```sh
   git tag -a v0.1.0 -m "Yetack 0.1.0"
   git push origin main v0.1.0
   ```

## 2. Build the files

Start the Release workflow on the tag, and wait for it to pass. Take the run's id from the list, once the new run shows in it.

```sh
gh workflow run release.yml -f ref=v0.1.0
gh run list --workflow release.yml --limit 3
gh run watch <the new run's id> --exit-status
```

It takes about half an hour, and puts the nine files in a draft release named "Yetack 0.1.0", which only people with write access see.

If the tag already has a draft, the last job fails. Delete the draft and run that job again. Leave out `--cleanup-tag`, which would delete the tag too:

```sh
gh release delete v0.1.0
gh run rerun <the run's id> --failed
```

A published release keeps its files: to change them, release a new version.

### The Windows files

The zip holds the app, its speech library's DLLs in `speech\`, and the static Linux daemons, `yetack-x86_64-linux` and `yetack-aarch64-linux`, which the app's "Update" and "Add a server" send to servers. The workflow builds them as `just linux-daemon` does.

`YETACK_PACKAGE` tells the app that it comes from the zip, so it updates itself from later releases. That update downloads the zip and `SHA256SUMS`, and unpacks every file of the zip beside the app. It refuses a zip that lacks the app (`yetack-desktop.exe`), one of the two daemons, or `speech\transcribe.dll`: the zip would keep its old daemon, which servers refuse, or lose dictation. The workflow checks that the zip has them. It packs the zip with Windows' own `tar`, which writes the names with `/` and the zip's directory as the update reads it. The start after an update deletes the `.old` files of the app, the daemons, `LICENSE` and the files of `speech\`: a new file at the zip's top needs its name in the list of the files an update replaces, in `self_update.rs`.

The apps of 0.5.0 and before download the app alone, `yetack-desktop-<version>-windows-x64.exe`, with both Linux daemons. So the release keeps that file and the daemons, and `SHA256SUMS` lists them. Such an app updates to a program without `speech\`, which then offers in Settings' Voice tab to download dictation's files from its own release's zip.

The speech model's C++ builds with clang, whose code takes 13 to 20% less CPU than Microsoft's compiler's ([voice/investigation.md](voice/investigation.md)). Two of ggml's CPU modules need flags with clang, which `TRANSCRIBE_CMAKE_ARGS` adds through [contrib/transcribe/clang-cl.cmake](../contrib/transcribe/clang-cl.cmake). The workflow installs the Vulkan SDK of a pinned version, and checks its installer's SHA-256 against the one LunarG publishes.

To build the files on a Windows machine instead, run the workflow's steps in PowerShell, after installing Visual Studio's C++ build tools with its clang ("C++ Clang tools for Windows") and the Vulkan SDK (`winget install KhronosGroup.VulkanSDK`, then a new PowerShell, which has its `VULKAN_SDK` variable). The build step loads Visual Studio's x64 build tools with its `Launch-VsDevShell.ps1`. Without clang's lines, Microsoft's compiler builds the speech library, and the app works the same, a little slower.

### The Linux files

[contrib/release/linux.sh](../contrib/release/linux.sh) builds them inside an Ubuntu 24.04 container ([contrib/release/Dockerfile](../contrib/release/Dockerfile), [contrib/release/build.sh](../contrib/release/build.sh)). The workflow then installs the `.deb`, and checks that the app of the `.deb` and the one of the tarball find every library they need.

You can also build them on your computer, for example to try a change to the packages:

1. Check out the commit, run `git submodule update --init dev-standards`, and start Docker.
2. Download the Windows files of a run of the workflow for the same version. Take a run started by hand: a fork's pull request can run a workflow of its own that uploads an artifact of the same name.

   ```sh
   gh run list --workflow release.yml --event workflow_dispatch --limit 3
   gh run download <the run's id> --name yetack-desktop-windows-0.1.0 --dir dist
   ```

3. Run `just release`, from Git Bash on Windows: the recipe is a shell script, and `just` finds no shell to run it from PowerShell.

The recipe refuses a tree with uncommitted changes, and a `dist/` without this version's Windows files. It deletes the Linux files and the `SHA256SUMS` that are already in `dist/`, then writes new ones. It refuses to run while `dist/` holds any other file, such as an older zip.
It keeps two Docker volumes for the next run, `yetack-release-registry` and `yetack-release-target-24.04`. The build volume is named after the image's Ubuntu, so objects built for one release never link in another.

The app inside the `.deb` knows the commit it was built from. Its "Update" button sends the package's `/usr/bin/yetack` to a server, which then builds nothing.

## 3. Check the files

Download the draft's files into an empty `dist/`, and check their checksums:

```sh
gh release download v0.1.0 --dir dist
(cd dist && sha256sum -c SHA256SUMS)
```

1. Install the `.deb` on Ubuntu or Debian (`sudo apt install ./dist/yetack_0.1.0_amd64.deb`), start the app, and open Settings: the About section, at the end of the General tab, says "Version 0.1.0", and the Voice tab shows the dictation settings, not a line on why dictation is off.
   Then install the `.rpm` on Fedora (`sudo dnf install ./dist/yetack-0.1.0-1.x86_64.rpm`), and the tarball on another distribution such as Arch (`./install.sh` in its folder), and check the same.
2. Copy `dist/yetack-0.1.0-x86_64-linux` to a server and run it with `--version`. Do the same with `dist/yetack-0.1.0-aarch64-linux` on an ARM server, or in an ARM container (`docker run --rm --platform linux/arm64 -v "$PWD/dist:/dist" alpine /dist/yetack-0.1.0-aarch64-linux --version`).
   From Git Bash on Windows, run the x86_64 daemon in WSL (`wsl ./dist/yetack-0.1.0-x86_64-linux --version`). The ARM container needs a Windows path, and `MSYS_NO_PATHCONV=1` so that Git Bash leaves the container's paths alone: `MSYS_NO_PATHCONV=1 docker run --rm --platform linux/arm64 -v "$(pwd -W)/dist:/dist" alpine /dist/yetack-0.1.0-aarch64-linux --version`.
3. If a Windows machine is at hand, unzip the zip there and start the app. Settings' Voice tab shows the dictation settings, not a line on why dictation is off. `grep windows-x64 dist/SHA256SUMS` shows two lines, the zip's and the app's: the Windows app's update needs the first, and the update of an app of 0.5.0 or before the second.

## 4. Publish

Write the release notes in a file outside the repository: what changed, and the Claude Code version the release was tested with, which you set in step 1. Then add them to the draft, read it on GitHub, and publish it:

```sh
gh release edit v0.1.0 --notes-file <notes file>
gh release edit v0.1.0 --draft=false --latest
```
