//! The command that runs `claude` or `codex`.
//!
//! The daemon's Claude command, when set, names the program and the words that go before
//! `claude`'s arguments: `direnv exec . claude` runs `direnv exec . claude <arguments>`. Without
//! one, the program is `YETACK_CLAUDE`, else `claude`.
//!
//! On Windows, the default `claude` is the native installer's `claude.exe` when one is on `PATH`
//! or in the installer's folder, and an npm install's `claude.cmd` otherwise. A `.cmd` runs
//! through `cmd.exe`, which reads its command line by rules of its own. A program the daemon's
//! configuration names is run as it is.
//!
//! `codex` is `YETACK_CODEX`, else `codex`: on Windows, the `codex.exe` on `PATH`, else an npm
//! install's `codex.cmd`.
//!
//! The sign-in command names the program as a terminal on the daemon's machine can run it: plain
//! `claude` when a terminal's own lookup finds the same program, else its path, or the Claude
//! command's words.
//!
//! Every program the daemon starts on Windows starts without a console window: the desktop app
//! that runs the daemon has no console to share, so Windows would open one for each.

#[cfg(any(windows, test))]
use std::ffi::OsStr;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

use cockpit_protocol::ClaudeCommandLine;
use tokio::process::Command;

use crate::daemon_config::DEFAULT_CLAUDE_PROGRAM;
#[cfg(windows)]
use crate::daemon_config::DEFAULT_CODEX_PROGRAM;
#[cfg(windows)]
use crate::daemon_config::HOME_ENV;

/// The native installer's folder, under the home folder.
#[cfg(windows)]
const INSTALLER_FOLDER: [&str; 2] = [".local", "bin"];
#[cfg(any(windows, test))]
const EXE_NAME: &str = "claude.exe";
#[cfg(any(windows, test))]
const NPM_NAME: &str = "claude.cmd";
/// The files Codex runs from, the first one found: its own program, then npm's.
#[cfg(windows)]
const CODEX_NAMES: [&str; 2] = ["codex.exe", "codex.cmd"];
/// The files a bare name of an ACP profile's command can be, the first one found.
#[cfg(any(windows, test))]
const BARE_NAME_EXTENSIONS: [&str; 3] = [".exe", ".cmd", ".bat"];
/// Set by a Claude Code session for the commands it runs, as when the daemon started in one: a
/// `claude` that sees it thinks it runs inside another session.
pub(crate) const NESTED_SESSION_ENV: &str = "CLAUDECODE";
pub(crate) const WORKING_FOLDER_ENV: &str = "PWD";
/// What PowerShell finds for a plain `claude`: its own scripts first, then the extensions of
/// `PATHEXT`.
#[cfg(any(windows, test))]
const POWERSHELL_SCRIPT_EXTENSION: &str = ".ps1";
#[cfg(windows)]
pub(crate) const PATH_ENV: &str = "PATH";
#[cfg(windows)]
const PATHEXT_ENV: &str = "PATHEXT";
/// Windows' own `PATHEXT`, for a daemon whose environment lacks it.
#[cfg(windows)]
const DEFAULT_PATHEXT: &str = ".COM;.EXE;.BAT;.CMD";
/// Windows' command interpreter, which runs a `.cmd`.
#[cfg(windows)]
pub(crate) const INTERPRETER: &str = "cmd.exe";
/// `/d` skips the AutoRun commands of the registry, `/v:off` keeps `!` plain text, and `/s /c`
/// runs the rest of the line once its outer quotes are taken off.
#[cfg(any(windows, test))]
const INTERPRETER_OPTIONS: &str = "/d /v:off /s /c";
/// `cmd.exe` expands `%` even between quotes, and a `"` would end the quoting.
#[cfg(any(windows, test))]
const UNQUOTABLE: [char; 5] = ['"', '%', '\r', '\n', '\0'];

/// What the daemon runs as `claude`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ClaudeLauncher {
    /// `YETACK_CLAUDE`, else `claude`.
    Program(PathBuf),
    /// The daemon's Claude command.
    Command(ClaudeCommandLine),
}

