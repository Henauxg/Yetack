//! The record of a thread's copy, in the state folder from before its files go in place until its
//! agent runs there. A daemon that finds one as it starts ends that copy: an earlier one stopped
//! before it could. Codex adds a line to each copy it opens, so a copy left behind would refuse
//! every later one of its thread.

use std::collections::HashSet;
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

use cockpit_protocol::{ProfileId, SessionId};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::harness::codex::thread_files::{
    self, PlacedThread, READ_THREAD, RolloutName, Shown, Staged, ThreadFileError,
};
use crate::session_copy::{self, CHUNK_BYTES, CopyTicket};
use crate::store::{self, StoreError};

const RECORD_SUFFIX: &str = ".json";
/// The longest line that Codex writes as it opens a thread, which holds the thread's settings.
const MAX_OPENING_LINE_BYTES: u64 = 1024 * 1024;

/// A copy of a thread and its ancestors that goes to a profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RecordedCopy {
    pub(crate) profile: ProfileId,
    /// The oldest first. Those that the profile had already are left out.
    files: Vec<CopiedFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct CopiedFile {
    name: RolloutName,
    bytes: u64,
    /// The SHA-256 of its bytes, in hexadecimal.
    digest: String,
    replaced: Option<ReplacedFile>,
    unfinished: Unfinished,
}

/// The shorter file that a copy replaces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct ReplacedFile {
    /// Its folder among the sessions set aside.
    folder: String,
    shown: Shown,
}

/// What becomes of a file whose copy did not end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Unfinished {
    /// The file it replaced comes back.
    SetAside,
    Archive,
    Stay,
}

impl RecordedCopy {
    /// Reads the staged copies. `unfinished` says what becomes of each.
    pub(super) fn of(
        profile: ProfileId,
        staged: &[Staged],
        unfinished: impl Fn(&Staged) -> Unfinished,
        ticket: &CopyTicket,
    ) -> Result<Self, ThreadFileError> {
        let mut files = Vec::new();
        for copy in staged {
            let Some(partial) = &copy.partial else {
                continue;
            };
            let mut file = thread_files::open(partial)?;
            let bytes = file.metadata().map_err(thread_files::failed(READ_THREAD))?;
            files.push(CopiedFile {
                name: copy.name.clone(),
                bytes: bytes.len(),
                digest: digest(&mut file, ticket)?,
                replaced: copy.replaces().and_then(|(folder, shown)| {
                    let folder = folder.file_name()?.to_str()?.to_owned();
                    Some(ReplacedFile { folder, shown })
                }),
                unfinished: unfinished(copy),
            });
        }
        Ok(Self { profile, files })
    }

    pub(crate) fn threads(&self) -> impl Iterator<Item = SessionId> {
        self.files.iter().map(|file| file.name.session())
    }

    /// Takes the copy out of the profile's folder `home`, but for `used`, the threads of the agents
    /// there, and for the files that are no longer the copies. Returns the threads to archive.
    pub(super) fn undo(
        &self,
        used: &HashSet<SessionId>,
        home: &Path,
        aside: &Path,
    ) -> Result<Vec<SessionId>, ThreadFileError> {
        let mut to_archive = Vec::new();
        for file in &self.files {
            let thread = file.name.session();
            if used.contains(&thread) {
                continue;
            }
            let there = match thread_files::find(home, thread.as_str()) {
                Ok(there) => there,
                Err(error @ ThreadFileError::Io { .. }) => return Err(error),
                // In a form that only Codex gives it.
                Err(_) => continue,
            };
            let placed = file.placed(aside);
            match (there, file.unfinished) {
                // The daemon stopped between the two moves of the files.
                (None, _) => {
                    if placed.has_replaced() {
                        to_archive.extend(thread_files::take_back(&placed, home, aside)?);
                    }
                }
                (Some(there), _) if !file.is_still_in(&there.path)? => {
                    let thread = thread.as_str();
                    tracing::info!(thread, "a thread went on where its copy did not end");
                }
                (Some(_), Unfinished::SetAside) => {
                    to_archive.extend(thread_files::take_back(&placed, home, aside)?);
                }
                (Some(there), Unfinished::Archive) if there.shown == Shown::Listed => {
                    to_archive.push(thread);
                }
                (Some(_), Unfinished::Archive | Unfinished::Stay) => {}
            }
        }
        Ok(to_archive)
    }
}

impl CopiedFile {
    fn placed(&self, aside: &Path) -> PlacedThread {
        let replaced = self.replaced.as_ref();
        PlacedThread {
            name: self.name.clone(),
            replaced: replaced.map(|replaced| (aside.join(&replaced.folder), replaced.shown)),
        }
    }

