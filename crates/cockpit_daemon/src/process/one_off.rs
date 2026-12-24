//! A `claude` run for one command alone, such as `claude auth status`: its output, within a time
//! limit, and no process left behind.

use std::ffi::OsString;
use std::io;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Child;

use crate::process::program::{self, HarnessProgram};
use crate::profiles::ClaudeEnv;

/// How much of the end of each output is kept.
const KEPT_OUTPUT_BYTES: usize = 256 * 1024;
const READ_CHUNK_BYTES: usize = 8 * 1024;
/// How much of the output [`OneOff::said`] quotes.
const QUOTED_BYTES: usize = 2 * 1024;
const ESCAPE: char = '\u{1b}';

/// What the command wrote, once it ended.
#[derive(Debug)]
pub(crate) struct OneOff {
    pub(crate) success: bool,
    pub(crate) stdout: Vec<u8>,
    stderr: Vec<u8>,
}

impl OneOff {
    /// The end of what the command says to a user: its errors when it failed with some, else its
    /// output.
    pub(crate) fn said(&self) -> String {
        let errors = quoted(&self.stderr);
        if !self.success && !errors.is_empty() {
            return errors;
        }
        let output = quoted(&self.stdout);
        if output.is_empty() { errors } else { output }
    }
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum OneOffError {
    #[error("cannot run it: {0}")]
    NotRun(#[from] io::Error),
    #[error("it did not end within {} seconds", .0.as_secs())]
    TimedOut(Duration),
}

/// Runs `program` with `args` in `folder`, with the environment `env` gives an agent's `claude`.
/// Past `limit`, it ends with every process it started.
pub(crate) async fn run(
    program: &HarnessProgram,
    env: &ClaudeEnv,
    folder: Option<&Path>,
    args: &[OsString],
    limit: Duration,
) -> Result<OneOff, OneOffError> {
    let mut command = program::resolved_command(program, args)?;
    if let Some(folder) = folder {
        command.current_dir(folder);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // A Claude command such as a shell script or an npm `claude.cmd` may run `claude` as its
    // child, which a kill of the command alone would leave running.
    #[cfg(unix)]
    command.process_group(0);
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};

        // Replaces the flags `program::resolved_command` set. `contain` resumes the process.
        command.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
    }
    env.apply(&mut command);
    let mut child = command.spawn()?;
    // The job ends every process of the command once it drops, on time or not.
    #[cfg(windows)]
    let _job = crate::process::contain(&mut child)?;
    match tokio::time::timeout(limit, outputs(&mut child)).await {
        Ok(ended) => Ok(ended?),
        Err(_) => {
            // On Windows, the job ends the processes as it drops.
            #[cfg(unix)]
            crate::process::kill_group(&mut child);
            Err(OneOffError::TimedOut(limit))
        }
    }
}

async fn outputs(child: &mut Child) -> io::Result<OneOff> {
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let (stdout, stderr) = tokio::try_join!(read_end(stdout), read_end(stderr))?;
    let status = child.wait().await?;
    Ok(OneOff {
        success: status.success(),
        stdout,
        stderr,
    })
}

/// Reads `output` to its end, and keeps its last [`KEPT_OUTPUT_BYTES`].
async fn read_end(output: Option<impl AsyncRead + Unpin>) -> io::Result<Vec<u8>> {
    let mut kept = Vec::new();
    let Some(mut output) = output else {
        return Ok(kept);
    };
    let mut chunk = vec![0; READ_CHUNK_BYTES];
    loop {
        let read = output.read(&mut chunk).await?;
        if read == 0 {
            return Ok(kept);
        }
        kept.extend_from_slice(chunk.get(..read).unwrap_or_default());
        kept.drain(..kept.len().saturating_sub(KEPT_OUTPUT_BYTES));
    }
}

/// The end of `output` as plain text: without the escape sequences that color or move a
/// terminal's text, and with at most [`QUOTED_BYTES`].
pub(crate) fn quoted(output: &[u8]) -> String {
    let text = String::from_utf8_lossy(output);
    let mut plain = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(letter) = chars.next() {
        if letter == ESCAPE {
            // `ESC [` starts a sequence that ends with a letter. Another one is `ESC` and a
            // character.
            if chars.next() == Some('[') {
                while chars.next_if(|next| !('@'..='~').contains(next)).is_some() {}
                chars.next();
            }
        } else if letter == '\n' || !letter.is_control() {
            plain.push(letter);
        }
    }
    let plain = plain.trim();
    let from = plain.len().saturating_sub(QUOTED_BYTES);
    let start = plain
        .char_indices()
        .map(|(index, _)| index)
        .find(|index| *index >= from)
        .unwrap_or(0);
    plain.get(start..).unwrap_or_default().trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quote_is_plain_text() {
        let output = b"\x1b[32mChecking\x1b[0m for updates\r\n\x1b]Updated\x07 to 9.9.9\n\n";

        assert_eq!(quoted(output), "Checking for updates\nUpdated to 9.9.9");
    }

    #[test]
    fn a_quote_keeps_the_end_of_a_long_output() {
        let long = format!("{}\nthe reason", "é".repeat(QUOTED_BYTES));

        let quote = quoted(long.as_bytes());

        assert!(quote.len() <= QUOTED_BYTES);
        assert!(quote.ends_with("the reason"));
        assert_eq!(quoted(b"  \n"), "");
    }

    #[test]
    fn a_failure_says_its_errors_and_a_success_its_output() {
        let ran = |success| OneOff {
            success,
            stdout: b"Checking for updates".to_vec(),
            stderr: b"no network".to_vec(),
        };

        assert_eq!(ran(false).said(), "no network");
        assert_eq!(ran(true).said(), "Checking for updates");
    }

    #[tokio::test]
    async fn a_long_output_keeps_its_end_alone() {
        let mut long = vec![b'a'; KEPT_OUTPUT_BYTES];
        long.extend_from_slice(b"end");

        let kept = read_end(Some(long.as_slice())).await.unwrap();

        assert_eq!(kept.len(), KEPT_OUTPUT_BYTES);
        assert!(kept.ends_with(b"end"));
    }
}
