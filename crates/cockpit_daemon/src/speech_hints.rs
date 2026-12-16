//! `agent.speech_hints`: the hints file nearest to an agent's folder, for dictation.
//!
//! The file comes from the project, which anyone who pushed to it wrote, so the daemon reads it as
//! hostile input:
//! - It looks from the agent's folder up to the top folder of its git checkout, or in the agent's
//!   folder alone without one, as [`read_file::checkout_holding`] finds it. A file higher up, as in
//!   the home folder, never counts. On Unix a checkout whose folder or `.git` another account
//!   owns does not count, as git refuses such a repository: on a shared machine anyone could make
//!   a folder above the agent's, such as `/tmp`, look like one.
//! - It skips a `.yetack` that is not a folder and a file that is not a regular file, a symbolic
//!   link at either place included, so that a link in the repository cannot lead to another file
//!   of the user's. The opens do not follow a link at either place, so a link swapped in after the
//!   checks is refused. On Windows `.yetack` stays open until the file is, so that it cannot be
//!   renamed and replaced by a link meanwhile.
//! - It opens the file without waiting, so that a FIFO swapped in cannot hold the thread, and
//!   reads it only once the open file is a regular one.
//! - It reads at most [`MAX_SPEECH_HINTS_BYTES`], within [`READ_TIME`], as UTF-16 after a UTF-16
//!   byte order mark, as Windows PowerShell 5.1 writes by default, else as UTF-8, and replaces
//!   what does not decode.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use cockpit_protocol::{
    MAX_SPEECH_HINTS_BYTES, SPEECH_HINTS_FILE, SPEECH_HINTS_FOLDER, SpeechHintsFile,
};
use tokio::time::Instant;

use crate::blocking::{self, Scope};
use crate::read_file::{self, Access, ReadFileError};
#[cfg(windows)]
use crate::windows_files;

/// How long the search and the read may take.
const READ_TIME: Duration = Duration::from_secs(10);

/// What `agent.speech_hints` answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Found {
    pub(crate) file: Option<SpeechHintsFile>,
    /// Where the search stops: the top folder of the agent's checkout, or the agent's folder.
    pub(crate) folder: PathBuf,
}

/// The hints file nearest to `folder`, the agent's folder. `home` is the home folder, which no
/// checkout of the agent's may hold.
pub(crate) async fn find(folder: PathBuf, home: Option<PathBuf>) -> Result<Found, ReadFileError> {
    let agent_folder = folder.clone();
    let reading = blocking::run(
        Instant::now() + READ_TIME,
        Scope::Folder(&folder),
        move || nearest(&agent_folder, home.as_deref()),
    );
    reading.await?
}

/// [`find`] on this thread.
fn nearest(folder: &Path, home: Option<&Path>) -> Result<Found, ReadFileError> {
    // The agent stays when its worktree is removed: the folders above it are still searched.
    let folder = read_file::canonical(folder).unwrap_or_else(|_| folder.to_owned());
    let home = home.map(|home| read_file::canonical(home).unwrap_or_else(|_| home.to_owned()));
    // The folder counts too: a hard link can make the `.git` in `/tmp` a file of the user's.
    let top = read_file::checkout_holding(&folder, home.as_deref())
        .filter(|top| {
            owned_by_this_user(top) && owned_by_this_user(&top.join(read_file::GIT_ENTRY))
        })
        .unwrap_or_else(|| folder.clone());
    let access = Access::new(&folder, &[], home.as_deref());
    for searched in folder.ancestors() {
        if let Some(file) = read_in(&access, searched)? {
            return Ok(Found {
                file: Some(file),
                folder: top,
            });
        }
        if searched == top {
            break;
        }
    }
    Ok(Found {
        file: None,
        folder: top,
    })
}

/// The hints file of `folder`. `None` unless `.yetack` is a folder there and the file a regular
/// file in it.
fn read_in(access: &Access, folder: &Path) -> Result<Option<SpeechHintsFile>, ReadFileError> {
    let hints_folder = folder.join(SPEECH_HINTS_FOLDER);
    let path = hints_folder.join(SPEECH_HINTS_FILE);
    access.check_before_open(&path)?;
    let is_folder = hints_folder
        .symlink_metadata()
        .is_ok_and(|metadata| metadata.is_dir());
    if !is_folder
        || !path
            .symlink_metadata()
            .is_ok_and(|metadata| metadata.is_file())
    {
        return Ok(None);
    }
    let file = open(&hints_folder).map_err(ReadFileError::Io)?;
    let metadata = file.metadata().map_err(ReadFileError::Io)?;
    if !metadata.is_file() {
        return Err(ReadFileError::NotAFile);
    }
    let text = read_text(file).map_err(ReadFileError::Io)?;
    Ok(Some(SpeechHintsFile { path, text }))
}