/// The program the daemon runs as `claude` or `codex`, and how a terminal on its machine names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HarnessProgram {
    pub(crate) path: PathBuf,
    pub(crate) name: TerminalName,
    /// The words that go before `claude`'s arguments, from the Claude command. None for `codex`.
    pub(crate) leading: Vec<OsString>,
}

/// How the daemon starts the program.
#[cfg(any(windows, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Launch {
    /// The program is the harness itself.
    Direct,
    /// An npm `.cmd`, which `cmd.exe` runs: the harness is a child of `cmd.exe`.
    Interpreter,
}

#[cfg(windows)]
impl HarnessProgram {
    pub(crate) fn launch(&self) -> Launch {
        if is_batch_file(&self.path) {
            Launch::Interpreter
        } else {
            Launch::Direct
        }
    }
}

/// How a terminal on the daemon's machine runs the program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TerminalName {
    /// `claude` or `codex`: the terminal's lookup on `PATH` finds the program the daemon runs.
    Plain,
    Path(PathBuf),
    /// The Claude command's words, the program first.
    Words(Vec<String>),
}

/// The program `launcher` names, and the words that go before `claude`'s arguments. Looks for
/// files on Windows: it blocks.
pub(crate) fn resolve(launcher: &ClaudeLauncher) -> HarnessProgram {
    match launcher {
        ClaudeLauncher::Program(configured) => resolve_program(configured),
        ClaudeLauncher::Command(command) => HarnessProgram {
            name: TerminalName::Words(command.words().to_vec()),
            leading: command.leading_args().iter().map(OsString::from).collect(),
            ..resolve_program(Path::new(command.program()))
        },
    }
}

/// The program `configured` names, which `Command` looks up on `PATH` when it is no path.
#[cfg(unix)]
pub(crate) fn resolve_codex(configured: &Path) -> HarnessProgram {
    resolve_program(configured)
}

/// The program `configured` names: for the default one, `codex.exe` on `PATH`, else the
/// `codex.cmd` of an npm install, which `Command` would not find. Looks for files: it blocks.
#[cfg(windows)]
pub(crate) fn resolve_codex(configured: &Path) -> HarnessProgram {
    let found = (configured == Path::new(DEFAULT_CODEX_PROGRAM))
        .then(|| {
            let path = std::env::var_os(PATH_ENV)?;
            let folders: Vec<PathBuf> = std::env::split_paths(&path).collect();
            CODEX_NAMES
                .iter()
                .find_map(|name| find_in(&folders, name, Path::is_file))
        })
        .flatten();
    let path = found.unwrap_or_else(|| configured.to_owned());
    HarnessProgram {
        name: TerminalName::Path(path.clone()),
        path,
        leading: Vec::new(),
    }
}

/// The program of an ACP profile's command, with the words that go after it. On Windows, a bare
/// name is a program on `PATH`, else the batch file of an npm install, which `Command` would not
/// find. Looks for files there: it blocks.
pub(crate) fn resolve_named(command: &ClaudeCommandLine) -> HarnessProgram {
    #[cfg(unix)]
    let path = PathBuf::from(command.program());
    #[cfg(windows)]
    let path = {
        let folders = std::env::var_os(PATH_ENV).unwrap_or_default();
        let folders: Vec<PathBuf> = std::env::split_paths(&folders).collect();
        find_bare_name(command.program(), &folders, Path::is_file)
    };
    HarnessProgram {
        path,
        name: TerminalName::Words(command.words().to_vec()),
        leading: command.leading_args().iter().map(OsString::from).collect(),
    }
}

/// The file `program` names, found in `folders` when it is a bare name without an extension.
#[cfg(any(windows, test))]
fn find_bare_name(program: &str, folders: &[PathBuf], is_file: impl Fn(&Path) -> bool) -> PathBuf {
    let bare = !program.contains(['/', '\\', '.']);
    BARE_NAME_EXTENSIONS
        .iter()
        .filter(|_| bare)
        .find_map(|extension| find_in(folders, &format!("{program}{extension}"), &is_file))
        .unwrap_or_else(|| PathBuf::from(program))
}

