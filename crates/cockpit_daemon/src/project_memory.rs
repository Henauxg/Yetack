//! A project's memory: the notes Claude Code keeps in `<claude folder>/projects/<project>/memory`.
//! All the folders and worktrees of a git repository share its main checkout's.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

use crate::session_copy::{CopyTicket, SessionPlace};
use crate::{read_file, repository, sessions, store};

const MEMORY_FOLDER: &str = "memory";
/// The most notes copied, and the most bytes of one: a note is a short text.
const MAX_NOTES: usize = 1000;
const MAX_NOTE_BYTES: u64 = 4 * 1024 * 1024;

/// The memory's folder for `place`, whether or not it exists. `None` for a path too long for
/// Claude Code's project folder.
pub(crate) fn folder(place: &SessionPlace) -> Option<PathBuf> {
    let project = repository::main_checkout(&place.folder).unwrap_or_else(|| place.folder.clone());
    Some(
        place
            .claude_folder
            .join(sessions::PROJECTS_FOLDER)
            .join(sessions::project_name(&project)?)
            .join(MEMORY_FOLDER),
    )
}

/// Copies the notes of `from`'s memory that `to`'s lacks. A note there stays as it is.
pub(crate) fn copy(from: &SessionPlace, to: &SessionPlace, ticket: &CopyTicket) -> io::Result<()> {
    match folder(from) {
        Some(source) => add_notes(&source, to, ticket),
        None => Ok(()),
    }
}

/// Copies the notes of the folder `source` that `to`'s memory lacks. A copy its caller gave up
/// adds no more of them.
pub(crate) fn add_notes(source: &Path, to: &SessionPlace, ticket: &CopyTicket) -> io::Result<()> {
    let Some(target) = folder(to).filter(|target| target != source) else {
        return Ok(());
    };
    match std::fs::read_dir(source) {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    }
    std::fs::create_dir_all(&target)?;
    let mut left = MAX_NOTES;
    let mut folders = vec![(source.to_owned(), target)];
    while let Some((from, to)) = folders.pop() {
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            ticket.check().map_err(io::Error::other)?;
            if left == 0 {
                return Ok(());
            }
            left -= 1;
            // A link could lead out of the folder.
            let kind = entry.file_type()?;
            let there = to.join(entry.file_name());
            if kind.is_dir() && has_folder(&there)? {
                folders.push((entry.path(), there));
            } else if kind.is_file() {
                copy_note(&entry.path(), &there)?;
            }
        }
    }
    Ok(())
}

/// Makes the folder `path` when nothing is there. False when something else is, such as a link.
fn has_folder(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(metadata) => Ok(metadata.is_dir()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            std::fs::create_dir(path)?;
            Ok(true)
        }
        Err(error) => Err(error),
    }
}

fn copy_note(from: &Path, to: &Path) -> io::Result<()> {
    use std::io::Read;

    let file = read_file::open_to_read(from)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_NOTE_BYTES {
        return Ok(());
    }
    let mut note = Vec::new();
    file.take(MAX_NOTE_BYTES).read_to_end(&mut note)?;
    let created: File = match store::owner_only().create_new(true).write(true).open(to) {
        Ok(created) => created,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Ok(()),
        Err(error) => return Err(error),
    };
    write_note(created, &note, to)
}

