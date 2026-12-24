//! The files of Codex's threads, copied to where another Codex finds them.
//!
//! A thread is one file, its rollout, in `sessions/<year>/<month>/<day>/` of the profile's folder,
//! or in `archived_sessions/` once it is archived. Codex only adds lines to it. The rollout of a
//! fork has what came after the fork alone: it names its parent, and how much of the parent's file
//! comes before it, so a copy of a thread takes its ancestors along.

use std::collections::HashSet;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use cockpit_protocol::SessionId;
use serde::{Deserialize, Serialize};

use crate::session_copy::{self, CHUNK_BYTES, CopyCount, CopyError, CopyTicket, Source};
use crate::store::StoreError;
use crate::{read_file, sessions};

const SESSIONS_FOLDER: &str = "sessions";
const ARCHIVED_FOLDER: &str = "archived_sessions";
/// The folders in [`SESSIONS_FOLDER`]: the year, the month and the day.
const DAY_FOLDERS: usize = 3;
const NAME_PREFIX: &str = "rollout-";
const NAME_SUFFIX: &str = ".jsonl";
const COMPRESSED_SUFFIX: &str = ".jsonl.zst";
/// The shape of the time in a rollout's name, where `0` stands for a digit.
const NAME_TIME: &str = "0000-00-00T00-00-00";
/// Codex takes no file of such a name for a thread.
const PARTIAL_PREFIX: &str = "yetack-partial-";
/// Starts a text that stands for an image in another folder of Codex's. After a backslash, its quote
/// is one of a longer text's, which only speaks of such a reference.
const IMAGE_REFERENCE: &[u8] = b"\"@codex-rollout-image:";
/// The longest first line of a rollout, which holds Codex's instructions to the model.
const MAX_FIRST_LINE_BYTES: u64 = 8 * 1024 * 1024;
/// The most forks of forks of one conversation.
pub(crate) const MAX_ANCESTORS: usize = 64;

const FIND_FILES: &str = "look for the files of Codex's threads";
pub(super) const READ_THREAD: &str = "read the thread's file";
const WRITE_COPY: &str = "write the thread's copy";

/// Why a thread cannot be copied.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ThreadFileError {
    #[error("{id} is not a thread id of Codex")]
    NotAnId { id: String },
    #[error("Codex has no file for the thread {id}")]
    NoFile { id: String },
    #[error("this conversation is a fork, and the file of the thread {id} it comes from is gone")]
    NoAncestor { id: String },
    #[error("this conversation is a fork of too many forks")]
    TooManyAncestors,
    #[error("Codex has compressed the file of the thread {id}, which Yetack cannot read")]
    Compressed { id: String },
    #[error("the thread {id} went back to an earlier message, which Yetack cannot copy")]
    Reverted { id: String },
    #[error("the conversation has images that Codex keeps apart from it, which a copy would lose")]
    HasImages,
    #[error("the file of the thread {id} does not start as Codex's do")]
    Unreadable { id: String },
    #[error("the thread {id} is there already, and went on by itself")]
    Diverged { id: String },
    #[error("the conversation brings the file of a thread it does not come from")]
    Stray,
    #[error("an agent there has the thread {id} that this conversation comes from: close it first")]
    AncestorInUse { id: String },
    #[error("cannot {what}")]
    Io {
        what: &'static str,
        #[source]
        source: io::Error,
    },
    #[error(transparent)]
    Copy(#[from] CopyError),
    #[error("the copy cannot go on record")]
    Record(#[from] StoreError),
}

pub(super) fn failed(what: &'static str) -> impl FnOnce(io::Error) -> ThreadFileError {
    move |source| ThreadFileError::Io { what, source }
}

/// `rollout-<time>-<thread>.jsonl`, checked: it names a file and no folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub(crate) struct RolloutName(String);

impl TryFrom<String> for RolloutName {
    type Error = &'static str;

    fn try_from(name: String) -> Result<Self, Self::Error> {
        Self::parse(&name).ok_or("not the name of a rollout")
    }
}

impl From<RolloutName> for String {
    fn from(name: RolloutName) -> Self {
        name.0
    }
}

impl RolloutName {
    pub(crate) fn parse(name: &str) -> Option<Self> {
        let stem = name.strip_prefix(NAME_PREFIX)?.strip_suffix(NAME_SUFFIX)?;
        let (time, thread) = stem.split_at_checked(NAME_TIME.len())?;
        let has_shape = time.bytes().zip(NAME_TIME.bytes()).all(|(byte, shape)| {
            if shape == b'0' {
                byte.is_ascii_digit()
            } else {
                byte == shape
            }
        });
        let fine = has_shape && is_thread_id(thread.strip_prefix('-')?);
        fine.then(|| Self(name.to_owned()))
    }

    /// The name of a thread that began at `time`, as in `2026-01-02T03:04:05.678Z`.
    fn of_thread(thread: &str, time: &str) -> Option<Self> {
        let time = time.get(..NAME_TIME.len())?.replace(':', "-");
        Self::parse(&format!("{NAME_PREFIX}{time}-{thread}{NAME_SUFFIX}"))
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }

    pub(crate) fn thread(&self) -> &str {
        let end = self.0.len().saturating_sub(NAME_SUFFIX.len());
        let start = NAME_PREFIX.len() + NAME_TIME.len() + 1;
        self.0.get(start..end).unwrap_or_default()
    }

    /// [`Self::thread`], as the session of an agent.
    pub(crate) fn session(&self) -> SessionId {
        SessionId::new(self.thread().to_owned())
    }

    /// Its place in the folder of a profile whose lists show the thread.
    fn listed(&self, home: &Path) -> PathBuf {
        let day = self.0.get(NAME_PREFIX.len()..).unwrap_or_default();
        let folder = day
            .split(['-', 'T'])
            .take(DAY_FOLDERS)
            .fold(home.join(SESSIONS_FOLDER), |folder, part| folder.join(part));
        folder.join(&self.0)
    }
}

/// Codex writes its ids in lowercase: one in capitals would name the file of another thread on
/// Windows and macOS.
fn is_thread_id(id: &str) -> bool {
    sessions::is_session_id(id) && !id.bytes().any(|byte| byte.is_ascii_uppercase())
}

/// Whether the lists of Codex show a thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Shown {
    Listed,
    Archived,
}

