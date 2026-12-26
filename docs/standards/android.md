# Android apps

These rules apply to projects that build an APK. Building the app and running an emulator use a lot of time and memory. The rules limit how often you do both, and prevent conflicts between projects on the same computer.

## Check without an APK first

1. Run the unit tests, and lint the code for the Android target. In Rust, use `cargo clippy --target aarch64-linux-android`, because a desktop build skips the code behind `cfg(target_os = "android")`.
2. Try the interface in a desktop window or a browser, if the project supports it. Hide the window, as described in [develop.md](develop.md#the-users-desktop).
3. Build an APK only to test what requires a device: permissions, the Keystore, gestures, the system bars, the app's life cycle, or an update from the previous version.

## Build the APK

- Build the APK at the end of a task that affects one of those device features, or when the user asks for it. You do not need to build it after each change or before each commit.
- **In a public repository, CI builds the APK.** Download it from CI, even to test it on a local emulator. Build it locally only to investigate a failure, or to test several changes in a row.
- **In a private repository, build the APK locally**, because CI minutes are limited.
- Build for one CPU at a time: `arm64-v8a` for a phone, `x86_64` for an emulator on a PC.
- Android only installs an update that has the same signature as the installed app, and uninstalling the app deletes its data. Each CI run signs its debug APK with a new key, so you can only install that APK on a device that does not have the app yet.
- To install a debug APK from CI over an existing app, sign it again locally with the key of the installed app: `apksigner sign --ks ~/.android/debug.keystore --ks-pass pass:android <apk>`. CI does not need a key for this.
- CI only needs a key to publish an app that people install directly from there. Create a key for that app only, and store it in a secret. Never copy `~/.android/debug.keystore` to another machine, because it signs the debug builds of every project on the computer.

## Share the computer

- Run only one emulator or one large build at a time. Before starting one, check whether another project is already running one, and ask the session or the user that it belongs to. Never stop a process that you did not start.
- Check the available memory first, and wait if there is not enough. An emulator uses 3 GB or more, and a large build can use as much. On Windows, check the memory that can still be committed (`FreeVirtualMemory` of `Win32_OperatingSystem`), which can run out before the physical memory does.
- Stop everything you started. Stop an emulator with `adb -s <serial> emu kill`. Run Gradle with `--no-daemon`, or with `GRADLE_OPTS=-Dorg.gradle.daemon=false` if another tool starts it. Do not use `gradlew --stop`, which also stops the daemons of other projects. Then check that the processes have ended: on Windows, ending `emulator.exe` or a script does not end the emulator or compiler processes that it started.

## Emulator and adb

- Each project has its own emulator, and its scripts set the emulator's name and port. Use an even port from 5556 to 5584, the range where adb detects emulators automatically. Do not use 5554, the default port of any emulator.
- Start the emulator with `-no-window`, so that it does not open a window on the user's desktop. Show the window only if the user asks to see it.
- Two projects may use the same port, so check the emulator's name before sending it a command: `adb -s emulator-<port> emu avd name`.
- Pass `-s <serial>` to every other adb command.
- Never run `adb kill-server`, because all projects share the server. If a project needs its own server, start it on another port with `adb -P <port>`.
- Use a real phone or tablet only if the user asks for it. Never uninstall an app or clear its data on a real device.
