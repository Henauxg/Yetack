//! `agent.list_dir` and `agent.find_files`: browsing folders, for the app's "Open file" dialog
//! and its files pane.
//!
//! Any folder the daemon's user can read lists, as in an IDE, with the refusals of
//! [`read_file`]'s module doc: a path with `..` and, on Windows, a device or a network share the
//! agent does not work on. The listing shows at most [`MAX_ENTRIES`] entries, and reads at most
//! [`MAX_READ`] of a folder's, so that a huge folder answers quickly. `agent.find_files` searches
//! where a relative name is looked up: the files the agent touched, then the agent's folder and
//! the git checkouts it worked in.
//!
//! The listing marks the entries the folder's git checkout ignores, and its `.git` entry, as
//! `git check-ignore` says within [`IGNORE_TIME`]. Without git, or past that time, every other
//! entry shows as kept.
//!
//! `folders.list` lists the folders alone, of any folder the daemon's user can read, for the new
//! agent dialog, within the same bounds.
//!
//! `agent.list_dir` reads the open folder. On Windows, what a link in it points to is read through
//! its path, joined to the folder's.
//!
//! [`read_file`]: crate::read_file

use std::collections::HashSet;
#[cfg(unix)]
use std::ffi::{CStr, OsStr};
use std::fs::File;
use std::io;
#[cfg(windows)]
use std::ops::ControlFlow;
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use cockpit_protocol::{
    Completeness, DirEntry, DirListing, EntryKind, EntryLink, ErrorBody, ErrorCode, GitIgnore,
};
#[cfg(unix)]
use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags};
#[cfg(unix)]
use rustix::io::Errno;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::time::Instant;

use crate::blocking::{self, Scope};
#[cfg(windows)]
use crate::process::program;
use crate::read_file::{
    self, Access, GIT_ENTRY, GIT_FOLDER_OPTION, GIT_PROGRAM, NO_MONITOR, ReadFileError, SEARCH_TIME,
};
#[cfg(windows)]
use crate::windows_files::{self, FolderEntry};
#[cfg(windows)]
use crate::windows_path;

/// The most entries a listing holds.
pub(crate) const MAX_ENTRIES: usize = 2_000;
/// The most entries read from a folder. Past it, the listing is cut.
pub(crate) const MAX_READ: usize = 20_000;
/// How long git may take to say which entries a listing's checkout ignores. The app waits for the
/// listing to open the folder, so past it the listing goes without the marks.
const IGNORE_TIME: Duration = Duration::from_secs(1);
/// How long reading a folder's entries may take.
pub(crate) const LIST_TIME: Duration = Duration::from_secs(10);
/// Reads paths, each ended by a NUL byte, and writes back those the checkout ignores, each ended
/// by a NUL byte. A tracked file is not ignored.
const CHECK_IGNORE: [&str; 3] = ["check-ignore", "-z", "--stdin"];
/// Starts every path given to git, so that a name such as `:!notes` is not read as pathspec magic.
const HERE: &[u8] = b"./";

#[derive(Debug, thiserror::Error)]
pub(crate) enum ListDirError {
    #[error("the path goes up with `..`")]
    GoesUp,
    #[error("{} does not exist", .0.display())]
    Missing(PathBuf),
    #[error("{} is not a folder", .0.display())]
    NotAFolder(PathBuf),
    #[error("the folder {} is not absolute", .0.display())]
    NotAbsolute(PathBuf),
    #[error("cannot read the folder: {0}")]
    Io(#[source] io::Error),
    #[error(transparent)]
    Access(#[from] ReadFileError),
}

impl ListDirError {
    pub(crate) fn to_error_body(&self) -> ErrorBody {
        let code = match self {
            Self::GoesUp | Self::NotAFolder(_) | Self::NotAbsolute(_) => ErrorCode::InvalidRequest,
            Self::Missing(_) => ErrorCode::NotFound,
            Self::Io(_) => ErrorCode::FileUnreadable,
            Self::Access(error) => return error.to_error_body(),
        };
        ErrorBody::new(code, self.to_string())
    }
}

/// Lists `path`, absolute or relative to `folder`, the agent's folder, and marks the entries its
/// git checkout ignores. `touched` holds the files the agent read or changed, and `home` the home
/// folder, as for `agent.read_file`.
pub(crate) async fn list(
    folder: PathBuf,
    touched: Vec<PathBuf>,
    home: Option<PathBuf>,
    path: PathBuf,
) -> Result<DirListing, ListDirError> {
    let agent_folder = folder.clone();
    let reading = blocking::run(
        Instant::now() + LIST_TIME,
        Scope::Folder(&folder),
        move || read_listing(&agent_folder, &touched, home.as_deref(), &path),
    );
    let (mut listing, resolved) = reading.await.map_err(ReadFileError::from)??;
    mark_ignored(
        &resolved,
        &mut listing.entries,
        Instant::now() + IGNORE_TIME,
    )
    .await;
    Ok(listing)
}

/// [`list`] without the marks, with the listed folder's path once its symlinks are resolved.
fn read_listing(
    folder: &Path,
    touched: &[PathBuf],
    home: Option<&Path>,
    path: &Path,
) -> Result<(DirListing, PathBuf), ListDirError> {
    if path
        .components()
        .any(|component| component == Component::ParentDir)
    {
        return Err(ListDirError::GoesUp);
    }
    let access = Access::new(folder, touched, home);
    let asked = folder.join(path);
    let check_before_open = |path: &Path| {
        access.check_before_open(path).map_err(|error| match error {
            ReadFileError::NotAFile => ListDirError::NotAFolder(asked.clone()),
            other => ListDirError::Access(other),
        })
    };
    check_before_open(&asked)?;
    let resolved = read_file::canonical(&asked).map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => ListDirError::Missing(asked.clone()),
        _ => ListDirError::Io(error),
    })?;
    // A link may lead to a folder named `CON`, which the path opens as the device.
    check_before_open(&resolved)?;
    let opened = open_folder(&resolved).map_err(|error| match error {
        ListDirError::NotAFolder(_) => ListDirError::NotAFolder(asked.clone()),
        other => other,
    })?;
    #[cfg(unix)]
    let (entries, truncated) = read_entries(&opened)?;
    #[cfg(windows)]
    let (entries, truncated) = read_entries(&opened, &resolved)?;
    let listing = DirListing {
        path: asked,
        entries,
        completeness: completeness(truncated),
    };
    Ok((listing, resolved))
}