/// Opens the hints file of `hints_folder` without waiting, and through no symbolic link.
#[cfg(unix)]
fn open(hints_folder: &Path) -> io::Result<File> {
    use rustix::fs::{Mode, OFlags};

    let folder_flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let folder = rustix::fs::open(hints_folder, folder_flags, Mode::empty())?;
    let file_flags =
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let file = rustix::fs::openat(&folder, SPEECH_HINTS_FILE, file_flags, Mode::empty())?;
    Ok(File::from(file))
}

/// Opens the hints file of `hints_folder`, through no link at either name.
/// [`Access::check_before_open`] refused a device path first.
#[cfg(windows)]
fn open(hints_folder: &Path) -> io::Result<File> {
    // Held until the file is open, so that no link takes the folder's place.
    let folder = windows_files::open_folder_held(hints_folder)?;
    if !folder.metadata()?.is_dir() {
        return Err(io::Error::from(io::ErrorKind::NotADirectory));
    }
    windows_files::open_unfollowed(&hints_folder.join(SPEECH_HINTS_FILE))
}

/// At most [`MAX_SPEECH_HINTS_BYTES`] of `file`, as text. A longer file is cut there, then after
/// its last newline, so that no line comes cut.
fn read_text(file: File) -> io::Result<String> {
    use std::io::Read;

    let limit = u64::try_from(MAX_SPEECH_HINTS_BYTES).unwrap_or(u64::MAX);
    let mut bytes = Vec::new();
    file.take(limit.saturating_add(1)).read_to_end(&mut bytes)?;
    let cut = bytes.len() > MAX_SPEECH_HINTS_BYTES;
    bytes.truncate(MAX_SPEECH_HINTS_BYTES);
    let mut text = decode(&bytes);
    if cut {
        let kept = text.rfind('\n').map_or(0, |newline| newline + 1);
        text.truncate(kept);
    }
    Ok(text)
}