/// Writes the new file at `path`. Half a note would stay for good, since a note already there is
/// kept: after a failure the file goes.
fn write_note(mut created: File, note: &[u8], path: &Path) -> io::Result<()> {
    use std::io::Write;

    created.write_all(note).inspect_err(|_| {
        let _ = std::fs::remove_file(path);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(root: &Path, account: &str, folder: &Path) -> SessionPlace {
        SessionPlace {
            claude_folder: root.join(account),
            folder: folder.to_owned(),
        }
    }

    #[test]
    fn notes_copy_and_a_note_already_there_stays() {
        let temp = tempfile::tempdir().unwrap();
        let work = temp.path().join("shop");
        std::fs::create_dir_all(&work).unwrap();
        let from = place(temp.path(), "first", &work);
        let to = place(temp.path(), "second", &work);
        let (source, target) = (folder(&from).unwrap(), folder(&to).unwrap());
        std::fs::create_dir_all(&source).unwrap();
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(source.join("style.md"), "from").unwrap();
        std::fs::write(source.join("new.md"), "new").unwrap();
        std::fs::write(target.join("style.md"), "kept").unwrap();

        copy(&from, &to, &CopyTicket::default()).unwrap();

        assert_eq!(
            std::fs::read_to_string(target.join("style.md")).unwrap(),
            "kept"
        );
        assert_eq!(
            std::fs::read_to_string(target.join("new.md")).unwrap(),
            "new"
        );
    }

    #[test]
    fn a_worktree_and_a_subfolder_share_the_main_checkouts_memory() {
        let temp = tempfile::tempdir().unwrap();
        let main = temp.path().join("shop");
        let worktree = temp.path().join("shop_fix");
        let git = main.join(".git/worktrees/shop_fix");
        std::fs::create_dir_all(&git).unwrap();
        std::fs::create_dir_all(main.join("src")).unwrap();
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::write(git.join("commondir"), "../..\n").unwrap();
        std::fs::write(
            worktree.join(".git"),
            format!("gitdir: {}\n", git.display()),
        )
        .unwrap();

        let of = |path: &Path| folder(&place(temp.path(), "first", path));

        assert_eq!(of(&worktree), of(&main));
        assert_eq!(of(&main.join("src")), of(&main));
    }

    #[test]
    fn a_project_without_a_memory_copies_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let from = place(temp.path(), "first", temp.path());
        let to = place(temp.path(), "second", temp.path());

        copy(&from, &to, &CopyTicket::default()).unwrap();

        assert!(!folder(&to).unwrap().exists());
    }

    #[test]
    fn a_copy_given_up_adds_no_note() {
        let temp = tempfile::tempdir().unwrap();
        let from = place(temp.path(), "first", temp.path());
        let to = place(temp.path(), "second", temp.path());
        let source = folder(&from).unwrap();
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(source.join("style.md"), "from").unwrap();
        let ticket = CopyTicket::default();
        assert!(ticket.abandon());

        assert!(copy(&from, &to, &ticket).is_err());

        assert!(!folder(&to).unwrap().join("style.md").exists());
    }

    /// The disk is full.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_note_that_cannot_be_written_whole_is_not_left() {
        use std::fs::OpenOptions;

        let temp = tempfile::tempdir().unwrap();
        let note = temp.path().join("style.md");
        std::fs::write(&note, "").unwrap();
        let full = OpenOptions::new().write(true).open("/dev/full").unwrap();

        assert!(write_note(full, b"from", &note).is_err());

        assert!(!note.exists());
    }

    #[cfg(unix)]
    #[test]
    fn the_notes_of_the_folders_in_a_memory_copy_and_links_do_not() {
        let temp = tempfile::tempdir().unwrap();
        let from = place(temp.path(), "first", temp.path());
        let to = place(temp.path(), "second", temp.path());
        let (source, target) = (folder(&from).unwrap(), folder(&to).unwrap());
        let outside = temp.path().join("outside");
        for made in [source.join("team"), source.join("linked"), target.clone()] {
            std::fs::create_dir_all(made).unwrap();
        }
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(source.join("team/style.md"), "from").unwrap();
        std::fs::write(source.join("linked/note.md"), "from").unwrap();
        std::os::unix::fs::symlink(&outside, target.join("linked")).unwrap();

        copy(&from, &to, &CopyTicket::default()).unwrap();

        let copied = std::fs::read_to_string(target.join("team/style.md"));
        assert_eq!(copied.unwrap(), "from");
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
    }
}