/// Marks the `.git` entry of the folder `path`, and the entries its git checkout ignores. When git
/// is missing, fails or misses `deadline`, the other entries stay kept.
async fn mark_ignored(path: &Path, entries: &mut [DirEntry], deadline: Instant) {
    let ignored = ignored_names(path, entries, deadline).await;
    for entry in entries {
        if entry.name == GIT_ENTRY || ignored.contains(entry.name.as_bytes()) {
            entry.ignore = GitIgnore::Ignored;
        }
    }
}

/// The names among `entries` that the git checkout holding the folder `path` ignores, as `git
/// check-ignore` lists them by `deadline`. Empty when git fails, as outside a checkout.
async fn ignored_names(path: &Path, entries: &[DirEntry], deadline: Instant) -> HashSet<Vec<u8>> {
    let mut names: Vec<u8> = Vec::new();
    for entry in entries.iter().filter(|entry| entry.name != GIT_ENTRY) {
        names.extend_from_slice(HERE);
        names.extend_from_slice(entry.name.as_bytes());
        names.push(0);
    }
    if names.is_empty() {
        return HashSet::new();
    }
    let mut git = Command::new(GIT_PROGRAM);
    git.args(NO_MONITOR)
        .arg(GIT_FOLDER_OPTION)
        .arg(path)
        .args(CHECK_IGNORE)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    program::hide_console(&mut git);
    let Ok(mut child) = git.spawn() else {
        return HashSet::new();
    };
    let (Some(mut stdin), Some(mut stdout)) = (child.stdin.take(), child.stdout.take()) else {
        return HashSet::new();
    };
    // Git answers while it reads: writing every name before reading could fill both pipes.
    let feed = async move { stdin.write_all(&names).await };
    let mut answer: Vec<u8> = Vec::new();
    let read = stdout.read_to_end(&mut answer);
    let ran = tokio::time::timeout_at(deadline, async {
        let (fed, read) = tokio::join!(feed, read);
        (fed, read, child.wait().await)
    })
    .await;
    let Ok((Ok(()), Ok(_), Ok(status))) = ran else {
        return HashSet::new();
    };
    if !status.success() {
        return HashSet::new();
    }
    answer
        .split(|byte| *byte == 0)
        .filter_map(|ignored| ignored.strip_prefix(HERE))
        .map(<[u8]>::to_vec)
        .collect()
}

/// Opens the folder `path`.
#[cfg(unix)]
fn open_folder(path: &Path) -> Result<File, ListDirError> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let opened = rustix::fs::open(path, flags, Mode::empty()).map_err(|error| match error {
        Errno::NOENT => ListDirError::Missing(path.to_owned()),
        Errno::NOTDIR => ListDirError::NotAFolder(path.to_owned()),
        other => ListDirError::Io(other.into()),
    })?;
    Ok(File::from(opened))
}

/// Opens the folder `path`.
#[cfg(windows)]
fn open_folder(path: &Path) -> Result<File, ListDirError> {
    let opened = windows_files::open(path).map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => ListDirError::Missing(path.to_owned()),
        _ => ListDirError::Io(error),
    })?;
    let metadata = opened.metadata().map_err(ListDirError::Io)?;
    if !metadata.is_dir() {
        return Err(ListDirError::NotAFolder(path.to_owned()));
    }
    Ok(opened)
}

/// The entries of an open folder, its folders first, then the others, each group by name.
#[cfg(unix)]
fn read_entries(folder: &File) -> Result<(Vec<DirEntry>, bool), ListDirError> {
    let mut dir = Dir::read_from(folder).map_err(|error| ListDirError::Io(error.into()))?;
    let mut entries: Vec<DirEntry> = Vec::new();
    let mut truncated = false;
    while let Some(entry) = dir.read() {
        let entry = entry.map_err(|error| ListDirError::Io(error.into()))?;
        if is_self_or_parent(entry.file_name()) {
            continue;
        }
        if entries.len() >= MAX_READ {
            truncated = true;
            break;
        }
        entries.push(describe(folder, entry.file_name(), entry.file_type()));
    }
    truncated |= sort_and_cap(&mut entries);
    Ok((entries, truncated))
}

