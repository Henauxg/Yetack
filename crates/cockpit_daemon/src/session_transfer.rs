//! The files of a conversation that leaves for another machine, or comes from one.
//!
//! What comes in is another daemon's word, so nothing of it is trusted: the session's id, each
//! name, the sizes and the chunks are checked, and every byte goes to a new private folder until
//! the whole conversation is there.

use std::collections::HashSet;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

use cockpit_protocol::{
    Conversation, ConversationSize, HarnessKind, MAX_CHUNK_BYTES, MemoryCopy, Notes, SessionId,
    TransferFile, TransferPart,
};

use crate::harness::codex::thread_files::{self, Rollout, RolloutName, ThreadFileError};
use crate::session_copy::{self, CopyError, CopyTicket, Placed, SessionPlace};
use crate::{project_memory, read_file, sessions, store};

/// The most files and bytes of one conversation.
const MAX_FILES: usize = 20_000;
const MAX_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// The largest session file: the daemon reads its transcript into memory.
const MAX_SESSION_BYTES: u64 = 512 * 1024 * 1024;
/// The longest name of a file, and the most parts it may have.
const MAX_NAME_BYTES: usize = 400;
const MAX_NAME_PARTS: usize = 8;
const SEPARATOR: char = '/';
/// The names Windows reads as devices, whatever their extension and case.
const DEVICES: [&str; 6] = ["con", "prn", "aux", "nul", "conin$", "conout$"];
const NUMBERED_DEVICES: [&str; 2] = ["com", "lpt"];
/// What an export does when it fails, in its error.
const READ_FILES: &str = "read the conversation's files";