/// The program `configured` names. A program other than the default one is named by its path.
#[cfg(unix)]
fn resolve_program(configured: &Path) -> HarnessProgram {
    // `Command` looks the default one up on `PATH`, as a shell does.
    let name = if configured == Path::new(DEFAULT_CLAUDE_PROGRAM) {
        TerminalName::Plain
    } else {
        TerminalName::Path(configured.to_owned())
    };
    HarnessProgram {
        path: configured.to_owned(),
        name,
        leading: Vec::new(),
    }
}

/// The program `configured` names: for the default one, the `claude` found on `PATH` or in the
/// installer's folder. A program other than the default one is named by its path. Looks for
/// files: it blocks.
#[cfg(windows)]
fn resolve_program(configured: &Path) -> HarnessProgram {
    if configured != Path::new(DEFAULT_CLAUDE_PROGRAM) {
        return HarnessProgram {
            path: configured.to_owned(),
            name: TerminalName::Path(configured.to_owned()),
            leading: Vec::new(),
        };
    }
    let path = std::env::var_os(PATH_ENV).unwrap_or_default();
    let home = std::env::var_os(HOME_ENV);
    let extensions = std::env::var_os(PATHEXT_ENV);
    resolve_default(&path, home.as_deref(), extensions.as_deref(), Path::is_file)
}

/// The default `claude`, from the `PATH`, home folder and `PATHEXT` given.
#[cfg(windows)]
fn resolve_default(
    path: &OsStr,
    home: Option<&OsStr>,
    extensions: Option<&OsStr>,
    is_file: impl Fn(&Path) -> bool,
) -> HarnessProgram {
    let folders: Vec<PathBuf> = std::env::split_paths(path).collect();
    let installer = home.map(|home| {
        INSTALLER_FOLDER
            .iter()
            .fold(PathBuf::from(home), |path, name| path.join(name))
    });
    let Some(found) = find_claude(&folders, installer.as_deref(), &is_file) else {
        return HarnessProgram {
            path: PathBuf::from(DEFAULT_CLAUDE_PROGRAM),
            name: TerminalName::Plain,
            leading: Vec::new(),
        };
    };
    let extensions = extensions
        .and_then(OsStr::to_str)
        .unwrap_or(DEFAULT_PATHEXT);
    let extensions: Vec<&str> = extensions.split(';').collect();
    let name = terminal_name(&found, &folders, &extensions, &is_file);
    HarnessProgram {
        path: found,
        name,
        leading: Vec::new(),
    }
}