    /// Whether the file at `path` is the copy, to which Codex added nothing but that it opened the
    /// thread. It opens no ancestor.
    fn is_still_in(&self, path: &Path) -> Result<bool, ThreadFileError> {
        let mut file = thread_files::open(path)?;
        let read = thread_files::failed(READ_THREAD);
        if file.metadata().map_err(read)?.len() < self.bytes {
            return Ok(false);
        }
        let copied = &mut (&mut file).take(self.bytes);
        if digest(copied, &CopyTicket::default())? != self.digest {
            return Ok(false);
        }
        let mut added = BufReader::new(file);
        loop {
            let mut line = Vec::new();
            (&mut added)
                .take(MAX_OPENING_LINE_BYTES)
                .read_until(b'\n', &mut line)
                .map_err(thread_files::failed(READ_THREAD))?;
            if line.is_empty() {
                return Ok(true);
            }
            if self.unfinished != Unfinished::SetAside || !is_opening_line(&line) {
                return Ok(false);
            }
        }
    }
}

/// Whether Codex writes the line as it opens a thread, before any turn.
fn is_opening_line(line: &[u8]) -> bool {
    #[derive(Deserialize)]
    struct Line {
        #[serde(rename = "type")]
        kind: LineKind,
        payload: Payload,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum LineKind {
        TurnContext,
        EventMsg,
        #[serde(other)]
        Other,
    }
    #[derive(Deserialize)]
    struct Payload {
        #[serde(rename = "type")]
        kind: Option<EventKind>,
    }
    #[derive(PartialEq, Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum EventKind {
        ThreadSettingsApplied,
        #[serde(other)]
        Other,
    }

    let Ok(line) = serde_json::from_slice::<Line>(line) else {
        return false;
    };
    match line.kind {
        LineKind::TurnContext => true,
        LineKind::EventMsg => line.payload.kind == Some(EventKind::ThreadSettingsApplied),
        LineKind::Other => false,
    }
}

fn digest(bytes: &mut impl Read, ticket: &CopyTicket) -> Result<String, ThreadFileError> {
    let mut digest = Sha256::new();
    let mut chunk = vec![0; CHUNK_BYTES];
    loop {
        ticket.check()?;
        let read =
            session_copy::fill(bytes, &mut chunk).map_err(thread_files::failed(READ_THREAD))?;
        if read == 0 {
            let digest = digest.finalize();
            return Ok(digest.iter().map(|byte| format!("{byte:02x}")).collect());
        }
        digest.update(chunk.get(..read).unwrap_or_default());
    }
}

/// The file of the state folder that holds a [`RecordedCopy`].
#[derive(Debug, Clone)]
pub(crate) struct CopyRecord {
    file: PathBuf,
}

impl CopyRecord {
    /// In `folder`, for a copy of `thread` to `profile`. Nothing is written yet.
    pub(super) fn new(folder: &Path, thread: &SessionId, profile: ProfileId) -> Self {
        let name = format!("{}-{}{RECORD_SUFFIX}", thread.as_str(), profile.get());
        Self {
            file: folder.join(name),
        }
    }

    pub(super) fn write(&self, copy: &RecordedCopy) -> Result<(), StoreError> {
        store::write_json(&self.file, copy)
    }

    /// Forgets the copy: it is in its place for good, or out of it.
    pub(crate) fn end(&self) {
        if let Err(error) = std::fs::remove_file(&self.file)
            && error.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(%error, "the record of a thread's copy stays");
        }
    }
}

