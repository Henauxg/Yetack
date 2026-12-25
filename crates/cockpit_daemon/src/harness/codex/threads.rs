//! The threads of a profile, handled while no agent runs on them: each piece of work starts a
//! Codex of its own, and ends it.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use cockpit_protocol::{ProfileId, SessionId};
use codex_protocol::{
    ClientRequest, ThreadAnswer, ThreadFork, ThreadId, ThreadName, ThreadOptions, ThreadRef,
    ThreadResume,
};
use serde_json::Value;
use tokio::sync::Mutex;
use tokio::time::{self, Instant};

use crate::blocking::BlockingError;
use crate::harness::codex::copy_record::{CopyRecord, RecordedCopy, Unfinished};
use crate::harness::codex::helper::{self, Helper, HelperError};
use crate::harness::codex::launch::CodexServer;
use crate::harness::codex::thread_files::{
    self, Before, PlacedThread, Rollout, Shown, Staged, ThreadFileError,
};
use crate::process::START_TIMEOUT;
use crate::session_copy::{self, COPY_TIME, CopyCount, CopyTicket, Source};

/// How long Codex has to answer each request: opening a thread starts the MCP servers of its
/// folder. An archive has this for Codex's start too.
const WORK_TIME: Duration = Duration::from_secs(90);
/// How long Codex has to archive what a copy leaves behind, once the copy ended.
pub(crate) const CLEAN_UP_TIME: Duration = Duration::from_secs(15);