/// `Plain` when PowerShell's lookup of `claude` on `path` finds `found`: in each folder in turn,
/// `claude.ps1`, then `claude` with each of `extensions`. An npm install puts a `claude.ps1`
/// beside its `claude.cmd`, which PowerShell's execution policy may refuse to run, so the npm
/// `claude.cmd` is named by its path.
#[cfg(any(windows, test))]
fn terminal_name(
    found: &Path,
    path: &[PathBuf],
    extensions: &[&str],
    is_file: impl Fn(&Path) -> bool,
) -> TerminalName {
    let script = std::iter::once(POWERSHELL_SCRIPT_EXTENSION);
    let extensions: Vec<String> = script
        .chain(extensions.iter().copied())
        .filter(|extension| !extension.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    let candidates = path
        .iter()
        .filter(|folder| folder.is_absolute())
        .flat_map(|folder| {
            let names = extensions
                .iter()
                .map(|extension| format!("{DEFAULT_CLAUDE_PROGRAM}{extension}"));
            names.map(|name| folder.join(name))
        });
    let first = candidates.into_iter().find(|candidate| is_file(candidate));
    if first.as_deref() == Some(found) {
        TerminalName::Plain
    } else {
        TerminalName::Path(found.to_owned())
    }
}

/// Runs `program` with its leading words, then `args`.
#[cfg(unix)]
pub(crate) fn resolved_command(program: &HarnessProgram, args: &[OsString]) -> io::Result<Command> {
    let mut command = Command::new(&program.path);
    command.args(&program.leading).args(args);
    Ok(command)
}

/// Runs `program` with its leading words, then `args`, through `cmd.exe` for a batch file,
/// without a console window. Fails for an argument that `cmd.exe` cannot take safely.
#[cfg(windows)]
pub(crate) fn resolved_command(program: &HarnessProgram, args: &[OsString]) -> io::Result<Command> {
    let args: Vec<OsString> = program.leading.iter().chain(args).cloned().collect();
    let args = args.as_slice();
    let mut command = match program.launch() {
        Launch::Interpreter => {
            let line = batch_command_line(&program.path, args)?;
            let mut command = Command::new(interpreter()?);
            command.raw_arg(line);
            command
        }
        Launch::Direct => {
            let mut command = Command::new(&program.path);
            command.args(args);
            command
        }
    };
    hide_console(&mut command);
    Ok(command)
}

/// Starts a console program without a console window. It replaces the command's creation flags.
#[cfg(windows)]
pub(crate) fn hide_console(command: &mut Command) {
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    command.creation_flags(CREATE_NO_WINDOW);
}

/// `claude.exe` in a folder of `path`, then in `installer`, then `claude.cmd` in a folder of
/// `path`. A relative folder of `path` names the daemon's current folder, so it is skipped.
#[cfg(any(windows, test))]
fn find_claude(
    path: &[PathBuf],
    installer: Option<&Path>,
    is_file: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let in_path = |name: &str| find_in(path, name, &is_file);
    let installed = || {
        installer
            .map(|folder| folder.join(EXE_NAME))
            .filter(|candidate| is_file(candidate))
    };
    in_path(EXE_NAME)
        .or_else(installed)
        .or_else(|| in_path(NPM_NAME))
}

/// The first `name` in a folder of `path`, which must be absolute.
#[cfg(any(windows, test))]
fn find_in(path: &[PathBuf], name: &str, is_file: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    path.iter()
        .filter(|folder| folder.is_absolute())
        .map(|folder| folder.join(name))
        .find(|candidate| is_file(candidate))
}

#[cfg(windows)]
fn is_batch_file(program: &Path) -> bool {
    program.extension().is_some_and(|extension| {
        extension.eq_ignore_ascii_case("cmd") || extension.eq_ignore_ascii_case("bat")
    })
}

/// What follows `cmd.exe` to run `program` with `args`: each in quotes, the whole in quotes
/// again for `/s`.
#[cfg(any(windows, test))]
fn batch_command_line(program: &Path, args: &[OsString]) -> io::Result<String> {
    let mut line = format!("{INTERPRETER_OPTIONS} \"");
    line.push_str(&quoted(program.as_os_str())?);
    for arg in args {
        line.push(' ');
        line.push_str(&quoted(arg)?);
    }
    line.push('"');
    Ok(line)
}

/// `word` in double quotes. The batch file hands it on to a program that reads backslashes
/// before a quote as escapes, so a trailing backslash is doubled.
#[cfg(any(windows, test))]
fn quoted(word: &OsStr) -> io::Result<String> {
    let refused = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "cmd.exe cannot take {} safely as an argument",
                word.to_string_lossy()
            ),
        )
    };
    let text = word.to_str().ok_or_else(refused)?;
    if text.contains(UNQUOTABLE) {
        return Err(refused());
    }
    let trailing = text.len() - text.trim_end_matches('\\').len();
    Ok(format!("\"{text}{}\"", "\\".repeat(trailing)))
}

/// `cmd.exe` in the system folder, rather than one found on `PATH`.
#[cfg(windows)]
fn interpreter() -> io::Result<PathBuf> {
    Ok(system_folder()?.join(INTERPRETER))
}

