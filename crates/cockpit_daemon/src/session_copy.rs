//! Copies a Claude session to where another `claude` finds it, checks the copy, and sets an
//! original aside once its conversation runs elsewhere.
//!
//! A session is `<claude folder>/projects/<project>/<id>.jsonl`, and the folder `<id>/` beside it
//! with its side files (subagents, saved tool outputs). Claude Code takes the file of the folder
//! it starts in before any other, even an older one, so a moved conversation leaves no original
//! behind.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use cockpit_protocol::{ByteCount, SessionId};
use tokio::sync::oneshot;
use tokio::time;

use crate::blocking::{self, BlockingError, Scope};
use crate::{read_file, sessions, store};

/// How long a session set aside is kept.
pub(crate) const KEPT_ASIDE: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// How long copying a session may take: a session file can reach hundreds of megabytes.
pub(crate) const COPY_TIME: Duration = Duration::from_secs(120);
/// Added to the name of a file or a folder that goes to its place, before the copy's number: one
/// that took too long may still hold its own.
const PARTIAL_SUFFIX: &str = ".partial-";
/// The bytes read at a time, between two checks of whether the caller still waits.
pub(crate) const CHUNK_BYTES: usize = 1024 * 1024;
/// The most names tried for a set-aside folder: one per session and millisecond is the rule.
const MAX_ASIDE_NAMES: u32 = 1000;

/// What a copy or a set-aside does when it fails, in its error.
const READ_FILES: &str = "read the session's files";
const WRITE_FILES: &str = "write the session's files";
const READ_SIDE_FILES: &str = "read the session's side files";
const CHECK_COPY: &str = "check the copy";
const MOVE_FILES: &str = "move the session's files";

/// A Claude Code config folder, and a working folder whose project in it holds a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SessionPlace {
    pub(crate) claude_folder: PathBuf,
    pub(crate) folder: PathBuf,
}

/// Why a copy or a set-aside failed.
#[derive(Debug, thiserror::Error)]
pub(crate) enum CopyError {
    #[error("{id} is not a Claude session id")]
    NotAnId { id: String },
    #[error("{} is too long a path for Claude Code's project folder", folder.display())]
    PathTooLong { folder: PathBuf },
    #[error("Claude Code has no file for the session {id}")]
    NoFile { id: String },
    #[error("cannot {what}")]
    Io {
        what: &'static str,
        #[source]
        source: io::Error,
    },
    #[error("the copy of {} differs from the original", path.display())]
    Differs { path: PathBuf },
    #[error("the copy took too long")]
    Abandoned,
}

fn failed(what: &'static str) -> impl FnOnce(io::Error) -> CopyError {
    move |source| CopyError::Io { what, source }
}

/// Runs `work` off the hub with a ticket it gives up once the time is over, so that a copy that a
/// slow disk holds puts nothing in place after its request failed. Work whose files already go in
/// place is waited for.
pub(crate) async fn in_time<T: Send + 'static, E: Send + 'static>(
    limit: Duration,
    work: impl FnOnce(&CopyTicket) -> Result<T, E> + Send + 'static,
    late: impl FnOnce(BlockingError) -> E,
) -> Result<T, E> {
    let ticket = CopyTicket::default();
    let working = ticket.clone();
    let (done, outcome) = oneshot::channel();
    let deadline = time::Instant::now() + limit;
    let run = blocking::run(deadline, Scope::Sessions, move || {
        // Nobody waits for work that was given up.
        let _ = done.send(work(&working));
    })
    .await;
    if let Err(error) = run {
        if ticket.abandon() {
            return Err(late(error));
        }
        return outcome.await.unwrap_or_else(|_| Err(late(error)));
    }
    outcome
        .await
        .unwrap_or_else(|_| Err(late(BlockingError::TimedOut)))
}

const COPYING: u8 = 0;
/// The copy puts its files in place: the caller can no longer give it up.
const PLACING: u8 = 1;
/// The caller gave the copy up: it puts nothing in place.
const ABANDONED: u8 = 2;

/// Settles, between a copy and the caller that waits for it, whether its files go in place: a
/// copy that a slow disk holds must not land once its request has failed.
#[derive(Debug, Clone, Default)]
pub(crate) struct CopyTicket(Arc<AtomicU8>);