#[derive(Debug, thiserror::Error)]
pub(crate) enum ThreadError {
    #[error(transparent)]
    Codex(#[from] HelperError),
    #[error(transparent)]
    Files(#[from] ThreadFileError),
    #[error("the copy failed: {0}")]
    Late(#[from] BlockingError),
    #[error("another conversation is still being copied there: try again later")]
    Busy,
}

/// The threads a profile keeps.
#[derive(Debug, Clone)]
pub(crate) struct ProfileThreads {
    pub(crate) profile: ProfileId,
    pub(crate) server: CodexServer,
    /// Where the helpers start: an agent's folder may be gone.
    pub(crate) start_in: Option<PathBuf>,
    /// Taken by each copy: two at once could share an ancestor.
    pub(crate) copies: Arc<Mutex<()>>,
    /// The folder of the records of the copies.
    pub(crate) records: PathBuf,
}

/// A copy of a thread that comes to a profile.
pub(crate) struct ThreadCopy {
    pub(crate) thread: SessionId,
    pub(crate) source: Source,
    /// The threads of the profile's agents.
    pub(crate) used: HashSet<SessionId>,
    /// The folder of the sessions set aside.
    pub(crate) aside: PathBuf,
    /// Where its agent works.
    pub(crate) folder: PathBuf,
    pub(crate) then: ThenOpen,
    /// When it is given up. Files that already go in place are waited for.
    pub(crate) deadline: Instant,
}

/// What Codex does with the copy.
#[derive(Debug, Clone)]
pub(crate) enum ThenOpen {
    /// The thread goes on there, under its agent's title.
    Same { name: String },
    /// It is forked there. The copy, which the fork reads, is archived.
    Fork { name: String },
}

pub(crate) enum TakenThread {
    Same(TakenCopy),
    Fork(SessionId),
}

/// A copy that Codex has opened in its place. It is on record until it is kept or taken back.
#[derive(Debug)]
pub(crate) struct TakenCopy {
    placed: PlacedThread,
    record: CopyRecord,
}

impl TakenCopy {
    /// Its agent runs there: the next daemon must not take it back.
    pub(crate) fn keep(&self) {
        self.record.end();
    }
}

impl ProfileThreads {
    /// Copies `thread` into a new one of the same profile, which works in `folder`.
    pub(crate) async fn fork(
        &self,
        thread: &SessionId,
        folder: &Path,
        name: &str,
    ) -> Result<SessionId, HelperError> {
        let mut codex = self
            .codex(Instant::now() + START_TIMEOUT + WORK_TIME)
            .await?;
        let forked = codex.fork(thread, folder, name).await;
        codex.helper.end().await;
        forked
    }

    /// Takes `thread` out of the lists of Codex. Its file stays, and so do its forks.
    pub(crate) async fn archive(&self, thread: &SessionId) -> Result<(), HelperError> {
        let mut codex = self.codex(Instant::now() + WORK_TIME).await?;
        let archived = codex.archive(thread).await;
        codex.helper.end().await;
        archived
    }

    /// Puts a copy of a thread and its ancestors in the profile, and has Codex open it. `rollouts`
    /// lists their files, the oldest first. After a failure the profile has the thread it had.
    ///
    /// Codex shows the turns of an ancestor only once it has read it: it reads each in turn, and
    /// archives those that came with the copy, so that its lists show the conversation once.
    pub(crate) async fn take(
        &self,
        copy: ThreadCopy,
        rollouts: impl FnOnce() -> Result<Vec<Rollout>, ThreadFileError> + Send + 'static,
        count: CopyCount,
    ) -> Result<TakenThread, ThreadError> {
        let _one_at_a_time = time::timeout_at(copy.deadline, self.copies.lock())
            .await
            .map_err(|_| ThreadError::Busy)?;
        let ThreadCopy {
            thread,
            source,
            used,
            aside,
            folder,
            then,
            deadline,
        } = copy;
        let home = self.server.env.home.clone();
        let copy_time = until(deadline, COPY_TIME);
        let to_replace = aside.clone();
        let staged = off_the_hub(copy_time, move |ticket| {
            let rollouts = rollouts()?;
            thread_files::stage(&rollouts, &home, &to_replace, &used, source, ticket, &count)
        })
        .await?;
        let record = CopyRecord::new(&self.records, &thread, self.profile);
        let mut taking = Taking {
            codex: self.codex(deadline).await?,
            to_archive: Vec::new(),
            placed: None,
        };
        let opened = self
            .open(&mut taking, &thread, staged, &record, &folder, &then)
            .await;
        let Taking {
            mut codex,
            to_archive,
            placed,
        } = taking;
        codex.deadline = Instant::now() + CLEAN_UP_TIME;
        for thread in to_archive {
            if let Err(error) = codex.archive(&thread).await {
                tracing::warn!(%error, "an ancestor of a copied thread stays in the lists");
            }
        }
        codex.helper.end().await;
        let failed = match (opened, placed) {
            (Ok(None), Some(placed)) => {
                return Ok(TakenThread::Same(TakenCopy { placed, record }));
            }
            (Ok(Some(fork)), _) => {
                record.end();
                return Ok(TakenThread::Fork(fork));
            }
            (Ok(None), None) => ThreadFileError::NoFile {
                id: thread.as_str().to_owned(),
            }
            .into(),
            (Err(error), Some(placed)) => {
                if let Err(second) = self.undo(TakenCopy { placed, record }, aside).await {
                    tracing::warn!(%error, %second, "a thread that was not opened stays");
                }
                return Err(error);
            }
            (Err(error), None) => error,
        };
        record.end();
        Err(failed)
    }

    /// Lands the copy and opens it. Returns the fork, when there is one.
    async fn open(
        &self,
        taking: &mut Taking,
        thread: &SessionId,
        mut staged: Vec<Staged>,
        record: &CopyRecord,
        folder: &Path,
        then: &ThenOpen,
    ) -> Result<Option<SessionId>, ThreadError> {
        let codex = &mut taking.codex;
        let was_archived = |copy: &Staged| {
            matches!(
                copy.before,
                Before::Shorter {
                    shown: Shown::Archived,
                    ..
                }
            )
        };
        let archived_after = |copy: &Staged| {
            let is_hidden = copy.before == Before::Nothing || was_archived(copy);
            is_hidden && (copy.is_ancestor || matches!(then, ThenOpen::Fork { .. }))
        };
        for copy in &staged {
            if was_archived(copy) {
                // Codex may do it after the time is over.
                taking.to_archive.push(copy.thread());
                codex.unarchive(&copy.thread()).await?;
            }
        }
        // The oldest first.
        let read_first: Vec<(SessionId, Before)> = staged
            .iter()
            .filter(|copy| copy.is_ancestor)
            .map(|copy| (copy.thread(), copy.before))
            .collect();
        let hidden: Vec<SessionId> = staged
            .iter()
            .filter(|copy| archived_after(copy))
            .map(Staged::thread)
            .collect();
        // A copy that lands in part leaves its first ancestors there.
        let new = hidden
            .iter()
            .filter(|thread| !taking.to_archive.contains(thread));
        let new: Vec<SessionId> = new.cloned().collect();
        taking.to_archive.extend(new);
        let (home, record, profile) = (self.server.env.home.clone(), record.clone(), self.profile);
        let (out_of_lists, goes_on) = (hidden.clone(), matches!(then, ThenOpen::Same { .. }));
        let unfinished = move |copy: &Staged| {
            if out_of_lists.contains(&copy.thread()) {
                Unfinished::Archive
            } else if goes_on && !copy.is_ancestor {
                Unfinished::SetAside
            } else {
                Unfinished::Stay
            }
        };
        let copy_time = until(codex.deadline, COPY_TIME);
        taking.placed = off_the_hub(copy_time, move |ticket| {
            record.write(&RecordedCopy::of(profile, &staged, unfinished, ticket)?)?;
            ticket.place()?;
            thread_files::land(&mut staged, &home)
        })
        .await?;
        taking.to_archive = hidden;
        for (ancestor, before) in read_first {
            match (codex.read(&ancestor, folder).await, before) {
                (Ok(()), _) | (Err(_), Before::Enough(Shown::Archived)) => {}
                // Codex has shown it before.
                (Err(error), Before::Enough(Shown::Listed)) => {
                    tracing::debug!(%error, "an ancestor of a copied thread is not read");
                }
                (Err(error), _) => return Err(error.into()),
            }
        }
        match then {
            ThenOpen::Same { name } => {
                codex.resume(thread, folder).await?;
                codex.rename(thread, name).await?;
                Ok(None)
            }
            ThenOpen::Fork { name } => Ok(Some(codex.fork(thread, folder, name).await?)),
        }
    }

    /// Takes a copy whose agent does not run there out of the profile again.
    pub(crate) async fn take_back(
        &self,
        copy: TakenCopy,
        aside: PathBuf,
    ) -> Result<(), ThreadError> {
        let _one_at_a_time = self.copies.lock().await;
        self.undo(copy, aside).await
    }

    /// Ends a copy that an earlier daemon left on record. `used` are the threads of the profile's
    /// agents.
    pub(crate) async fn end_unfinished(
        &self,
        record: CopyRecord,
        copy: RecordedCopy,
        used: HashSet<SessionId>,
        aside: PathBuf,
    ) -> Result<(), ThreadError> {
        let _one_at_a_time = self.copies.lock().await;
        let home = self.server.env.home.clone();
        let to_archive = off_the_hub(COPY_TIME, move |ticket| {
            ticket.place()?;
            copy.undo(&used, &home, &aside)
        })
        .await?;
        for thread in to_archive {
            self.archive(&thread).await?;
        }
        record.end();
        Ok(())
    }

    /// Whether both profiles keep their threads in the same files, as with a link.
    pub(crate) async fn shares_threads(&self, other: &Self) -> bool {
        let (home, others) = (&self.server.env.home, &other.server.env.home);
        let (home, others) = (home.clone(), others.clone());
        let same = tokio::task::spawn_blocking(move || thread_files::share_threads(&home, &others));
        same.await.unwrap_or(false)
    }

    async fn undo(&self, copy: TakenCopy, aside: PathBuf) -> Result<(), ThreadError> {
        let TakenCopy { placed, record } = copy;
        let home = self.server.env.home.clone();
        let archived = off_the_hub(COPY_TIME, move |ticket| {
            ticket.place()?;
            thread_files::take_back(&placed, &home, &aside)
        })
        .await?;
        if let Some(thread) = archived {
            self.archive(&thread).await?;
        }
        record.end();
        Ok(())
    }

    /// Starts a Codex for the work that ends at `deadline`.
    async fn codex(&self, deadline: Instant) -> Result<TimedCodex, HelperError> {
        let limit = until(deadline, START_TIMEOUT);
        let helper = Helper::start_within(limit, &self.server, self.start_in.as_deref()).await?;
        Ok(TimedCodex { helper, deadline })
    }
}

/// A copy that Codex opens in a profile.
struct Taking {
    codex: TimedCodex,
    /// Out of the lists at the end, whatever comes.
    to_archive: Vec<SessionId>,
    /// The thread's own copy, once it is in its place.
    placed: Option<PlacedThread>,
}

/// Runs work on the files of threads.
async fn off_the_hub<T: Send + 'static>(
    limit: Duration,
    work: impl FnOnce(&CopyTicket) -> Result<T, ThreadFileError> + Send + 'static,
) -> Result<T, ThreadError> {
    session_copy::in_time(
        limit,
        move |ticket| work(ticket).map_err(ThreadError::from),
        ThreadError::Late,
    )
    .await
}

/// How long a step may take: `limit`, or what is left until `deadline`.
fn until(deadline: Instant, limit: Duration) -> Duration {
    limit.min(deadline.saturating_duration_since(Instant::now()))
}

/// A Codex whose every answer is waited for within a time: one that hangs must not hold an agent,
/// nor the copies that wait for this one.
struct TimedCodex {
    helper: Helper,
    deadline: Instant,
}

impl TimedCodex {
    async fn ask<T>(&mut self, request: ClientRequest) -> Result<T, HelperError>
    where
        T: TryFrom<Value, Error: ToString>,
    {
        let limit = until(self.deadline, WORK_TIME);
        helper::in_time(limit, self.helper.ask(request)).await
    }

    async fn fork(
        &mut self,
        thread: &SessionId,
        folder: &Path,
        name: &str,
    ) -> Result<SessionId, HelperError> {
        let request = ThreadFork::new(thread_id(thread), in_folder(folder));
        let forked: ThreadAnswer = self.ask(ClientRequest::ThreadFork(request)).await?;
        let forked = SessionId::new(forked.thread.id.as_str().to_owned());
        if let Err(error) = self.rename(&forked, name).await {
            // Nobody will hear of the fork.
            self.deadline = Instant::now() + CLEAN_UP_TIME;
            let _ = self.archive(&forked).await;
            return Err(error);
        }
        Ok(forked)
    }

    /// Has Codex read a thread, by a fork that it keeps nowhere: a resume adds a line to the
    /// thread's file, which would then no longer be the start of its original.
    async fn read(&mut self, thread: &SessionId, folder: &Path) -> Result<(), HelperError> {
        let request = ThreadFork::ephemeral(thread_id(thread), in_folder(folder));
        self.ask::<Value>(ClientRequest::ThreadFork(request))
            .await?;
        Ok(())
    }

    async fn resume(&mut self, thread: &SessionId, folder: &Path) -> Result<(), HelperError> {
        let request = ThreadResume::new(thread_id(thread), in_folder(folder));
        self.ask::<Value>(ClientRequest::ThreadResume(request))
            .await?;
        Ok(())
    }

    async fn unarchive(&mut self, thread: &SessionId) -> Result<(), HelperError> {
        let thread_id = thread_id(thread);
        let request = ClientRequest::ThreadUnarchive(ThreadRef { thread_id });
        self.ask::<Value>(request).await?;
        Ok(())
    }

    async fn rename(&mut self, thread: &SessionId, name: &str) -> Result<(), HelperError> {
        let request = ClientRequest::ThreadName(ThreadName {
            thread_id: thread_id(thread),
            name: name.to_owned(),
        });
        self.ask::<Value>(request).await?;
        Ok(())
    }

    async fn archive(&mut self, thread: &SessionId) -> Result<(), HelperError> {
        let thread_id = thread_id(thread);
        let request = ClientRequest::ThreadArchive(ThreadRef { thread_id });
        self.ask::<Value>(request).await?;
        Ok(())
    }
}

/// The folder is one of this machine: Codex opens no thread that began on another system, whose
/// folders it cannot name, without one.
fn in_folder(folder: &Path) -> ThreadOptions {
    ThreadOptions {
        cwd: Some(folder.to_owned()),
        ..ThreadOptions::default()
    }
}

fn thread_id(session: &SessionId) -> ThreadId {
    ThreadId::new(session.as_str().to_owned())
}

#[cfg(test)]
mod tests {
    use crate::harness::codex::CodexEnv;
    use crate::profiles::FromEnvironment;

    use super::*;

    const THREAD: &str = "11111111-2222-7333-8444-555555555555";

    /// A program that reads what it is sent and says nothing.
    #[cfg(unix)]
    fn silent_program(folder: &Path) -> PathBuf {
        let program = folder.join("codex");
        crate::test_script::write_script(&program, "#!/bin/sh\nwhile read -r line; do :; done\n");
        program
    }

    /// `findstr` prints the lines that hold its argument, and the daemon sends none that does.
    #[cfg(windows)]
    fn silent_program(_folder: &Path) -> PathBuf {
        PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join(r"System32\findstr.exe")
    }

    /// The threads of a profile in `folder/home`, whose Codex never answers.
    fn silent_threads(folder: &Path) -> ProfileThreads {
        ProfileThreads {
            profile: ProfileId::new(1),
            server: CodexServer {
                program: silent_program(folder),
                env: CodexEnv {
                    home: folder.join("home"),
                    credentials: FromEnvironment::Remove,
                },
            },
            start_in: None,
            copies: Arc::default(),
            records: folder.join("records"),
        }
    }

    /// The clock is paused: it moves on once nothing but a timer is left to wait for. On Windows,
    /// a read of the program's output holds it.
    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn a_fork_leaves_codex_the_time_to_start() {
        let temp = tempfile::tempdir().unwrap();
        let threads = silent_threads(temp.path());
        let asked = Instant::now();

        let thread = SessionId::new(THREAD.to_owned());
        let forked = threads.fork(&thread, temp.path(), "Cart (fork)").await;

        assert!(matches!(forked, Err(HelperError::NotStarted)), "{forked:?}");
        assert!(asked.elapsed() >= START_TIMEOUT, "{:?}", asked.elapsed());
    }

    #[tokio::test]
    async fn a_codex_that_never_answers_holds_no_copy() {
        let temp = tempfile::tempdir().unwrap();
        let threads = silent_threads(temp.path());
        let from = temp.path().join("from");
        let (home, records) = (threads.server.env.home.clone(), threads.records.clone());
        std::fs::create_dir(&records).unwrap();
        let name = format!("rollout-2026-01-02T03-04-05-{THREAD}.jsonl");
        let folder = from.join("sessions/2026/01/02");
        std::fs::create_dir_all(&folder).unwrap();
        let start = serde_json::json!({"type": "session_meta", "payload": {"id": THREAD}});
        std::fs::write(folder.join(&name), format!("{start}\n")).unwrap();
        let thread = SessionId::new(THREAD.to_owned());
        let copy = ThreadCopy {
            thread: thread.clone(),
            source: Source::Ended,
            used: HashSet::new(),
            aside: temp.path().join("aside"),
            folder: temp.path().to_owned(),
            then: ThenOpen::Same {
                name: "Cart".to_owned(),
            },
            deadline: Instant::now() + Duration::from_secs(2),
        };

        let rollouts = move || thread_files::of_profile(&from, &thread);
        let taking = threads.take(copy, rollouts, CopyCount::default());
        let taken = time::timeout(Duration::from_secs(30), taking).await;

        let refused = taken.expect("it waits for ever").err().unwrap();
        assert!(
            matches!(refused, ThreadError::Codex(HelperError::NotStarted)),
            "{refused:?}"
        );
        let day = home.join("sessions/2026/01/02");
        assert_eq!(std::fs::read_dir(day).unwrap().count(), 0);
        assert_eq!(std::fs::read_dir(records).unwrap().count(), 0);
    }
}
