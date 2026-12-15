//! Files of the app's own folder, which no other user may read.

use std::ffi::OsString;
use std::fs::{DirBuilder, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

const TEMPORARY_SUFFIX: &str = ".tmp";

/// Makes `folder`, and the ones above it, with mode 700 where modes exist. A folder that exists
/// keeps its mode: `--data` may name one of the user's.
pub fn create_folder(folder: &Path) -> io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;

        builder.mode(0o700);
    }
    builder.create(folder)
}

/// Replaces `path` whole, with mode 600 where modes exist: a reader or a crash finds the old
/// content or the new one, never a part.
pub fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;

    let temporary = temporary_path(path);
    // A file a crash left may have another mode, which opening it would keep.
    match std::fs::remove_file(&temporary) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        Ok(()) | Err(_) => {}
    }
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;

        options.mode(0o600);
    }
    let mut file = options.open(&temporary)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&temporary, path)?;
    sync_folder(path)
}

/// The rename is durable once the folder is synced. A folder opens as a file on Unix only.
#[cfg(unix)]
fn sync_folder(path: &Path) -> io::Result<()> {
    use std::fs::File;

    match path.parent() {
        Some(folder) => File::open(folder)?.sync_all(),
        None => Ok(()),
    }
}

#[cfg(not(unix))]
fn sync_folder(_path: &Path) -> io::Result<()> {
    Ok(())
}

fn temporary_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().map(OsString::from).unwrap_or_default();
    name.push(TEMPORARY_SUFFIX);
    path.with_file_name(name)
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use std::fs::Permissions;
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn the_folder_and_its_files_are_the_users_alone() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("above").join("app");
        let file = folder.join("servers.json");

        create_folder(&folder).unwrap();
        replace(&file, b"first").unwrap();
        replace(&file, b"second").unwrap();

        assert_eq!(mode(&folder), 0o700);
        assert_eq!(mode(&file), 0o600);
        assert_eq!(std::fs::read(&file).unwrap(), b"second");
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
    }

    #[test]
    fn a_temporary_file_a_crash_left_does_not_lend_its_mode() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("key");
        let left = temporary_path(&file);
        std::fs::write(&left, b"old").unwrap();
        std::fs::set_permissions(&left, Permissions::from_mode(0o644)).unwrap();

        replace(&file, b"new").unwrap();

        assert_eq!(mode(&file), 0o600);
        assert_eq!(std::fs::read(&file).unwrap(), b"new");
    }
}
