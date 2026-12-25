# Android apps

These rules hold for a project that builds an APK. The build and the emulator are the heaviest work of such a project: the rules keep them few, and out of each other's way when several projects share a computer.

## Check without an APK first

1. Run the unit tests, and lint for the Android target. In Rust, that is `cargo clippy --target aarch64-linux-android`: a build for the desktop skips the code behind `cfg(target_os = "android")`.
2. Try the interface in a desktop window or a browser, where the project has one.
3. Build an APK for what only a device shows: permissions, the Keystore, gestures, the system's bars, the app's life cycle, or an install over the version before.

## Build the APK

- Build at the end of a task that touches what only a device shows, or when the user asks. Not after each change, nor before each commit.
- **In a public repository, CI builds it.** Download it from there, also to try it on a local emulator. Build on the computer only to look into a failure, or to change and try something several times in a row.
- **In a private repository, build on the computer**, since CI's minutes are limited.
- Build for one CPU at a time: `arm64-v8a` for a phone, `x86_64` for an emulator on a PC.
- Android installs an update only when it has the same signature as the installed app, and removing the app first erases its data. Each CI run signs its debug APK with a new key, so that APK installs only where the app is not there yet.
- To install a debug APK from CI over the app, sign it again on the computer, with the key that signed the installed one: `apksigner sign --ks ~/.android/debug.keystore --ks-pass pass:android <apk>`. CI then needs no key.
- CI needs a key only to publish an app that people install straight from there. Make one for that app alone, and keep it in a secret. `~/.android/debug.keystore` signs the debug builds of every project on the computer: it never leaves it.

## Share the computer

- Run one emulator or one large build at a time. Before you start one, look for those that run already, of any project, and ask the session or the user they belong to. Never stop what you did not start.
- Look at the free memory first, and wait when it is short: an emulator takes 3 GB or more, and so can a large build. On Windows, look at what can still be reserved (`FreeVirtualMemory` of `Win32_OperatingSystem`), which can run out before the memory does.
- Leave nothing running. Stop an emulator with `adb -s <serial> emu kill`, and run Gradle with `--no-daemon`, or with `GRADLE_OPTS=-Dorg.gradle.daemon=false` where another tool starts it. Not `gradlew --stop`: it also stops the daemons of other projects. Then check that they are gone: on Windows, ending `emulator.exe` or a script leaves the emulator or the compiler it started running.

## Emulator and adb

- Each project has its own emulator, with a name and a port that its scripts set: an even port from 5556 to 5584, where adb finds emulators by itself. Leave 5554, which any emulator takes by default.
- Two projects may have chosen the same port. So check the emulator's name before you send it anything: `adb -s emulator-<port> emu avd name`.
- Give `-s <serial>` to every other adb command.
- Never run `adb kill-server`: the server belongs to every project. One that needs a server of its own starts it on another port, with `adb -P <port>`.
- Use a real phone or tablet only when the user asks for it. Never uninstall an app there, nor clear its data.