impl CopyTicket {
    /// Gives the copy up. False when its files already go in place.
    pub(crate) fn abandon(&self) -> bool {
        self.0
            .compare_exchange(COPYING, ABANDONED, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    /// Fails once the caller gave the copy up.
    pub(crate) fn check(&self) -> Result<(), CopyError> {
        match self.0.load(Ordering::Acquire) {
            ABANDONED => Err(CopyError::Abandoned),
            _ => Ok(()),
        }
    }

    /// The files go in place from here on. Fails once the caller gave the copy up.
    pub(crate) fn place(&self) -> Result<(), CopyError> {
        self.0
            .compare_exchange(COPYING, PLACING, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| ())
            .map_err(|_| CopyError::Abandoned)
    }
}

/// How far a copy is with the session's own file, which another task reads as it goes. Each byte
/// counts twice, copied then checked, so the copy is half done once the file is copied.
#[derive(Debug, Clone, Default)]
pub(crate) struct CopyCount(Arc<Counts>);

#[derive(Debug, Default)]
struct Counts {
    /// The file's size, 0 until the copy opens it.
    total: AtomicU64,
    /// The bytes copied plus the bytes checked.
    work: AtomicU64,
}

impl CopyCount {
    /// `None` until the copy knows the file's size, and for an empty file.
    pub(crate) fn bytes(&self) -> Option<ByteCount> {
        let total = self.0.total.load(Ordering::Relaxed);
        let done = self.0.work.load(Ordering::Relaxed) / 2;
        (total > 0).then(|| ByteCount {
            done: done.min(total),
            total,
        })
    }

    pub(crate) fn start(&self, total: u64) {
        self.0.total.store(total, Ordering::Relaxed);
        self.0.work.store(0, Ordering::Relaxed);
    }

    fn add(&self, bytes: usize) {
        let bytes = u64::try_from(bytes).unwrap_or(u64::MAX);
        self.0.work.fetch_add(bytes, Ordering::Relaxed);
    }

    /// A count of `done` bytes copied and checked out of `total`.
    #[cfg(all(test, unix))]
    pub(crate) fn at(done: u64, total: u64) -> Self {
        let count = Self::default();
        count.start(total);
        count.0.work.store(done * 2, Ordering::Relaxed);
        count
    }
}

/// Whether the session's `claude` may still write to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Source {
    /// A fork copies it while its agent runs: the copy is its first part.
    Live,
    /// A move copies it once its process ended: the copy is the whole of it.
    Ended,
}

/// A session that went to its place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Placed {
    pub(crate) file: PathBuf,
    /// The folder that has the session that was there before, set aside.
    replaced: Option<PathBuf>,
}

/// Where a copy's files are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Copied {
    pub(crate) source: PathBuf,
    /// `None` when the session was already where it goes, as when two folders share a project.
    pub(crate) placed: Option<Placed>,
}

impl Copied {
    /// The session's file in the place it goes to.
    pub(crate) fn file(&self) -> &Path {
        self.placed
            .as_ref()
            .map_or(&self.source, |placed| &placed.file)
    }
}

/// Copies the session from `from` to `to` and checks the copy against the original. A file of the
/// session already at `to` goes to `aside` first: it may hold later turns. The originals stay.
/// `count` follows the session's own file.
pub(crate) fn copy(
    id: &SessionId,
    from: &SessionPlace,
    to: &SessionPlace,
    state: Source,
    aside: &Path,
    ticket: &CopyTicket,
    count: &CopyCount,
) -> Result<Copied, CopyError> {
    let source = source_file(id, from)?;
    let target = session_file(id, to)?;
    if same_file(&source, &target) {
        return Ok(Copied {
            source,
            placed: None,
        });
    }
    let source_side = side_folder(id, &source)?;
    let partial = Partial::new(id, &target)?;
    count.start(source.metadata().map_err(failed(READ_FILES))?.len());
    let placed = copy_file(&source, &partial.file, ticket, Some(count))
        .and_then(|()| same_bytes(&source, &partial.file, state, ticket, Some(count)))
        .and_then(|()| {
            if source_side.is_dir() {
                copy_folder(&source_side, &partial.side, state, ticket)
            } else {
                Ok(())
            }
        })
        .and_then(|()| ticket.place())
        .and_then(|()| partial.land(id, &target, aside))?;
    Ok(Copied {
        source,
        placed: Some(placed),
    })
}

/// Moves a session's file and its side files, when it has any, to `target`. A session already
/// there goes to `aside` first.
pub(crate) fn put_in_place(
    id: &SessionId,
    file: &Path,
    side_files: &Path,
    target: &Path,
    aside: &Path,
    ticket: &CopyTicket,
) -> Result<Placed, CopyError> {
    let partial = Partial::new(id, target)?;
    // Beside their place first: they may come from another file system.
    if side_files.is_dir() {
        move_entry(side_files, &partial.side, ticket)?;
    }
    move_entry(file, &partial.file, ticket)?;
    ticket.place()?;
    partial.land(id, target, aside)
}

/// Undoes [`put_in_place`] or [`copy`]: the session at its place, which Claude Code may have
/// written to, goes to `aside`, and the one that was there before comes back.
pub(crate) fn take_back(id: &SessionId, placed: &Placed, aside: &Path) -> Result<(), CopyError> {
    set_aside(id, &placed.file, SideFiles::Too, aside, SystemTime::now())?;
    match &placed.replaced {
        Some(replaced) => bring_back(id, replaced, &placed.file),
        None => Ok(()),
    }
}