/// The copies that an earlier daemon did not end, from their records in `folder`.
pub(crate) fn unfinished(folder: &Path) -> Vec<(CopyRecord, RecordedCopy)> {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) => {
            tracing::warn!(%error, "cannot look for the copies of threads that did not end");
            return Vec::new();
        }
    };
    let files = entries.filter_map(|entry| Some(entry.ok()?.path()));
    let records = files.filter(|file| {
        let name = file.file_name().and_then(|name| name.to_str());
        name.is_some_and(|name| name.ends_with(RECORD_SUFFIX))
    });
    records
        .filter_map(|file| {
            let read = std::fs::read(&file)
                .and_then(|text| serde_json::from_slice(&text).map_err(io::Error::from));
            match read {
                Ok(copy) => Some((CopyRecord { file }, copy)),
                Err(error) => {
                    tracing::warn!(%error, "cannot read the record of a thread's copy");
                    None
                }
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    const THREAD: &str = "11111111-2222-7333-8444-555555555555";
    const START: &str = "{\"type\":\"session_meta\",\"payload\":{}}\n";
    const COPIED: &str =
        "{\"type\":\"session_meta\",\"payload\":{}}\n{\"type\":\"response_item\",\"payload\":{}}\n";
    const OPENED: &str =
        "{\"type\":\"event_msg\",\"payload\":{\"type\":\"thread_settings_applied\"}}\n";
    const TURN: &str = "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\"}}\n";

    struct Profile {
        _temp: TempDir,
        home: PathBuf,
        aside: PathBuf,
        name: String,
    }

    fn profile() -> Profile {
        let temp = tempfile::tempdir().unwrap();
        let [home, aside] = ["home", "aside"].map(|name| temp.path().join(name));
        std::fs::create_dir_all(home.join("sessions/2026/01/02")).unwrap();
        std::fs::create_dir_all(aside.join("replaced")).unwrap();
        Profile {
            _temp: temp,
            home,
            aside,
            name: format!("rollout-2026-01-02T03-04-05-{THREAD}.jsonl"),
        }
    }

    impl Profile {
        fn listed(&self) -> PathBuf {
            self.home.join("sessions/2026/01/02").join(&self.name)
        }

        fn replaced(&self) -> PathBuf {
            self.aside.join("replaced").join(&self.name)
        }

        /// A copy of [`COPIED`], which took the place of an archived thread when `replaces`.
        fn copy(&self, unfinished: Unfinished, replaces: bool) -> RecordedCopy {
            let digest = digest(&mut COPIED.as_bytes(), &CopyTicket::default()).unwrap();
            let replaced = ReplacedFile {
                folder: "replaced".to_owned(),
                shown: Shown::Archived,
            };
            RecordedCopy {
                profile: ProfileId::new(1),
                files: vec![CopiedFile {
                    name: RolloutName::parse(&self.name).unwrap(),
                    bytes: u64::try_from(COPIED.len()).unwrap(),
                    digest,
                    replaced: replaces.then_some(replaced),
                    unfinished,
                }],
            }
        }

        fn undo(&self, copy: &RecordedCopy) -> Vec<SessionId> {
            copy.undo(&HashSet::new(), &self.home, &self.aside).unwrap()
        }
    }

    fn thread() -> SessionId {
        SessionId::new(THREAD.to_owned())
    }

    #[test]
    fn an_opened_copy_gives_its_place_back_to_the_thread_it_replaced() {
        let profile = profile();
        std::fs::write(profile.listed(), format!("{COPIED}{OPENED}{OPENED}")).unwrap();
        std::fs::write(profile.replaced(), START).unwrap();
        let copy = profile.copy(Unfinished::SetAside, true);

        let to_archive = profile.undo(&copy);

        assert_eq!(to_archive, [thread()], "it was archived before");
        assert_eq!(std::fs::read_to_string(profile.listed()).unwrap(), START);
        assert!(!profile.replaced().exists());
        let kept = std::fs::read_dir(&profile.aside).unwrap().count();
        assert_eq!(kept, 1, "the copy is set aside");
    }

    #[test]
    fn a_thread_out_of_its_place_when_the_daemon_stopped_comes_back() {
        let profile = profile();
        std::fs::write(profile.replaced(), START).unwrap();
        let copy = profile.copy(Unfinished::Archive, true);

        assert_eq!(profile.undo(&copy), [thread()]);
        assert_eq!(std::fs::read_to_string(profile.listed()).unwrap(), START);
        // Nothing is left to do for a daemon that stopped before it ended the record.
        std::fs::remove_file(profile.listed()).unwrap();
        assert!(profile.undo(&copy).is_empty());
    }

    #[test]
    fn a_file_that_is_no_longer_the_copy_stays() {
        let profile = profile();
        for there in [
            START.to_owned(),
            COPIED.replace("response_item", "response_term"),
            format!("{COPIED}{OPENED}{TURN}"),
            format!("{COPIED}{TURN}"),
            format!("{COPIED}{{\"type\":\"turn_con"),
        ] {
            std::fs::write(profile.listed(), &there).unwrap();

            let to_archive = profile.undo(&profile.copy(Unfinished::SetAside, false));

            assert!(to_archive.is_empty(), "{there}");
            assert_eq!(std::fs::read_to_string(profile.listed()).unwrap(), there);
        }
    }

    #[test]
    fn a_copied_ancestor_is_archived_unless_someone_opened_it() {
        let profile = profile();
        let copy = profile.copy(Unfinished::Archive, false);

        std::fs::write(profile.listed(), COPIED).unwrap();
        assert_eq!(profile.undo(&copy), [thread()]);
        std::fs::write(profile.listed(), format!("{COPIED}{OPENED}")).unwrap();
        assert!(profile.undo(&copy).is_empty());

        assert!(profile.listed().exists());
    }

    #[test]
    fn the_copy_of_a_thread_that_an_agent_has_there_stays() {
        let profile = profile();
        std::fs::write(profile.listed(), COPIED).unwrap();
        let copy = profile.copy(Unfinished::SetAside, false);

        let used = HashSet::from([thread()]);
        let to_archive = copy.undo(&used, &profile.home, &profile.aside).unwrap();

        assert!(to_archive.is_empty());
        assert!(profile.listed().exists());
    }

    #[test]
    fn a_record_reads_back_until_it_ends() {
        let temp = tempfile::tempdir().unwrap();
        let copy = profile().copy(Unfinished::SetAside, true);
        let record = CopyRecord::new(temp.path(), &thread(), copy.profile);
        std::fs::write(temp.path().join("other.json"), "{}").unwrap();

        record.write(&copy).unwrap();
        let read: Vec<RecordedCopy> = unfinished(temp.path())
            .into_iter()
            .map(|(_, copy)| copy)
            .collect();
        record.end();

        assert_eq!(read, [copy]);
        assert!(unfinished(temp.path()).is_empty());
    }
}