#[derive(Debug, thiserror::Error)]
pub(crate) enum TransferError {
    #[error("{id} is not a session id")]
    NotAnId { id: String },
    #[error("the conversation has too many files")]
    TooManyFiles,
    #[error("the conversation is too large")]
    TooLarge,
    #[error("the file name {name:?} is not allowed")]
    Name { name: String },
    #[error("the conversation names the file {name:?} twice")]
    Twice { name: String },
    #[error("the conversation needs exactly one session file, as its first")]
    NoSessionFile,
    #[error("the conversation has no such file")]
    NoFile,
    #[error("a chunk does not follow the one before it")]
    OutOfOrder,
    #[error("a chunk is not base64")]
    NotBase64,
    #[error("a chunk holds more than its file, or than a chunk may")]
    ChunkTooLong,
    #[error("the conversation brings notes nobody asked for")]
    UnaskedNotes,
    #[error("the conversation is not complete")]
    Incomplete,
    #[error("the file changed while it was read")]
    Changed,
    #[error("cannot {what}")]
    Io {
        what: &'static str,
        #[source]
        source: io::Error,
    },
    #[error(transparent)]
    Copy(#[from] CopyError),
    #[error(transparent)]
    Thread(#[from] ThreadFileError),
}

fn failed(what: &'static str) -> impl FnOnce(io::Error) -> TransferError {
    move |source| TransferError::Io { what, source }
}

/// A file that leaves, and where it is.
#[derive(Debug, Clone)]
pub(crate) struct Outgoing {
    pub(crate) file: TransferFile,
    pub(crate) path: PathBuf,
}

/// The files of the session of `place`, its own file first, then the side files, then the notes.
/// Symbolic links are left out.
pub(crate) fn outgoing(
    id: &SessionId,
    place: &SessionPlace,
    memory: MemoryCopy,
) -> Result<Vec<Outgoing>, TransferError> {
    let session = session_copy::source_file(id, place)?;
    let mut files = Vec::new();
    add(
        &mut files,
        TransferPart::Session,
        String::new(),
        session.clone(),
    )?;
    if let Some(project) = session.parent() {
        walk(&project.join(id.as_str()), TransferPart::Side, &mut files)?;
    }
    if memory == MemoryCopy::Copy
        && let Some(notes) = project_memory::folder(place)
    {
        walk(&notes, TransferPart::Memory, &mut files)?;
    }
    Ok(files)
}

/// The files of a Codex thread in the profile's folder `home`: its own first, then its ancestors'.
pub(crate) fn outgoing_thread(id: &SessionId, home: &Path) -> Result<Vec<Outgoing>, TransferError> {
    let mut ancestors = thread_files::of_profile(home, id)?;
    thread_files::check_images(&ancestors)?;
    let mut files = Vec::new();
    if let Some(own) = ancestors.pop() {
        add(&mut files, TransferPart::Session, String::new(), own.path)?;
    }
    for ancestor in ancestors {
        let name = ancestor.name.as_str().to_owned();
        add(&mut files, TransferPart::Side, name, ancestor.path)?;
    }
    Ok(files)
}

/// What a fork or a move of the session to `to` would take. `None` is another machine.
pub(crate) fn size(
    id: &SessionId,
    from: &SessionPlace,
    to: Option<&SessionPlace>,
) -> Result<ConversationSize, TransferError> {
    let mut bytes: u64 = 0;
    let mut has_notes = false;
    for out in outgoing(id, from, MemoryCopy::Copy)? {
        match out.file.part {
            TransferPart::Session | TransferPart::Side => {
                bytes = bytes.saturating_add(out.file.bytes);
            }
            TransferPart::Memory => has_notes = true,
        }
    }
    let shared = to.is_some_and(|to| project_memory::folder(to) == project_memory::folder(from));
    let notes = match (has_notes, shared) {
        (false, _) => Notes::None,
        (true, true) => Notes::Shared,
        (true, false) => Notes::Apart,
    };
    Ok(ConversationSize { bytes, notes })
}

/// What a fork or a move of the thread of `home` would take. Codex has no notes of a project.
pub(crate) fn thread_size(id: &SessionId, home: &Path) -> Result<ConversationSize, TransferError> {
    Ok(ConversationSize {
        bytes: thread_files::size(home, id)?,
        notes: Notes::None,
    })
}

fn walk(root: &Path, part: TransferPart, files: &mut Vec<Outgoing>) -> Result<(), TransferError> {
    let mut folders = vec![(root.to_owned(), String::new())];
    // Names that differ only by case are one file on Windows and macOS.
    let mut taken: HashSet<String> = HashSet::new();
    while let Some((folder, prefix)) = folders.pop() {
        let entries = match std::fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(failed(READ_FILES)(error)),
        };
        for entry in entries {
            let entry = entry.map_err(failed(READ_FILES))?;
            let kind = entry.file_type().map_err(failed(READ_FILES))?;
            // Every name the other daemon would refuse stays here.
            let Some(name) = entry
                .file_name()
                .to_str()
                .map(|name| format!("{prefix}{name}"))
            else {
                continue;
            };
            if check_name(&name).is_err() {
                continue;
            }
            if kind.is_dir() {
                folders.push((entry.path(), format!("{name}{SEPARATOR}")));
            } else if kind.is_file() && taken.insert(name.to_lowercase()) {
                add(files, part, name, entry.path())?;
            }
        }
    }
    Ok(())
}

fn add(
    files: &mut Vec<Outgoing>,
    part: TransferPart,
    name: String,
    path: PathBuf,
) -> Result<(), TransferError> {
    if files.len() >= MAX_FILES {
        return Err(TransferError::TooManyFiles);
    }
    let bytes = std::fs::metadata(&path).map_err(failed(READ_FILES))?.len();
    files.push(Outgoing {
        file: TransferFile { part, name, bytes },
        path,
    });
    Ok(())
}

/// At most [`MAX_CHUNK_BYTES`] of the file from `offset`, within the size it had when the export
/// started: a session that goes on only grows.
pub(crate) fn read_chunk(file: &Outgoing, offset: u64) -> Result<Vec<u8>, TransferError> {
    use std::io::{Read, Seek, SeekFrom};

    let left = file.file.bytes.saturating_sub(offset);
    let wanted = usize::try_from(left)
        .unwrap_or(MAX_CHUNK_BYTES)
        .min(MAX_CHUNK_BYTES);
    let mut source = read_file::open_to_read(&file.path).map_err(failed(READ_FILES))?;
    let metadata = source.metadata().map_err(failed(READ_FILES))?;
    if !metadata.is_file() || metadata.len() < file.file.bytes {
        return Err(TransferError::Changed);
    }
    source
        .seek(SeekFrom::Start(offset))
        .map_err(failed(READ_FILES))?;
    let mut chunk = vec![0; wanted];
    source.read_exact(&mut chunk).map_err(failed(READ_FILES))?;
    Ok(chunk)
}

/// Checks all that another daemon says of a conversation before anything is written.
pub(crate) fn check(conversation: &Conversation) -> Result<(), TransferError> {
    let id = conversation.session.as_str();
    // Claude Code writes ids in lowercase: one in capitals would name the file of another agent's
    // session on Windows and macOS.
    if !sessions::is_session_id(id) || id.bytes().any(|byte| byte.is_ascii_uppercase()) {
        return Err(TransferError::NotAnId { id: id.to_owned() });
    }
    if conversation.files.len() > MAX_FILES {
        return Err(TransferError::TooManyFiles);
    }
    let mut bytes: u64 = 0;
    // Two names that differ only by case are one file on Windows and macOS.
    let mut names: HashSet<(TransferPart, String)> = HashSet::new();
    for (index, file) in conversation.files.iter().enumerate() {
        bytes = bytes.saturating_add(file.bytes);
        match file.part {
            TransferPart::Session if index == 0 && file.name.is_empty() => {
                if file.bytes > MAX_SESSION_BYTES {
                    return Err(TransferError::TooLarge);
                }
                continue;
            }
            TransferPart::Session => return Err(TransferError::NoSessionFile),
            TransferPart::Side | TransferPart::Memory => {}
        }
        check_name(&file.name)?;
        if !names.insert((file.part, file.name.to_lowercase())) {
            return Err(TransferError::Twice {
                name: file.name.clone(),
            });
        }
    }
    let first = conversation.files.first().map(|file| file.part);
    if first != Some(TransferPart::Session) {
        return Err(TransferError::NoSessionFile);
    }
    if bytes > MAX_BYTES {
        return Err(TransferError::TooLarge);
    }
    match conversation.harness {
        HarnessKind::Codex => check_ancestors(conversation),
        HarnessKind::ClaudeCode | HarnessKind::Acp => Ok(()),
    }
}

/// Beside its own file, a thread brings only the rollouts of other threads.
fn check_ancestors(conversation: &Conversation) -> Result<(), TransferError> {
    if conversation.files.len() > thread_files::MAX_ANCESTORS.saturating_add(1) {
        return Err(TransferError::TooManyFiles);
    }
    let mut threads = HashSet::from([conversation.session.as_str().to_owned()]);
    for file in conversation.files.iter().skip(1) {
        let name = RolloutName::parse(&file.name)
            .filter(|_| file.part == TransferPart::Side)
            .ok_or_else(|| TransferError::Name {
                name: file.name.clone(),
            })?;
        if !threads.insert(name.thread().to_owned()) {
            return Err(TransferError::Twice {
                name: file.name.clone(),
            });
        }
    }
    Ok(())
}

/// Refuses notes when the user did not choose to take them along.
pub(crate) fn check_notes(
    conversation: &Conversation,
    memory: MemoryCopy,
) -> Result<(), TransferError> {
    let brings = conversation
        .files
        .iter()
        .any(|file| file.part == TransferPart::Memory);
    if brings && memory == MemoryCopy::Leave {
        return Err(TransferError::UnaskedNotes);
    }
    Ok(())
}

/// A relative name of plain parts that every system reads the same way.
fn check_name(name: &str) -> Result<(), TransferError> {
    let parts: Vec<&str> = name.split(SEPARATOR).collect();
    let fine = !name.is_empty()
        && name.len() <= MAX_NAME_BYTES
        && parts.len() <= MAX_NAME_PARTS
        && parts.iter().all(|part| is_plain(part));
    if fine {
        Ok(())
    } else {
        Err(TransferError::Name {
            name: name.to_owned(),
        })
    }
}

fn is_plain(part: &str) -> bool {
    let allowed = |character: char| {
        character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '_' | ' ' | '@' | '+')
    };
    !part.is_empty()
        && part.chars().all(allowed)
        // `..`, and what Windows drops from the end of a name.
        && !part.ends_with('.')
        && !part.ends_with(' ')
        && !part.starts_with(' ')
        && !is_device(part)
}

