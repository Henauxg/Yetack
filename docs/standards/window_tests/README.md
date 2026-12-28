# Tests that open windows

These rules apply to projects whose tests or trials open windows. Such windows can take the user's keyboard while the user works in another window.

## Hide the windows

On Windows, [run_hidden_window.ts](run_hidden_window.ts) runs a command without showing its windows, so that the user can keep working while the tests run. It cannot hide windows on Linux and macOS yet.

```sh
deno run -A --no-config docs/standards/window_tests/run_hidden_window.ts target/debug/my_window_tests
```

The script requires Deno 2.9 or later. It prints the command's output and returns its exit code. It also ends all the hidden programs that the command started, as soon as one of these ends:

- the command;
- the script;
- the program that started the script, such as a shell or a test runner.

If Deno was installed with npm, the script does not notice the end of the program that started it. Install Deno with `winget` instead.

After Ctrl+C, the command has 5 seconds to clean up.

| System | What the script does | With `SHOW_WINDOW=1` |
| --- | --- | --- |
| Windows | Runs the command on a separate desktop, created with `CreateDesktop` | Runs the command on the user's desktop |
| Linux, macOS | Fails without running the command, because it cannot hide windows there yet | Runs the command on the user's desktop |

## Hide the windows in the project's recipes

If a recipe of the project opens windows, call the script in that recipe or in its test runner, so that nobody has to remember it:

```just
# The script needs every permission, because Deno does not limit the command that it starts.

# Tests the interface in real windows.
test-window *options:
    deno run -A --no-config docs/standards/window_tests/run_hidden_window.ts target/debug/my_window_tests {{ options }}
```

Stop such a recipe with Ctrl+C. If only `just` is killed, the shell of the recipe keeps running, so the hidden programs keep running until the tests end.

## Show the windows

To see the windows, set the environment variable `SHOW_WINDOW` to `1`. In PowerShell: `$env:SHOW_WINDOW = "1"`. The windows can then take the keyboard. Programs that the command leaves behind keep running, and the command itself keeps running if the script is killed.

In CI, nobody uses the desktop. Set `SHOW_WINDOW=1` there on Linux and macOS, because the script fails without it.

## Limits of a separate desktop

A separate desktop hides only the windows of the programs that the command starts. Write the tests with these limits in mind:

- **The clipboard is shared with the user.** Do not copy or paste in a test.
- **A program that is already running opens its windows on the user's desktop.** For example, a link opens in the user's browser. Give the tested app its own data folder, because an app or a WebView2 that shares one with a running app can use the processes of that app.
- **A console can open on the user's desktop.** If an app without a console starts a command-line program, Windows Terminal can show the program's console there. To avoid it, start such a program with `CREATE_NO_WINDOW`.
- **A shared server ends with the command that started it.** Start `adb` before the hidden command if other sessions use it. The script turns `sccache` off if `RUSTC_WRAPPER` is not set. The [shared recipes](../just/README.md) set it. If `sccache` is installed, run `sccache --start-server` before a hidden recipe that builds with Cargo.
- **Nobody sees a dialog that waits for an answer.** Set a time limit in the tests.
- **`npm`, `npx` and other `.cmd` or `.bat` programs run in `cmd.exe`**, which changes some characters, such as `&`, `|` and `%`. The script fails if an argument contains one of them. Run `deno run <script>` instead.
- **Programs on the user's desktop do not find the hidden windows.** Take screenshots in the hidden command or in the app itself, for example through the DevTools protocol. WebView2 keeps drawing hidden windows, so these screenshots are not blank.
- **Simulated keyboard and mouse input may not arrive**, for example from `SendInput`. Send the input to the app itself, for example through the DevTools protocol.
