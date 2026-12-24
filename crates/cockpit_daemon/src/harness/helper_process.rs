//! A program the daemon starts for a question of its own, apart from any agent, and talks to line
//! by line.

use std::io;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::time;

use crate::process::line_reader::{LineReader, ReadLine};

const MAX_LINE_BYTES: usize = 4 * 1024 * 1024;
/// How long the program has to exit once its stdin closed, before it is killed.
const EXIT_TIME: Duration = Duration::from_secs(2);

/// Dropping it kills the program and what it started.
pub(super) struct HelperProcess {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: LineReader<BufReader<ChildStdout>>,
    /// Ends every process of the program once it drops.
    #[cfg(windows)]
    _job: Option<crate::process::job::Job>,
}

impl HelperProcess {
    /// Starts `command`, whose stdin and stdout are pipes, and which leads a process group of its
    /// own on Unix.
    pub(super) fn start(mut command: Command) -> io::Result<Self> {
        command.stderr(Stdio::null());
        #[cfg(windows)]
        {
            use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};

            // `contain` resumes the process.
            command.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
        }
        let mut child = command.spawn()?;
        #[cfg(windows)]
        let job = crate::process::contain(&mut child)?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(io::Error::other("the program has no pipes"));
        };
        Ok(Self {
            child,
            stdin: Some(stdin),
            lines: LineReader::new(BufReader::new(stdout), MAX_LINE_BYTES),
            #[cfg(windows)]
            _job: job,
        })
    }

    pub(super) async fn write(&mut self, line: &str) -> io::Result<()> {
        let stdin = self.stdin.as_mut().ok_or(io::ErrorKind::BrokenPipe)?;
        stdin.write_all(line.as_bytes()).await?;
        stdin.flush().await
    }

    /// The next line, or `None` once the program closed its stdout. A line too long is skipped.
    pub(super) async fn next_line(&mut self) -> io::Result<Option<String>> {
        loop {
            match self.lines.next().await? {
                Some(ReadLine::Line(line)) => return Ok(Some(line)),
                Some(ReadLine::TooLong { bytes, .. }) => {
                    tracing::debug!(bytes, "skipped a long line from a helper");
                }
                None => return Ok(None),
            }
        }
    }

    /// Closes the program's stdin and lets it exit, then kills what is left.
    pub(super) async fn end(mut self) {
        self.stdin = None;
        if time::timeout(EXIT_TIME, self.child.wait()).await.is_err() {
            tracing::debug!("a helper did not exit after its stdin closed: killing it");
        }
    }
}

#[cfg(unix)]
impl Drop for HelperProcess {
    fn drop(&mut self) {
        // It does nothing once `end` waited for the exit.
        crate::process::kill_group(&mut self.child);
    }
}