fn is_device(part: &str) -> bool {
    let stem = part.split('.').next().unwrap_or_default();
    let stem = stem.trim_end().to_ascii_lowercase();
    DEVICES.contains(&stem.as_str())
        || NUMBERED_DEVICES.iter().any(|device| {
            stem.strip_prefix(device)
                .is_some_and(|number| number.len() == 1 && number != "0")
        })
}

/// A conversation that comes in, in a folder of its own until it is complete.
#[derive(Debug)]
pub(crate) struct Incoming {
    root: PathBuf,
    files: Vec<TransferFile>,
    /// The bytes each file has so far.
    written: Vec<u64>,
}

impl Incoming {
    /// Makes the empty folder `root` for a conversation that [`check`] accepted.
    pub(crate) fn create(root: &Path, conversation: &Conversation) -> Result<Self, TransferError> {
        check(conversation)?;
        let what = "create the folder of a transfer";
        if let Some(parent) = root.parent() {
            store::create_private_folder(parent)
                .map_err(|error| failed(what)(io::Error::other(error)))?;
        }
        std::fs::create_dir(root).map_err(failed(what))?;
        Ok(Self {
            root: root.to_owned(),
            files: conversation.files.clone(),
            written: vec![0; conversation.files.len()],
        })
    }

    /// Adds `data` at the end of the file. The chunks of a file come in order.
    pub(crate) fn write(
        &mut self,
        index: u32,
        offset: u64,
        data: &[u8],
    ) -> Result<(), TransferError> {
        use std::io::Write;

        let index = usize::try_from(index).map_err(|_| TransferError::NoFile)?;
        let file = self.files.get(index).ok_or(TransferError::NoFile)?;
        let written = self.written.get_mut(index).ok_or(TransferError::NoFile)?;
        if offset != *written {
            return Err(TransferError::OutOfOrder);
        }
        let length = u64::try_from(data.len()).unwrap_or(u64::MAX);
        let end = written.saturating_add(length);
        if data.len() > MAX_CHUNK_BYTES || end > file.bytes {
            return Err(TransferError::ChunkTooLong);
        }
        let what = "write the conversation's files";
        let path = staged(&self.root, file);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(failed(what))?;
        }
        let mut target: File = store::owner_only()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(failed(what))?;
        target.write_all(data).map_err(failed(what))?;
        if end == file.bytes {
            target.sync_all().map_err(failed(what))?;
        }
        *written = end;
        Ok(())
    }

    /// Checks that every file is whole, and makes the empty ones.
    fn complete(&self) -> Result<(), TransferError> {
        let what = "check the conversation's files";
        for (file, written) in self.files.iter().zip(&self.written) {
            if *written != file.bytes {
                return Err(TransferError::Incomplete);
            }
            let path = staged(&self.root, file);
            if file.bytes == 0 {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent).map_err(failed(what))?;
                }
                store::owner_only()
                    .create(true)
                    .append(true)
                    .open(&path)
                    .map_err(failed(what))?;
            }
            let metadata = path.symlink_metadata().map_err(failed(what))?;
            if !metadata.is_file() || metadata.len() != file.bytes {
                return Err(TransferError::Incomplete);
            }
        }
        Ok(())
    }

    /// The rollouts of the whole Codex conversation, the oldest first.
    pub(crate) fn rollouts(&self, id: &SessionId) -> Result<Vec<Rollout>, TransferError> {
        self.complete()?;
        let ancestors = self.files.iter().filter_map(|file| {
            let name = RolloutName::parse(&file.name)?;
            Some((name, staged(&self.root, file)))
        });
        let ancestors: Vec<(RolloutName, PathBuf)> = ancestors.collect();
        let own = self.root.join(SESSION_FILE);
        Ok(thread_files::of_transfer(id, &own, &ancestors)?)
    }

    /// Puts the whole conversation in `place`. A session already there goes to `aside` first, and
    /// a note already there stays as it is.
    pub(crate) fn put_in_place(
        &self,
        id: &SessionId,
        place: &SessionPlace,
        aside: &Path,
        ticket: &CopyTicket,
    ) -> Result<Placed, TransferError> {
        self.complete()?;
        let target = session_copy::session_file(id, place)?;
        project_memory::add_notes(&self.root.join(MEMORY_FOLDER), place, ticket)
            .map_err(failed("copy the project's memory"))?;
        let placed = session_copy::put_in_place(
            id,
            &self.root.join(SESSION_FILE),
            &self.root.join(SIDE_FOLDER),
            &target,
            aside,
            ticket,
        )?;
        Ok(placed)
    }
}