#[derive(Debug, Clone)]
pub(super) struct Found {
    name: RolloutName,
    pub(super) path: PathBuf,
    pub(super) shown: Shown,
}

/// The rollout of `thread` in the profile's folder `home`.
pub(super) fn find(home: &Path, thread: &str) -> Result<Option<Found>, ThreadFileError> {
    if !is_thread_id(thread) {
        return Err(ThreadFileError::NotAnId {
            id: thread.to_owned(),
        });
    }
    let places = [
        (SESSIONS_FOLDER, DAY_FOLDERS, Shown::Listed),
        (ARCHIVED_FOLDER, 0, Shown::Archived),
    ];
    let mut found = None;
    for (folder, depth, shown) in places {
        let mut folders = vec![(home.join(folder), depth)];
        while let Some((folder, depth)) = folders.pop() {
            let entries = match std::fs::read_dir(&folder) {
                Ok(entries) => entries,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(failed(FIND_FILES)(error)),
            };
            for entry in entries {
                let entry = entry.map_err(failed(FIND_FILES))?;
                let kind = entry.file_type().map_err(failed(FIND_FILES))?;
                if kind.is_dir() && depth > 0 {
                    folders.push((entry.path(), depth - 1));
                    continue;
                }
                let name = entry.file_name();
                let Some(name) = name
                    .to_str()
                    .filter(|name| kind.is_file() && name.contains(thread))
                else {
                    continue;
                };
                if let Some(name) = RolloutName::parse(name).filter(|name| name.thread() == thread)
                {
                    found.get_or_insert(Found {
                        name,
                        path: entry.path(),
                        shown,
                    });
                } else {
                    refuse_other_name(name, thread)?;
                }
            }
        }
    }
    Ok(found)
}

/// Refuses a file of the thread in a form that a copy of the rollout would leave out.
fn refuse_other_name(name: &str, thread: &str) -> Result<(), ThreadFileError> {
    let id = || thread.to_owned();
    if !name.starts_with(NAME_PREFIX) {
        return Ok(());
    }
    // A thread that went back to an earlier message goes on in a file of its own.
    if name.contains(&format!("-{thread}_")) {
        return Err(ThreadFileError::Reverted { id: id() });
    }
    if name.ends_with(&format!("-{thread}{COMPRESSED_SUFFIX}")) {
        return Err(ThreadFileError::Compressed { id: id() });
    }
    Ok(())
}

/// The first line of a rollout.
#[derive(Deserialize)]
struct FirstLine {
    #[serde(rename = "type")]
    kind: String,
    payload: Start,
}

const FIRST_LINE_KIND: &str = "session_meta";

#[derive(Deserialize)]
struct Start {
    id: String,
    /// When the thread began.
    timestamp: Option<String>,
    /// Where a fork goes on from.
    history_base: Option<Base>,
}

#[derive(Deserialize)]
struct Base {
    thread_id: String,
    end_byte_offset: u64,
}

fn read_start(path: &Path, thread: &str) -> Result<Start, ThreadFileError> {
    let unreadable = || ThreadFileError::Unreadable {
        id: thread.to_owned(),
    };
    let file = read_file::open_to_read(path).map_err(failed(READ_THREAD))?;
    let mut line = Vec::new();
    BufReader::new(file.take(MAX_FIRST_LINE_BYTES))
        .read_until(b'\n', &mut line)
        .map_err(failed(READ_THREAD))?;
    let first: FirstLine = serde_json::from_slice(&line).map_err(|_| unreadable())?;
    if first.kind != FIRST_LINE_KIND || first.payload.id != thread {
        return Err(unreadable());
    }
    Ok(first.payload)
}

/// A thread's file to copy.
#[derive(Debug, Clone)]
pub(crate) struct Rollout {
    pub(crate) name: RolloutName,
    pub(crate) path: PathBuf,
    /// How much of an ancestor's file its fork goes on from. `None` for the thread itself.
    needed: Option<u64>,
}