/// Moves the session set aside in the folder `replaced` back to `target`, where nothing is.
fn bring_back(id: &SessionId, replaced: &Path, target: &Path) -> Result<(), CopyError> {
    let ticket = CopyTicket::default();
    let partial = Partial::new(id, target)?;
    let side = replaced.join(id.as_str());
    if side.symlink_metadata().is_ok() {
        move_entry(&side, &partial.side, &ticket)?;
        rename(&partial.side, &side_folder(id, target)?)?;
    }
    let file = replaced.join(sessions::session_file_name(id));
    if file.symlink_metadata().is_ok() {
        move_entry(&file, &partial.file, &ticket)?;
        rename(&partial.file, target)?;
    }
    // It holds nothing more, and else the clean-up deletes it.
    let _ = std::fs::remove_dir(replaced);
    Ok(())
}

/// A session's files on their way to their place, beside it. What is left of them goes when it
/// drops.
struct Partial {
    file: PathBuf,
    side: PathBuf,
}

impl Partial {
    fn new(id: &SessionId, target: &Path) -> Result<Self, CopyError> {
        static COPIES: AtomicU64 = AtomicU64::new(0);

        let project = parent(target)?;
        std::fs::create_dir_all(project).map_err(failed("create Claude Code's project folder"))?;
        let file_prefix = format!("{}{PARTIAL_SUFFIX}", sessions::session_file_name(id));
        let side_prefix = format!("{}{PARTIAL_SUFFIX}", id.as_str());
        remove_partials(project, &[&file_prefix, &side_prefix])?;
        let number = COPIES.fetch_add(1, Ordering::Relaxed);
        let name = |prefix: &str| project.join(format!("{prefix}{}-{number}", std::process::id()));
        Ok(Self {
            file: name(&file_prefix),
            side: name(&side_prefix),
        })
    }

    /// Takes the place of the session at `target`, which is set aside first. After a failure the
    /// session that was there is there again.
    fn land(&self, id: &SessionId, target: &Path, aside: &Path) -> Result<Placed, CopyError> {
        let replaced = set_aside(id, target, SideFiles::Too, aside, SystemTime::now())?;
        let side = side_folder(id, target)?;
        // The side files go first: the session's file makes the conversation there.
        let landed = if self.side.is_dir() {
            rename(&self.side, &side)
        } else {
            Ok(())
        }
        .and_then(|()| rename(&self.file, target));
        if let Err(error) = landed {
            // Back to its partial name, which goes when this drops.
            let _ = std::fs::rename(&side, &self.side);
            if let Some(replaced) = replaced {
                bring_back_after(&error, id, &replaced, target);
            }
            return Err(error);
        }
        Ok(Placed {
            file: target.to_owned(),
            replaced,
        })
    }
}

impl Drop for Partial {
    fn drop(&mut self) {
        // The next copy removes what stays.
        let _ = remove(&self.file);
        let _ = remove(&self.side);
    }
}

/// Brings a session back after `error`, which the caller answers with.
fn bring_back_after(error: &CopyError, id: &SessionId, replaced: &Path, target: &Path) {
    if let Err(second) = bring_back(id, replaced, target) {
        tracing::warn!(%error, %second, "a session set aside stays there");
    }
}

/// Deletes what earlier copies, cut short, left in `project` under names that start with one of
/// `prefixes`.
fn remove_partials(project: &Path, prefixes: &[&str]) -> Result<(), CopyError> {
    let what = "read Claude Code's project folder";
    let entries = std::fs::read_dir(project).map_err(failed(what))?;
    for entry in entries {
        let entry = entry.map_err(failed(what))?;
        let name = entry.file_name();
        let left = name
            .to_str()
            .is_some_and(|name| prefixes.iter().any(|prefix| name.starts_with(prefix)));
        // A copy that took too long may hold it, and its name is not this one's.
        if left && let Err(error) = remove(&entry.path()) {
            tracing::warn!(%error, "what an earlier copy left stays");
        }
    }
    Ok(())
}

/// Whether both paths lead to one file, as with a link between two profiles' folders.
pub(crate) fn same_file(first: &Path, second: &Path) -> bool {
    first == second
        || match (read_file::canonical(first), read_file::canonical(second)) {
            (Ok(first), Ok(second)) => first == second,
            _ => false,
        }
}

/// Whether a session's side files are set aside with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SideFiles {
    Too,
    /// They stay, since the conversation names some of them by their path on this machine.
    Stay,
}

/// Moves the session's file to a folder of its own in `aside`, when it exists, and returns that
/// folder. After a failure the session is where it was.
pub(crate) fn set_aside(
    id: &SessionId,
    file: &Path,
    side_files: SideFiles,
    aside: &Path,
    now: SystemTime,
) -> Result<Option<PathBuf>, CopyError> {
    let side = side_folder(id, file)?;
    let moves_file = file.symlink_metadata().is_ok();
    let moves_side = side_files == SideFiles::Too && side.symlink_metadata().is_ok();
    if !moves_file && !moves_side {
        return Ok(None);
    }
    let folder = new_aside_folder(id, aside, now)?;
    let ticket = CopyTicket::default();
    if moves_side {
        move_entry(&side, &folder.join(id.as_str()), &ticket)?;
    }
    if moves_file
        && let Err(error) = move_entry(file, &folder.join(sessions::session_file_name(id)), &ticket)
    {
        if moves_side {
            bring_back_after(&error, id, &folder, file);
        }
        return Err(error);
    }
    Ok(Some(folder))
}

