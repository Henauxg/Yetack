//! The app's own update, beside the window. The app asks GitHub for its latest release about ten
//! seconds after it starts, or a day after the last check when that is later, then once a day.
//!
//! The Windows zip updates itself: it downloads the release's zip, checks it against the
//! release's `SHA256SUMS`, then unpacks each of its files beside its own, as `<name>.new`. Windows
//! lets a program rename its running file and a DLL in use, but not write over them, so the app
//! then moves each of its files aside to `<name>.old` and the new one into its place, the program
//! last. The new app, started with `--after-update <pid>`, waits for this one to end, and deletes
//! what the update left.
//!
//! A zip that came without dictation's files, from the update of a version that downloaded the
//! program alone, takes `speech\` from its own release's zip the same way.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fmt::Display;
use std::fs::{self, File};
use std::io::{self, BufWriter, Read};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use cockpit_app::state::AppState;
use cockpit_app::state::daemon_probe::LinuxCpu;
use dioxus::prelude::{ReadableExt, Signal, UnboundedReceiver, WritableExt};
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;
use tokio::task::{JoinError, JoinHandle};
use tokio::time::Instant;

use crate::app_update::{
    self, APP_VERSION, AppStep, CHECKSUMS_NAME, CheckAsk, Checksums, DAY, InstallKind,
    MAX_DOWNLOAD_BYTES, Release, ReleaseAsset, RunId, StartedRun, WindowsAssets,
};
use crate::desktop_state::DesktopState;
use crate::zip_archive::{
    Entry, EntryKind, Limits, NAME_SEPARATOR, UnpackError, ZipArchive, ZipError,
};
use crate::{command_line, demo, harness_release, server_daemon};

const LATEST_URL: &str = concat!(
    "https://api.github.com/repos/",
    app_update::repository!(),
    "/releases/latest"
);
/// GitHub's API gives the release of a tag here, the version after the `v`.
const TAG_URL: &str = concat!(
    "https://api.github.com/repos/",
    app_update::repository!(),
    "/releases/tags/v"
);
const GITHUB_JSON: &str = "application/vnd.github+json";

/// GitHub's answer is a few kilobytes, more with long release notes. A release's `SHA256SUMS`
/// is smaller still.
pub const MAX_ANSWER_BYTES: u64 = 4 * 1024 * 1024;

/// The app the update started passes the pid of the one that closes: `--after-update 1234`.
pub const AFTER_UPDATE_FLAG: &str = "--after-update";

const NEW_SUFFIX: &str = ".new";
/// What an update moved aside keeps its name with this after it, until the next start.
pub const OLD_SUFFIX: &str = ".old";

/// The release's zip holds the app's program under this name.
const ZIP_APP: &str = "yetack-desktop.exe";
/// The folder of dictation's DLLs, beside the app's program, in the zip as on disk.
pub const SPEECH_FOLDER: &str = "speech";
/// Dictation's library, in [`SPEECH_FOLDER`].
pub const SPEECH_LIBRARY: &str = "transcribe.dll";
/// The zip's license, beside the program.
const LICENSE: &str = "LICENSE";
/// The ending of the files in `speech\` that the update retires when the zip lacks them.
const DLL_EXTENSION: &str = ".dll";

/// What the release's zip may hold. With the speech library's DLLs it has 17 entries that unpack
/// to 92 MB: the program (44 MB), the two daemons (17 MB each), the license, and 12 DLLs of 14 MB
/// together. A zip with the GPU's DLL unpacks to 44 MB more.
const ZIP_LIMITS: Limits = Limits {
    entries: 64,
    entry_bytes: 128 * 1024 * 1024,
    total_bytes: 384 * 1024 * 1024,
};

/// How long a connection may stay silent before the request fails.
const SILENCE: Duration = Duration::from_secs(30);

/// How long the download of one file may take, however slowly its bytes come.
pub const DOWNLOAD_TIME: Duration = Duration::from_secs(30 * 60);

/// How many bytes the download reads between two reports of its progress.
const PROGRESS_STEP: u64 = 256 * 1024;

/// The most bytes one read asks for. A "Cancel" stops the download before the next read.
const READ_CHUNK: usize = 64 * 1024;

/// How long the new app waits for the one that started it to end.
#[cfg(windows)]
const EXIT_WAIT: Duration = Duration::from_secs(30);

#[derive(Debug, thiserror::Error)]
pub enum CheckError {
    #[error(transparent)]
    Http(#[from] ureq::Error),
    #[error("GitHub's answer does not read as a release: {0}")]
    Answer(#[from] serde_json::Error),
    #[error("the check stopped: {0}")]
    Stopped(#[from] JoinError),
}

impl CheckError {
    /// Why the check failed, as Settings' About says it after "The check failed: ".
    pub fn reason(&self) -> String {
        match self {
            Self::Http(ureq::Error::StatusCode(code)) => {
                format!("GitHub answered with error {code}")
            }
            Self::Http(ureq::Error::Timeout(_)) => "GitHub did not answer in time".to_owned(),
            Self::Http(
                ureq::Error::HostNotFound | ureq::Error::ConnectionFailed | ureq::Error::Io(_),
            ) => "cannot reach GitHub".to_owned(),
            Self::Http(_) | Self::Answer(_) | Self::Stopped(_) => self.to_string(),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum DownloadError {
    #[error("Cannot download {name}: {source}.")]
    Http { name: String, source: ureq::Error },
    #[error("The release's files weigh more than {} MB.", MAX_DOWNLOAD_BYTES / 1024 / 1024)]
    TooLarge,
    #[error("The download was cancelled.")]
    Cancelled,
}

/// Why the check of the download failed, or the unpacking of its files.
#[derive(Debug, thiserror::Error)]
pub enum CheckFileError {
    #[error("{CHECKSUMS_NAME} lists no checksum for {0}.")]
    Unlisted(String),
    #[error("The download of {0} does not match the checksum the release lists.")]
    Mismatch(String),
    #[error("The release's zip does not unpack: {0}.")]
    Archive(#[from] ZipError),
    #[error("The release's zip lacks {0}.")]
    Lacks(String),
    #[error("The release's zip holds {0}, whose name ends as the update's own files do.")]
    Reserved(String),
    #[error(
        "The release's zip holds {first} and {second}, which would take the same place beside the app."
    )]
    SamePlace { first: String, second: String },
    #[error("Cannot write {}: {source}.", path.display())]
    Write { path: PathBuf, source: io::Error },
    #[error("Cannot read {}: {source}.", path.display())]
    Read { path: PathBuf, source: io::Error },
}

/// A file that did not move, and why.
#[derive(Debug, thiserror::Error)]
#[error("{}: {source}", path.display())]
pub struct MoveError {
    pub path: PathBuf,
    pub source: io::Error,
}

#[derive(Debug, thiserror::Error)]
pub enum ReplaceError {
    #[error("Cannot move {0}.")]
    Moved(MoveError),
    /// Some files are neither in their place nor back: the update deletes none of them, since
    /// one may be the only copy of the app.
    #[error(
        "Cannot move {failed}. Putting the files back failed too, at {restore}. Nothing was deleted. {whereabouts}"
    )]
    NotRestored {
        failed: MoveError,
        restore: MoveError,
        /// Where each file moved so far is now.
        whereabouts: String,
    },
}

/// The client every request goes through: rustls with the system's root certificates, HTTPS
/// only, and a name that says which app asks. `body_time` bounds the reading of a whole answer.
pub fn http_client(body_time: Option<Duration>) -> ureq::Agent {
    use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

    let tls = TlsConfig::builder()
        .provider(TlsProvider::Rustls)
        .root_certs(RootCerts::PlatformVerifier)
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .https_only(true)
        .user_agent(format!("yetack-desktop/{APP_VERSION}"))
        .timeout_connect(Some(SILENCE))
        .timeout_per_read(Some(SILENCE))
        .timeout_recv_body(body_time)
        .build()
        .into()
}

/// The release GitHub's API gives at `url`.
fn fetch_release(url: &str) -> Result<Release, CheckError> {
    let answer = http_client(None)
        .get(url)
        .header("Accept", GITHUB_JSON)
        .call()?
        .into_body()
        .into_with_config()
        .limit(MAX_ANSWER_BYTES)
        .read_to_string()?;
    Ok(Release::from_github(&answer)?)
}

pub async fn latest_release() -> Result<Release, CheckError> {
    tokio::task::spawn_blocking(|| fetch_release(LATEST_URL)).await?
}

/// Checks for a newer release of the app, and for a newer Claude Code, after `app_update::first_check_delay`, then once a day while the
/// setting is on, and at once when `asked` says so: "Check now", or the setting turned on. The
/// demo makes one up and never touches the network. A failed check goes to the log and to About,
/// and the next round tries again.
pub async fn check_releases(
    mut desktop: Signal<DesktopState>,
    mut state: Signal<AppState>,
    mut asked: UnboundedReceiver<CheckAsk>,
) {
    use futures_util::StreamExt;

    let (demo, last_check) = {
        let desktop = desktop.peek();
        (desktop.app_update.demo, desktop.prefs.updates.last_check)
    };
    let first = if demo {
        demo::APP_RELEASE_DELAY
    } else {
        app_update::first_check_delay(SystemTime::now(), last_check)
    };
    let mut next = Instant::now() + first;
    loop {
        let mut ask = tokio::select! {
            () = tokio::time::sleep_until(next) => None,
            ask = asked.next() => match ask {
                Some(ask) => Some(ask),
                None => return,
            },
        };
        next = Instant::now() + DAY;
        if ask.is_none() && !desktop.peek().prefs.updates.check {
            continue;
        }
        app_update::check_started(&mut desktop.write());
        let (latest, claude_code) = if demo {
            (Ok(demo::app_release()), Ok(demo::harnesses::published()))
        } else {
            tokio::join!(latest_release(), harness_release::latest_claude_code())
        };
        // The check that just ended answers the asks that came while it ran.
        while let Ok(more) = asked.try_recv() {
            if more == CheckAsk::Now {
                ask = Some(more);
            }
        }
        let mut desktop = desktop.write();
        match claude_code {
            Ok(version) => {
                tracing::info!("the newest Claude Code is {version}");
                if ask == Some(CheckAsk::Now) || desktop.prefs.updates.check {
                    desktop.prefs.updates.claude_code = Some(version.clone());
                    state.write().published.claude_code = Some(version);
                }
            }
            Err(error) => tracing::warn!("cannot check for a new Claude Code: {error}"),
        }
        match latest {
            Ok(release) => {
                tracing::info!("the latest release of the app is {}", release.version);
                app_update::answered(&mut desktop, release, SystemTime::now(), ask);
            }
            Err(error) => {
                tracing::warn!("cannot check for a new release of the app: {error}");
                app_update::check_failed(&mut desktop, error.reason());
            }
        }
    }
}

/// Where the app's files are: its program, its folder, and the Linux daemons beside it that it
/// sends to servers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placement {
    pub app: PathBuf,
    /// The folder of the program, where the files of the release's zip go.
    pub folder: PathBuf,
    /// A daemon for each CPU, in the order of `LinuxCpu::VARIANTS`, as the release's are.
    pub daemons: Vec<PathBuf>,
}

impl Placement {
    pub fn of_this_app() -> io::Result<Self> {
        let app = std::env::current_exe()?;
        let folder = app
            .parent()
            .ok_or_else(|| io::Error::other("the app's program has no folder"))?
            .to_owned();
        Ok(Self {
            daemons: daemons_in(&folder),
            folder,
            app,
        })
    }

    /// The files beside the program that an update may have left a `.new` or an `.old` of: the
    /// program, the daemons and the license. The files of `speech\` are found by their suffixes.
    fn updated_files(&self) -> Vec<PathBuf> {
        let mut files = vec![self.app.clone()];
        files.extend(self.daemons.iter().cloned());
        files.push(self.folder.join(LICENSE));
        files
    }

    /// Tidies what an earlier update left. A file moved aside goes back to its place when nothing
    /// took it, unless the update retired it. The new files it did not use go, and so do the files
    /// moved aside that something took the place of, and those it retired.
    pub fn remove_leftovers(&self) {
        let mut files = self.updated_files();
        let speech = files_with_leftovers(&self.folder.join(SPEECH_FOLDER));
        // A DLL of `speech\` that the zip lacked moved aside with no new file for its place. One
        // that an update replaced has its `.new` until it moves in.
        let retired: Vec<PathBuf> = speech
            .iter()
            .filter(|target| !target.exists() && !with_suffix(target, NEW_SUFFIX).exists())
            .cloned()
            .collect();
        files.extend(speech);
        let restorable = files.iter().filter(|target| !retired.contains(target));
        for target in restorable {
            let old = with_suffix(target, OLD_SUFFIX);
            if target.exists() || !old.exists() {
                continue;
            }
            match fs::rename(&old, target) {
                Ok(()) => tracing::info!("put {} back as {}", old.display(), target.display()),
                Err(error) => tracing::warn!("cannot put {} back: {error}", old.display()),
            }
        }
        for target in &files {
            remove_if_there(&with_suffix(target, NEW_SUFFIX));
            if target.exists() || retired.contains(target) {
                remove_if_there(&with_suffix(target, OLD_SUFFIX));
            }
        }
    }
}

/// The daemon for each CPU in `folder`, in the order of `LinuxCpu::VARIANTS`.
fn daemons_in(folder: &Path) -> Vec<PathBuf> {
    use strum::VariantArray;

    LinuxCpu::VARIANTS
        .iter()
        .map(|cpu| folder.join(cpu.daemon_file_name()))
        .collect()
}

/// The files of `folder` that have a `.new` or an `.old` beside them, named without it.
fn files_with_leftovers(folder: &Path) -> BTreeSet<PathBuf> {
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) => {
            if error.kind() != io::ErrorKind::NotFound {
                tracing::warn!("cannot list {}: {error}", folder.display());
            }
            return BTreeSet::new();
        }
    };
    let mut files = BTreeSet::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let target = name
            .strip_suffix(NEW_SUFFIX)
            .or_else(|| name.strip_suffix(OLD_SUFFIX))
            .filter(|target| !target.is_empty());
        if let Some(target) = target {
            files.insert(folder.join(target));
        }
    }
    files
}