/// Whether a folder's entry is `.` or `..`, which no listing shows.
#[cfg(unix)]
fn is_self_or_parent(name: &CStr) -> bool {
    matches!(name.to_bytes(), b"." | b"..")
}

fn completeness(truncated: bool) -> Completeness {
    if truncated {
        Completeness::Truncated
    } else {
        Completeness::Complete
    }
}

/// Sorts entries as a listing shows them, then keeps the first [`MAX_ENTRIES`]. Returns whether
/// it left some out.
fn sort_and_cap(entries: &mut Vec<DirEntry>) -> bool {
    entries.sort_by_cached_key(|entry| {
        (
            entry.kind != EntryKind::Folder,
            entry.name.to_lowercase(),
            entry.name.clone(),
        )
    });
    let cut = entries.len() > MAX_ENTRIES;
    entries.truncate(MAX_ENTRIES);
    cut
}

/// Lists the folders in `path`, which must be absolute. A symbolic link to a folder counts as one.
pub(crate) fn list_folders(path: &Path) -> Result<DirListing, ListDirError> {
    if !path.is_absolute() {
        return Err(ListDirError::NotAbsolute(path.to_owned()));
    }
    // A device path, or a name such as `NUL`, is no folder; a network share is.
    #[cfg(windows)]
    {
        let plain = path.to_str().is_some_and(|text| {
            windows_path::may_open(text, [text]) && !windows_path::names_a_device(text)
        });
        if !plain {
            return Err(ListDirError::NotAFolder(path.to_owned()));
        }
    }
    let opened = open_folder(path)?;
    #[cfg(unix)]
    let (entries, truncated) = read_folders(&opened)?;
    #[cfg(windows)]
    let (entries, truncated) = read_folders(&opened, path)?;
    Ok(DirListing {
        path: path.to_owned(),
        entries,
        completeness: completeness(truncated),
    })
}

/// The folders of an open folder, by name. Every entry read counts towards [`MAX_READ`], so a
/// folder of many files answers as quickly as for `agent.list_dir`.
#[cfg(unix)]
fn read_folders(folder: &File) -> Result<(Vec<DirEntry>, bool), ListDirError> {
    let mut dir = Dir::read_from(folder).map_err(|error| ListDirError::Io(error.into()))?;
    let mut folders: Vec<DirEntry> = Vec::new();
    let mut read: usize = 0;
    let mut truncated = false;
    while let Some(entry) = dir.read() {
        let entry = entry.map_err(|error| ListDirError::Io(error.into()))?;
        let name = entry.file_name().to_bytes();
        if is_self_or_parent(entry.file_name()) {
            continue;
        }
        if read >= MAX_READ {
            truncated = true;
            break;
        }
        read += 1;
        let listed = entry.file_type();
        // The protocol carries paths as text, so no request could reach a folder whose name is
        // not UTF-8.
        let text_name = std::str::from_utf8(name).is_ok();
        // Only these can lead to a folder: the others need no `stat`.
        if text_name
            && matches!(
                listed,
                FileType::Directory | FileType::Symlink | FileType::Unknown
            )
        {
            let described = describe(folder, entry.file_name(), listed);
            if described.kind == EntryKind::Folder {
                folders.push(described);
            }
        }
    }
    truncated |= sort_and_cap(&mut folders);
    Ok((folders, truncated))
}

/// One entry, with what a symbolic link points to and a file's size. An entry that vanished since
/// the folder was read, or a link that leads nowhere, shows as `Other`.
#[cfg(unix)]
fn describe(folder: &File, name: &CStr, listed: FileType) -> DirEntry {
    let shown_name = OsStr::from_bytes(name.to_bytes())
        .to_string_lossy()
        .into_owned();
    let link = if listed == FileType::Symlink {
        EntryLink::SymbolicLink
    } else {
        EntryLink::Direct
    };
    if listed == FileType::Directory {
        return DirEntry {
            name: shown_name,
            kind: EntryKind::Folder,
            size: None,
            link,
            ignore: GitIgnore::Kept,
        };
    }
    // Follows a link, to say what it points to.
    let stat = rustix::fs::statat(folder, name, AtFlags::empty()).ok();
    let kind = stat.as_ref().map_or(EntryKind::Other, |stat| {
        match FileType::from_raw_mode(stat.st_mode) {
            FileType::Directory => EntryKind::Folder,
            FileType::RegularFile => EntryKind::File,
            FileType::Symlink
            | FileType::Fifo
            | FileType::Socket
            | FileType::CharacterDevice
            | FileType::BlockDevice
            | FileType::Unknown => EntryKind::Other,
        }
    });
    let size = stat
        .filter(|_| kind == EntryKind::File)
        .map(|stat| u64::try_from(stat.st_size).unwrap_or(0));
    DirEntry {
        name: shown_name,
        kind,
        size,
        link,
        ignore: GitIgnore::Kept,
    }
}