impl Drop for Incoming {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.root)
            && error.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(%error, "cannot delete the folder of a transfer");
        }
    }
}

/// The names in a transfer's folder.
const SESSION_FILE: &str = "session";
const SIDE_FOLDER: &str = "side";
const MEMORY_FOLDER: &str = "memory";

fn staged(root: &Path, file: &TransferFile) -> PathBuf {
    let base = match file.part {
        TransferPart::Session => return root.join(SESSION_FILE),
        TransferPart::Side => root.join(SIDE_FOLDER),
        TransferPart::Memory => root.join(MEMORY_FOLDER),
    };
    file.name
        .split(SEPARATOR)
        .fold(base, |path, part| path.join(part))
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::Mark;

    use super::*;

    const ID: &str = "11111111-2222-3333-4444-555555555555";

    fn file(part: TransferPart, name: &str, bytes: u64) -> TransferFile {
        TransferFile {
            part,
            name: name.to_owned(),
            bytes,
        }
    }

    fn conversation(files: Vec<TransferFile>) -> Conversation {
        Conversation {
            session: SessionId::new(ID.to_owned()),
            title: "Fix the cart".to_owned(),
            model: None,
            effort: None,
            mode: None,
            mark: Mark::Unmarked,
            running: true,
            files,
            harness: HarnessKind::ClaudeCode,
        }
    }

    fn session(bytes: u64) -> TransferFile {
        file(TransferPart::Session, "", bytes)
    }

    #[test]
    fn a_name_that_could_leave_its_folder_or_read_otherwise_is_refused() {
        let names = [
            "",
            "/",
            "..",
            "../x",
            "a/../b",
            "a//b",
            "/etc/passwd",
            "a/",
            "C:",
            "C:/x",
            "a:b",
            "a\\b",
            "..\\x",
            "a\0b",
            "nul",
            "NUL.txt",
            "a/com1",
            "Lpt9.log",
            "x.",
            "x ",
            " x",
            "a/./b",
            "caf\u{e9}",
            "conin$",
        ];
        for name in names {
            assert!(check_name(name).is_err(), "{name:?} passed");
        }
        let long = "a/".repeat(9) + "b";
        assert!(check_name(&long).is_err());
        assert!(check_name(&"a".repeat(MAX_NAME_BYTES + 1)).is_err());
    }

    #[test]
    fn the_names_claude_code_writes_pass() {
        for name in [
            "subagents/agent-a1b2c3.jsonl",
            "subagents/agent-a1b2c3.meta.json",
            "tool-results/toolu_01.txt",
            "custom-title.json",
            "com10.txt",
            "console.log",
        ] {
            assert!(check_name(name).is_ok(), "{name:?} was refused");
        }
    }

    #[test]
    fn a_conversation_that_is_not_one_is_refused() {
        let side = |name| file(TransferPart::Side, name, 1);
        assert!(check(&conversation(vec![session(1), side("a.txt")])).is_ok());
        let refused = [
            vec![],
            vec![side("a.txt")],
            vec![side("a.txt"), session(1)],
            vec![session(1), session(1)],
            vec![file(TransferPart::Session, "x", 1)],
            vec![session(1), side("a.txt"), side("A.TXT")],
            vec![session(1), side("../a.txt")],
            vec![session(MAX_BYTES), side("a.txt")],
            vec![session(512 * 1024 * 1024 + 1)],
            vec![
                session(u64::MAX),
                file(TransferPart::Side, "a.txt", u64::MAX),
            ],
        ];
        for files in refused {
            assert!(check(&conversation(files.clone())).is_err(), "{files:?}");
        }
        let mut other = conversation(vec![session(1)]);
        other.session = SessionId::new("../../x".to_owned());
        assert!(check(&other).is_err());
    }

    #[test]
    fn a_chunk_out_of_order_or_past_its_files_end_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("in/1");
        let mut incoming = Incoming::create(&root, &conversation(vec![session(4)])).unwrap();

        assert!(matches!(
            incoming.write(0, 1, b"x"),
            Err(TransferError::OutOfOrder)
        ));
        assert!(matches!(
            incoming.write(0, 0, b"12345"),
            Err(TransferError::ChunkTooLong)
        ));
        assert!(matches!(
            incoming.write(1, 0, b"x"),
            Err(TransferError::NoFile)
        ));
        incoming.write(0, 0, b"12").unwrap();
        assert!(matches!(
            incoming.write(0, 0, b"12"),
            Err(TransferError::OutOfOrder)
        ));
        assert!(matches!(
            incoming.complete(),
            Err(TransferError::Incomplete)
        ));
        incoming.write(0, 2, b"34").unwrap();
        assert!(incoming.complete().is_ok());
        drop(incoming);
        assert!(!root.exists(), "a transfer leaves nothing behind");
    }

    #[test]
    fn a_conversation_goes_from_one_place_to_another_whole() {
        let temp = tempfile::tempdir().unwrap();
        let id = SessionId::new(ID.to_owned());
        let place = |machine: &str| SessionPlace {
            claude_folder: temp.path().join(machine),
            folder: temp.path().join("work"),
        };
        let (from, to) = (place("here"), place("there"));
        let source = session_copy::session_file(&id, &from).unwrap();
        let side = source.parent().unwrap().join(ID).join("subagents");
        std::fs::create_dir_all(&side).unwrap();
        let text: Vec<u8> = (0..MAX_CHUNK_BYTES + 10)
            .map(|byte| u8::try_from(byte % 251).unwrap())
            .collect();
        std::fs::write(&source, &text).unwrap();
        std::fs::write(side.join("agent-1.jsonl"), "sub").unwrap();
        std::fs::write(side.join("empty.txt"), "").unwrap();
        let memory = project_memory::folder(&from).unwrap();
        std::fs::create_dir_all(&memory).unwrap();
        std::fs::write(memory.join("note.md"), "note").unwrap();

        let leaving = outgoing(&id, &from, MemoryCopy::Copy).unwrap();
        let described = conversation(leaving.iter().map(|out| out.file.clone()).collect());
        let mut incoming = Incoming::create(&temp.path().join("in/1"), &described).unwrap();
        for (index, out) in leaving.iter().enumerate() {
            let mut offset = 0;
            while offset < out.file.bytes {
                let chunk = read_chunk(out, offset).unwrap();
                incoming
                    .write(u32::try_from(index).unwrap(), offset, &chunk)
                    .unwrap();
                offset += u64::try_from(chunk.len()).unwrap();
            }
        }
        let target = incoming
            .put_in_place(&id, &to, &temp.path().join("aside"), &CopyTicket::default())
            .unwrap()
            .file;

        assert_eq!(std::fs::read(&target).unwrap(), text);
        let there = target.parent().unwrap().join(ID).join("subagents");
        assert_eq!(std::fs::read(there.join("agent-1.jsonl")).unwrap(), b"sub");
        assert!(there.join("empty.txt").is_file());
        let note = project_memory::folder(&to).unwrap().join("note.md");
        assert_eq!(std::fs::read(note).unwrap(), b"note");
    }

    #[test]
    fn a_session_that_grows_is_read_up_to_the_size_it_had() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("s");
        std::fs::write(&path, "one\ntwo\n").unwrap();
        let mut files = Vec::new();
        add(
            &mut files,
            TransferPart::Session,
            String::new(),
            path.clone(),
        )
        .unwrap();
        std::fs::write(&path, "one\ntwo\nthree\n").unwrap();

        assert_eq!(read_chunk(&files[0], 4).unwrap(), b"two\n");
        std::fs::write(&path, "one\n").unwrap();
        assert!(matches!(
            read_chunk(&files[0], 0),
            Err(TransferError::Changed)
        ));
    }

    /// On Windows and macOS it would be the file of another agent's session.
    #[test]
    fn a_session_id_in_capitals_is_refused() {
        let mut other = conversation(vec![session(1)]);
        other.session = SessionId::new("AAAAAAAA-2222-3333-4444-555555555555".to_owned());

        assert!(matches!(check(&other), Err(TransferError::NotAnId { .. })));
        other.session = SessionId::new(other.session.as_str().to_lowercase());
        assert!(check(&other).is_ok());
    }

    /// The other daemon would refuse the whole conversation for two such names.
    #[cfg(target_os = "linux")]
    #[test]
    fn of_two_names_that_differ_by_case_one_goes() {
        let temp = tempfile::tempdir().unwrap();
        let id = SessionId::new(ID.to_owned());
        let place = SessionPlace {
            claude_folder: temp.path().join("claude"),
            folder: temp.path().join("work"),
        };
        let file = session_copy::session_file(&id, &place).unwrap();
        let side = file.parent().unwrap().join(ID);
        std::fs::create_dir_all(&side).unwrap();
        std::fs::write(&file, "x").unwrap();
        std::fs::write(side.join("a.txt"), "x").unwrap();
        std::fs::write(side.join("A.txt"), "x").unwrap();

        let leaving = outgoing(&id, &place, MemoryCopy::Leave).unwrap();
        let described = conversation(leaving.iter().map(|out| out.file.clone()).collect());

        assert_eq!(leaving.len(), 2);
        assert!(check(&described).is_ok());
    }

    /// The reason is in the error's chain, which the user reads.
    #[cfg(unix)]
    #[test]
    fn a_folder_that_cannot_be_made_says_why() {
        let temp = tempfile::tempdir().unwrap();
        let blocked = temp.path().join("file");
        std::fs::write(&blocked, "x").unwrap();
        let root = blocked.join("in/1");

        let error = Incoming::create(&root, &conversation(vec![session(1)])).unwrap_err();

        let chain = crate::error_chain::chain(&error);
        assert_eq!(chain.matches("Not a directory").count(), 1, "{chain}");
    }
}
