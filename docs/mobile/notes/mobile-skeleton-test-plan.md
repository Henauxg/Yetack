# Testing the mobile app's first slice on Windows and Android

Branch `feat/mobile-skeleton`. Nothing below ran on the machine that built it: it has no Android
device, no emulator, and no Windows. Each step says what to look for. Report what differs.

On 3 December, sections 1 and 2 ran on a Windows computer, but for step 5, rotation,
dark mode and a lost server on return: handoff.md, section 5, says what passed, what was fixed and
what is left. Section 3, the real phone, has not run.

## 0. Get the branch and the APK

```powershell
git fetch origin
git worktree add ..\yetack-mobile feat/mobile-skeleton   # or check the branch out where you like
cd ..\yetack-mobile
```

The debug APK built on the Linux machine is `target/android/yetack-mobile-debug.apk` there
(arm64-v8a and x86_64). Copy it over, or build it on an x86_64 computer with the stock SDK and NDK:
`just mobile-apk` (see `contrib/android/build-apk.sh` for what it needs; on Windows run it from Git
Bash or WSL).

A server to try: any Linux host where `yetack serve` runs (a daemon of this branch's protocol,
`yetack --version`), reachable from the PC or the phone on its SSH port.

## 1. The window on Windows (5 minutes)

```powershell
cargo run -p cockpit_mobile --features app -- --demo
cargo run -p cockpit_mobile --features app -- --demo machines
cargo run -p cockpit_mobile --features app -- --demo host-key-changed
```

`crates/cockpit_mobile/src/demo.rs` lists the other scenes (`empty`, `add-server`, `ssh-key`,
`host-key-first`, `key-refused`, `sign-failed`, `no-key`, `agent`, ...).

- The window is 412 by 915. Agents look like round 3's `nav-4-focus-01`, Machines like
  `common-screens-06`.
- Tap the chips, Project, Machine and Grouped: the list filters, the sheet slides up and down.
- Tap a project's head: its rows fold and unfold, animated. Escape closes the top screen or the
  sheet, as Android's back will.

Then the real thing, with a folder of its own so nothing mixes with a later run:

```powershell
cargo run -p cockpit_mobile --features app -- --data $env:TEMP\yetack-mobile-try
```

1. "Add a server" -> "Show the key" -> Copy. Paste the line into the server's
   `~/.ssh/authorized_keys` (or run the command shown, on the server).
2. Back, fill `user@host`, a port, the absolute path of `yetack` on the server, "Add the server".
3. "Is this your server?" opens. On the server: `ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub`.
   The fingerprints must match. "They match: connect".
4. Machines shows the server Connected, with its CPU and memory. Back: its agents show, grouped.
5. On the server, restart sshd or cut the network for a minute: the card says Not connected with a
   countdown, and comes back by itself.
6. Without the line in `authorized_keys`: the server stops on "Key refused", with no retry (the
   sshd log shows one attempt). "Try again" after adding the line connects.

The window keeps its files in `%LOCALAPPDATA%\yetack-mobile` without `--data`:
`servers.json`, `known_hosts`, `id_ed25519`.

## 2. The emulator (x86_64)

Android Studio -> Device Manager -> a Pixel with an x86_64 image of API 34 (Android 14). Start it.

```powershell
$adb = "$env:LOCALAPPDATA\Android\Sdk\platform-tools\adb.exe"
& $adb devices
& $adb install -r yetack-mobile-debug.apk
& $adb shell am start -n io.github.henauxg.yetack/dev.dioxus.main.MainActivity
& $adb logcat -v time -s RustStdoutStderr:V AndroidRuntime:E
```

The emulator reaches the PC as `10.0.2.2`: a server reachable from the PC through a port forward
works as `user@10.0.2.2` with that port.

- First start: "No server yet". The key screen (Machines -> key icon) shows an
  `ecdsa-sha2-nistp256` line and says where the key is (an emulator has no StrongBox: expect the
  secure-hardware or software text). Copy, then paste it somewhere: the clipboard has the whole
  line.
- Repeat steps 1 to 5 of section 1.
- Android's back gesture closes the top screen, then the sheet; on the agents list it puts the app
  behind (it does not end). Rotate the emulator and switch dark mode: the app stays on its screen.
- Put the app behind for two minutes, then open it again: a lost server tries again at once.

The page: Chrome on the PC -> `chrome://inspect/#devices` -> the app's WebView -> inspect. The
console shows no error; the styles are `crates/cockpit_mobile/src/style.css`.

## 3. A real phone

Developer options -> USB debugging (or Wireless debugging: `adb pair <ip>:<port>`, then
`adb connect <ip>:<port>`).

```powershell
& $adb install -r yetack-mobile-debug.apk
& $adb logcat -v time -s RustStdoutStderr:V AndroidRuntime:E
```

- The key screen says StrongBox on a phone that has it (Pixel 3 and later), else secure hardware.
- Steps 1 to 6 of section 1, on the phone's network.
- The first connection takes the Keystore's signature: it should take well under a second. A
  signature that fails shows "The key did not sign", with the reason; report that reason.
- The data stays out of backups: `adb shell bmgr backupnow io.github.henauxg.yetack` backs up
  nothing (`allowBackup` is off).

To start again without a new key (a debug build only): 

```powershell
& $adb shell run-as io.github.henauxg.yetack rm files/servers.json files/known_hosts
```

"Clear storage" in the app's settings also deletes the Keystore's key: every server then needs the
new line.

## What is known not to be there

No chat, files, terminals, accounts, settings or lock. No way to edit or remove a server, or to
forget a host key, inside the app: `run-as ... rm` above, or edit the window's `servers.json`.