/// The thread's rollout and those of its ancestors, the oldest first. `find` gives the file of a
/// thread by its id.
fn lineage(
    thread: &SessionId,
    find: impl Fn(&str) -> Result<Option<(RolloutName, PathBuf)>, ThreadFileError>,
) -> Result<Vec<Rollout>, ThreadFileError> {
    let mut rollouts: Vec<Rollout> = Vec::new();
    let mut next = Some((thread.as_str().to_owned(), None));
    while let Some((id, needed)) = next.take() {
        if rollouts.len() > MAX_ANCESTORS {
            return Err(ThreadFileError::TooManyAncestors);
        }
        let (name, path) = find(&id)?.ok_or_else(|| match needed {
            None => ThreadFileError::NoFile { id: id.clone() },
            Some(_) => ThreadFileError::NoAncestor { id: id.clone() },
        })?;
        let start = read_start(&path, &id)?;
        if let Some(base) = start.history_base {
            if base.thread_id == id {
                return Err(ThreadFileError::Reverted { id });
            }
            next = Some((base.thread_id, Some(base.end_byte_offset)));
        }
        rollouts.push(Rollout { name, path, needed });
    }
    rollouts.reverse();
    Ok(rollouts)
}

/// The rollouts a copy of `thread` takes from the profile's folder `home`, the oldest first.
pub(crate) fn of_profile(home: &Path, thread: &SessionId) -> Result<Vec<Rollout>, ThreadFileError> {
    lineage(thread, |id| {
        Ok(find(home, id)?.map(|found| (found.name, found.path)))
    })
}

/// The rollouts of a conversation that another machine sent, the oldest first: `own` is the file of
/// `thread`, and `others` are its ancestors'. Only these files are looked at, and each must be part
/// of the conversation. The names come from here: the time a name shows is the other machine's.
pub(crate) fn of_transfer(
    thread: &SessionId,
    own: &Path,
    others: &[(RolloutName, PathBuf)],
) -> Result<Vec<Rollout>, ThreadFileError> {
    let unreadable = || ThreadFileError::Unreadable {
        id: thread.as_str().to_owned(),
    };
    let rollouts = lineage(thread, |id| {
        if !is_thread_id(id) {
            return Err(unreadable());
        }
        if id != thread.as_str() {
            return Ok(others.iter().find(|(name, _)| name.thread() == id).cloned());
        }
        let began = read_start(own, id)?.timestamp.ok_or_else(unreadable)?;
        let name = RolloutName::of_thread(id, &began).ok_or_else(unreadable)?;
        Ok(Some((name, own.to_owned())))
    })?;
    if rollouts.len() != others.len().saturating_add(1) {
        return Err(ThreadFileError::Stray);
    }
    Ok(rollouts)
}

/// Refuses a conversation with images that its files only refer to.
pub(crate) fn check_images(rollouts: &[Rollout]) -> Result<(), ThreadFileError> {
    for rollout in rollouts {
        if refers_to_images(&rollout.path, &CopyTicket::default())? {
            return Err(ThreadFileError::HasImages);
        }
    }
    Ok(())
}

/// The bytes of the conversation, its ancestors' included.
pub(crate) fn size(home: &Path, thread: &SessionId) -> Result<u64, ThreadFileError> {
    total_bytes(of_profile(home, thread)?.iter())
}

fn total_bytes<'rollouts>(
    mut rollouts: impl Iterator<Item = &'rollouts Rollout>,
) -> Result<u64, ThreadFileError> {
    rollouts.try_fold(0_u64, |total, rollout| {
        let metadata = rollout.path.metadata().map_err(failed(READ_THREAD))?;
        Ok(total.saturating_add(metadata.len()))
    })
}

/// What a thread's place held before its copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Before {
    Nothing,
    /// The start of the same thread, of this many bytes, which the copy replaces.
    Shorter {
        shown: Shown,
        bytes: u64,
    },
    /// All that a fork needs of its ancestor: it stays.
    Enough(Shown),
}

/// A thread's copy beside its place. It goes when this drops, unless it has landed.
#[derive(Debug)]
pub(crate) struct Staged {
    /// The one it has in its place.
    pub(super) name: RolloutName,
    /// `None` when the place keeps the file it has.
    pub(super) partial: Option<PathBuf>,
    /// Where the file that the copy replaces goes.
    aside: Option<PathBuf>,
    pub(crate) before: Before,
    pub(crate) is_ancestor: bool,
}

impl Staged {
    pub(crate) fn thread(&self) -> SessionId {
        self.name.session()
    }

    /// Where the file it replaces goes, and where the thread was.
    pub(super) fn replaces(&self) -> Option<(&Path, Shown)> {
        match self.before {
            Before::Shorter { shown, .. } => Some((self.aside.as_deref()?, shown)),
            Before::Nothing | Before::Enough(_) => None,
        }
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        if let Some(aside) = &self.aside {
            // One that holds a file stays.
            let _ = std::fs::remove_dir(aside);
        }
        if let Some(partial) = &self.partial {
            let _ = std::fs::remove_file(partial);
        }
    }
}