pub fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

fn remove_if_there(path: &Path) {
    match fs::remove_file(path) {
        Ok(()) => tracing::info!("deleted {}", path.display()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => tracing::warn!("cannot delete {}: {error}", path.display()),
    }
}

/// Tidies what an earlier update left beside this app.
pub fn remove_leftovers() {
    remove_leftovers_of(InstallKind::of_this_build(), Placement::of_this_app);
}

/// Only the zip updates itself, so only its folder holds such files: `find` says where they are.
fn remove_leftovers_of(install: InstallKind, find: impl FnOnce() -> io::Result<Placement>) {
    if !install.updates_itself() {
        return;
    }
    match find() {
        Ok(placement) => placement.remove_leftovers(),
        Err(error) => tracing::warn!("cannot find the app's program: {error}"),
    }
}

/// What a run downloaded: the release's checksums, and its zip, in memory, so that the bytes it
/// checks are the bytes it unpacks.
#[derive(Debug)]
struct Downloaded {
    checksums: Checksums,
    zip: Vec<u8>,
}

/// Downloads the release's checksums, then its zip, and reports the bytes read so far to
/// `progress`. A closed `progress` cancels the download.
fn download(
    assets: &WindowsAssets,
    progress: &mpsc::UnboundedSender<u64>,
) -> Result<Downloaded, DownloadError> {
    let client = http_client(Some(DOWNLOAD_TIME));
    download_from(assets, progress, |asset| open_body(&client, asset))
}

/// The body of `asset`'s download, which may not weigh more than `MAX_DOWNLOAD_BYTES`.
fn open_body(
    client: &ureq::Agent,
    asset: &ReleaseAsset,
) -> Result<ureq::BodyReader<'static>, DownloadError> {
    let response = client
        .get(&asset.url)
        .call()
        .map_err(|source| http_error(asset, source))?;
    Ok(response
        .into_body()
        .into_with_config()
        .limit(MAX_DOWNLOAD_BYTES)
        .reader())
}

fn http_error(asset: &ReleaseAsset, source: ureq::Error) -> DownloadError {
    DownloadError::Http {
        name: asset.name.clone(),
        source,
    }
}

fn report(progress: &mpsc::UnboundedSender<u64>, done: u64) -> Result<(), DownloadError> {
    progress.send(done).map_err(|_| DownloadError::Cancelled)
}

/// `download`, with the bodies `open` gives.
fn download_from<R: Read>(
    assets: &WindowsAssets,
    progress: &mpsc::UnboundedSender<u64>,
    mut open: impl FnMut(&ReleaseAsset) -> Result<R, DownloadError>,
) -> Result<Downloaded, DownloadError> {
    if progress.is_closed() {
        return Err(DownloadError::Cancelled);
    }
    let mut sums = Vec::new();
    open(&assets.checksums)?
        .take(MAX_ANSWER_BYTES)
        .read_to_end(&mut sums)
        .map_err(|error| http_error(&assets.checksums, ureq::Error::Io(error)))?;
    let mut done = u64::try_from(sums.len()).unwrap_or(u64::MAX);
    report(progress, done)?;
    let checksums = Checksums::from(String::from_utf8_lossy(&sums).as_ref());
    let zip = read_body(&mut open(&assets.zip)?, &assets.zip, &mut done, progress)?;
    Ok(Downloaded { checksums, zip })
}

/// Reads `body`, the download of `asset`. It adds the bytes to `done` and reports them to
/// `progress`, and a closed `progress` stops it before its next read.
fn read_body(
    body: &mut impl Read,
    asset: &ReleaseAsset,
    done: &mut u64,
    progress: &mpsc::UnboundedSender<u64>,
) -> Result<Vec<u8>, DownloadError> {
    let mut bytes = Vec::new();
    let mut chunk = vec![0; READ_CHUNK];
    let mut reported = *done;
    loop {
        if progress.is_closed() {
            return Err(DownloadError::Cancelled);
        }
        let read = match body.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(http_error(asset, ureq::Error::Io(error))),
        };
        *done = done.saturating_add(u64::try_from(read).unwrap_or(u64::MAX));
        if *done > MAX_DOWNLOAD_BYTES {
            return Err(DownloadError::TooLarge);
        }
        bytes.extend_from_slice(chunk.get(..read).unwrap_or_default());
        if *done - reported >= PROGRESS_STEP {
            reported = *done;
            report(progress, *done)?;
        }
    }
    report(progress, *done)?;
    Ok(bytes)
}

/// The file's SHA-256, in lowercase hex.
pub fn sha256_of(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut chunk = vec![0; 256 * 1024];
    loop {
        let read = file.read(&mut chunk)?;
        if read == 0 {
            break;
        }
        hasher.update(chunk.get(..read).unwrap_or_default());
    }
    Ok(server_daemon::hex(&hasher.finalize()))
}

/// Which files of the release's zip a run takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    /// All of them: the app's update.
    Whole,
    /// Those of `speech\`: dictation's files, for an app that came without them.
    Speech,
}

impl Part {
    /// The files the zip must hold for this part. A release without one would leave the app
    /// without it.
    fn required(self) -> Vec<String> {
        use strum::VariantArray;

        let library = format!("{SPEECH_FOLDER}{NAME_SEPARATOR}{SPEECH_LIBRARY}");
        match self {
            Self::Whole => {
                let mut names = vec![ZIP_APP.to_owned()];
                names.extend(LinuxCpu::VARIANTS.iter().map(|cpu| cpu.daemon_file_name()));
                names.push(library);
                names
            }
            Self::Speech => vec![library],
        }
    }

    fn takes(self, entry: &Entry) -> bool {
        let speech = entry
            .name
            .strip_prefix(SPEECH_FOLDER)
            .is_some_and(|rest| rest.starts_with(NAME_SEPARATOR));
        entry.kind == EntryKind::File && (self == Self::Whole || speech)
    }
}