/// The files whose name holds `name`, whatever its case, within the search's limits. As the
/// lookup of a typed name, the files the agent touched come first, the most recent first, then
/// the agent's folder and the checkouts it worked in, as `git ls-files` lists them.
pub(crate) async fn find_files(
    folder: PathBuf,
    touched: Vec<PathBuf>,
    home: Option<PathBuf>,
    name: String,
) -> Result<Vec<PathBuf>, ReadFileError> {
    let needle = name.trim().to_lowercase();
    if needle.is_empty() {
        return Ok(Vec::new());
    }
    let deadline = Instant::now() + SEARCH_TIME;
    let agent_folder = folder.clone();
    let wanted = needle.clone();
    let (access, matches) = blocking::run(deadline, Scope::Folder(&folder), move || {
        let access = Access::new(&agent_folder, &touched, home.as_deref());
        let matches = touched_matches(&access, touched, &wanted);
        (access, matches)
    })
    .await?;
    let TouchedMatches {
        paths: mut found,
        resolved,
    } = matches;
    let room = read_file::MAX_MATCHES.saturating_sub(found.len());
    let holds_needle = |path: &Path| name_holds(path, &needle);
    let listed = read_file::search(&access, folder, holds_needle, resolved, deadline).await;
    found.extend(listed.into_iter().take(room));
    Ok(found)
}

/// The files the agent touched that [`find_files`] lists first.
#[derive(Debug, Default)]
struct TouchedMatches {
    /// As the agent named them, the most recent first.
    paths: Vec<PathBuf>,
    /// The same files without their symlinks, which the search of the checkouts leaves out.
    resolved: Vec<PathBuf>,
}

/// The files of `touched` whose name holds `needle`, which is in lower case, each once, until
/// [`read_file::MAX_MATCHES`]. Only the files `agent.read_file` would open count.
fn touched_matches(access: &Access, touched: Vec<PathBuf>, needle: &str) -> TouchedMatches {
    let mut matches = TouchedMatches::default();
    for path in touched {
        if matches.paths.len() >= read_file::MAX_MATCHES {
            break;
        }
        if !name_holds(&path, needle) || access.check_before_open(&path).is_err() {
            continue;
        }
        let Ok(resolved) = read_file::canonical(&path) else {
            continue;
        };
        // A link may lead to a file named `AUX`, which the path opens as the device.
        if access.check_before_open(&resolved).is_err()
            || !resolved.is_file()
            || matches.resolved.contains(&resolved)
        {
            continue;
        }
        matches.paths.push(path);
        matches.resolved.push(resolved);
    }
    matches
}

/// Whether the file name of `path` holds `needle`, which is in lower case.
fn name_holds(path: &Path, needle: &str) -> bool {
    path.file_name()
        .is_some_and(|file| file.to_string_lossy().to_lowercase().contains(needle))
}

/// The entries of the open folder `folder`, at `path`, its folders first, then the others, each
/// group by name.
#[cfg(windows)]
fn read_entries(folder: &File, path: &Path) -> Result<(Vec<DirEntry>, bool), ListDirError> {
    let mut entries: Vec<DirEntry> = Vec::new();
    let mut truncated = false;
    windows_files::read_entries(folder, |entry| {
        if entries.len() >= MAX_READ {
            truncated = true;
            return ControlFlow::Break(());
        }
        entries.push(describe(path, &entry));
        ControlFlow::Continue(())
    })
    .map_err(ListDirError::Io)?;
    truncated |= sort_and_cap(&mut entries);
    Ok((entries, truncated))
}

/// The folders of the open folder `folder`, at `path`, by name. Every entry read counts towards
/// [`MAX_READ`], so a folder of many files answers as quickly as for `agent.list_dir`.
#[cfg(windows)]
fn read_folders(folder: &File, path: &Path) -> Result<(Vec<DirEntry>, bool), ListDirError> {
    let mut folders: Vec<DirEntry> = Vec::new();
    let mut read: usize = 0;
    let mut truncated = false;
    windows_files::read_entries(folder, |entry| {
        if read >= MAX_READ {
            truncated = true;
            return ControlFlow::Break(());
        }
        read += 1;
        // The protocol carries paths as text, so no request could reach a folder whose name is
        // not valid UTF-16.
        let text_name = entry.name.to_str().is_some();
        // Only these can lead to a folder: the others need no look at their target.
        if text_name && (entry.is_folder() || entry.is_link()) {
            let described = describe(path, &entry);
            if described.kind == EntryKind::Folder {
                folders.push(described);
            }
        }
        ControlFlow::Continue(())
    })
    .map_err(ListDirError::Io)?;
    truncated |= sort_and_cap(&mut folders);
    Ok((folders, truncated))
}