/// Copies `rollouts` beside their places in the profile's folder `home`, and checks them. What they
/// replace will go to folders of their own in `aside`. `state` is the thread's own: an ancestor's
/// agent may write at any time. Refuses a thread that went on by itself there, and an ancestor to
/// replace among `used`, the threads of the agents there.
pub(crate) fn stage(
    rollouts: &[Rollout],
    home: &Path,
    aside: &Path,
    used: &HashSet<SessionId>,
    state: Source,
    ticket: &CopyTicket,
    count: &CopyCount,
) -> Result<Vec<Staged>, ThreadFileError> {
    let mut kept = Vec::new();
    for rollout in rollouts {
        ticket.check()?;
        kept.push(before(rollout, home, used, ticket)?);
    }
    let copied = rollouts.iter().zip(&kept);
    let copied = copied.filter(|(_, (before, _))| !matches!(before, Before::Enough(_)));
    count.start(total_bytes(copied.map(|(rollout, _)| rollout))?);
    let mut staged = Vec::new();
    for (rollout, (before, name)) in rollouts.iter().zip(kept) {
        let mut copy = Staged {
            name,
            partial: None,
            aside: None,
            before,
            is_ancestor: rollout.needed.is_some(),
        };
        if !matches!(before, Before::Enough(_)) {
            let state = if copy.is_ancestor {
                Source::Live
            } else {
                state
            };
            let partial = new_partial(&copy.name.listed(home))?;
            copy.partial = Some(partial.clone());
            if matches!(before, Before::Shorter { .. }) {
                let now = SystemTime::now();
                copy.aside = Some(session_copy::new_aside_folder(&copy.thread(), aside, now)?);
            }
            session_copy::copy_file(&rollout.path, &partial, ticket, Some(count))?;
            session_copy::same_bytes(&rollout.path, &partial, state, ticket, Some(count))?;
            if state == Source::Live {
                end_with_a_whole_line(&partial).map_err(failed(WRITE_COPY))?;
            }
            if refers_to_images(&partial, ticket)? {
                return Err(ThreadFileError::HasImages);
            }
        }
        staged.push(copy);
    }
    Ok(staged)
}

/// What the thread's place holds, and the name the thread has there.
fn before(
    rollout: &Rollout,
    home: &Path,
    used: &HashSet<SessionId>,
    ticket: &CopyTicket,
) -> Result<(Before, RolloutName), ThreadFileError> {
    let thread = rollout.name.thread();
    let Some(there) = find(home, thread)? else {
        return Ok((Before::Nothing, rollout.name.clone()));
    };
    let bytes = there.path.metadata().map_err(failed(READ_THREAD))?.len();
    let common = common_start(&rollout.path, &there.path, ticket)?;
    if rollout.needed.is_some_and(|needed| common >= needed) {
        return Ok((Before::Enough(there.shown), there.name));
    }
    if common < bytes {
        return Err(ThreadFileError::Diverged {
            id: thread.to_owned(),
        });
    }
    if rollout.needed.is_some() && used.contains(&rollout.name.session()) {
        return Err(ThreadFileError::AncestorInUse {
            id: thread.to_owned(),
        });
    }
    let shown = there.shown;
    Ok((Before::Shorter { shown, bytes }, there.name))
}

/// How many bytes both files start with alike.
fn common_start(first: &Path, second: &Path, ticket: &CopyTicket) -> Result<u64, ThreadFileError> {
    let mut first = open(first)?;
    let mut second = open(second)?;
    let mut chunks = (vec![0; CHUNK_BYTES], vec![0; CHUNK_BYTES]);
    let mut common: u64 = 0;
    loop {
        ticket.check()?;
        let read = session_copy::fill(&mut first, &mut chunks.0).map_err(failed(READ_THREAD))?;
        let other = session_copy::fill(&mut second, &mut chunks.1).map_err(failed(READ_THREAD))?;
        let same = chunks
            .0
            .iter()
            .take(read)
            .zip(chunks.1.iter().take(other))
            .take_while(|(left, right)| left == right)
            .count();
        common = common.saturating_add(u64::try_from(same).unwrap_or(u64::MAX));
        if same < CHUNK_BYTES {
            return Ok(common);
        }
    }
}

/// Whether both profiles keep their threads in the same files, as with a link.
pub(crate) fn share_threads(home: &Path, other: &Path) -> bool {
    session_copy::same_file(home, other)
        || session_copy::same_file(&home.join(SESSIONS_FOLDER), &other.join(SESSIONS_FOLDER))
}

pub(super) fn open(path: &Path) -> Result<File, ThreadFileError> {
    session_copy::open_regular(path).map_err(failed(READ_THREAD))
}

fn new_partial(target: &Path) -> Result<PathBuf, ThreadFileError> {
    static COPIES: AtomicU64 = AtomicU64::new(0);

    let folder = target.parent().unwrap_or(target);
    std::fs::create_dir_all(folder).map_err(failed(WRITE_COPY))?;
    let number = COPIES.fetch_add(1, Ordering::Relaxed);
    let partial = folder.join(format!("{PARTIAL_PREFIX}{}-{number}", std::process::id()));
    // An earlier daemon had the same number and never ended its copy.
    match std::fs::remove_file(&partial) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(failed(WRITE_COPY)(error)),
        _ => Ok(partial),
    }
}