/// Windows' system folder, such as `C:\Windows\System32`.
#[cfg(windows)]
pub(crate) fn system_folder() -> io::Result<PathBuf> {
    use std::os::windows::ffi::OsStringExt;

    use windows_sys::Win32::Foundation::MAX_PATH;
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;

    let mut buffer = [0_u16; MAX_PATH as usize];
    // SAFETY: the buffer holds `MAX_PATH` UTF-16 units, the length passed.
    let length = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), MAX_PATH) };
    let folder = buffer
        .get(..length as usize)
        .filter(|folder| !folder.is_empty())
        .ok_or_else(io::Error::last_os_error)?;
    Ok(PathBuf::from(OsString::from_wide(folder)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(launcher: &ClaudeLauncher, args: &[OsString]) -> io::Result<Command> {
        resolved_command(&resolve(launcher), args)
    }

    #[cfg(unix)]
    const BASE: &str = "/opt";
    #[cfg(windows)]
    const BASE: &str = r"C:\opt";

    fn folder(name: &str) -> PathBuf {
        Path::new(BASE).join(name)
    }

    fn found(path: &[PathBuf], installer: Option<&Path>, files: &[PathBuf]) -> Option<PathBuf> {
        find_claude(path, installer, |candidate| {
            files.iter().any(|file| file == candidate)
        })
    }

    /// npm puts a `.cmd` on `PATH`, which Windows' own lookup of a bare name does not find.
    #[test]
    fn a_bare_name_is_a_program_or_a_batch_file_on_path() {
        let (npm, bin) = (folder("npm"), folder("bin"));
        let files = [
            npm.join("qwen.cmd"),
            npm.join("both.cmd"),
            bin.join("both.exe"),
        ];
        let find = |program: &str| {
            find_bare_name(program, &[npm.clone(), bin.clone()], |candidate| {
                files.iter().any(|file| file == candidate)
            })
        };

        assert_eq!(find("qwen"), npm.join("qwen.cmd"));
        assert_eq!(find("both"), bin.join("both.exe"));
        for program in ["missing", "qwen.cmd", "./qwen", r"C:\tools\qwen"] {
            assert_eq!(find(program), PathBuf::from(program));
        }
    }

    #[test]
    fn the_native_claude_comes_before_an_npm_one() {
        let npm = folder("npm");
        let native = folder("native");
        let path = [npm.clone(), native.clone()];
        let both = [npm.join(NPM_NAME), native.join(EXE_NAME)];

        assert_eq!(found(&path, None, &both), Some(native.join(EXE_NAME)));
        assert_eq!(
            found(&path, None, &[npm.join(NPM_NAME)]),
            Some(npm.join(NPM_NAME))
        );
        assert_eq!(found(&path, None, &[]), None);
    }

    #[test]
    fn the_installers_folder_counts_before_an_npm_claude() {
        let npm = folder("npm");
        let installer = folder("home").join(".local").join("bin");
        let files = [npm.join(NPM_NAME), installer.join(EXE_NAME)];

        let chosen = found(&[npm], Some(&installer), &files);

        assert_eq!(chosen, Some(installer.join(EXE_NAME)));
    }

    #[test]
    fn a_relative_folder_of_the_path_is_skipped() {
        let relative = PathBuf::from("bin");
        let files = [relative.join(EXE_NAME)];

        assert_eq!(found(&[relative], None, &files), None);
    }

    /// Windows' own `PATHEXT`, as a terminal reads it.
    const PATHEXT: [&str; 4] = [".COM", ".EXE", ".BAT", ".CMD"];

    fn named(found: &Path, path: &[PathBuf], files: &[PathBuf]) -> TerminalName {
        terminal_name(found, path, &PATHEXT, |candidate| {
            files.iter().any(|file| file == candidate)
        })
    }

    #[cfg(unix)]
    #[test]
    fn the_default_claude_is_named_plainly_and_a_configured_one_by_its_path() {
        let configured = folder("bin").join("claude-dev");

        let default = resolve(&ClaudeLauncher::Program(DEFAULT_CLAUDE_PROGRAM.into()));
        let other = resolve(&ClaudeLauncher::Program(configured.clone()));

        assert_eq!(default.name, TerminalName::Plain);
        assert_eq!(other.path, configured);
        assert_eq!(other.name, TerminalName::Path(configured.clone()));
        assert!(other.leading.is_empty());
    }

    fn launcher(text: &str) -> ClaudeLauncher {
        ClaudeLauncher::Command(ClaudeCommandLine::parse(text).unwrap().unwrap())
    }

    /// The program and arguments `command` runs.
    #[cfg(unix)]
    fn run_line(command: &Command) -> (String, Vec<String>) {
        let std = command.as_std();
        let text = |word: &OsStr| word.to_string_lossy().into_owned();
        (text(std.get_program()), std.get_args().map(text).collect())
    }

    #[cfg(unix)]
    #[test]
    fn a_claude_command_runs_its_program_with_its_words_before_claudes_arguments() {
        let args = ["--output-format", "stream-json"].map(OsString::from);

        let command = command(&launcher("direnv exec . claude"), &args).unwrap();

        assert_eq!(
            run_line(&command),
            (
                "direnv".to_owned(),
                ["exec", ".", "claude", "--output-format", "stream-json"]
                    .map(str::to_owned)
                    .to_vec()
            )
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_claude_commands_quotes_keep_a_word_whole() {
        let args = [OsString::from("--verbose")];

        let command = command(
            &launcher(r#""/opt/my tools/wrap" --env 'A B' claude"#),
            &args,
        )
        .unwrap();

        assert_eq!(
            run_line(&command),
            (
                "/opt/my tools/wrap".to_owned(),
                ["--env", "A B", "claude", "--verbose"]
                    .map(str::to_owned)
                    .to_vec()
            )
        );
    }

    #[test]
    fn a_claude_command_is_named_by_its_words() {
        let program = resolve(&launcher("direnv exec . claude"));

        assert_eq!(
            program.name,
            TerminalName::Words(
                ["direnv", "exec", ".", "claude"]
                    .map(str::to_owned)
                    .to_vec()
            )
        );
        assert_eq!(program.leading, ["exec", ".", "claude"].map(OsString::from));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_claude_command_runs_with_no_shell_between() {
        let args = ["a b", "$HOME", "--x"].map(OsString::from);

        let output = command(&launcher(r#"/bin/sh -c 'printf "[%s]" "$@"' wrap"#), &args)
            .unwrap()
            .output()
            .await
            .unwrap();

        assert_eq!(String::from_utf8_lossy(&output.stdout), "[a b][$HOME][--x]");
    }

    #[test]
    fn a_claude_the_terminal_finds_first_is_named_plainly() {
        let native = folder("native");
        let exe = native.join(EXE_NAME);

        let name = named(&exe, &[folder("tools"), native], std::slice::from_ref(&exe));

        assert_eq!(name, TerminalName::Plain);
    }

    #[test]
    fn a_claude_in_the_installers_folder_alone_is_named_by_its_path() {
        let exe = folder("home").join(".local").join("bin").join(EXE_NAME);

        let name = named(&exe, &[folder("tools")], std::slice::from_ref(&exe));

        assert_eq!(name, TerminalName::Path(exe));
    }

    #[test]
    fn a_claude_behind_another_on_the_path_is_named_by_its_path() {
        let npm = folder("npm");
        let native = folder("native");
        let exe = native.join(EXE_NAME);
        let files = [npm.join(NPM_NAME), exe.clone()];

        let name = named(&exe, &[npm, native], &files);

        assert_eq!(name, TerminalName::Path(exe));
    }

    #[test]
    fn an_npm_claude_beside_its_powershell_script_is_named_by_its_path() {
        let npm = folder("npm");
        let batch = npm.join(NPM_NAME);
        let with_script = [npm.join("claude.ps1"), batch.clone()];

        let beside_script = named(&batch, std::slice::from_ref(&npm), &with_script);
        let alone = named(&batch, &[npm], std::slice::from_ref(&batch));

        assert_eq!(beside_script, TerminalName::Path(batch));
        assert_eq!(alone, TerminalName::Plain);
    }

    fn line(program: &str, args: &[&str]) -> io::Result<String> {
        let args: Vec<OsString> = args.iter().map(OsString::from).collect();
        batch_command_line(Path::new(program), &args)
    }

    #[test]
    fn a_batch_file_and_its_arguments_are_quoted_twice_over() {
        let quoted = line(
            r"C:\Users\Jo Doe\AppData\Roaming\npm\claude.cmd",
            &[
                "--output-format",
                "stream-json",
                "--model=opus[1m]",
                "a&b|c<d>e^f(g)",
            ],
        )
        .unwrap();

        assert_eq!(
            quoted,
            r#"/d /v:off /s /c ""C:\Users\Jo Doe\AppData\Roaming\npm\claude.cmd" "--output-format" "stream-json" "--model=opus[1m]" "a&b|c<d>e^f(g)"""#
        );
    }

    #[test]
    fn a_trailing_backslash_is_doubled() {
        let quoted = line(r"C:\npm\claude.cmd", &[r"C:\work\", r"a\b"]).unwrap();

        assert_eq!(
            quoted,
            r#"/d /v:off /s /c ""C:\npm\claude.cmd" "C:\work\\" "a\b"""#
        );
    }

    #[test]
    fn an_argument_cmd_would_change_is_refused() {
        for unsafe_arg in ["say \"hi\"", "%PATH%", "two\nlines", "nul\0byte"] {
            let refused = line(r"C:\npm\claude.cmd", &["--model=opus", unsafe_arg]);

            let error = refused.unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{unsafe_arg:?}");
        }
        assert!(line(r"C:\100%\claude.cmd", &[]).is_err());
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_batch_file_gets_each_argument_whole() {
        let temp = tempfile::tempdir().unwrap();
        let script = temp.path().join("echo args.cmd");
        std::fs::write(&script, "@echo off\r\necho [%1] [%2] [%3]\r\n").unwrap();
        let args = ["--model=opus[1m]", "a&b|c<d>e", r"C:\work\"].map(OsString::from);

        let output = command(&ClaudeLauncher::Program(script.clone()), &args)
            .unwrap()
            .output()
            .await
            .unwrap();

        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            r#"["--model=opus[1m]"] ["a&b|c<d>e"] ["C:\work\\"]"#
        );
    }

    #[cfg(windows)]
    #[test]
    fn the_default_claude_is_found_and_named_from_the_environment() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let installer = home.join(".local").join("bin");
        let npm = temp.path().join("npm");
        for (folder, name) in [
            (&installer, EXE_NAME),
            (&npm, NPM_NAME),
            (&npm, "claude.ps1"),
        ] {
            std::fs::create_dir_all(folder).unwrap();
            std::fs::write(folder.join(name), "").unwrap();
        }
        let path = std::env::join_paths([&npm]).unwrap();
        let installer_on_path = std::env::join_paths([&installer, &npm]).unwrap();
        let resolve = |path: &OsStr, home: Option<&Path>| {
            resolve_default(path, home.map(Path::as_os_str), None, Path::is_file)
        };

        let off_path = resolve(&path, Some(&home));
        let on_path = resolve(&installer_on_path, Some(&home));
        let npm_alone = resolve(&path, None);
        let none = resolve(OsStr::new(""), None);

        let exe = installer.join(EXE_NAME);
        assert_eq!(off_path.path, exe);
        assert_eq!(off_path.name, TerminalName::Path(exe.clone()));
        assert_eq!(on_path.name, TerminalName::Plain);
        assert_eq!(npm_alone.name, TerminalName::Path(npm.join(NPM_NAME)));
        assert_eq!(none.path, PathBuf::from(DEFAULT_CLAUDE_PROGRAM));
        assert_eq!(none.name, TerminalName::Plain);
    }
}