/// The file's text: UTF-16 after a UTF-16 byte order mark, else UTF-8. What does not decode is
/// replaced, and an odd last byte of UTF-16 is dropped.
fn decode(bytes: &[u8]) -> String {
    let utf16 = |rest: &[u8], big_endian: bool| -> String {
        let (pairs, _odd): (&[[u8; 2]], &[u8]) = rest.as_chunks();
        let units = pairs.iter().map(|&pair| {
            if big_endian {
                u16::from_be_bytes(pair)
            } else {
                u16::from_le_bytes(pair)
            }
        });
        char::decode_utf16(units)
            .map(|unit| unit.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect()
    };
    match bytes {
        [0xff, 0xfe, rest @ ..] => utf16(rest, false),
        [0xfe, 0xff, rest @ ..] => utf16(rest, true),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// Whether the daemon's own account owns `path`, which is not followed.
#[cfg(unix)]
fn owned_by_this_user(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;

    std::fs::symlink_metadata(path)
        .is_ok_and(|metadata| metadata.uid() == rustix::process::geteuid().as_raw())
}

/// Windows has no folder that every account shares above the agents' folders, as `/tmp`.
#[cfg(not(unix))]
fn owned_by_this_user(_: &Path) -> bool {
    true
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::os::unix::fs::symlink;

    #[cfg(unix)]
    use rustix::fs::Mode;

    use super::*;

    /// Writes `text` at `path`, creating its folders.
    fn write(path: &Path, text: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn hints_path(folder: &Path) -> PathBuf {
        folder.join(SPEECH_HINTS_FOLDER).join(SPEECH_HINTS_FILE)
    }

    /// A temporary folder, which stands for the home folder so that a checkout above it, as when
    /// the system's temporary folder sits in one, never counts.
    struct Home {
        _temp: tempfile::TempDir,
        path: PathBuf,
    }

    impl Home {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let path = read_file::canonical(temp.path()).unwrap();
            Self { _temp: temp, path }
        }

        /// A git checkout named `name` in the home folder.
        fn checkout(&self, name: &str) -> PathBuf {
            let checkout = self.path.join(name);
            std::fs::create_dir_all(checkout.join(read_file::GIT_ENTRY)).unwrap();
            checkout
        }

        fn nearest(&self, folder: &Path) -> Found {
            nearest(folder, Some(&self.path)).unwrap()
        }
    }

    fn found(path: PathBuf, text: &str, folder: &Path) -> Found {
        Found {
            file: Some(SpeechHintsFile {
                path,
                text: text.to_owned(),
            }),
            folder: folder.to_owned(),
        }
    }

    #[test]
    fn the_file_nearest_to_the_agents_folder_wins() {
        let home = Home::new();
        let shop = home.checkout("shop");
        let cart = shop.join("cart");
        let agent = cart.join("src");
        std::fs::create_dir_all(&agent).unwrap();
        write(&hints_path(&shop), b"shop_name\n");
        write(&hints_path(&cart), b"cart_name\n");

        assert_eq!(
            home.nearest(&agent),
            found(hints_path(&cart), "cart_name\n", &shop)
        );
        assert_eq!(
            home.nearest(&shop),
            found(hints_path(&shop), "shop_name\n", &shop)
        );
    }

    #[test]
    fn the_search_stops_at_the_checkouts_top_folder() {
        let home = Home::new();
        let shop = home.checkout("shop");
        let agent = shop.join("src");
        std::fs::create_dir_all(&agent).unwrap();
        write(&hints_path(&home.path), b"home_name\n");

        let none = home.nearest(&agent);

        assert_eq!(
            none,
            Found {
                file: None,
                folder: shop,
            }
        );
    }

    #[test]
    fn without_a_checkout_only_the_agents_folder_is_searched() {
        let home = Home::new();
        let notes = home.path.join("notes");
        let agent = notes.join("drafts");
        std::fs::create_dir_all(&agent).unwrap();
        write(&hints_path(&notes), b"notes_name\n");

        let none = home.nearest(&agent);
        let own = home.nearest(&notes);

        assert_eq!(
            none,
            Found {
                file: None,
                folder: agent,
            }
        );
        assert_eq!(own, found(hints_path(&notes), "notes_name\n", &notes));
    }

    /// A home folder in a checkout, as one that keeps its dotfiles in git, does not make the
    /// search reach it.
    #[test]
    fn a_checkout_that_holds_the_home_folder_is_no_checkout() {
        let home = Home::new();
        std::fs::create_dir(home.path.join(read_file::GIT_ENTRY)).unwrap();
        write(&hints_path(&home.path), b"home_name\n");
        let agent = home.path.join("notes");
        std::fs::create_dir_all(&agent).unwrap();

        assert_eq!(
            home.nearest(&agent),
            Found {
                file: None,
                folder: agent,
            }
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_file_or_hints_folder_is_skipped() {
        let home = Home::new();
        let shop = home.checkout("shop");
        write(&hints_path(&shop), b"shop_name\n");
        let secret = home.path.join("secret");
        write(&hints_path(&secret), b"secret_name\n");
        let linked_file = shop.join("linked_file");
        std::fs::create_dir_all(linked_file.join(SPEECH_HINTS_FOLDER)).unwrap();
        symlink(hints_path(&secret), hints_path(&linked_file)).unwrap();
        let linked_folder = shop.join("linked_folder");
        std::fs::create_dir_all(&linked_folder).unwrap();
        symlink(
            secret.join(SPEECH_HINTS_FOLDER),
            linked_folder.join(SPEECH_HINTS_FOLDER),
        )
        .unwrap();

        for agent in [&linked_file, &linked_folder] {
            assert_eq!(
                home.nearest(agent),
                found(hints_path(&shop), "shop_name\n", &shop),
                "{}",
                agent.display()
            );
        }
    }

    /// A link swapped in after the checks is not followed either.
    #[cfg(unix)]
    #[test]
    fn the_open_follows_no_link() {
        let home = Home::new();
        let secret = home.path.join("secret");
        write(&hints_path(&secret), b"secret_name\n");
        let linked_file = home.path.join("linked_file");
        std::fs::create_dir_all(linked_file.join(SPEECH_HINTS_FOLDER)).unwrap();
        symlink(hints_path(&secret), hints_path(&linked_file)).unwrap();
        let linked_folder = home.path.join("linked_folder");
        std::fs::create_dir_all(&linked_folder).unwrap();
        symlink(
            secret.join(SPEECH_HINTS_FOLDER),
            linked_folder.join(SPEECH_HINTS_FOLDER),
        )
        .unwrap();

        let through_file = open(&linked_file.join(SPEECH_HINTS_FOLDER));
        let through_folder = open(&linked_folder.join(SPEECH_HINTS_FOLDER));

        assert!(through_file.is_err(), "{through_file:?}");
        assert!(through_folder.is_err(), "{through_folder:?}");
        assert!(open(&secret.join(SPEECH_HINTS_FOLDER)).is_ok());
    }

    /// Makes `link` a junction to the folder `target`. Unlike a symbolic link, it needs no
    /// privilege.
    #[cfg(windows)]
    fn junction(link: &Path, target: &Path) {
        use std::process::Command;

        let made = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }

    /// The open refuses a junction swapped in after the checks.
    #[cfg(windows)]
    #[test]
    fn a_junction_at_the_hints_folder_is_skipped_and_not_opened() {
        let home = Home::new();
        let shop = home.checkout("shop");
        write(&hints_path(&shop), b"shop_name\n");
        let secret = home.path.join("secret");
        write(&hints_path(&secret), b"secret_name\n");
        let linked = shop.join("linked");
        std::fs::create_dir_all(&linked).unwrap();
        junction(
            &linked.join(SPEECH_HINTS_FOLDER),
            &secret.join(SPEECH_HINTS_FOLDER),
        );

        let searched = home.nearest(&linked);
        let opened = open(&linked.join(SPEECH_HINTS_FOLDER));

        assert_eq!(searched, found(hints_path(&shop), "shop_name\n", &shop));
        assert!(opened.is_err(), "{opened:?}");
        assert!(open(&secret.join(SPEECH_HINTS_FOLDER)).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_is_skipped_at_once() {
        let home = Home::new();
        let shop = home.checkout("shop");
        std::fs::create_dir_all(shop.join(SPEECH_HINTS_FOLDER)).unwrap();
        rustix::fs::mkfifoat(rustix::fs::CWD, hints_path(&shop), Mode::RUSR).unwrap();
        let (sender, receiver) = std::sync::mpsc::channel();
        let home_path = home.path.clone();

        // Opening a FIFO waits for a writer: the search runs in a thread the test can leave.
        std::thread::spawn(move || {
            let _ = sender.send(nearest(&shop, Some(&home_path)));
        });

        let searched = receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("an answer without a writer on the FIFO");
        assert!(
            matches!(searched, Ok(Found { file: None, .. })),
            "{searched:?}"
        );
    }

    /// A FIFO swapped in after the checks opens at once, and its metadata refuses it.
    #[cfg(unix)]
    #[test]
    fn the_open_does_not_wait_on_a_fifo() {
        let home = Home::new();
        let shop = home.checkout("shop");
        let hints_folder = shop.join(SPEECH_HINTS_FOLDER);
        std::fs::create_dir_all(&hints_folder).unwrap();
        rustix::fs::mkfifoat(rustix::fs::CWD, hints_path(&shop), Mode::RUSR).unwrap();
        let (sender, receiver) = std::sync::mpsc::channel();

        // Opening a FIFO waits for a writer: the open runs in a thread the test can leave.
        std::thread::spawn(move || {
            let _ = sender.send(open(&hints_folder).and_then(|file| file.metadata()));
        });

        let opened = receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("an answer without a writer on the FIFO");
        assert!(!opened.unwrap().is_file());
    }

    #[test]
    fn a_long_file_is_cut_after_its_last_whole_line() {
        let home = Home::new();
        let shop = home.checkout("shop");
        let line = "a_name_of_the_shop\n";
        let long = line.repeat(MAX_SPEECH_HINTS_BYTES / line.len() + 10);
        write(&hints_path(&shop), long.as_bytes());

        let Found {
            file: Some(file), ..
        } = home.nearest(&shop)
        else {
            panic!("the file is read");
        };

        let whole_lines = MAX_SPEECH_HINTS_BYTES / line.len();
        assert_eq!(file.text, line.repeat(whole_lines));
    }

    #[test]
    fn a_file_of_the_largest_size_is_read_whole_and_one_line_too_long_reads_empty() {
        let home = Home::new();
        let shop = home.checkout("shop");
        let largest = format!("{}\n", "a".repeat(MAX_SPEECH_HINTS_BYTES - 1));
        write(&hints_path(&shop), largest.as_bytes());
        let notes = home.checkout("notes");
        write(
            &hints_path(&notes),
            "a".repeat(MAX_SPEECH_HINTS_BYTES + 1).as_bytes(),
        );

        let whole = home.nearest(&shop);
        let empty = home.nearest(&notes);

        assert_eq!(whole, found(hints_path(&shop), &largest, &shop));
        assert_eq!(empty, found(hints_path(&notes), "", &notes));
    }

    #[test]
    fn a_utf16_file_after_its_byte_order_mark_reads_as_text() {
        let utf16 = |text: &str, big_endian: bool| -> Vec<u8> {
            let mut bytes = if big_endian {
                vec![0xfe, 0xff]
            } else {
                vec![0xff, 0xfe]
            };
            for unit in text.encode_utf16() {
                bytes.extend(if big_endian {
                    unit.to_be_bytes()
                } else {
                    unit.to_le_bytes()
                });
            }
            bytes
        };
        let mut odd = utf16("tokio\r\n", false);
        odd.push(b's');

        assert_eq!(
            decode(&utf16("tokio\r\nserde\n", false)),
            "tokio\r\nserde\n"
        );
        assert_eq!(decode(&utf16("caf\u{e9}\n", true)), "caf\u{e9}\n");
        assert_eq!(decode(&odd), "tokio\r\n", "an odd last byte is dropped");
        assert_eq!(decode(b"cart\n"), "cart\n");
    }

    /// The bound falls between the two halves of a character outside the BMP.
    #[test]
    fn a_long_utf16_file_is_cut_after_its_last_whole_line() {
        let home = Home::new();
        let shop = home.checkout("shop");
        let line = "\u{10400}\n";
        let mut bytes = vec![0xff, 0xfe];
        for unit in line.repeat(3000).encode_utf16() {
            bytes.extend(unit.to_le_bytes());
        }
        write(&hints_path(&shop), &bytes);

        let Found {
            file: Some(file), ..
        } = home.nearest(&shop)
        else {
            panic!("the file is read");
        };

        let units_after_the_mark = (MAX_SPEECH_HINTS_BYTES - 2) / 2;
        let whole_lines = units_after_the_mark / line.encode_utf16().count();
        assert_eq!(file.text, line.repeat(whole_lines));
    }

    /// Only root can give a file to another account. Run by another account, the test checks
    /// that its own checkout counts and `/` is not its own.
    #[cfg(unix)]
    #[test]
    fn a_checkout_of_another_account_is_no_checkout() {
        use std::os::unix::fs::chown;

        const NOBODY: u32 = 65534;
        let home = Home::new();
        let shop = home.checkout("shop");
        write(&hints_path(&shop), b"shop_name\n");
        let agent = shop.join("src");
        std::fs::create_dir_all(&agent).unwrap();
        let own = shop.join("cart");
        write(&hints_path(&own), b"cart_name\n");
        let me = rustix::process::geteuid();
        if !me.is_root() {
            assert!(owned_by_this_user(&shop.join(read_file::GIT_ENTRY)));
            assert!(!owned_by_this_user(Path::new("/")));
            return;
        }

        for given in [shop.clone(), shop.join(read_file::GIT_ENTRY)] {
            chown(&given, Some(NOBODY), None).unwrap();
            let searched = home.nearest(&agent);
            let in_own_folder = home.nearest(&own);
            chown(&given, Some(me.as_raw()), None).unwrap();

            assert_eq!(
                searched,
                Found {
                    file: None,
                    folder: agent.clone(),
                },
                "{}",
                given.display()
            );
            assert_eq!(
                in_own_folder,
                found(hints_path(&own), "cart_name\n", &own),
                "{}",
                given.display()
            );
        }
    }

    #[test]
    fn bytes_that_are_not_utf8_are_replaced() {
        let home = Home::new();
        let shop = home.checkout("shop");
        write(&hints_path(&shop), b"caf\xe9\ncart\n");

        assert_eq!(
            home.nearest(&shop),
            found(hints_path(&shop), "caf\u{fffd}\ncart\n", &shop)
        );
    }
}