/// Cuts a line that Codex was writing during the copy.
fn end_with_a_whole_line(path: &Path) -> io::Result<()> {
    let mut file = File::options().read(true).write(true).open(path)?;
    let mut end = file.metadata()?.len();
    let mut chunk = vec![0; CHUNK_BYTES];
    let step = u64::try_from(CHUNK_BYTES).unwrap_or(u64::MAX);
    while end > 0 {
        let start = end.saturating_sub(step);
        file.seek(SeekFrom::Start(start))?;
        let length = usize::try_from(end - start).unwrap_or(CHUNK_BYTES);
        let part = chunk.get_mut(..length).unwrap_or_default();
        file.read_exact(part)?;
        if let Some(newline) = part.iter().rposition(|&byte| byte == b'\n') {
            let kept = u64::try_from(newline + 1).unwrap_or(u64::MAX);
            file.set_len(start.saturating_add(kept))?;
            break;
        }
        end = start;
    }
    file.sync_all()
}

fn refers_to_images(path: &Path, ticket: &CopyTicket) -> Result<bool, ThreadFileError> {
    let is_reference = |window: &[u8]| {
        window
            .split_first()
            .is_some_and(|(before, text)| *before != b'\\' && text == IMAGE_REFERENCE)
    };
    let mut file = open(path)?;
    let mut chunk = vec![0; CHUNK_BYTES];
    // The end of the chunk before, which may start a reference.
    let mut held = 0;
    loop {
        ticket.check()?;
        let rest = chunk.get_mut(held..).unwrap_or_default();
        let read = session_copy::fill(&mut file, rest).map_err(failed(READ_THREAD))?;
        let filled = held + read;
        let part = chunk.get(..filled).unwrap_or_default();
        if part.windows(IMAGE_REFERENCE.len() + 1).any(is_reference) {
            return Ok(true);
        }
        if read == 0 {
            return Ok(false);
        }
        held = filled.min(IMAGE_REFERENCE.len());
        chunk.copy_within(filled - held..filled, 0);
    }
}

/// A thread's copy in its place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PlacedThread {
    pub(super) name: RolloutName,
    /// The shorter file that was there, set aside, and where the thread was.
    pub(super) replaced: Option<(PathBuf, Shown)>,
}

impl PlacedThread {
    /// Whether the file that was there is still set aside.
    pub(super) fn has_replaced(&self) -> bool {
        let replaced = self.replaced.as_ref();
        replaced.is_some_and(|(folder, _)| folder.join(self.name.as_str()).is_file())
    }
}

/// Puts the copies in their places, the oldest first, and sets aside what they replace. Archived
/// threads must be back in the lists before. Returns the thread's own, the last one.
pub(crate) fn land(
    staged: &mut [Staged],
    home: &Path,
) -> Result<Option<PlacedThread>, ThreadFileError> {
    let mut placed = None;
    for copy in staged {
        let Some(partial) = copy.partial.take() else {
            continue;
        };
        let landed = land_one(copy, &partial, home);
        if landed.is_err() {
            let _ = std::fs::remove_file(&partial);
        }
        placed = Some(landed?);
    }
    Ok(placed)
}

fn land_one(copy: &Staged, partial: &Path, home: &Path) -> Result<PlacedThread, ThreadFileError> {
    let there = find(home, copy.name.thread())?;
    let (name, target) = match &there {
        Some(there) => (there.name.clone(), there.path.clone()),
        None => (copy.name.clone(), copy.name.listed(home)),
    };
    let grew = |there: &Found, bytes: u64| {
        let metadata = there.path.metadata().map_err(failed(READ_THREAD))?;
        Ok::<_, ThreadFileError>(metadata.len() != bytes)
    };
    let replaced = match (copy.before, there, copy.replaces()) {
        (Before::Shorter { bytes, .. }, Some(there), Some((folder, shown)))
            if !grew(&there, bytes)? =>
        {
            move_to_folder(&there, folder)?;
            Some((folder.to_owned(), shown))
        }
        (Before::Nothing, None, _) => None,
        // Another Codex changed the thread since the copy was checked.
        _ => {
            return Err(ThreadFileError::Diverged {
                id: copy.name.thread().to_owned(),
            });
        }
    };
    let placed = PlacedThread { name, replaced };
    if let Err(error) = std::fs::rename(partial, &target) {
        bring_back(&placed, home)?;
        return Err(failed(WRITE_COPY)(error));
    }
    Ok(placed)
}

/// Moves a thread's file to a folder of its own in `aside`.
fn set_aside(found: &Found, aside: &Path) -> Result<(), ThreadFileError> {
    let folder = session_copy::new_aside_folder(&found.name.session(), aside, SystemTime::now())?;
    move_to_folder(found, &folder)
}

fn move_to_folder(found: &Found, folder: &Path) -> Result<(), ThreadFileError> {
    let kept = folder.join(found.name.as_str());
    session_copy::move_entry(&found.path, &kept, &CopyTicket::default())?;
    Ok(())
}

fn bring_back(placed: &PlacedThread, home: &Path) -> Result<(), ThreadFileError> {
    if let Some((folder, _)) = &placed.replaced {
        let target = placed.name.listed(home);
        if let Some(day) = target.parent() {
            std::fs::create_dir_all(day).map_err(failed(WRITE_COPY))?;
        }
        session_copy::move_entry(
            &folder.join(placed.name.as_str()),
            &target,
            &CopyTicket::default(),
        )?;
        // It holds nothing more, and else the clean-up deletes it.
        let _ = std::fs::remove_dir(folder);
    }
    Ok(())
}