/// Where the zip's file `name` goes: the program in place of this one, whatever its name, and
/// every other file at its path in the app's folder.
fn target_of(placement: &Placement, name: &str) -> PathBuf {
    if name == ZIP_APP {
        return placement.app.clone();
    }
    let mut target = placement.folder.clone();
    target.extend(name.split(NAME_SEPARATOR));
    target
}

/// Whether `name` ends as the files that an update writes or moves aside do.
fn is_update_file(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.ends_with(NEW_SUFFIX) || name.ends_with(OLD_SUFFIX)
}

/// The `.new` files an unpack wrote, and the folders it made for them. Dropped, it deletes them,
/// so that a run that ends before its move, cancelled or failed, leaves nothing behind.
#[derive(Debug)]
struct Staged {
    /// The files whose `.new` file the unpack wrote or began, in the zip's order, except the
    /// program.
    targets: Vec<PathBuf>,
    /// The app's program, once the unpack wrote or began its `.new` file. It moves last, so that a
    /// move that stops in the middle leaves the old program, which offers the update again.
    program: Option<PathBuf>,
    /// The folders it made, the outer first.
    folders: Vec<PathBuf>,
    /// The DLLs of `speech\` that the zip lacks, which the move puts aside with nothing in their
    /// place. Nothing touches them before the move.
    retired: Vec<PathBuf>,
}

impl Staged {
    /// Makes the folders the zip's file `name` sits in, under `root`.
    fn make_folders(&mut self, root: &Path, name: &str) -> Result<(), CheckFileError> {
        let Some((parents, _)) = name.rsplit_once(NAME_SEPARATOR) else {
            return Ok(());
        };
        let mut folder = root.to_owned();
        for part in parents.split(NAME_SEPARATOR) {
            folder.push(part);
            if folder.is_dir() {
                continue;
            }
            fs::create_dir(&folder).map_err(|source| CheckFileError::Write {
                path: folder.clone(),
                source,
            })?;
            self.folders.push(folder.clone());
        }
        Ok(())
    }

    /// Keeps the files on disk: they moved into place, or some could not go back.
    fn keep(mut self) {
        self.targets.clear();
        self.program = None;
        self.folders.clear();
    }

    fn targets(&self) -> Vec<&Path> {
        self.targets.iter().map(PathBuf::as_path).collect()
    }

    fn retired(&self) -> Vec<&Path> {
        self.retired.iter().map(PathBuf::as_path).collect()
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        for target in self.targets.iter().chain(&self.program) {
            remove_if_there(&with_suffix(target, NEW_SUFFIX));
        }
        for folder in self.folders.iter().rev() {
            if let Err(error) = fs::remove_dir(folder) {
                tracing::warn!("cannot delete {}: {error}", folder.display());
            }
        }
    }
}

/// The run's check: the zip must match the checksum the release lists before anything reads it.
/// Then the files of `part` unpack beside the app as `.new` files. A failure leaves the folder as
/// it was.
fn check_step(
    placement: &Placement,
    assets: &WindowsAssets,
    part: Part,
    downloaded: &Downloaded,
) -> Result<Staged, CheckFileError> {
    let name = &assets.zip.name;
    let expected = downloaded
        .checksums
        .of(name)
        .ok_or_else(|| CheckFileError::Unlisted(name.clone()))?;
    if server_daemon::hex(&Sha256::digest(&downloaded.zip)) != expected {
        return Err(CheckFileError::Mismatch(name.clone()));
    }
    unpack(placement, &downloaded.zip, part)
}

/// Unpacks the files of `part` from `zip` to `.new` files beside their targets. The whole
/// directory passes its checks before the first file is written, and each file its CRC-32 as it
/// is written.
fn unpack(placement: &Placement, zip: &[u8], part: Part) -> Result<Staged, CheckFileError> {
    let archive = ZipArchive::read(zip, ZIP_LIMITS)?;
    let files: Vec<&Entry> = archive
        .entries()
        .iter()
        .filter(|entry| part.takes(entry))
        .collect();
    for required in part.required() {
        if !files.iter().any(|entry| entry.name == required) {
            return Err(CheckFileError::Lacks(required));
        }
    }
    if let Some(entry) = files.iter().find(|entry| is_update_file(&entry.name)) {
        return Err(CheckFileError::Reserved(entry.name.clone()));
    }
    let placed = places_of(placement, &files)?;
    let mut staged = Staged {
        targets: Vec::new(),
        program: None,
        folders: Vec::new(),
        retired: stale_dlls(&placement.folder.join(SPEECH_FOLDER), &files)?,
    };
    for (entry, target) in placed {
        staged.make_folders(&placement.folder, &entry.name)?;
        let new = with_suffix(&target, NEW_SUFFIX);
        if entry.name == ZIP_APP {
            staged.program = Some(target);
        } else {
            staged.targets.push(target);
        }
        write_entry(&archive, entry, &new)?;
    }
    Ok(staged)
}

/// Each of the zip's `files` with its target. Refuses two files with one target, such as a file
/// of the zip named as the user renamed the program. Windows folds case.
fn places_of<'entry>(
    placement: &Placement,
    files: &[&'entry Entry],
) -> Result<Vec<(&'entry Entry, PathBuf)>, CheckFileError> {
    let mut seen: BTreeMap<OsString, &str> = BTreeMap::new();
    let mut placed = Vec::with_capacity(files.len());
    for &entry in files {
        let target = target_of(placement, &entry.name);
        if let Some(first) = seen.insert(target.as_os_str().to_ascii_lowercase(), &entry.name) {
            return Err(CheckFileError::SamePlace {
                first: first.to_owned(),
                second: entry.name.clone(),
            });
        }
        placed.push((entry, target));
    }
    Ok(placed)
}

/// The DLLs in `speech`, the app's folder of them, that the zip's `files` do not hold. ggml loads
/// every CPU module it finds there, and one that a release dropped would not match the new library.
fn stale_dlls(speech: &Path, files: &[&Entry]) -> Result<Vec<PathBuf>, CheckFileError> {
    let held: BTreeSet<String> = files
        .iter()
        .filter_map(|entry| {
            entry
                .name
                .strip_prefix(SPEECH_FOLDER)?
                .strip_prefix(NAME_SEPARATOR)
        })
        .map(str::to_ascii_lowercase)
        .collect();
    let read_error = |source: io::Error| CheckFileError::Read {
        path: speech.to_owned(),
        source,
    };
    let entries = match fs::read_dir(speech) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(read_error(error)),
    };
    let mut stale = Vec::new();
    for entry in entries {
        let entry = entry.map_err(read_error)?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        let is_file = entry.file_type().map_err(read_error)?.is_file();
        if is_file && lower.ends_with(DLL_EXTENSION) && !held.contains(&lower) {
            stale.push(entry.path());
        }
    }
    stale.sort();
    Ok(stale)
}

fn write_entry(archive: &ZipArchive<'_>, entry: &Entry, path: &Path) -> Result<(), CheckFileError> {
    let write_error = |source: io::Error| CheckFileError::Write {
        path: path.to_owned(),
        source,
    };
    let mut out = BufWriter::new(File::create(path).map_err(write_error)?);
    archive
        .unpack(entry, &mut out)
        .map_err(|error| match error {
            UnpackError::Zip(error) => CheckFileError::Archive(error),
            UnpackError::Write(source) => write_error(source),
        })?;
    let file = out
        .into_inner()
        .map_err(|error| write_error(error.into_error()))?;
    file.sync_all().map_err(write_error)
}

/// What a target had before its new file took the place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Aside {
    /// Its file moved aside, to `.old`.
    MovedAside,
    NoFile,
}

/// A target that `put_in_place` moved, which a rollback puts back.
#[derive(Debug, Clone, Copy)]
struct Moved<'path> {
    target: &'path Path,
    aside: Aside,
}

/// Puts each of the `placed` targets' `.new` file in its place, and moves the target aside to
/// `.old` first. Then moves the `retired` targets aside, with nothing in their place, and last puts
/// the `program`'s `.new` file in place as the others'. When a move fails, the files moved so far
/// go back, and nothing changed. `rename` moves a file.
fn put_in_place(
    placed: &[&Path],
    retired: &[&Path],
    program: Option<&Path>,
    rename: impl Fn(&Path, &Path) -> io::Result<()>,
) -> Result<(), ReplaceError> {
    let mut moved: Vec<Moved<'_>> = Vec::new();
    let Err(failed) = move_all(placed, retired, program, &rename, &mut moved) else {
        return Ok(());
    };
    Err(match roll_back(&moved, &rename) {
        Ok(()) => ReplaceError::Moved(failed),
        Err(restore) => ReplaceError::NotRestored {
            failed,
            restore,
            whereabouts: whereabouts(&moved),
        },
    })
}

/// The moves of `put_in_place`, which stop at the first that fails.
fn move_all<'path>(
    placed: &[&'path Path],
    retired: &[&'path Path],
    program: Option<&'path Path>,
    rename: &impl Fn(&Path, &Path) -> io::Result<()>,
    moved: &mut Vec<Moved<'path>>,
) -> Result<(), MoveError> {
    for &target in placed {
        move_in(target, rename, moved)?;
    }
    for &target in retired {
        if move_aside(target, rename)? == Aside::MovedAside {
            moved.push(Moved {
                target,
                aside: Aside::MovedAside,
            });
        }
    }
    if let Some(program) = program {
        move_in(program, rename, moved)?;
    }
    Ok(())
}

/// Moves `target` aside to `.old`, in place of an `.old` an earlier update left.
fn move_aside(
    target: &Path,
    rename: &impl Fn(&Path, &Path) -> io::Result<()>,
) -> Result<Aside, MoveError> {
    let old = with_suffix(target, OLD_SUFFIX);
    match fs::remove_file(&old) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(source) => return Err(MoveError { path: old, source }),
    }
    match rename(target, &old) {
        Ok(()) => Ok(Aside::MovedAside),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Aside::NoFile),
        Err(source) => Err(MoveError {
            path: target.to_owned(),
            source,
        }),
    }
}

