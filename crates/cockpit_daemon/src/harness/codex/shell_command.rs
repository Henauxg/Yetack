//! The command inside the shell call Codex shows, such as `ls` in `/bin/bash -lc ls`.

use std::path::Path;

const POSIX_SHELLS: [&str; 4] = ["bash", "sh", "zsh", "dash"];
const POSIX_FLAGS: [&str; 2] = ["-lc", "-c"];
const POWERSHELLS: [&str; 2] = ["powershell", "pwsh"];
const POWERSHELL_FLAG: &str = " -Command ";

/// The command the shell of `command` runs, or `command` itself when it is no such call.
pub(crate) fn inner(command: &str) -> String {
    posix(command)
        .or_else(|| powershell(command))
        .unwrap_or_else(|| command.to_owned())
}

fn posix(command: &str) -> Option<String> {
    let words = shell_words::split(command).ok()?;
    let [shell, flag, script] = words.as_slice() else {
        return None;
    };
    let is_shell = POSIX_SHELLS.contains(&Path::new(shell).file_name()?.to_str()?);
    (is_shell && POSIX_FLAGS.contains(&flag.as_str())).then(|| script.clone())
}

/// Codex quotes the script once: with `'`, doubled inside, or with `"`.
fn powershell(command: &str) -> Option<String> {
    let (program, script) = command.split_once(POWERSHELL_FLAG)?;
    let name = program
        .trim_matches('"')
        .rsplit(['\\', '/'])
        .next()?
        .to_ascii_lowercase();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    if !POWERSHELLS.contains(&name) {
        return None;
    }
    let unquoted = |quote: char| script.strip_prefix(quote)?.strip_suffix(quote);
    Some(match (unquoted('\''), unquoted('"')) {
        (Some(script), _) => script.replace("''", "'"),
        (None, Some(script)) => script.to_owned(),
        (None, None) => script.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shell_around_a_command_goes() {
        for (shown, command) in [
            ("/bin/bash -lc 'cargo test | tail'", "cargo test | tail"),
            ("zsh -c ls", "ls"),
            (
                r#""C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe" -Command 'Set-Content a ''b'''"#,
                "Set-Content a 'b'",
            ),
            (
                r#"pwsh.exe -Command "Get-Item 'a.txt'""#,
                "Get-Item 'a.txt'",
            ),
        ] {
            assert_eq!(inner(shown), command);
        }
    }

    #[test]
    fn any_other_command_stays() {
        for command in [
            "cargo test",
            "bash build.sh now",
            "python -c 'print(1)'",
            "it's",
        ] {
            assert_eq!(inner(command), command);
        }
    }
}