/// Deletes the sessions set aside more than [`KEPT_ASIDE`] before `now`.
pub(crate) fn clean_aside(aside: &Path, now: SystemTime) -> io::Result<()> {
    let entries = match std::fs::read_dir(aside) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let mut failure = None;
    for entry in entries {
        let entry = entry?;
        // Only the folders this module names: anything else is not its own to delete.
        let Some(set_aside_at) = entry.file_name().to_str().and_then(aside_time) else {
            continue;
        };
        let old = now
            .duration_since(set_aside_at)
            .is_ok_and(|age| age > KEPT_ASIDE);
        if old && entry.file_type()?.is_dir() {
            // One that cannot go must not keep the others.
            if let Err(error) = std::fs::remove_dir_all(entry.path()) {
                failure = Some(error);
            }
        }
    }
    failure.map_or(Ok(()), Err)
}

/// The session's file in `place`'s project, whether or not it exists.
pub(crate) fn session_file(id: &SessionId, place: &SessionPlace) -> Result<PathBuf, CopyError> {
    if !sessions::is_session_id(id.as_str()) {
        return Err(CopyError::NotAnId {
            id: id.as_str().to_owned(),
        });
    }
    let project = sessions::project_name(&place.folder).ok_or_else(|| CopyError::PathTooLong {
        folder: place.folder.clone(),
    })?;
    Ok(place
        .claude_folder
        .join(sessions::PROJECTS_FOLDER)
        .join(project)
        .join(sessions::session_file_name(id)))
}

/// The session's file in `place`'s project, else the newest in any project of its profile.
pub(crate) fn source_file(id: &SessionId, place: &SessionPlace) -> Result<PathBuf, CopyError> {
    session_file(id, place)
        .ok()
        .filter(|path| path.is_file())
        .or_else(|| sessions::find_file(&place.claude_folder, id))
        .ok_or_else(|| CopyError::NoFile {
            id: id.as_str().to_owned(),
        })
}

fn parent(path: &Path) -> Result<&Path, CopyError> {
    path.parent().ok_or_else(|| CopyError::Io {
        what: "find Claude Code's project folder",
        source: io::ErrorKind::NotFound.into(),
    })
}

/// The folder of the side files of the session in `file`.
fn side_folder(id: &SessionId, file: &Path) -> Result<PathBuf, CopyError> {
    Ok(parent(file)?.join(id.as_str()))
}

/// Deletes a file or a folder, when it exists. A link goes, not what it names.
fn remove(path: &Path) -> Result<(), CopyError> {
    let removed = match path.symlink_metadata() {
        Ok(metadata) if metadata.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    };
    removed.map_err(failed("remove what an earlier copy left"))
}