/// Undoes [`land`] for the thread's own file, which Codex may have written to: it goes to `aside`,
/// and what it replaced comes back to the lists. Returns the thread when it was archived before.
pub(crate) fn take_back(
    placed: &PlacedThread,
    home: &Path,
    aside: &Path,
) -> Result<Option<SessionId>, ThreadFileError> {
    let thread = placed.name.thread();
    if let Some(there) = find(home, thread)? {
        set_aside(&there, aside)?;
    }
    bring_back(placed, home)?;
    let was_archived = matches!(placed.replaced, Some((_, Shown::Archived)));
    Ok(was_archived.then(|| placed.name.session()))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use tempfile::TempDir;

    use super::*;

    const PARENT: &str = "11111111-2222-7333-8444-555555555555";
    const FORK: &str = "aaaaaaaa-bbbb-7ccc-8ddd-eeeeeeeeeeee";
    const BEGAN: &str = "2026-01-02T03:04:05.678Z";

    fn name(thread: &str) -> String {
        format!("rollout-2026-01-02T03-04-05-{thread}.jsonl")
    }

    fn listed(home: &Path, thread: &str) -> PathBuf {
        home.join("sessions/2026/01/02").join(name(thread))
    }

    fn archived(home: &Path, thread: &str) -> PathBuf {
        home.join("archived_sessions").join(name(thread))
    }

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn start(thread: &str, base: Option<(&str, usize)>) -> String {
        let base = base.map(|(parent, end)| json!({"thread_id": parent, "end_byte_offset": end}));
        let payload = json!({"id": thread, "timestamp": BEGAN, "history_base": base});
        line(&json!({"type": "session_meta", "ordinal": 0, "payload": payload}))
    }

    fn line(value: &Value) -> String {
        format!("{value}\n")
    }

    fn said(text: &str) -> String {
        line(&json!({"type": "event_msg", "payload": {"message": text}}))
    }

    struct Homes {
        temp: TempDir,
        from: PathBuf,
        to: PathBuf,
        aside: PathBuf,
    }

    /// Two profiles, and a thread in the first with a fork that goes on from its first message.
    fn homes() -> Homes {
        let temp = tempfile::tempdir().unwrap();
        let [from, to, aside] = ["from", "to", "aside"].map(|name| temp.path().join(name));
        let begin = start(PARENT, None) + &said("one");
        write(&listed(&from, PARENT), &(begin.clone() + &said("two")));
        let fork = start(FORK, Some((PARENT, begin.len()))) + &said("other");
        write(&listed(&from, FORK), &fork);
        Homes {
            temp,
            from,
            to,
            aside,
        }
    }

    impl Homes {
        fn stage(&self, thread: &str, state: Source) -> Result<Vec<Staged>, ThreadFileError> {
            self.stage_among(thread, state, &HashSet::new())
        }

        fn stage_among(
            &self,
            thread: &str,
            state: Source,
            used: &HashSet<SessionId>,
        ) -> Result<Vec<Staged>, ThreadFileError> {
            let rollouts = of_profile(&self.from, &SessionId::new(thread.to_owned()))?;
            let (ticket, count) = (CopyTicket::default(), CopyCount::default());
            stage(
                &rollouts,
                &self.to,
                &self.aside,
                used,
                state,
                &ticket,
                &count,
            )
        }

        fn copy(&self, thread: &str) -> PlacedThread {
            let mut staged = self.stage(thread, Source::Ended).unwrap();
            land(&mut staged, &self.to).unwrap().unwrap()
        }

        fn text(&self, path: &Path) -> String {
            assert!(path.starts_with(self.temp.path()));
            std::fs::read_to_string(path).unwrap()
        }
    }

    fn refusal<T>(result: Result<T, ThreadFileError>) -> String {
        match result {
            Ok(_) => panic!("expected a refusal"),
            Err(error) => error.to_string(),
        }
    }

    #[test]
    fn a_rollouts_name_is_read_strictly() {
        assert_eq!(RolloutName::parse(&name(PARENT)).unwrap().thread(), PARENT);
        for refused in [
            name(&PARENT.to_uppercase().replace('1', "A")),
            name("../../../../../../../../../../../../"),
            name(&format!("{PARENT}_{FORK}")),
            format!("rollout-2026-01-02T03-04-5x-{PARENT}.jsonl"),
            format!("rollout-2026/01/02T03-04-05-{PARENT}.jsonl"),
            format!("rollout-2026-01-02T03-04-05-{PARENT}.jsonl.zst"),
            "rollout-é.jsonl".to_owned(),
            String::new(),
        ] {
            assert_eq!(RolloutName::parse(&refused), None, "{refused}");
        }
    }

    #[test]
    fn a_fork_takes_its_parent_along_oldest_first() {
        let homes = homes();

        let staged = homes.stage(FORK, Source::Ended).unwrap();
        let threads: Vec<(SessionId, bool)> = staged
            .iter()
            .map(|copy| (copy.thread(), copy.is_ancestor))
            .collect();
        drop(staged);
        homes.copy(FORK);

        let expected = [(PARENT, true), (FORK, false)];
        assert_eq!(
            threads,
            expected.map(|(id, ancestor)| (SessionId::new(id.to_owned()), ancestor))
        );
        for thread in [PARENT, FORK] {
            assert_eq!(
                homes.text(&listed(&homes.to, thread)),
                homes.text(&listed(&homes.from, thread))
            );
        }
        let day = listed(&homes.to, FORK).parent().unwrap().to_owned();
        assert_eq!(
            std::fs::read_dir(day).unwrap().count(),
            2,
            "no partial stays"
        );
    }

    #[test]
    fn a_fork_without_its_parents_file_is_refused() {
        let homes = homes();
        std::fs::remove_file(listed(&homes.from, PARENT)).unwrap();

        let refused = refusal(homes.stage(FORK, Source::Ended));

        assert!(refused.contains("is gone"), "{refused}");
    }

    #[test]
    fn a_thread_in_a_form_a_copy_would_cut_is_refused() {
        let homes = homes();
        let day = listed(&homes.from, PARENT).parent().unwrap().to_owned();
        let compressed = day.join(format!("{}.zst", name(PARENT)));
        write(&compressed, "");
        let refused = refusal(homes.stage(PARENT, Source::Ended));
        assert!(refused.contains("compressed"), "{refused}");
        std::fs::remove_file(compressed).unwrap();

        let reverted = day.join(name(&format!("{PARENT}_{FORK}")));
        write(&reverted, "");
        let refused = refusal(homes.stage(PARENT, Source::Ended));
        assert!(refused.contains("went back"), "{refused}");
        std::fs::remove_file(reverted).unwrap();

        // It starts in one chunk of the file and ends in the next.
        let image = line(&json!({"image_url": "@codex-rollout-image:0f0f"}));
        let text = start(PARENT, None);
        let filling = "x".repeat(CHUNK_BYTES - text.len() - 30);
        write(
            &listed(&homes.from, PARENT),
            &(text + &line(&json!(filling)) + &image),
        );
        let refused = refusal(homes.stage(PARENT, Source::Ended));
        assert!(refused.contains("images"), "{refused}");
        assert!(!listed(&homes.to, PARENT).exists());
    }

    #[test]
    fn a_file_that_names_another_thread_is_refused() {
        let homes = homes();
        write(&listed(&homes.from, PARENT), &start(FORK, None));

        let refused = refusal(homes.stage(PARENT, Source::Ended));

        assert!(refused.contains("does not start"), "{refused}");
    }

    /// What another machine sent of [`FORK`]: its file, and its parent's.
    fn sent(homes: &Homes, fork: &str) -> (PathBuf, Vec<(RolloutName, PathBuf)>) {
        let own = homes.temp.path().join("session");
        write(&own, fork);
        let parent = RolloutName::parse(&name(PARENT)).unwrap();
        (own, vec![(parent, listed(&homes.from, PARENT))])
    }

    #[test]
    fn a_conversation_another_machine_sent_gets_its_names_here() {
        let homes = homes();
        let (own, others) = sent(&homes, &homes.text(&listed(&homes.from, FORK)));

        let rollouts = of_transfer(&SessionId::new(FORK.to_owned()), &own, &others).unwrap();

        let names: Vec<&str> = rollouts.iter().map(|sent| sent.name.as_str()).collect();
        assert_eq!(names, [name(PARENT), name(FORK)]);
    }

    /// Another daemon's word: a file it brings is one of the conversation, or nothing is taken.
    #[test]
    fn what_another_machine_sent_is_only_the_conversation() {
        let homes = homes();
        let thread = SessionId::new(FORK.to_owned());
        let begin = |more: Value| {
            let mut payload = json!({"id": FORK, "timestamp": BEGAN});
            payload
                .as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            line(&json!({"type": "session_meta", "payload": payload}))
        };
        let base =
            |thread: &str| json!({"history_base": {"thread_id": thread, "end_byte_offset": 1}});
        for (fork, reason) in [
            (begin(json!({})), "does not come from"),
            (
                begin(base("aaaaaaaa-0000-7000-8000-000000000000")),
                "is gone",
            ),
            (begin(base("../../../etc/passwd")), "does not start"),
            (begin(base(FORK)), "went back"),
            (
                begin(json!({"timestamp": "../../../../../x"})),
                "does not start",
            ),
            (begin(json!({"timestamp": null})), "does not start"),
            (begin(json!({"id": PARENT})), "does not start"),
            ("{}\n".to_owned(), "does not start"),
            (String::new(), "does not start"),
        ] {
            let (own, others) = sent(&homes, &fork);

            let refused = refusal(of_transfer(&thread, &own, &others));

            assert!(refused.contains(reason), "{refused}: {fork}");
        }
    }

    #[test]
    fn threads_that_come_from_each_other_are_refused() {
        let homes = homes();
        write(
            &listed(&homes.from, PARENT),
            &start(PARENT, Some((FORK, 1))),
        );
        let (own, others) = sent(&homes, &start(FORK, Some((PARENT, 1))));

        let refused = refusal(of_transfer(&SessionId::new(FORK.to_owned()), &own, &others));

        assert!(refused.contains("too many forks"), "{refused}");
    }

    #[test]
    fn a_line_codex_still_writes_stays_out_of_the_copy() {
        let homes = homes();
        let whole = start(PARENT, None) + &said("one");
        write(
            &listed(&homes.from, PARENT),
            &(whole.clone() + r#"{"type":"#),
        );

        let mut staged = homes.stage(PARENT, Source::Live).unwrap();
        land(&mut staged, &homes.to).unwrap();

        assert_eq!(homes.text(&listed(&homes.to, PARENT)), whole);
    }

    /// The agent of the parent goes on while its fork moves.
    #[test]
    fn a_line_codex_still_writes_in_the_parent_of_a_fork_that_moves_stays_out() {
        let homes = homes();
        let whole = homes.text(&listed(&homes.from, PARENT));
        write(
            &listed(&homes.from, PARENT),
            &(whole.clone() + r#"{"type":"#),
        );

        homes.copy(FORK);

        assert_eq!(homes.text(&listed(&homes.to, PARENT)), whole);
    }

    /// As in a conversation about Codex's files.
    #[test]
    fn a_text_that_quotes_an_image_reference_is_no_image() {
        let homes = homes();
        let begin = start(PARENT, None);
        let quoted = said(r#"it writes "@codex-rollout-image:0f0f" there"#);
        let at = quoted.find(r#"\"@codex"#).unwrap();
        // The backslash ends a chunk of the second one.
        let filling = "x".repeat(CHUNK_BYTES - begin.len() - at - 4);
        for text in [
            begin.clone() + &quoted,
            begin.clone() + &line(&json!(filling)) + &quoted,
        ] {
            write(&listed(&homes.from, PARENT), &text);

            assert!(homes.stage(PARENT, Source::Ended).is_ok());
        }
        let text = homes.text(&listed(&homes.from, PARENT));
        assert_eq!(text.as_bytes()[CHUNK_BYTES - 1], b'\\');
    }

    #[test]
    fn a_thread_that_went_on_replaces_its_start_which_comes_back() {
        let homes = homes();
        let whole = homes.text(&listed(&homes.from, PARENT));
        let begin = start(PARENT, None) + &said("one");
        write(&archived(&homes.to, PARENT), &begin);
        let staged = homes.stage(PARENT, Source::Ended).unwrap();
        let bytes = begin.len().try_into().unwrap();
        let shown = Shown::Archived;
        assert_eq!(staged[0].before, Before::Shorter { shown, bytes });
        drop(staged);
        // As Codex does on `thread/unarchive`.
        std::fs::create_dir_all(listed(&homes.to, PARENT).parent().unwrap()).unwrap();
        let mut staged = homes.stage(PARENT, Source::Ended).unwrap();
        std::fs::rename(archived(&homes.to, PARENT), listed(&homes.to, PARENT)).unwrap();

        let placed = land(&mut staged, &homes.to).unwrap().unwrap();
        assert_eq!(homes.text(&listed(&homes.to, PARENT)), whole);
        let archive_again = take_back(&placed, &homes.to, &homes.aside).unwrap();

        assert_eq!(homes.text(&listed(&homes.to, PARENT)), begin);
        assert_eq!(archive_again, Some(SessionId::new(PARENT.to_owned())));
        let aside = std::fs::read_dir(&homes.aside).unwrap().count();
        assert_eq!(aside, 1, "the copy is set aside, not deleted");
    }

    /// As from a `codex` in a terminal, while the copy is made.
    #[test]
    fn a_thread_that_goes_on_before_its_copy_lands_is_not_replaced() {
        let homes = homes();
        let there = listed(&homes.to, PARENT);
        write(&there, &(start(PARENT, None) + &said("one")));
        let mut staged = homes.stage(PARENT, Source::Ended).unwrap();
        let longer = homes.text(&there) + &said("elsewhere");
        write(&there, &longer);

        let refused = refusal(land(&mut staged, &homes.to));

        assert!(refused.contains("went on by itself"), "{refused}");
        assert_eq!(homes.text(&there), longer);
        drop(staged);
        let day = there.parent().unwrap();
        assert_eq!(std::fs::read_dir(day).unwrap().count(), 1, "no partial");
    }

    #[test]
    fn a_thread_that_went_on_by_itself_there_is_refused_and_stays() {
        let homes = homes();
        let other = start(PARENT, None) + &said("one") + &said("elsewhere");
        let longer = homes.text(&listed(&homes.from, PARENT)) + &said("three");
        for there in [other, longer] {
            write(&listed(&homes.to, PARENT), &there);

            let refused = refusal(homes.stage(PARENT, Source::Ended));

            assert!(refused.contains("went on by itself"), "{refused}");
            assert_eq!(homes.text(&listed(&homes.to, PARENT)), there);
        }
    }

    #[test]
    fn a_parent_that_has_what_the_fork_needs_stays_as_it_is() {
        let homes = homes();
        let there = start(PARENT, None) + &said("one") + &said("elsewhere");
        write(&archived(&homes.to, PARENT), &there);

        homes.copy(FORK);

        assert_eq!(homes.text(&archived(&homes.to, PARENT)), there);
        assert!(!listed(&homes.to, PARENT).exists());
        assert!(listed(&homes.to, FORK).exists());
    }

    #[test]
    fn a_parent_an_agent_has_there_is_not_replaced() {
        let homes = homes();
        write(&listed(&homes.to, PARENT), &start(PARENT, None));
        let used = HashSet::from([SessionId::new(PARENT.to_owned())]);

        let refused = refusal(homes.stage_among(FORK, Source::Ended, &used));

        assert!(refused.contains("close it first"), "{refused}");
    }
}