/// One entry of the folder at `folder`, with what a link points to and a file's size. A link
/// that leads nowhere shows as `Other`.
#[cfg(windows)]
fn describe(folder: &Path, entry: &FolderEntry) -> DirEntry {
    let name = entry.name.to_string_lossy().into_owned();
    if !entry.is_link() {
        let kind = if entry.is_folder() {
            EntryKind::Folder
        } else {
            EntryKind::File
        };
        return DirEntry {
            name,
            kind,
            size: (kind == EntryKind::File).then_some(entry.size),
            link: EntryLink::Direct,
            ignore: GitIgnore::Kept,
        };
    }
    // Follows the link, to say what it points to.
    let metadata = std::fs::metadata(folder.join(&entry.name)).ok();
    let kind = match &metadata {
        Some(metadata) if metadata.is_dir() => EntryKind::Folder,
        Some(metadata) if metadata.is_file() => EntryKind::File,
        Some(_) | None => EntryKind::Other,
    };
    let size = metadata
        .filter(|_| kind == EntryKind::File)
        .map(|metadata| metadata.len());
    DirEntry {
        name,
        kind,
        size,
        link: EntryLink::SymbolicLink,
        ignore: GitIgnore::Kept,
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::os::unix::fs::symlink;
    use std::process::Command;

    use super::*;
    use crate::read_file::canonical;

    /// Writes `text` at `path`, creating its folders.
    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn names(listing: &DirListing) -> Vec<(&str, EntryKind, Option<u64>, EntryLink)> {
        listing
            .entries
            .iter()
            .map(|entry| (entry.name.as_str(), entry.kind, entry.size, entry.link))
            .collect()
    }

    /// The agent's folder beside a worktree it worked in, one it did not, and a loose file it
    /// read. The temporary folder stands for the home folder, so that a checkout above it never
    /// counts.
    struct Layout {
        temp: tempfile::TempDir,
        agent: PathBuf,
        feature: PathBuf,
        untouched: PathBuf,
        loose: PathBuf,
    }

    impl Layout {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let root = canonical(temp.path()).unwrap();
            let layout = Self {
                agent: root.join("app"),
                feature: root.join("app_feature"),
                untouched: root.join("app_other"),
                loose: root.join("notes"),
                temp,
            };
            write(&layout.agent.join("src/main.rs"), "fn main() {}\n");
            write(&layout.feature.join(".git"), "gitdir: /elsewhere\n");
            write(&layout.feature.join("src/app/touched.ts"), "touched\n");
            std::fs::create_dir_all(layout.untouched.join(".git")).unwrap();
            write(&layout.untouched.join("src/secret.ts"), "secret\n");
            write(&layout.loose.join("todo.txt"), "todo\n");
            layout
        }

        fn touched(&self) -> Vec<PathBuf> {
            vec![
                self.feature.join("src/app/touched.ts"),
                self.loose.join("todo.txt"),
            ]
        }

        fn home(&self) -> PathBuf {
            canonical(self.temp.path()).unwrap()
        }

        /// The listing without the marks git gives.
        fn list(&self, path: &Path) -> Result<DirListing, ListDirError> {
            read_listing(&self.agent, &self.touched(), Some(&self.home()), path)
                .map(|(listing, _)| listing)
        }

        async fn list_marked(&self, path: &str) -> DirListing {
            list(
                self.agent.clone(),
                self.touched(),
                Some(self.home()),
                PathBuf::from(path),
            )
            .await
            .unwrap()
        }

        /// Makes the agent's folder a git checkout.
        fn init_git(&self) {
            self.git(&["init", "-q"]);
        }

        fn git(&self, args: &[&str]) {
            let status = Command::new("git")
                .args(args)
                .current_dir(&self.agent)
                .status()
                .expect("the git tests need git");
            assert!(status.success(), "git {args:?}");
        }
    }

    fn ignored(listing: &DirListing) -> Vec<&str> {
        listing
            .entries
            .iter()
            .filter(|entry| entry.ignore == GitIgnore::Ignored)
            .map(|entry| entry.name.as_str())
            .collect()
    }

    #[cfg(unix)]
    #[test]
    fn lists_folders_first_then_the_rest_by_name() {
        let layout = Layout::new();
        let src = layout.agent.join("src");
        write(&src.join("b.txt"), "bee");
        write(&src.join("A.md"), "# A\n");
        std::fs::create_dir(src.join("tests")).unwrap();
        symlink(src.join("tests"), src.join("linked")).unwrap();
        symlink(src.join("gone"), src.join("broken")).unwrap();

        let listing = layout.list(Path::new("src")).unwrap();

        assert_eq!(listing.path, layout.agent.join("src"));
        assert_eq!(listing.completeness, Completeness::Complete);
        assert_eq!(
            names(&listing),
            [
                ("linked", EntryKind::Folder, None, EntryLink::SymbolicLink),
                ("tests", EntryKind::Folder, None, EntryLink::Direct),
                ("A.md", EntryKind::File, Some(4), EntryLink::Direct),
                ("b.txt", EntryKind::File, Some(3), EntryLink::Direct),
                ("broken", EntryKind::Other, None, EntryLink::SymbolicLink),
                ("main.rs", EntryKind::File, Some(13), EntryLink::Direct),
            ]
        );
    }

    #[test]
    fn lists_any_folder_but_not_up_from_one() {
        let layout = Layout::new();

        let feature = layout.list(&layout.feature.join("src")).unwrap();
        let untouched = layout.list(&layout.untouched).unwrap();
        let above = layout.list(layout.agent.parent().unwrap()).unwrap();

        assert_eq!(
            names(&feature),
            [("app", EntryKind::Folder, None, EntryLink::Direct)]
        );
        assert_eq!(
            names(&untouched),
            [
                (".git", EntryKind::Folder, None, EntryLink::Direct),
                ("src", EntryKind::Folder, None, EntryLink::Direct),
            ]
        );
        assert_eq!(above.entries.len(), 4, "{above:?}");
        let up = layout.list(Path::new("src/.."));
        assert!(matches!(up, Err(ListDirError::GoesUp)), "{up:?}");
        let missing = layout.list(Path::new("gone")).unwrap_err();
        assert_eq!(missing.to_error_body().code, ErrorCode::NotFound);
        assert_eq!(
            missing.to_string(),
            format!("{} does not exist", layout.agent.join("gone").display())
        );
        assert!(matches!(
            layout.list(Path::new("src/main.rs")),
            Err(ListDirError::NotAFolder(_))
        ));
    }

    /// An agent stays in the list when its worktree is removed.
    #[test]
    fn a_folder_elsewhere_lists_when_the_agents_folder_is_gone() {
        let layout = Layout::new();
        std::fs::remove_dir_all(&layout.agent).unwrap();

        let listing = layout.list(&layout.loose).unwrap();

        assert_eq!(
            names(&listing),
            [("todo.txt", EntryKind::File, Some(5), EntryLink::Direct)]
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_folder_lists_its_target() {
        let layout = Layout::new();
        symlink(&layout.untouched, layout.agent.join("elsewhere")).unwrap();

        let through_link = layout.list(Path::new("elsewhere/src")).unwrap();

        assert_eq!(through_link.path, layout.agent.join("elsewhere/src"));
        assert_eq!(
            names(&through_link),
            [("secret.ts", EntryKind::File, Some(7), EntryLink::Direct)]
        );
    }

    #[test]
    fn a_large_folder_is_cut_at_the_cap() {
        let layout = Layout::new();
        let many = layout.agent.join("many");
        std::fs::create_dir(&many).unwrap();
        for index in 0..MAX_ENTRIES + 5 {
            std::fs::write(many.join(format!("file-{index:05}.txt")), "").unwrap();
        }

        let listing = layout.list(Path::new("many")).unwrap();

        assert_eq!(listing.entries.len(), MAX_ENTRIES);
        assert_eq!(listing.completeness, Completeness::Truncated);
        assert_eq!(
            listing.entries.first().map(|entry| entry.name.as_str()),
            Some("file-00000.txt")
        );
    }

    #[cfg(unix)]
    #[test]
    fn lists_the_folders_alone_hidden_ones_included_by_name() {
        let temp = tempfile::tempdir().unwrap();
        let root = canonical(temp.path()).unwrap();
        for folder in ["beta", "Alpha/inner", ".config"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        write(&root.join("notes.txt"), "notes");
        write(&root.join("elsewhere/target/README.md"), "# Target\n");
        symlink(root.join("elsewhere/target"), root.join("linked")).unwrap();
        symlink(root.join("notes.txt"), root.join("file_link")).unwrap();
        symlink(root.join("gone"), root.join("broken")).unwrap();

        let listing = list_folders(&root).unwrap();

        assert_eq!(listing.path, root);
        assert_eq!(listing.completeness, Completeness::Complete);
        assert_eq!(
            names(&listing),
            [
                (".config", EntryKind::Folder, None, EntryLink::Direct),
                ("Alpha", EntryKind::Folder, None, EntryLink::Direct),
                ("beta", EntryKind::Folder, None, EntryLink::Direct),
                ("elsewhere", EntryKind::Folder, None, EntryLink::Direct),
                ("linked", EntryKind::Folder, None, EntryLink::SymbolicLink),
            ]
        );
        let through_link = list_folders(&root.join("linked")).unwrap();
        assert!(through_link.entries.is_empty(), "{through_link:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_whose_name_is_not_utf8_is_left_out_of_the_folders() {
        let temp = tempfile::tempdir().unwrap();
        let root = canonical(temp.path()).unwrap();
        std::fs::create_dir(root.join(OsStr::from_bytes(b"caf\xe9"))).unwrap();
        std::fs::create_dir(root.join("cafe")).unwrap();

        let listing = list_folders(&root).unwrap();

        assert_eq!(
            names(&listing),
            [("cafe", EntryKind::Folder, None, EntryLink::Direct)]
        );
    }

    #[test]
    fn a_folder_listing_refuses_a_relative_path_and_says_what_is_missing() {
        let temp = tempfile::tempdir().unwrap();
        let root = canonical(temp.path()).unwrap();
        write(&root.join("notes.txt"), "notes");

        for relative in ["projects", "~/projects", "~"] {
            let refused = list_folders(Path::new(relative)).unwrap_err();
            assert!(
                matches!(refused, ListDirError::NotAbsolute(_)),
                "{relative}: {refused:?}"
            );
            assert_eq!(refused.to_error_body().code, ErrorCode::InvalidRequest);
        }
        assert_eq!(
            list_folders(Path::new("~/projects"))
                .unwrap_err()
                .to_string(),
            "the folder ~/projects is not absolute"
        );
        let missing = list_folders(&root.join("gone")).unwrap_err();
        assert_eq!(missing.to_error_body().code, ErrorCode::NotFound);
        assert!(matches!(
            list_folders(&root.join("notes.txt")),
            Err(ListDirError::NotAFolder(_))
        ));
    }

    #[test]
    fn a_folder_listing_sends_at_most_the_cap() {
        let temp = tempfile::tempdir().unwrap();
        let root = canonical(temp.path()).unwrap();
        for index in 0..MAX_ENTRIES + 5 {
            std::fs::create_dir(root.join(format!("folder-{index:05}"))).unwrap();
        }

        let listing = list_folders(&root).unwrap();

        assert_eq!(listing.entries.len(), MAX_ENTRIES);
        assert_eq!(listing.completeness, Completeness::Truncated);
        assert_eq!(
            listing.entries.first().map(|entry| entry.name.as_str()),
            Some("folder-00000")
        );
    }

    /// The files count towards the entries read, though none is sent.
    #[test]
    fn a_folder_listing_reads_at_most_the_cap() {
        let temp = tempfile::tempdir().unwrap();
        let root = canonical(temp.path()).unwrap();
        for index in 0..MAX_READ + 5 {
            std::fs::write(root.join(format!("file-{index:05}.txt")), "").unwrap();
        }

        let listing = list_folders(&root).unwrap();

        assert!(listing.entries.is_empty());
        assert_eq!(listing.completeness, Completeness::Truncated);
    }

    #[tokio::test]
    async fn marks_the_entries_the_checkout_ignores_and_its_git_folder() {
        let layout = Layout::new();
        layout.init_git();
        write(&layout.agent.join(".gitignore"), "target/\n*.log\n");
        write(&layout.agent.join("target/debug/app"), "");
        write(&layout.agent.join("debug.log"), "");
        write(&layout.agent.join("tracked.log"), "");
        write(&layout.agent.join("src/notes.log"), "");
        layout.git(&["add", "-f", "tracked.log"]);

        let top = layout.list_marked("").await;
        let src = layout.list_marked("src").await;
        let target = layout.list_marked("target").await;

        assert_eq!(ignored(&top), [".git", "target", "debug.log"]);
        assert_eq!(ignored(&src), ["notes.log"]);
        assert_eq!(ignored(&target), ["debug"]);
        // Git refuses to work inside the `.git` folder: the listing still answers.
        let git_folder = layout.list_marked(".git").await;
        assert!(!git_folder.entries.is_empty());
        assert!(ignored(&git_folder).is_empty(), "{git_folder:?}");
    }

    #[tokio::test]
    async fn outside_a_checkout_every_entry_is_kept() {
        let layout = Layout::new();
        write(&layout.agent.join("debug.log"), "");

        let listing = layout.list_marked("").await;

        assert_eq!(listing.entries.len(), 2, "{listing:?}");
        assert!(ignored(&listing).is_empty(), "{listing:?}");
    }

    /// A name git would read as pathspec magic, or as a folder-only pattern through a link, is
    /// checked as the plain name it is, and the other names are still marked.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_name_like_a_pathspec_or_a_link_is_checked_as_a_name() {
        let layout = Layout::new();
        layout.init_git();
        write(&layout.agent.join(".gitignore"), "build/\n*.log\n");
        write(&layout.agent.join(":!notes.txt"), "");
        write(&layout.agent.join(":(top)debug.log"), "");
        write(&layout.agent.join("debug.log"), "");
        symlink(layout.agent.join("src"), layout.agent.join("build")).unwrap();

        let listing = layout.list_marked("").await;

        assert_eq!(ignored(&listing), [".git", ":(top)debug.log", "debug.log"]);
    }

    #[tokio::test]
    async fn finds_files_by_a_part_of_their_name_whatever_its_case() {
        let layout = Layout::new();
        layout.init_git();
        write(&layout.agent.join("src/lexer.rs"), "");
        write(&layout.agent.join("tests/Lexer_cases.rs"), "");
        write(&layout.agent.join("docs/notes.md"), "");
        let home = Some(canonical(layout.temp.path()).unwrap());
        let find = |name: &str| {
            find_files(
                layout.agent.clone(),
                Vec::new(),
                home.clone(),
                name.to_owned(),
            )
        };

        let mut found = find("LEXER").await.unwrap();
        found.sort();

        assert_eq!(
            found,
            [
                layout.agent.join("src/lexer.rs"),
                layout.agent.join("tests/Lexer_cases.rs"),
            ]
        );
        assert!(find("  ").await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn finds_the_files_the_agent_touched_first_as_the_lookup_of_a_name_does() {
        let layout = Layout::new();
        layout.init_git();
        write(&layout.agent.join("src/state_design.rs"), "");
        let notes = canonical(layout.temp.path()).unwrap().join("notes");
        write(&notes.join("shared-state-design.md"), "# Notes\n");
        write(&notes.join("other.md"), "");
        let gone = notes.join("old-state-design.md");
        let touched = vec![
            notes.join("shared-state-design.md"),
            gone,
            notes.join("other.md"),
            layout.agent.join("src/state_design.rs"),
        ];
        let home = Some(canonical(layout.temp.path()).unwrap());

        let found = find_files(layout.agent.clone(), touched, home, "STATE".to_owned())
            .await
            .unwrap();

        assert_eq!(
            found,
            [
                notes.join("shared-state-design.md"),
                layout.agent.join("src/state_design.rs"),
            ]
        );
    }

    /// The agent's folder through a symbolic link to it.
    #[cfg(unix)]
    fn other_spelling(layout: &Layout) -> PathBuf {
        let link = layout.home().join("linked_app");
        symlink(&layout.agent, &link).unwrap();
        link
    }

    /// The agent's folder in upper case.
    #[cfg(windows)]
    fn other_spelling(layout: &Layout) -> PathBuf {
        layout.home().join("APP")
    }

    #[tokio::test]
    async fn a_touched_file_that_git_lists_under_another_path_is_found_once() {
        let layout = Layout::new();
        layout.init_git();
        write(&layout.agent.join("src/state_design.rs"), "");
        let touched = vec![other_spelling(&layout).join("src/state_design.rs")];

        let found = find_files(
            layout.agent.clone(),
            touched.clone(),
            Some(layout.home()),
            "state".to_owned(),
        )
        .await
        .unwrap();

        assert_eq!(found, touched);
    }

    /// A device path opens the file it names, but no request takes it.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_touched_file_named_by_a_device_path_is_not_found() {
        let layout = Layout::new();
        let notes = layout.home().join("notes");
        write(&notes.join("state.md"), "");
        let device = PathBuf::from(format!(r"\\.\{}", notes.join("state.md").display()));
        assert!(device.is_file(), "{device:?} names no file");

        let found = find_files(
            layout.agent.clone(),
            vec![device],
            Some(layout.home()),
            "state".to_owned(),
        )
        .await
        .unwrap();

        assert!(found.is_empty(), "{found:?}");
    }

    #[cfg(windows)]
    #[test]
    fn lists_folders_first_then_the_rest_by_name_on_windows() {
        let layout = Layout::new();
        let src = layout.agent.join("src");
        write(&src.join("b.txt"), "bee");
        write(&src.join("A.md"), "# A\n");
        std::fs::create_dir(src.join("tests")).unwrap();

        let listing = layout.list(Path::new("SRC")).unwrap();
        let through_slash = layout.list(Path::new("src/tests")).unwrap();

        assert_eq!(listing.path, layout.agent.join("SRC"));
        assert_eq!(listing.completeness, Completeness::Complete);
        assert_eq!(
            names(&listing),
            [
                ("tests", EntryKind::Folder, None, EntryLink::Direct),
                ("A.md", EntryKind::File, Some(4), EntryLink::Direct),
                ("b.txt", EntryKind::File, Some(3), EntryLink::Direct),
                ("main.rs", EntryKind::File, Some(13), EntryLink::Direct),
            ]
        );
        assert!(through_slash.entries.is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn a_device_or_a_share_is_no_folder_of_the_agent() {
        let layout = Layout::new();

        for path in [
            r"\\attacker.invalid\share",
            r"\\?\UNC\attacker.invalid\share",
            r"\\.\pipe",
        ] {
            let refused = layout.list(Path::new(path));
            assert!(
                matches!(refused, Err(ListDirError::Access(ReadFileError::Share))),
                "{path}: {refused:?}"
            );
        }
        assert!(matches!(
            layout.list(Path::new("nul")),
            Err(ListDirError::NotAFolder(_))
        ));
    }

    /// Only a verbatim path makes a folder named `CON`. Its plain path opens the device.
    #[cfg(windows)]
    #[test]
    fn a_link_to_a_folder_with_a_device_name_is_no_folder() {
        let layout = Layout::new();
        let device = PathBuf::from(format!(r"\\?\{}\con", layout.agent.display()));
        std::fs::create_dir(&device).unwrap();
        std::os::windows::fs::symlink_dir(&device, layout.agent.join("console")).unwrap();
        if std::fs::symlink_metadata(layout.agent.join("console")).is_err() {
            // Wine makes the link but cannot read it.
            eprintln!("skipped: the symbolic link cannot be read back");
            return;
        }

        let listing = layout.list(Path::new("console"));

        assert!(
            matches!(listing, Err(ListDirError::NotAFolder(_))),
            "{listing:?}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn the_folders_list_leaves_out_files_devices_and_names_that_are_not_text() {
        use std::ffi::OsString;
        use std::os::windows::ffi::OsStringExt;

        let temp = tempfile::tempdir().unwrap();
        let root = canonical(temp.path()).unwrap();
        for folder in ["beta", "Alpha/inner", ".config"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        write(&root.join("notes.txt"), "notes");
        // A lone surrogate: a name Windows keeps that is not text.
        let broken = OsString::from_wide(&[0x63, 0xd800]);
        let made_broken = std::fs::create_dir(root.join(&broken)).is_ok();

        let listing = list_folders(&root).unwrap();

        assert_eq!(
            names(&listing),
            [
                (".config", EntryKind::Folder, None, EntryLink::Direct),
                ("Alpha", EntryKind::Folder, None, EntryLink::Direct),
                ("beta", EntryKind::Folder, None, EntryLink::Direct),
            ],
            "a name that is not text was made: {made_broken}"
        );
        for device in [r"\\.\pipe", r"\\?\GLOBALROOT\Device", r"C:\nul"] {
            assert!(
                matches!(
                    list_folders(Path::new(device)),
                    Err(ListDirError::NotAFolder(_))
                ),
                "{device}"
            );
        }
    }
}