/// Moves `target` aside and its `.new` file into its place, and adds it to `moved` once it moved
/// aside.
fn move_in<'path>(
    target: &'path Path,
    rename: &impl Fn(&Path, &Path) -> io::Result<()>,
    moved: &mut Vec<Moved<'path>>,
) -> Result<(), MoveError> {
    let aside = move_aside(target, rename)?;
    moved.push(Moved { target, aside });
    let new = with_suffix(target, NEW_SUFFIX);
    rename(&new, target).map_err(|source| MoveError { path: new, source })
}

/// Puts back the files `put_in_place` moved, last first: the new file goes back to `.new`, and
/// the old one to its place. A retired file has no new file. Stops at the first file it cannot
/// move.
fn roll_back(
    moved: &[Moved<'_>],
    rename: &impl Fn(&Path, &Path) -> io::Result<()>,
) -> Result<(), MoveError> {
    for &Moved { target, aside } in moved.iter().rev() {
        if fs::metadata(target).is_ok() {
            let new = with_suffix(target, NEW_SUFFIX);
            rename(target, &new).map_err(|source| MoveError {
                path: target.to_owned(),
                source,
            })?;
        }
        if aside == Aside::MovedAside {
            let old = with_suffix(target, OLD_SUFFIX);
            rename(&old, target).map_err(|source| MoveError { path: old, source })?;
        }
    }
    Ok(())
}

/// Says where the old and the new file of each target in `moved` are, after a rollback that
/// stopped.
fn whereabouts(moved: &[Moved<'_>]) -> String {
    let mut sentences = Vec::new();
    for &Moved { target, aside } in moved {
        let new = with_suffix(target, NEW_SUFFIX);
        let old = with_suffix(target, OLD_SUFFIX);
        let name = target.file_name().unwrap_or(target.as_os_str()).display();
        let old_at = match aside {
            Aside::NoFile => None,
            Aside::MovedAside if old.exists() => Some(old.as_path()),
            Aside::MovedAside => target.exists().then_some(target),
        };
        let new_at = if new.exists() {
            Some(new.as_path())
        } else {
            let in_place = aside == Aside::NoFile || old.exists();
            (in_place && target.exists()).then_some(target)
        };
        let sentence = match (old_at, new_at) {
            (Some(old_at), Some(new_at)) => format!(
                "The {name} from before the update is at {}, and the new one at {}.",
                old_at.display(),
                new_at.display()
            ),
            (Some(old_at), None) => {
                format!(
                    "The {name} from before the update is at {}.",
                    old_at.display()
                )
            }
            (None, Some(new_at)) => format!("The new {name} is at {}.", new_at.display()),
            (None, None) => continue,
        };
        sentences.push(sentence);
    }
    sentences.join(" ")
}

/// The run's move. A failure deletes the unpacked files once the files are back, and keeps every
/// file when some are not: one of them may be the only copy of the app.
fn replace_step(
    staged: Staged,
    rename: impl Fn(&Path, &Path) -> io::Result<()>,
) -> Result<(), ReplaceError> {
    let replaced = put_in_place(
        &staged.targets(),
        &staged.retired(),
        staged.program.as_deref(),
        rename,
    );
    match &replaced {
        Ok(()) | Err(ReplaceError::NotRestored { .. }) => staged.keep(),
        Err(ReplaceError::Moved(_)) => drop(staged),
    }
    replaced
}

/// Runs the update `started` to its end: downloads, checks, then puts the files in place. A
/// "Cancel" before the move ends it and deletes what it unpacked.
pub async fn run(mut desktop: Signal<DesktopState>, started: StartedRun) {
    let StartedRun { id, assets } = started;
    if let ControlFlow::Continue(placement) = run_steps(desktop, id, &assets, Part::Whole).await {
        tracing::info!(
            "the app's update is in place at {}",
            placement.app.display()
        );
        app_update::ready(&mut desktop.write(), id, placement.app);
    }
    app_update::ended(&mut desktop.write(), id);
}

/// Takes dictation's files from this app's own release, as the update takes a newer one's: the
/// run `id`, which `app_update::start_speech_files` started.
pub async fn fetch_speech_files(mut desktop: Signal<DesktopState>, id: RunId) {
    fetch_speech_steps(desktop, id).await;
    app_update::ended(&mut desktop.write(), id);
}

async fn fetch_speech_steps(mut desktop: Signal<DesktopState>, id: RunId) {
    let assets = match release_of_this_app().await {
        Ok(assets) => assets,
        Err(message) => {
            fail(desktop, id, AppStep::Download, message);
            return;
        }
    };
    if !app_update::is_current(&desktop.peek(), id) {
        return;
    }
    app_update::sized(&mut desktop.write(), id, assets.total_size());
    if let ControlFlow::Continue(placement) = run_steps(desktop, id, &assets, Part::Speech).await {
        let speech = placement.folder.join(SPEECH_FOLDER);
        tracing::info!("dictation's files are in place in {}", speech.display());
        app_update::ready(&mut desktop.write(), id, speech);
    }
}

/// The files of this app's own release that the Windows zip's update downloads.
async fn release_of_this_app() -> Result<WindowsAssets, String> {
    let url = format!("{TAG_URL}{APP_VERSION}");
    let fetched = tokio::task::spawn_blocking(move || fetch_release(&url)).await;
    let release = fetched
        .map_err(CheckError::from)
        .and_then(|release| release)
        .map_err(|error| {
            format!(
                "Cannot find the {APP_VERSION} release on GitHub: {}.",
                error.reason()
            )
        })?;
    release
        .windows_assets()
        .ok_or_else(|| format!("The {APP_VERSION} release on GitHub has no Windows zip."))
}

/// Downloads the release's zip, checks it and unpacks its files of `part`, then puts them in
/// place. `Break` when the run ends before, cancelled or failed.
async fn run_steps(
    mut desktop: Signal<DesktopState>,
    id: RunId,
    assets: &WindowsAssets,
    part: Part,
) -> ControlFlow<(), Placement> {
    let placement = match Placement::of_this_app() {
        Ok(placement) => placement,
        Err(error) => {
            let message = format!("Cannot find the app's program: {error}.");
            fail(desktop, id, AppStep::Download, message);
            return ControlFlow::Break(());
        }
    };
    let (sender, mut receiver) = mpsc::unbounded_channel();
    let downloading = {
        let assets = assets.clone();
        tokio::task::spawn_blocking(move || download(&assets, &sender))
    };
    while let Some(bytes) = receiver.recv().await {
        if !app_update::is_current(&desktop.peek(), id) {
            break;
        }
        app_update::downloaded(&mut desktop.write(), id, bytes);
    }
    // A closed channel stops the download before its next read.
    drop(receiver);
    let ControlFlow::Continue(downloaded) =
        finish_step(desktop, id, AppStep::Download, downloading).await
    else {
        return ControlFlow::Break(());
    };
    app_update::step_started(&mut desktop.write(), id, AppStep::Check);
    let checking = {
        let placement = placement.clone();
        let assets = assets.clone();
        tokio::task::spawn_blocking(move || check_step(&placement, &assets, part, &downloaded))
    };
    let ControlFlow::Continue(staged) = finish_step(desktop, id, AppStep::Check, checking).await
    else {
        return ControlFlow::Break(());
    };
    app_update::step_started(&mut desktop.write(), id, AppStep::Replace);
    let replacing =
        tokio::task::spawn_blocking(move || replace_step(staged, |from, to| fs::rename(from, to)));
    let ControlFlow::Continue(()) = finish_step(desktop, id, AppStep::Replace, replacing).await
    else {
        return ControlFlow::Break(());
    };
    ControlFlow::Continue(placement)
}

/// Waits for `task`, the blocking work of `step`, and gives its result. `Break` when the run ends
/// there: a "Cancel" came before the move, or the step failed, and the run says why. The result
/// of a cancelled step drops here, and an unpack's files go with it.
async fn finish_step<T, E: Display>(
    desktop: Signal<DesktopState>,
    id: RunId,
    step: AppStep,
    task: JoinHandle<Result<T, E>>,
) -> ControlFlow<(), T> {
    let result = match task.await {
        Ok(result) => result.map_err(|error| error.to_string()),
        Err(error) => Err(format!("The step stopped: {error}.")),
    };
    if step < AppStep::Replace && !app_update::is_current(&desktop.peek(), id) {
        return ControlFlow::Break(());
    }
    match result {
        Ok(value) => ControlFlow::Continue(value),
        Err(message) => {
            fail(desktop, id, step, message);
            ControlFlow::Break(())
        }
    }
}

fn fail(mut desktop: Signal<DesktopState>, id: RunId, step: AppStep, message: String) {
    tracing::warn!("the app's update failed: {message}");
    app_update::failed(&mut desktop.write(), id, step, message);
}

/// The demo's update: made-up bytes, then the checks, ending ready. Nothing is downloaded.
pub async fn play_demo(mut desktop: Signal<DesktopState>, started: StartedRun) {
    let id = started.id;
    if play_demo_steps(desktop, id, started.assets.total_size()).await {
        app_update::ready(&mut desktop.write(), id, PathBuf::from(demo::APP_PROGRAM));
    }
    app_update::ended(&mut desktop.write(), id);
}

/// The demo's download of dictation's files, as its update plays. Nothing is downloaded.
pub async fn play_speech_demo(mut desktop: Signal<DesktopState>, id: RunId) {
    app_update::sized(&mut desktop.write(), id, demo::APP_ZIP_SIZE);
    if play_demo_steps(desktop, id, demo::APP_ZIP_SIZE).await {
        app_update::ready(&mut desktop.write(), id, PathBuf::from(SPEECH_FOLDER));
    }
    app_update::ended(&mut desktop.write(), id);
}

/// Made-up bytes up to `total`, then the check and the move. Whether the run got to their end.
async fn play_demo_steps(mut desktop: Signal<DesktopState>, id: RunId, total: u64) -> bool {
    for tenth in 1..=10 {
        tokio::time::sleep(demo::APP_UPDATE_PAUSE).await;
        if !app_update::is_current(&desktop.peek(), id) {
            return false;
        }
        app_update::downloaded(&mut desktop.write(), id, total * tenth / 10);
    }
    for step in [AppStep::Check, AppStep::Replace] {
        app_update::step_started(&mut desktop.write(), id, step);
        tokio::time::sleep(demo::APP_UPDATE_PAUSE * 3).await;
        if !app_update::is_current(&desktop.peek(), id) {
            return false;
        }
    }
    true
}

/// Starts the new app at `app`. It waits for this process to end before it opens its window.
pub fn start_new_app(app: &Path) -> io::Result<()> {
    let mut command = Command::new(app);
    command
        .arg(AFTER_UPDATE_FLAG)
        .arg(std::process::id().to_string());
    // The new app outlives this one, which never waits for it.
    drop(command.spawn()?);
    Ok(())
}

/// The pid that `--after-update` names.
pub fn after_update(arguments: &[String]) -> Option<u32> {
    command_line::flag_value(arguments, AFTER_UPDATE_FLAG)?
        .parse()
        .ok()
}

/// Waits up to `EXIT_WAIT` for the process `pid` to end: the app that started this one after its
/// update still stops its agents and holds the web view's folder.
#[cfg(windows)]
pub fn wait_for_exit(pid: u32) {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };

    let millis = u32::try_from(EXIT_WAIT.as_millis()).unwrap_or(u32::MAX);
    // SAFETY: OpenProcess takes no pointer. It returns null for a process that ended already.
    let process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    if process.is_null() {
        return;
    }
    // SAFETY: `process` is a handle OpenProcess opened with the right to wait on it, and it is
    // closed once, after the wait.
    let waited = unsafe { WaitForSingleObject(process, millis) };
    // SAFETY: as above.
    unsafe { CloseHandle(process) };
    if waited == WAIT_TIMEOUT {
        tracing::warn!(
            "the app before the update, pid {pid}, still runs after {} s",
            EXIT_WAIT.as_secs()
        );
    }
}

/// Only the Windows zip restarts itself after an update.
#[cfg(not(windows))]
pub fn wait_for_exit(_pid: u32) {}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use super::*;
    use crate::zip_archive::tests::{Item, zip};

    #[test]
    fn a_failed_check_names_its_reason_in_plain_words() {
        let reason = |error: ureq::Error| CheckError::Http(error).reason();

        assert_eq!(
            reason(ureq::Error::StatusCode(403)),
            "GitHub answered with error 403"
        );
        assert_eq!(reason(ureq::Error::HostNotFound), "cannot reach GitHub");
        assert_eq!(reason(ureq::Error::ConnectionFailed), "cannot reach GitHub");
        assert_eq!(
            reason(ureq::Error::Io(io::ErrorKind::ConnectionReset.into())),
            "cannot reach GitHub"
        );
        assert_eq!(
            reason(ureq::Error::Timeout(ureq::Timeout::Global)),
            "GitHub did not answer in time"
        );
        let answer = CheckError::from(Release::from_github("{}").unwrap_err());
        assert!(
            answer
                .reason()
                .starts_with("GitHub's answer does not read as a release: "),
            "{}",
            answer.reason()
        );
    }

    #[test]
    fn the_release_of_a_tag_is_asked_of_githubs_api() {
        assert_eq!(
            format!("{TAG_URL}9.1.0"),
            "https://api.github.com/repos/Henauxg/yetack/releases/tags/v9.1.0"
        );
    }

    fn placement(folder: &Path) -> Placement {
        Placement {
            app: folder.join("yetack-desktop.exe"),
            folder: folder.to_owned(),
            daemons: daemons_in(folder),
        }
    }

    /// The daemons, which the update moves before the program.
    fn daemons(files: &Placement) -> Vec<&Path> {
        files.daemons.iter().map(PathBuf::as_path).collect()
    }

    /// An unpack of the `targets` and the `program`, which the move takes last.
    fn staged(targets: &[&Path], program: &Path) -> Staged {
        Staged {
            targets: targets.iter().map(|&target| target.to_owned()).collect(),
            program: Some(program.to_owned()),
            folders: Vec::new(),
            retired: Vec::new(),
        }
    }

    fn rename(from: &Path, to: &Path) -> io::Result<()> {
        fs::rename(from, to)
    }

    fn read(path: &Path) -> String {
        fs::read_to_string(path).unwrap()
    }

    fn names(folder: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// Every file and folder under `folder`, with `/` between the parts, and each file's text.
    fn tree(folder: &Path) -> Vec<(String, Option<String>)> {
        let mut found = Vec::new();
        let mut folders = vec![(folder.to_owned(), String::new())];
        while let Some((path, prefix)) = folders.pop() {
            for entry in fs::read_dir(&path).unwrap() {
                let entry = entry.unwrap();
                let name = format!("{prefix}{}", entry.file_name().to_string_lossy());
                if entry.file_type().unwrap().is_dir() {
                    folders.push((entry.path(), format!("{name}/")));
                    found.push((name, None));
                } else {
                    found.push((name, Some(read(&entry.path()))));
                }
            }
        }
        found.sort();
        found
    }

    fn asset(name: &str) -> ReleaseAsset {
        ReleaseAsset {
            name: name.to_owned(),
            url: format!("https://github.com/Henauxg/yetack/releases/download/v9.1.0/{name}"),
            size: 10,
        }
    }

    fn assets() -> WindowsAssets {
        WindowsAssets {
            zip: asset("yetack-desktop-9.1.0-windows-x64.zip"),
            checksums: asset(CHECKSUMS_NAME),
        }
    }

    /// The entries of a release's zip, as the release's `tar -a` writes them.
    fn release_items() -> Vec<Item> {
        vec![
            Item::file("yetack-desktop.exe", b"new app"),
            Item::file("yetack-x86_64-linux", b"new x86_64 daemon"),
            Item::file("yetack-aarch64-linux", b"new aarch64 daemon"),
            Item::file("LICENSE", b"new license"),
            Item::folder("speech"),
            Item::file("speech/ggml-base.dll", b"new ggml-base"),
            Item::file("speech/ggml.dll", b"new ggml"),
            Item::file("speech/ggml-cpu-x64.dll", b"new cpu module"),
            Item::stored("speech/transcribe.dll", b"new library"),
        ]
    }

    fn downloaded(zip: Vec<u8>) -> Downloaded {
        let sum = server_daemon::hex(&Sha256::digest(&zip));
        Downloaded {
            checksums: Checksums::parse(&format!("{sum}  yetack-desktop-9.1.0-windows-x64.zip\n")),
            zip,
        }
    }

    /// An app's folder of the version before, with dictation's files, a CPU module that the new
    /// release dropped, and files of the user's.
    fn installed(folder: &Path) -> Placement {
        let files = placement(folder);
        fs::write(&files.app, "old app").unwrap();
        fs::write(&files.daemons[0], "old x86_64 daemon").unwrap();
        fs::write(folder.join("LICENSE"), "old license").unwrap();
        fs::create_dir(folder.join("speech")).unwrap();
        fs::write(folder.join("speech/ggml.dll"), "old ggml").unwrap();
        fs::write(folder.join("speech/transcribe.dll"), "old library").unwrap();
        fs::write(folder.join("speech/ggml-cpu-gone.DLL"), "dropped module").unwrap();
        fs::write(folder.join("speech/notes.txt"), "the user's own").unwrap();
        fs::write(folder.join("notes.txt"), "the user's own").unwrap();
        files
    }

    #[test]
    fn a_good_zip_unpacks_to_the_new_files_the_swap_expects() {
        let temp = tempfile::tempdir().unwrap();
        let mut files = installed(temp.path());
        // A program the user renamed still takes the zip's program.
        fs::rename(&files.app, temp.path().join("Yetack.exe")).unwrap();
        files.app = temp.path().join("Yetack.exe");

        let staged = unpack(&files, &zip(&release_items()), Part::Whole).unwrap();

        let new = |name: &str| read(&with_suffix(&temp.path().join(name), NEW_SUFFIX));
        assert_eq!(new("Yetack.exe"), "new app");
        assert_eq!(new("yetack-x86_64-linux"), "new x86_64 daemon");
        assert_eq!(new("yetack-aarch64-linux"), "new aarch64 daemon");
        assert_eq!(new("LICENSE"), "new license");
        assert_eq!(new("speech/ggml-cpu-x64.dll"), "new cpu module");
        assert_eq!(new("speech/transcribe.dll"), "new library");
        assert_eq!(staged.targets.len(), 7);
        assert_eq!(staged.program, Some(files.app.clone()));
        assert!(staged.folders.is_empty(), "speech\\ was there");
        assert_eq!(
            staged.retired,
            [temp.path().join("speech").join("ggml-cpu-gone.DLL")]
        );
        assert_eq!(
            read(&temp.path().join("speech/ggml-cpu-gone.DLL")),
            "dropped module",
            "nothing moves before the move"
        );
        staged.keep();
    }

    #[test]
    fn the_program_moves_last() {
        let temp = tempfile::tempdir().unwrap();
        let files = installed(temp.path());
        let staged = unpack(&files, &zip(&release_items()), Part::Whole).unwrap();
        let moves = RefCell::new(Vec::new());

        replace_step(staged, |from: &Path, to: &Path| {
            moves.borrow_mut().push((from.to_owned(), to.to_owned()));
            fs::rename(from, to)
        })
        .unwrap();

        let moves = moves.into_inner();
        let retired = temp.path().join("speech").join("ggml-cpu-gone.DLL");
        assert!(moves.contains(&(retired.clone(), with_suffix(&retired, OLD_SUFFIX))));
        assert_eq!(
            moves[moves.len() - 2..],
            [
                (files.app.clone(), with_suffix(&files.app, OLD_SUFFIX)),
                (with_suffix(&files.app, NEW_SUFFIX), files.app.clone()),
            ]
        );
    }

    #[test]
    fn a_failure_on_the_program_puts_the_whole_update_back() {
        // The program, moved last, refuses to move aside, or its new file to take its place.
        for aside in [true, false] {
            let temp = tempfile::tempdir().unwrap();
            let files = installed(temp.path());
            let before = tree(temp.path());
            let staged = unpack(&files, &zip(&release_items()), Part::Whole).unwrap();
            let refused = if aside {
                [(files.app.clone(), with_suffix(&files.app, OLD_SUFFIX))]
            } else {
                [(with_suffix(&files.app, NEW_SUFFIX), files.app.clone())]
            };

            let error = replace_step(staged, refusing(&refused)).unwrap_err();

            assert!(matches!(error, ReplaceError::Moved(_)), "{error}");
            assert_eq!(tree(temp.path()), before, "{refused:?}");
        }
    }

    /// The app may end between any two moves. The next start then has every file in place, old or
    /// new, and no file of the update's. The program stays the old one until its own move ends,
    /// so that it offers the update again.
    #[test]
    fn the_start_after_a_move_cut_short_has_every_file_in_place() {
        let versions = |name: &str| -> [&str; 2] {
            match name {
                "yetack-desktop.exe" => ["old app", "new app"],
                "yetack-x86_64-linux" => ["old x86_64 daemon", "new x86_64 daemon"],
                "LICENSE" => ["old license", "new license"],
                "speech/ggml.dll" => ["old ggml", "new ggml"],
                _ => ["old library", "new library"],
            }
        };
        let had = [
            "yetack-desktop.exe",
            "yetack-x86_64-linux",
            "LICENSE",
            "speech/ggml.dll",
            "speech/transcribe.dll",
        ];
        let mut stop = 0;
        loop {
            let temp = tempfile::tempdir().unwrap();
            let files = installed(temp.path());
            let staged = unpack(&files, &zip(&release_items()), Part::Whole).unwrap();
            let renames = Cell::new(0);
            let ends_here = |from: &Path, to: &Path| {
                renames.set(renames.get() + 1);
                if renames.get() > stop {
                    return Err(io::Error::other("the app ended"));
                }
                fs::rename(from, to)
            };
            let ended = {
                let mut moved = Vec::new();
                let program = staged.program.as_deref();
                move_all(
                    &staged.targets(),
                    &staged.retired(),
                    program,
                    &ends_here,
                    &mut moved,
                )
                .is_err()
            };
            staged.keep();

            files.remove_leftovers();

            let app = read(&files.app);
            assert_eq!(app, if ended { "old app" } else { "new app" }, "{stop}");
            for name in had {
                let text = read(&temp.path().join(name));
                assert!(versions(name).contains(&text.as_str()), "{stop}: {name}");
            }
            for (name, _) in tree(temp.path()) {
                assert!(!is_update_file(&name), "{stop}: {name}");
            }
            assert_eq!(read(&temp.path().join("notes.txt")), "the user's own");
            assert_eq!(
                read(&temp.path().join("speech/notes.txt")),
                "the user's own"
            );
            if !ended {
                break;
            }
            stop += 1;
        }
    }

    #[test]
    fn the_whole_update_puts_every_file_in_place_and_the_start_tidies() {
        let temp = tempfile::tempdir().unwrap();
        let files = installed(temp.path());
        let staged = unpack(&files, &zip(&release_items()), Part::Whole).unwrap();

        replace_step(staged, rename).unwrap();

        assert_eq!(read(&files.app), "new app");
        assert_eq!(read(&files.daemons[1]), "new aarch64 daemon");
        assert_eq!(read(&temp.path().join("speech/ggml.dll")), "new ggml");
        assert_eq!(
            read(&temp.path().join("speech/ggml.dll.old")),
            "old ggml",
            "a DLL in use moves aside"
        );
        assert_eq!(
            read(&temp.path().join("speech/ggml-cpu-gone.DLL.old")),
            "dropped module",
            "a DLL the zip lacks moves aside too, so ggml cannot load it"
        );
        files.remove_leftovers();
        assert_eq!(
            names(temp.path()),
            [
                "LICENSE",
                "notes.txt",
                "speech",
                "yetack-aarch64-linux",
                "yetack-desktop.exe",
                "yetack-x86_64-linux"
            ]
        );
        assert_eq!(
            names(&temp.path().join("speech")),
            [
                "ggml-base.dll",
                "ggml-cpu-x64.dll",
                "ggml.dll",
                "notes.txt",
                "transcribe.dll"
            ]
        );
    }

    #[test]
    fn a_failed_move_puts_back_the_dlls_it_retired() {
        let temp = tempfile::tempdir().unwrap();
        let files = installed(temp.path());
        let speech = temp.path().join("speech");
        fs::write(speech.join("ggml-cpu-zz.dll"), "another dropped module").unwrap();
        let before = tree(temp.path());
        let staged = unpack(&files, &zip(&release_items()), Part::Whole).unwrap();
        // The second DLL to retire refuses to move, after the first moved aside.
        let refused = [(
            speech.join("ggml-cpu-zz.dll"),
            speech.join("ggml-cpu-zz.dll.old"),
        )];

        let error = replace_step(staged, refusing(&refused)).unwrap_err();

        assert!(matches!(error, ReplaceError::Moved(_)), "{error}");
        assert_eq!(tree(temp.path()), before);
    }

    #[test]
    fn dictations_files_retire_the_dlls_their_zip_lacks() {
        let temp = tempfile::tempdir().unwrap();
        let files = placement(temp.path());
        fs::write(&files.app, "app").unwrap();
        let speech = temp.path().join("speech");
        fs::create_dir(&speech).unwrap();
        fs::write(speech.join("ggml.dll"), "part of a set").unwrap();
        fs::write(speech.join("ggml-cpu-gone.dll"), "dropped module").unwrap();

        let staged = unpack(&files, &zip(&release_items()), Part::Speech).unwrap();
        replace_step(staged, rename).unwrap();
        files.remove_leftovers();

        assert_eq!(
            names(&speech),
            [
                "ggml-base.dll",
                "ggml-cpu-x64.dll",
                "ggml.dll",
                "transcribe.dll"
            ]
        );
        assert_eq!(read(&speech.join("ggml.dll")), "new ggml");
    }

    /// The release's zip comes from Windows' own `tar`, as docs/releasing.md writes it.
    #[cfg(windows)]
    #[test]
    fn a_zip_from_windows_tar_unpacks() {
        let release = tempfile::tempdir().unwrap();
        let made = release.path().join("zip");
        fs::create_dir_all(made.join("speech")).unwrap();
        let files = [
            "yetack-desktop.exe",
            "yetack-x86_64-linux",
            "yetack-aarch64-linux",
            "LICENSE",
            "speech/ggml-base.dll",
            "speech/ggml.dll",
            "speech/transcribe.dll",
        ];
        for name in files {
            fs::write(made.join(name), format!("made-up {name} ").repeat(500)).unwrap();
        }
        fs::write(made.join("speech/empty.dll"), "").unwrap();
        let archive = release.path().join("release.zip");
        let tar = Path::new(&std::env::var_os("SystemRoot").unwrap()).join(r"System32\tar.exe");
        let status = Command::new(tar)
            .args(["-a", "-c", "-f"])
            .arg(&archive)
            .arg("-C")
            .arg(&made)
            .args(&files[..4])
            .arg("speech")
            .status()
            .unwrap();
        assert!(status.success());
        let app = tempfile::tempdir().unwrap();
        let placement = placement(app.path());

        let staged = unpack(&placement, &fs::read(&archive).unwrap(), Part::Whole).unwrap();
        replace_step(staged, rename).unwrap();

        for name in files {
            assert_eq!(
                read(&app.path().join(name)),
                format!("made-up {name} ").repeat(500),
                "{name}"
            );
        }
        assert_eq!(read(&app.path().join("speech/empty.dll")), "");
    }

    #[test]
    fn a_rejected_zip_changes_nothing_on_disk() {
        let mut bad_crc = release_items();
        // The last entry, so that the files before it were written.
        if let Some(last) = bad_crc.last_mut() {
            last.crc = Some(0x1234_5678);
        }
        let with = |extra: Item| {
            let mut items = release_items();
            items.push(extra);
            items
        };
        let without = |name: &str| {
            let mut items = release_items();
            items.retain(|item| item.name != name.as_bytes());
            items
        };
        let cases = [
            (bad_crc, "speech/transcribe.dll does not match its CRC-32"),
            (
                with(Item::file("../outside.dll", b"x")),
                "the name \"../outside.dll\" climbs out of its folder with ..",
            ),
            (
                with(Item::file(r"speech\x.dll", b"x")),
                "the name \"speech\\\\x.dll\" holds a backslash",
            ),
            (
                with(Item::file("speech/GGML.dll", b"x")),
                "it holds speech/ggml.dll and speech/GGML.dll, whose names differ only by case",
            ),
            (with(Item::file("LICENSE", b"x")), "it holds LICENSE twice"),
            (
                with(Item {
                    size: Some(129 * 1024 * 1024),
                    ..Item::file("big.dll", b"x")
                }),
                "big.dll unpacks to more than 128 MB",
            ),
            (
                with(Item::file("yetack-desktop.exe.new", b"x")),
                "yetack-desktop.exe.new, whose name ends as the update's own files do",
            ),
            (
                without("yetack-aarch64-linux"),
                "lacks yetack-aarch64-linux",
            ),
            (
                without("speech/transcribe.dll"),
                "lacks speech/transcribe.dll",
            ),
        ];

        for (items, said) in cases {
            let temp = tempfile::tempdir().unwrap();
            let files = installed(temp.path());
            let before = tree(temp.path());

            let error = unpack(&files, &zip(&items), Part::Whole).unwrap_err();

            assert!(error.to_string().contains(said), "{error}");
            assert_eq!(tree(temp.path()), before, "{said}");
        }
    }

    #[test]
    fn a_zip_with_two_files_for_one_place_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let mut files = installed(temp.path());
        // The user renamed the program to the name of another file of the zip.
        fs::rename(&files.app, temp.path().join("Yetack.exe")).unwrap();
        files.app = temp.path().join("Yetack.exe");
        let before = tree(temp.path());
        let mut items = release_items();
        items.push(Item::file("yetack.EXE", b"another program"));

        let error = unpack(&files, &zip(&items), Part::Whole).unwrap_err();

        assert_eq!(
            error.to_string(),
            "The release's zip holds yetack-desktop.exe and yetack.EXE, which would take the same place beside the app."
        );
        assert_eq!(tree(temp.path()), before);
    }

    #[test]
    fn a_rejected_zip_removes_the_speech_folder_it_made() {
        let temp = tempfile::tempdir().unwrap();
        let files = placement(temp.path());
        fs::write(&files.app, "app").unwrap();
        let mut items = release_items();
        if let Some(last) = items.last_mut() {
            last.crc = Some(0x1234_5678);
        }

        let error = unpack(&files, &zip(&items), Part::Speech).unwrap_err();

        assert!(matches!(error, CheckFileError::Archive(_)), "{error}");
        assert_eq!(names(temp.path()), ["yetack-desktop.exe"]);
    }

    #[test]
    fn dictations_files_take_only_the_speech_folder() {
        let temp = tempfile::tempdir().unwrap();
        let files = placement(temp.path());
        fs::write(&files.app, "app").unwrap();

        let staged = unpack(&files, &zip(&release_items()), Part::Speech).unwrap();
        assert_eq!(staged.folders, [temp.path().join("speech")]);
        replace_step(staged, rename).unwrap();

        assert_eq!(names(temp.path()), ["speech", "yetack-desktop.exe"]);
        assert_eq!(read(&files.app), "app");
        assert_eq!(
            names(&temp.path().join("speech")),
            [
                "ggml-base.dll",
                "ggml-cpu-x64.dll",
                "ggml.dll",
                "transcribe.dll"
            ]
        );
    }

    #[test]
    fn a_zip_without_the_speech_folder_gives_no_dictation_files() {
        let temp = tempfile::tempdir().unwrap();
        let files = placement(temp.path());
        let mut items = release_items();
        items.retain(|item| !item.name.starts_with(b"speech"));

        let error = unpack(&files, &zip(&items), Part::Speech).unwrap_err();

        assert_eq!(
            error.to_string(),
            "The release's zip lacks speech/transcribe.dll."
        );
        assert!(names(temp.path()).is_empty());
    }

    #[test]
    fn the_zip_must_match_its_checksum_before_anything_reads_it() {
        let temp = tempfile::tempdir().unwrap();
        let files = installed(temp.path());
        let before = tree(temp.path());
        let mut wrong = downloaded(b"not a zip at all".to_vec());
        wrong.zip = zip(&release_items());
        let unlisted = Downloaded {
            checksums: Checksums::from(""),
            zip: zip(&release_items()),
        };
        let not_a_zip = downloaded(b"not a zip at all".to_vec());

        assert_eq!(
            check_step(&files, &assets(), Part::Whole, &wrong)
                .unwrap_err()
                .to_string(),
            "The download of yetack-desktop-9.1.0-windows-x64.zip does not match the checksum the release lists."
        );
        assert_eq!(
            check_step(&files, &assets(), Part::Whole, &unlisted)
                .unwrap_err()
                .to_string(),
            "SHA256SUMS lists no checksum for yetack-desktop-9.1.0-windows-x64.zip."
        );
        assert!(matches!(
            check_step(&files, &assets(), Part::Whole, &not_a_zip),
            Err(CheckFileError::Archive(ZipError::Damaged(_)))
        ));
        assert_eq!(tree(temp.path()), before);

        let good = downloaded(zip(&release_items()));
        let staged = check_step(&files, &assets(), Part::Whole, &good).unwrap();
        assert_eq!(staged.targets.len(), 7);
        assert_eq!(staged.program, Some(files.app.clone()));
    }

    #[test]
    fn a_cancelled_run_deletes_what_it_unpacked() {
        let temp = tempfile::tempdir().unwrap();
        let files = placement(temp.path());
        fs::write(&files.app, "app").unwrap();
        let staged = unpack(&files, &zip(&release_items()), Part::Speech).unwrap();
        assert!(names(temp.path()).contains(&"speech".to_owned()));

        drop(staged);

        assert_eq!(names(temp.path()), ["yetack-desktop.exe"]);
    }

    #[test]
    fn a_write_error_names_the_file_on_disk() {
        let temp = tempfile::tempdir().unwrap();
        let files = installed(temp.path());
        // A folder where the license's new file goes cannot be written as a file.
        let blocked = temp.path().join("LICENSE.new");
        fs::create_dir(&blocked).unwrap();

        let error = unpack(&files, &zip(&release_items()), Part::Whole).unwrap_err();

        assert!(
            matches!(&error, CheckFileError::Write { path, .. } if *path == blocked),
            "{error}"
        );
        assert_eq!(read(&files.app), "old app");
        assert!(!with_suffix(&files.app, NEW_SUFFIX).exists());
    }

    #[test]
    fn the_new_files_take_the_old_ones_place() {
        let temp = tempfile::tempdir().unwrap();
        let files = placement(temp.path());
        fs::write(&files.app, "old app").unwrap();
        fs::write(with_suffix(&files.app, NEW_SUFFIX), "new app").unwrap();
        for daemon in &files.daemons {
            fs::write(daemon, "old daemon").unwrap();
            fs::write(with_suffix(daemon, NEW_SUFFIX), "new daemon").unwrap();
        }

        put_in_place(&daemons(&files), &[], Some(&files.app), rename).unwrap();

        assert_eq!(read(&files.app), "new app");
        assert_eq!(read(&files.daemons[0]), "new daemon");
        assert_eq!(read(&files.daemons[1]), "new daemon");
        assert_eq!(read(&with_suffix(&files.app, OLD_SUFFIX)), "old app");
        assert_eq!(
            read(&with_suffix(&files.daemons[1], OLD_SUFFIX)),
            "old daemon"
        );

        files.remove_leftovers();
        assert_eq!(
            names(temp.path()),
            [
                "yetack-aarch64-linux",
                "yetack-desktop.exe",
                "yetack-x86_64-linux"
            ]
        );
    }

    #[test]
    fn a_file_moved_aside_goes_back_while_nothing_took_its_place() {
        let temp = tempfile::tempdir().unwrap();
        let files = placement(temp.path());
        fs::write(&files.app, "app").unwrap();
        fs::write(with_suffix(&files.app, OLD_SUFFIX), "old app").unwrap();
        fs::write(with_suffix(&files.daemons[0], OLD_SUFFIX), "only daemon").unwrap();
        fs::write(with_suffix(&files.daemons[0], NEW_SUFFIX), "partial").unwrap();

        files.remove_leftovers();

        assert_eq!(
            names(temp.path()),
            ["yetack-desktop.exe", "yetack-x86_64-linux"]
        );
        assert_eq!(read(&files.daemons[0]), "only daemon");
    }

    #[test]
    fn the_start_puts_back_an_old_file_whose_place_is_empty() {
        let temp = tempfile::tempdir().unwrap();
        let files = placement(temp.path());
        fs::write(with_suffix(&files.app, OLD_SUFFIX), "old app").unwrap();
        fs::write(with_suffix(&files.app, NEW_SUFFIX), "new app").unwrap();
        fs::write(&files.daemons[0], "daemon").unwrap();

        files.remove_leftovers();

        assert_eq!(read(&files.app), "old app");
        assert_eq!(
            names(temp.path()),
            ["yetack-desktop.exe", "yetack-x86_64-linux"]
        );
    }

    #[test]
    fn the_start_tidies_the_speech_folder_and_the_license() {
        let temp = tempfile::tempdir().unwrap();
        let files = installed(temp.path());
        let speech = temp.path().join("speech");
        fs::write(speech.join("ggml.dll.old"), "older ggml").unwrap();
        fs::write(speech.join("ggml-base.dll.old"), "only ggml-base").unwrap();
        fs::write(speech.join("ggml-base.dll.new"), "partial").unwrap();
        fs::write(speech.join("ggml-cpu-x64.dll.new"), "partial").unwrap();
        // Retired: moved aside with no new file for its place.
        fs::write(speech.join("ggml-cpu-old.dll.old"), "dropped module").unwrap();
        fs::write(temp.path().join("LICENSE.old"), "older license").unwrap();
        fs::write(temp.path().join("notes.txt.old"), "the user's own").unwrap();

        files.remove_leftovers();

        assert_eq!(
            names(&speech),
            [
                "ggml-base.dll",
                "ggml-cpu-gone.DLL",
                "ggml.dll",
                "notes.txt",
                "transcribe.dll"
            ]
        );
        assert_eq!(read(&speech.join("ggml-base.dll")), "only ggml-base");
        assert_eq!(read(&speech.join("ggml.dll")), "old ggml");
        assert!(!temp.path().join("LICENSE.old").exists());
        assert!(
            temp.path().join("notes.txt.old").exists(),
            "the update leaves the user's files alone"
        );
    }

    /// A zip of a version that carried no ARM daemon gets one with its next update.
    #[test]
    fn a_missing_daemon_takes_the_new_one_and_an_old_leftover_goes() {
        let temp = tempfile::tempdir().unwrap();
        let files = placement(temp.path());
        fs::write(&files.app, "old app").unwrap();
        fs::write(with_suffix(&files.app, OLD_SUFFIX), "older app").unwrap();
        fs::write(with_suffix(&files.app, NEW_SUFFIX), "new app").unwrap();
        fs::write(&files.daemons[0], "old daemon").unwrap();
        for daemon in &files.daemons {
            fs::write(with_suffix(daemon, NEW_SUFFIX), "new daemon").unwrap();
        }

        put_in_place(&daemons(&files), &[], Some(&files.app), rename).unwrap();

        assert_eq!(read(&files.daemons[1]), "new daemon");
        assert_eq!(read(&with_suffix(&files.app, OLD_SUFFIX)), "old app");
        assert!(!with_suffix(&files.daemons[1], OLD_SUFFIX).exists());
    }

    #[test]
    fn a_failed_move_puts_the_moved_files_back() {
        let temp = tempfile::tempdir().unwrap();
        let files = with_all_files(temp.path());
        // The aarch64 daemon's new file is missing, so its move fails after the x86_64 daemon's.

        let error = put_in_place(&daemons(&files), &[], Some(&files.app), rename).unwrap_err();

        assert!(matches!(error, ReplaceError::Moved(_)), "{error}");
        assert_eq!(read(&files.app), "old app");
        assert_eq!(read(&files.daemons[0]), "old daemon");
        assert_eq!(
            read(&with_suffix(&files.daemons[0], NEW_SUFFIX)),
            "new daemon"
        );
        files.remove_leftovers();
        assert_eq!(
            names(temp.path()),
            ["yetack-desktop.exe", "yetack-x86_64-linux"]
        );
    }

    #[test]
    fn after_update_names_a_pid() {
        let arguments = |words: &[&str]| -> Vec<String> {
            words.iter().map(|word| (*word).to_owned()).collect()
        };

        assert_eq!(
            after_update(&arguments(&["--after-update", "4242"])),
            Some(4242)
        );
        assert_eq!(after_update(&arguments(&["--after-update"])), None);
        assert_eq!(after_update(&arguments(&["--after-update", "soon"])), None);
        assert_eq!(after_update(&arguments(&["--demo"])), None);
    }

    /// A `rename` that refuses to move `from` to `to`, and moves every other file.
    fn refusing(refused: &[(PathBuf, PathBuf)]) -> impl Fn(&Path, &Path) -> io::Result<()> {
        move |from: &Path, to: &Path| {
            let pair = (from.to_owned(), to.to_owned());
            if refused.contains(&pair) {
                return Err(io::Error::other("refused"));
            }
            fs::rename(from, to)
        }
    }

    fn with_all_files(folder: &Path) -> Placement {
        let files = placement(folder);
        fs::write(&files.app, "old app").unwrap();
        fs::write(&files.daemons[0], "old daemon").unwrap();
        fs::write(with_suffix(&files.app, NEW_SUFFIX), "new app").unwrap();
        fs::write(with_suffix(&files.daemons[0], NEW_SUFFIX), "new daemon").unwrap();
        files
    }

    #[test]
    fn a_rollback_that_fails_deletes_nothing_and_says_where_the_files_are() {
        let temp = tempfile::tempdir().unwrap();
        let files = with_all_files(temp.path());
        let daemon = &files.daemons[0];
        let daemon_new = with_suffix(daemon, NEW_SUFFIX);
        let daemon_old = with_suffix(daemon, OLD_SUFFIX);
        let refused = [
            (with_suffix(&files.app, NEW_SUFFIX), files.app.clone()),
            (daemon_old.clone(), daemon.clone()),
        ];

        let staged = staged(&[daemon.as_path()], &files.app);
        let error = replace_step(staged, refusing(&refused)).unwrap_err();

        assert!(matches!(error, ReplaceError::NotRestored { .. }), "{error}");
        assert!(
            !daemon.exists(),
            "the rollback stopped before the old daemon came back"
        );
        assert_eq!(read(&daemon_new), "new daemon");
        assert_eq!(read(&daemon_old), "old daemon");
        let message = error.to_string();
        let said = |path: &Path| message.contains(&path.display().to_string());
        assert!(said(&daemon_new) && said(&daemon_old), "{message}");
        assert!(message.contains("Nothing was deleted."), "{message}");

        files.remove_leftovers();

        assert_eq!(read(daemon), "old daemon", "the next start puts it back");
        assert_eq!(read(&files.app), "old app");
        assert_eq!(
            names(temp.path()),
            ["yetack-desktop.exe", "yetack-x86_64-linux"]
        );
    }

    #[test]
    fn a_move_that_fails_and_comes_back_deletes_the_new_files() {
        let temp = tempfile::tempdir().unwrap();
        let files = with_all_files(temp.path());
        let refused = [(
            with_suffix(&files.daemons[0], NEW_SUFFIX),
            files.daemons[0].clone(),
        )];

        let staged = staged(&[files.daemons[0].as_path()], &files.app);
        let error = replace_step(staged, refusing(&refused)).unwrap_err();

        assert!(matches!(error, ReplaceError::Moved(_)), "{error}");
        assert_eq!(read(&files.app), "old app");
        assert_eq!(read(&files.daemons[0]), "old daemon");
        assert_eq!(
            names(temp.path()),
            ["yetack-desktop.exe", "yetack-x86_64-linux"]
        );
    }

    #[test]
    fn a_failure_on_the_last_daemon_puts_back_the_other_daemon() {
        let temp = tempfile::tempdir().unwrap();
        let files = with_all_files(temp.path());
        let arm = &files.daemons[1];
        fs::write(arm, "old arm daemon").unwrap();
        fs::write(with_suffix(arm, NEW_SUFFIX), "new arm daemon").unwrap();
        let refused = [(with_suffix(arm, NEW_SUFFIX), arm.clone())];

        let staged = staged(&daemons(&files), &files.app);
        let error = replace_step(staged, refusing(&refused)).unwrap_err();

        assert!(matches!(error, ReplaceError::Moved(_)), "{error}");
        assert_eq!(read(&files.app), "old app");
        assert_eq!(read(&files.daemons[0]), "old daemon");
        assert_eq!(read(arm), "old arm daemon");
        assert_eq!(
            names(temp.path()),
            [
                "yetack-aarch64-linux",
                "yetack-desktop.exe",
                "yetack-x86_64-linux"
            ]
        );
    }

    #[test]
    fn a_failure_on_the_first_file_moves_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let files = with_all_files(temp.path());
        // A folder where the daemon's old file goes cannot be deleted as a file.
        let daemon_old = with_suffix(&files.daemons[0], OLD_SUFFIX);
        fs::create_dir(&daemon_old).unwrap();
        fs::write(daemon_old.join("inside"), "").unwrap();

        let error = put_in_place(&daemons(&files), &[], Some(&files.app), rename).unwrap_err();

        assert!(matches!(error, ReplaceError::Moved(_)), "{error}");
        assert_eq!(read(&files.app), "old app");
        assert_eq!(read(&files.daemons[0]), "old daemon");
        assert_eq!(read(&with_suffix(&files.app, NEW_SUFFIX)), "new app");
        assert_eq!(
            read(&with_suffix(&files.daemons[0], NEW_SUFFIX)),
            "new daemon"
        );
    }

    /// A body that counts the reads asked of it, and ends at once.
    struct CountedReads(usize);

    impl Read for CountedReads {
        fn read(&mut self, _buffer: &mut [u8]) -> io::Result<usize> {
            self.0 += 1;
            Ok(0)
        }
    }

    /// A body whose connection breaks.
    struct Broken;

    impl Read for Broken {
        fn read(&mut self, _buffer: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::from(io::ErrorKind::ConnectionReset))
        }
    }

    #[test]
    fn a_cancel_stops_the_download_before_its_next_read() {
        let (progress, receiver) = mpsc::unbounded_channel();
        drop(receiver);
        let mut body = CountedReads(0);
        let mut done = 0;

        let error = read_body(&mut body, &assets().zip, &mut done, &progress).unwrap_err();

        assert!(matches!(error, DownloadError::Cancelled), "{error}");
        assert_eq!(body.0, 0);
    }

    #[test]
    fn a_download_past_the_limit_stops() {
        let (progress, _receiver) = mpsc::unbounded_channel();
        let mut done = MAX_DOWNLOAD_BYTES - 3;

        let error = read_body(
            &mut io::Cursor::new(b"ten bytes!".to_vec()),
            &assets().zip,
            &mut done,
            &progress,
        )
        .unwrap_err();

        assert!(matches!(error, DownloadError::TooLarge), "{error}");
        assert_eq!(
            error.to_string(),
            "The release's files weigh more than 200 MB."
        );
    }

    #[test]
    fn a_download_keeps_its_bytes_and_reports_them() {
        let (progress, mut receiver) = mpsc::unbounded_channel();
        let mut done = 400;

        let bytes = read_body(
            &mut io::Cursor::new(b"new zip".to_vec()),
            &assets().zip,
            &mut done,
            &progress,
        )
        .unwrap();

        assert_eq!(bytes, b"new zip");
        assert_eq!(done, 407);
        assert_eq!(receiver.try_recv().ok(), Some(407));
    }

    #[test]
    fn the_download_takes_the_checksums_then_the_zip() {
        let (progress, _receiver) = mpsc::unbounded_channel();
        let mut opened = Vec::new();

        let got = download_from(&assets(), &progress, |asset| {
            opened.push(asset.name.clone());
            Ok(io::Cursor::new(asset.name.clone().into_bytes()))
        })
        .unwrap();

        assert_eq!(
            opened,
            [CHECKSUMS_NAME, "yetack-desktop-9.1.0-windows-x64.zip"]
        );
        assert_eq!(got.zip, b"yetack-desktop-9.1.0-windows-x64.zip");
    }

    #[test]
    fn a_broken_connection_fails_the_download() {
        let (progress, _receiver) = mpsc::unbounded_channel();

        let error = download_from(&assets(), &progress, |asset| {
            let body: Box<dyn Read> = if asset.name == CHECKSUMS_NAME {
                Box::new(io::Cursor::new(Vec::new()))
            } else {
                Box::new(Broken)
            };
            Ok(body)
        })
        .unwrap_err();

        assert!(
            error
                .to_string()
                .starts_with("Cannot download yetack-desktop-9.1.0-windows-x64.zip: "),
            "{error}"
        );
    }

    #[test]
    fn only_the_zip_tidies_its_folder_at_the_start() {
        let temp = tempfile::tempdir().unwrap();
        let files = placement(temp.path());
        fs::write(&files.app, "app").unwrap();
        fs::write(with_suffix(&files.app, OLD_SUFFIX), "old app").unwrap();

        for install in [
            InstallKind::Deb,
            InstallKind::Rpm,
            InstallKind::Tarball,
            InstallKind::Nix,
            InstallKind::Source,
        ] {
            remove_leftovers_of(install, || Ok(files.clone()));
            assert_eq!(
                names(temp.path()),
                ["yetack-desktop.exe", "yetack-desktop.exe.old"],
                "{install:?}"
            );
        }

        remove_leftovers_of(InstallKind::Zip, || Ok(files.clone()));
        assert_eq!(names(temp.path()), ["yetack-desktop.exe"]);
    }
}