/// Opens a regular file: a FIFO in its place would hold the copy.
pub(crate) fn open_regular(path: &Path) -> io::Result<File> {
    let file = read_file::open_to_read(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    Ok(file)
}

pub(crate) fn copy_file(
    from: &Path,
    to: &Path,
    ticket: &CopyTicket,
    count: Option<&CopyCount>,
) -> Result<(), CopyError> {
    use std::io::{Read, Write};

    let mut source = open_regular(from).map_err(failed(READ_FILES))?;
    let mut target = private_file(to).map_err(failed(WRITE_FILES))?;
    let mut chunk = vec![0; CHUNK_BYTES];
    loop {
        ticket.check()?;
        let read = source.read(&mut chunk).map_err(failed(READ_FILES))?;
        if read == 0 {
            break;
        }
        target
            .write_all(chunk.get(..read).unwrap_or_default())
            .map_err(failed(WRITE_FILES))?;
        if let Some(count) = count {
            count.add(read);
        }
    }
    // The original is set aside later, so the copy must be on the disk.
    target.sync_all().map_err(failed(WRITE_FILES))
}

/// A new file only the owner may read, as Claude Code's own session files are.
fn private_file(path: &Path) -> io::Result<File> {
    let mut options = store::owner_only();
    options.create_new(true).write(true).open(path)
}

/// Checks that `copy` holds what `original` does: all of it, or only its start while it is live.
pub(crate) fn same_bytes(
    original: &Path,
    copy: &Path,
    state: Source,
    ticket: &CopyTicket,
    count: Option<&CopyCount>,
) -> Result<(), CopyError> {
    let mut first = open_regular(original).map_err(failed(CHECK_COPY))?;
    let mut second = open_regular(copy).map_err(failed(CHECK_COPY))?;
    let mut first_chunk = vec![0; CHUNK_BYTES];
    let mut second_chunk = vec![0; CHUNK_BYTES];
    loop {
        ticket.check()?;
        let first_read = fill(&mut first, &mut first_chunk).map_err(failed(CHECK_COPY))?;
        let second_read = fill(&mut second, &mut second_chunk).map_err(failed(CHECK_COPY))?;
        let compared = match state {
            Source::Live => first_read.min(second_read),
            Source::Ended => first_read,
        };
        let whole = second_read == compared;
        if !whole || first_chunk.get(..compared) != second_chunk.get(..second_read) {
            return Err(CopyError::Differs {
                path: copy.to_owned(),
            });
        }
        if second_read == 0 {
            return Ok(());
        }
        if let Some(count) = count {
            count.add(compared);
        }
    }
}

/// Reads until `chunk` is full or the file ends.
pub(crate) fn fill(file: &mut impl io::Read, chunk: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while let Some(rest) = chunk.get_mut(filled..).filter(|rest| !rest.is_empty()) {
        match file.read(rest) {
            Ok(0) => break,
            Ok(read) => filled += read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(filled)
}

/// Copies a folder's files and folders into the new folder `to`, and checks each file. Symbolic
/// links are skipped: Claude Code writes none there, and one could lead out of the folder.
fn copy_folder(
    from: &Path,
    to: &Path,
    state: Source,
    ticket: &CopyTicket,
) -> Result<(), CopyError> {
    std::fs::create_dir_all(to).map_err(failed("write the session's side files"))?;
    let entries = std::fs::read_dir(from).map_err(failed(READ_SIDE_FILES))?;
    for entry in entries {
        let entry = entry.map_err(failed(READ_SIDE_FILES))?;
        let kind = entry.file_type().map_err(failed(READ_SIDE_FILES))?;
        let target = to.join(entry.file_name());
        if kind.is_dir() {
            copy_folder(&entry.path(), &target, state, ticket)?;
        } else if kind.is_file() {
            copy_file(&entry.path(), &target, ticket, None)?;
            // Claude Code rewrites some side files of a session that runs.
            if state == Source::Ended {
                same_bytes(&entry.path(), &target, state, ticket, None)?;
            }
        }
    }
    Ok(())
}

/// A new folder `<milliseconds since 1970>-<session>` in `aside`, or with a number after it when
/// the name is taken.
pub(crate) fn new_aside_folder(
    id: &SessionId,
    aside: &Path,
    now: SystemTime,
) -> Result<PathBuf, CopyError> {
    let fail = failed("create the folder of the sessions set aside");
    if let Err(error) = store::create_private_folder(aside) {
        return Err(fail(io::Error::other(error)));
    }
    let millis = now
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    for number in 0..MAX_ASIDE_NAMES {
        let name = match number {
            0 => format!("{millis}-{}", id.as_str()),
            _ => format!("{millis}-{}-{number}", id.as_str()),
        };
        let folder = aside.join(name);
        match std::fs::create_dir(&folder) {
            Ok(()) => return Ok(folder),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(fail(error)),
        }
    }
    Err(fail(io::ErrorKind::AlreadyExists.into()))
}

/// When the folder `name` in the set-aside folder was made.
fn aside_time(name: &str) -> Option<SystemTime> {
    let (millis, _) = name.split_once('-')?;
    let millis: u64 = millis.parse().ok()?;
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_millis(millis))
}

/// Moves a file or a folder. Across file systems, it copies and checks before it deletes.
pub(crate) fn move_entry(from: &Path, to: &Path, ticket: &CopyTicket) -> Result<(), CopyError> {
    match std::fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::CrossesDevices => {
            move_across(from, to, ticket)
        }
        Err(source) => Err(failed(MOVE_FILES)(source)),
    }
}

/// Moves a file or a folder to another file system. A failure leaves nothing at `to`.
fn move_across(from: &Path, to: &Path, ticket: &CopyTicket) -> Result<(), CopyError> {
    let metadata = from.symlink_metadata().map_err(failed(MOVE_FILES))?;
    let copied = if metadata.is_dir() {
        copy_folder(from, to, Source::Ended, ticket)
    } else {
        copy_file(from, to, ticket, None)
            .and_then(|()| same_bytes(from, to, Source::Ended, ticket, None))
    };
    if let Err(error) = copied {
        let _ = remove(to);
        return Err(error);
    }
    remove(from)
}

fn rename(from: &Path, to: &Path) -> Result<(), CopyError> {
    std::fs::rename(from, to).map_err(failed(MOVE_FILES))
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    const ID: &str = "11111111-2222-3333-4444-555555555555";

    fn id() -> SessionId {
        SessionId::new(ID.to_owned())
    }

    struct Places {
        temp: TempDir,
        from: SessionPlace,
        to: SessionPlace,
        aside: PathBuf,
    }

    /// A session with a side file in the first profile, for `/work/shop`, and a second profile.
    fn places() -> Places {
        let temp = tempfile::tempdir().unwrap();
        let place = |profile: &str| SessionPlace {
            claude_folder: temp.path().join(profile),
            folder: PathBuf::from("/work/shop"),
        };
        let (from, to) = (place("first"), place("second"));
        let file = session_file(&id(), &from).unwrap();
        let side = file.parent().unwrap().join(ID).join("subagents");
        std::fs::create_dir_all(&side).unwrap();
        std::fs::write(&file, "one\ntwo\n").unwrap();
        std::fs::write(side.join("agent-1.jsonl"), "sub\n").unwrap();
        let aside = temp.path().join("aside");
        Places {
            temp,
            from,
            to,
            aside,
        }
    }

    fn copy_now(places: &Places) -> Result<Copied, CopyError> {
        copy(
            &id(),
            &places.from,
            &places.to,
            Source::Ended,
            &places.aside,
            &CopyTicket::default(),
            &CopyCount::default(),
        )
    }

    fn placed(copied: &Copied) -> &Path {
        &copied.placed.as_ref().unwrap().file
    }

    fn asides(places: &Places) -> Vec<PathBuf> {
        match std::fs::read_dir(&places.aside) {
            Ok(entries) => entries.map(|entry| entry.unwrap().path()).collect(),
            Err(_) => Vec::new(),
        }
    }

    #[test]
    fn a_session_copies_to_another_profile_and_its_original_stays() {
        let places = places();

        let copied = copy_now(&places).unwrap();

        assert_eq!(
            std::fs::read_to_string(placed(&copied)).unwrap(),
            "one\ntwo\n"
        );
        let side = placed(&copied).parent().unwrap().join(ID);
        assert_eq!(
            std::fs::read_to_string(side.join("subagents/agent-1.jsonl")).unwrap(),
            "sub\n"
        );
        assert!(copied.source.is_file());
        assert!(asides(&places).is_empty());
        let names: Vec<_> = std::fs::read_dir(placed(&copied).parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 2, "no partial is left: {names:?}");
    }

    #[test]
    fn a_session_already_there_is_set_aside_before_the_copy_takes_its_place() {
        let places = places();
        let there = session_file(&id(), &places.to).unwrap();
        std::fs::create_dir_all(there.parent().unwrap()).unwrap();
        std::fs::write(&there, "one\ntwo\nlater\n").unwrap();

        copy_now(&places).unwrap();

        assert_eq!(std::fs::read_to_string(&there).unwrap(), "one\ntwo\n");
        let kept = asides(&places);
        assert_eq!(kept.len(), 1);
        let kept_file = kept[0].join(format!("{ID}.jsonl"));
        assert_eq!(
            std::fs::read_to_string(kept_file).unwrap(),
            "one\ntwo\nlater\n"
        );
    }

    #[test]
    fn a_copy_counts_the_session_file_copied_then_checked() {
        let places = places();
        let count = CopyCount::default();
        assert_eq!(count.bytes(), None, "nothing known before the copy");

        copy(
            &id(),
            &places.from,
            &places.to,
            Source::Ended,
            &places.aside,
            &CopyTicket::default(),
            &count,
        )
        .unwrap();

        let size = std::fs::metadata(source_file(&id(), &places.from).unwrap())
            .unwrap()
            .len();
        assert_eq!(
            count.bytes(),
            Some(ByteCount {
                done: size,
                total: size
            })
        );
    }

    #[test]
    fn an_abandoned_copy_puts_nothing_in_place() {
        let places = places();
        let ticket = CopyTicket::default();
        assert!(ticket.abandon());

        let result = copy(
            &id(),
            &places.from,
            &places.to,
            Source::Ended,
            &places.aside,
            &ticket,
            &CopyCount::default(),
        );

        assert!(matches!(result, Err(CopyError::Abandoned)));
        let target = session_file(&id(), &places.to).unwrap();
        let left = std::fs::read_dir(target.parent().unwrap()).unwrap().count();
        assert_eq!(left, 0);
    }

    #[test]
    fn a_copy_whose_files_go_in_place_cannot_be_abandoned() {
        let ticket = CopyTicket::default();

        ticket.place().unwrap();

        assert!(!ticket.abandon());
    }

    #[test]
    fn a_session_that_grows_passes_the_check_of_a_fork_but_not_of_a_move() {
        let temp = tempfile::tempdir().unwrap();
        let (original, copy) = (temp.path().join("original"), temp.path().join("copy"));
        std::fs::write(&original, "one\ntwo\n").unwrap();
        std::fs::write(&copy, "one\n").unwrap();
        let ticket = CopyTicket::default();

        assert!(same_bytes(&original, &copy, Source::Live, &ticket, None).is_ok());
        let ended = same_bytes(&original, &copy, Source::Ended, &ticket, None);
        std::fs::write(&copy, "two\n").unwrap();
        let other = same_bytes(&original, &copy, Source::Live, &ticket, None);
        std::fs::write(&copy, "one\ntwo\nthree\n").unwrap();
        let longer = same_bytes(&original, &copy, Source::Live, &ticket, None);

        assert!(matches!(ended, Err(CopyError::Differs { .. })));
        assert!(matches!(other, Err(CopyError::Differs { .. })));
        assert!(matches!(longer, Err(CopyError::Differs { .. })));
    }

    #[test]
    fn a_session_in_the_same_project_needs_no_copy() {
        let places = places();

        let copied = copy(
            &id(),
            &places.from,
            &places.from,
            Source::Ended,
            &places.aside,
            &CopyTicket::default(),
            &CopyCount::default(),
        )
        .unwrap();

        assert_eq!(copied.placed, None);
        assert!(copied.source.is_file());
    }

    #[test]
    fn a_path_is_no_session_id() {
        let places = places();
        let path = SessionId::new("../../etc/passwd".to_owned());

        let result = copy(
            &path,
            &places.from,
            &places.to,
            Source::Ended,
            &places.aside,
            &CopyTicket::default(),
            &CopyCount::default(),
        );

        assert!(matches!(
            result,
            Err(CopyError::NotAnId { .. } | CopyError::NoFile { .. })
        ));
    }

    #[test]
    fn setting_aside_keeps_the_side_files_in_place_when_asked() {
        let places = places();
        let file = session_file(&id(), &places.from).unwrap();

        set_aside(
            &id(),
            &file,
            SideFiles::Stay,
            &places.aside,
            SystemTime::now(),
        )
        .unwrap();

        assert!(!file.exists());
        assert!(file.parent().unwrap().join(ID).is_dir());
        assert!(asides(&places)[0].join(format!("{ID}.jsonl")).is_file());
    }

    #[test]
    fn two_set_asides_at_one_moment_keep_both() {
        let places = places();
        let file = session_file(&id(), &places.from).unwrap();
        let now = SystemTime::now();

        set_aside(&id(), &file, SideFiles::Stay, &places.aside, now).unwrap();
        std::fs::write(&file, "again\n").unwrap();
        set_aside(&id(), &file, SideFiles::Stay, &places.aside, now).unwrap();

        assert_eq!(asides(&places).len(), 2);
    }

    #[test]
    fn the_clean_up_deletes_only_its_own_old_folders() {
        let places = places();
        let file = session_file(&id(), &places.from).unwrap();
        // A folder's name counts whole milliseconds.
        let then = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        set_aside(&id(), &file, SideFiles::Too, &places.aside, then).unwrap();
        let foreign = places.aside.join("notes");
        std::fs::create_dir_all(&foreign).unwrap();

        clean_aside(&places.aside, then + KEPT_ASIDE).unwrap();
        assert_eq!(asides(&places).len(), 2, "kept for the whole 30 days");
        clean_aside(&places.aside, then + KEPT_ASIDE + Duration::from_secs(1)).unwrap();

        assert_eq!(asides(&places), [foreign]);
        assert!(
            clean_aside(&places.temp.path().join("none"), then).is_ok(),
            "no folder yet"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_symbolic_link_among_the_side_files_is_not_copied() {
        let places = places();
        let file = session_file(&id(), &places.from).unwrap();
        let secret = places.temp.path().join("secret");
        std::fs::write(&secret, "x").unwrap();
        let link = file.parent().unwrap().join(ID).join("link");
        std::os::unix::fs::symlink(&secret, link).unwrap();

        let copied = copy_now(&places).unwrap();

        let side = placed(&copied).parent().unwrap().join(ID);
        assert!(side.join("link").symlink_metadata().is_err());
    }

    fn put_now(places: &Places, ticket: &CopyTicket) -> Result<Placed, CopyError> {
        let staged = places.temp.path().join("staged");
        std::fs::create_dir_all(staged.join("side")).unwrap();
        std::fs::write(staged.join("session"), "new\n").unwrap();
        std::fs::write(staged.join("side/output.txt"), "new").unwrap();
        let target = session_file(&id(), &places.to).unwrap();
        put_in_place(
            &id(),
            &staged.join("session"),
            &staged.join("side"),
            &target,
            &places.aside,
            ticket,
        )
    }

    /// The copy came from another machine.
    #[test]
    fn an_import_given_up_puts_nothing_in_place() {
        let places = places();
        let there = session_file(&id(), &places.to).unwrap();
        std::fs::create_dir_all(there.parent().unwrap()).unwrap();
        std::fs::write(&there, "before\n").unwrap();
        let ticket = CopyTicket::default();
        assert!(ticket.abandon());

        let result = put_now(&places, &ticket);

        assert!(matches!(result, Err(CopyError::Abandoned)));
        assert_eq!(std::fs::read_to_string(&there).unwrap(), "before\n");
        assert_eq!(
            std::fs::read_dir(there.parent().unwrap()).unwrap().count(),
            1
        );
        assert!(asides(&places).is_empty());
    }

    #[test]
    fn a_session_taken_back_leaves_the_one_it_replaced() {
        let places = places();
        let there = session_file(&id(), &places.to).unwrap();
        let side = there.parent().unwrap().join(ID);
        std::fs::create_dir_all(&side).unwrap();
        std::fs::write(&there, "before\n").unwrap();
        std::fs::write(side.join("old.txt"), "old").unwrap();
        let placed = put_now(&places, &CopyTicket::default()).unwrap();
        assert!(side.join("output.txt").is_file() && !side.join("old.txt").exists());

        take_back(&id(), &placed, &places.aside).unwrap();

        assert_eq!(std::fs::read_to_string(&there).unwrap(), "before\n");
        assert!(side.join("old.txt").is_file() && !side.join("output.txt").exists());
        let kept = asides(&places);
        assert_eq!(kept.len(), 1, "the one taken back is kept: {kept:?}");
        assert_eq!(
            std::fs::read_to_string(kept[0].join(format!("{ID}.jsonl"))).unwrap(),
            "new\n"
        );
    }

    /// The file of the session cannot go to its place.
    #[test]
    fn a_session_that_does_not_land_leaves_the_one_that_was_there() {
        let places = places();
        let there = session_file(&id(), &places.to).unwrap();
        let project = there.parent().unwrap();
        std::fs::create_dir_all(project.join(ID)).unwrap();
        std::fs::write(&there, "before\n").unwrap();
        std::fs::write(project.join(ID).join("old.txt"), "old").unwrap();
        let partial = Partial::new(&id(), &there).unwrap();
        std::fs::create_dir_all(&partial.side).unwrap();
        std::fs::write(partial.side.join("output.txt"), "new").unwrap();

        // There is no partial file.
        let result = partial.land(&id(), &there, &places.aside);
        drop(partial);

        assert!(result.is_err());
        assert_eq!(std::fs::read_to_string(&there).unwrap(), "before\n");
        assert!(project.join(ID).join("old.txt").is_file());
        assert_eq!(std::fs::read_dir(project).unwrap().count(), 2);
    }

    /// A copy that took too long still runs while the next one goes to the same place.
    #[test]
    fn a_late_copy_does_not_touch_the_one_after_it() {
        let places = places();
        let there = session_file(&id(), &places.to).unwrap();
        let late = Partial::new(&id(), &there).unwrap();
        std::fs::write(&late.file, "late").unwrap();
        let next = Partial::new(&id(), &there).unwrap();
        std::fs::write(&next.file, "next").unwrap();

        drop(late);

        assert_eq!(std::fs::read_to_string(&next.file).unwrap(), "next");
    }

    #[test]
    fn what_a_copy_cut_short_left_goes_at_the_next_one() {
        let places = places();
        let there = session_file(&id(), &places.to).unwrap();
        let project = there.parent().unwrap();
        std::fs::create_dir_all(project.join(format!("{ID}.partial-1-0"))).unwrap();
        std::fs::write(project.join(format!("{ID}.jsonl.partial-1-0")), "half").unwrap();

        let copied = copy_now(&places).unwrap();

        let mut names: Vec<_> = std::fs::read_dir(placed(&copied).parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        assert_eq!(names, [ID, &format!("{ID}.jsonl")]);
    }

    /// As from the state folder to a profile's folder on another disk.
    #[cfg(unix)]
    #[test]
    fn a_move_to_another_file_system_that_fails_leaves_nothing_there() {
        use std::fs::Permissions;
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().unwrap();
        let (from, to) = (temp.path().join("from"), temp.path().join("to"));
        std::fs::create_dir_all(&from).unwrap();
        std::fs::write(from.join("a"), "a").unwrap();
        std::fs::write(from.join("b"), "b").unwrap();
        let locked = Permissions::from_mode(0o000);
        std::fs::set_permissions(from.join("b"), locked).unwrap();
        // Root reads it all the same.
        if File::open(from.join("b")).is_ok() {
            return;
        }

        let result = move_across(&from, &to, &CopyTicket::default());

        assert!(result.is_err());
        assert!(!to.exists());
        assert!(from.join("a").is_file() && from.join("b").is_file());
    }

    #[test]
    fn a_move_to_another_file_system_moves_the_whole_of_it() {
        let temp = tempfile::tempdir().unwrap();
        let (from, to) = (temp.path().join("from"), temp.path().join("to"));
        std::fs::create_dir_all(from.join("sub")).unwrap();
        std::fs::write(from.join("sub/a"), "a").unwrap();

        move_across(&from, &to, &CopyTicket::default()).unwrap();

        assert_eq!(std::fs::read_to_string(to.join("sub/a")).unwrap(), "a");
        assert!(!from.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_the_clean_up_cannot_delete_does_not_keep_the_others() {
        use std::fs::Permissions;
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().unwrap();
        let mode = |folder: &Path, mode| {
            std::fs::set_permissions(folder, Permissions::from_mode(mode)).unwrap();
        };
        let names = ["1-a", "2-b", "3-c", "4-d"];
        let mut locked = Vec::new();
        for (index, name) in names.iter().enumerate() {
            let folder = temp.path().join(name);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("session"), "x").unwrap();
            // The order of the entries is the file system's: all but one cannot go.
            if index != 2 {
                mode(&folder, 0o500);
                locked.push(folder);
            }
        }

        let result = clean_aside(temp.path(), SystemTime::now());
        let gone = !temp.path().join("3-c").exists();
        locked.retain(|folder| folder.exists());
        for folder in &locked {
            mode(folder, 0o700);
        }

        assert!(gone, "{result:?}");
        // Root deletes them all.
        assert!(result.is_err() || locked.is_empty());
    }
}
