//! The app's own update: the latest release GitHub names, whether the app offers it, how this app
//! was installed, and the steps of the Windows zip's update, which downloads the release's zip,
//! checks it and puts its files in place of the app's. A Windows zip that came without dictation's
//! files takes them the same way from its own release.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use cockpit_app::{format, version_order};
use cockpit_protocol::{BuildCommit, HarnessVersion, ReleaseVersion, Timestamp};
use pulldown_cmark::{Event, Parser, Tag, TagEnd};
use serde::{Deserialize, Serialize};
use strum::{EnumString, IntoStaticStr, VariantArray};

use crate::desktop_state::{DesktopDialog, DesktopState};
use crate::voice_state::{Dictation, Unavailable};

/// Whether the app looks for its own new releases, the release the user skipped, and when the app
/// last looked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdatePrefs {
    /// Once a day, the app asks GitHub for its latest release.
    pub check: bool,
    /// The release the app no longer tells about. A newer one shows again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skipped: Option<ReleaseVersion>,
    /// When the last check got GitHub's answer, in Unix seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_check: Option<u64>,
    /// The newest Claude Code the last check found.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claude_code: Option<HarnessVersion>,
}

impl Default for UpdatePrefs {
    fn default() -> Self {
        Self {
            check: true,
            skipped: None,
            last_check: None,
            claude_code: None,
        }
    }
}

/// The release this app was built from. The app builds the daemon from its own tree, so the daemon
/// in the app tells the same release.
pub const APP_VERSION: &str = cockpit_protocol::RELEASE_VERSION;

/// The commit this app was built from, when its build knew it. The app builds the daemon from its
/// own tree, so the daemon in the app tells the same commit.
pub fn app_commit() -> Option<BuildCommit> {
    cockpit_protocol::build_commit()
}

/// The app's repository on GitHub, as `owner/name`. A macro, so that `concat!` builds its
/// addresses.
macro_rules! repository {
    () => {
        "Henauxg/yetack"
    };
}
pub(crate) use repository;

/// The repository's release pages.
pub const RELEASES_URL: &str = concat!("https://github.com/", repository!(), "/releases");

/// Where every file of a release downloads from. A release names its files' addresses, and the
/// app downloads none from anywhere else.
pub const DOWNLOAD_PREFIX: &str =
    concat!("https://github.com/", repository!(), "/releases/download/");

/// The most a release's files may weigh together.
pub const MAX_DOWNLOAD_BYTES: u64 = 200 * 1024 * 1024;

/// The file of a release that lists the checksum of each other file.
pub const CHECKSUMS_NAME: &str = "SHA256SUMS";

/// How many lines of the release notes the offer shows.
const NOTE_LINES: usize = 8;

/// The time between two checks for a new release.
pub const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// The shortest wait before the first check, so that it does not slow the start.
const FIRST_CHECK: Duration = Duration::from_secs(10);

/// How this app was installed, which decides how it updates. The build names it in
/// `YETACK_PACKAGE`: the release's Windows zip, its `.deb`, its `.rpm`, its tarball, or the flake.
/// Any other build is one from source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, EnumString, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "snake_case")]
pub enum InstallKind {
    Zip,
    Deb,
    Rpm,
    Tarball,
    Nix,
    Source,
}

impl InstallKind {
    pub fn of_this_build() -> Self {
        Self::from_package(option_env!("YETACK_PACKAGE"))
    }

    fn from_package(package: Option<&str>) -> Self {
        package
            .and_then(|word| word.parse().ok())
            .unwrap_or(Self::Source)
    }

    /// Only the zip replaces itself: apt, dnf or Nix own the packages' files, the tarball's
    /// `install.sh` puts its own in place, and a build from source is the user's own.
    pub fn updates_itself(self) -> bool {
        self == Self::Zip
    }

    /// The card's lead under its title: "You run 0.3.0, from Nix."
    pub fn lead(self, app_version: &str) -> String {
        match self {
            Self::Zip => format!("You run {app_version}."),
            Self::Deb => format!("You run {app_version}, from the .deb."),
            Self::Rpm => format!("You run {app_version}, from the .rpm."),
            Self::Tarball => format!("You run {app_version}, from the tarball."),
            Self::Nix => format!("You run {app_version}, from Nix."),
            Self::Source => format!("You run {app_version}, built from source."),
        }
    }

    /// What the About section says under a newer release, after when it came out.
    pub fn about_line(self) -> &'static str {
        match self {
            Self::Zip => "The update downloads it, checks it, and restarts the app.",
            Self::Deb => "Install its .deb to update.",
            Self::Rpm => "Install its .rpm to update.",
            Self::Tarball => "Run its tarball's install.sh to update.",
            Self::Nix => "Move to it in your Nix configuration to update.",
            Self::Source => "Build it from your checkout to update.",
        }
    }
}

/// The command that installs a release's `.deb`, from the folder it was downloaded to.
pub fn apt_command(version: &ReleaseVersion) -> String {
    format!("sudo apt install ./yetack_{version}_amd64.deb")
}

/// The command that installs a release's `.rpm`, from the folder it was downloaded to.
pub fn dnf_command(version: &ReleaseVersion) -> String {
    format!("sudo dnf install ./yetack-{version}-1.x86_64.rpm")
}

/// The commands that unpack a release's tarball and install it, from the folder it was
/// downloaded to.
pub fn tarball_command(version: &ReleaseVersion) -> String {
    let folder = format!("yetack-desktop-{version}-x86_64-linux");
    format!("tar xzf {folder}.tar.gz && ./{folder}/install.sh")
}

/// The commands that build a release in a checkout of the repository.
pub fn build_command(version: &ReleaseVersion) -> String {
    format!("git fetch --tags && git checkout v{version} && just build && just linux-daemon")
}

/// The release's Windows zip, which the Windows zip's update downloads and unpacks.
pub fn zip_asset_name(version: &ReleaseVersion) -> String {
    format!("yetack-desktop-{version}-windows-x64.zip")
}

/// A release, as GitHub's API names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// Without the tag's leading `v`.
    pub version: ReleaseVersion,
    pub published: Option<Timestamp>,
    /// Markdown.
    pub notes: String,
    /// Its page, as GitHub names it. `page()` checks it.
    pub html_url: String,
    pub assets: Vec<ReleaseAsset>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ReleaseAsset {
    pub name: String,
    #[serde(rename = "browser_download_url")]
    pub url: String,
    pub size: u64,
}

/// The fields of GitHub's answer the app reads.
#[derive(Deserialize)]
struct GitHubRelease {
    tag_name: String,
    published_at: Option<String>,
    body: Option<String>,
    html_url: String,
    #[serde(default)]
    assets: Vec<ReleaseAsset>,
}

/// Whether `text` is made of the characters a version has: letters, digits, `.` and `-`. The
/// card shows the version inside commands to copy, so nothing else may get in.
fn is_version_text(text: &str) -> bool {
    !text.is_empty()
        && text
            .chars()
            .all(|letter| letter.is_ascii_alphanumeric() || letter == '.' || letter == '-')
}

impl Release {
    /// Reads GitHub's answer for a release. A tag that is not a version does not read.
    pub fn from_github(json: &str) -> Result<Self, serde_json::Error> {
        use serde::de::Error as _;

        let read: GitHubRelease = serde_json::from_str(json)?;
        let version = read.tag_name.strip_prefix('v').unwrap_or(&read.tag_name);
        if !is_version_text(version) {
            return Err(serde_json::Error::custom(format!(
                "its tag {:?} is not a version",
                read.tag_name
            )));
        }
        let version = ReleaseVersion::new(version.to_owned());
        let published = read.published_at.as_deref().and_then(|text| {
            let moment: jiff::Timestamp = text.parse().ok()?;
            u64::try_from(moment.as_millisecond())
                .ok()
                .map(Timestamp::from_unix_millis)
        });
        Ok(Self {
            version,
            published,
            notes: read.body.unwrap_or_default(),
            html_url: read.html_url,
            assets: read.assets,
        })
    }

    /// Whether the release is newer than `version`. A version the app cannot read is not.
    pub fn is_newer_than(&self, version: &str) -> bool {
        version_order::compare(self.version.as_str(), version) == Some(Ordering::Greater)
    }

    /// Its page, when it is on the repository's GitHub. The list of releases otherwise.
    pub fn page(&self) -> &str {
        if self.html_url.starts_with(RELEASES_URL) {
            &self.html_url
        } else {
            RELEASES_URL
        }
    }

    /// The files the Windows zip's update downloads: the release's zip and its checksums. `None`
    /// when one is missing, downloads from elsewhere, or they weigh too much.
    pub fn windows_assets(&self) -> Option<WindowsAssets> {
        let asset = |name: &str| {
            self.assets
                .iter()
                .find(|asset| asset.name == name && asset.url.starts_with(DOWNLOAD_PREFIX))
                .cloned()
        };
        let assets = WindowsAssets {
            zip: asset(&zip_asset_name(&self.version))?,
            checksums: asset(CHECKSUMS_NAME)?,
        };
        (assets.total_size() <= MAX_DOWNLOAD_BYTES).then_some(assets)
    }
}

/// The files of a release that the Windows zip's update downloads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowsAssets {
    /// The Windows zip, with the app, its Linux daemons and dictation's files.
    pub zip: ReleaseAsset,
    pub checksums: ReleaseAsset,
}

impl WindowsAssets {
    /// What the release says the files weigh.
    pub fn total_size(&self) -> u64 {
        self.zip.size.saturating_add(self.checksums.size)
    }
}

/// A release's `SHA256SUMS`: a line `<hex>  <name>` per file.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Checksums(BTreeMap<String, String>);

impl Checksums {
    /// Reads the lines `sha256sum` writes, in text or binary mode (`*` before the name). A line
    /// without 64 hex digits is left out.
    pub fn parse(text: &str) -> Self {
        let mut sums = BTreeMap::new();
        for line in text.lines() {
            let Some((sum, name)) = line.split_once(' ') else {
                continue;
            };
            let name = name.trim_start_matches(' ');
            let name = name.strip_prefix('*').unwrap_or(name).trim_end();
            let is_sum = sum.len() == 64 && sum.chars().all(|digit| digit.is_ascii_hexdigit());
            if is_sum && !name.is_empty() {
                sums.insert(name.to_owned(), sum.to_ascii_lowercase());
            }
        }
        Self(sums)
    }

    /// The checksum of `name`, in lowercase hex.
    pub fn of(&self, name: &str) -> Option<&str> {
        self.0.get(name).map(String::as_str)
    }
}

impl From<&str> for Checksums {
    fn from(text: &str) -> Self {
        Self::parse(text)
    }
}

/// A step of the Windows zip's update, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, VariantArray)]
pub enum AppStep {
    Download,
    Check,
    Replace,
    Restart,
}

/// Where a step of the update stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepMark {
    Done,
    Now,
    Failed,
    ToCome,
}

/// Tells the runs of the update apart, so that a cancelled run's late news changes nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunId(u32);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunPhase {
    Running(AppStep),
    /// The new app is in place, at this path, and runs from the next start.
    Ready(PathBuf),
    Failed {
        step: AppStep,
        message: String,
    },
}

/// The Windows zip's update of the app, from "Update and restart".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateRun {
    pub id: RunId,
    pub version: ReleaseVersion,
    pub downloaded: u64,
    pub total: u64,
    pub phase: RunPhase,
}

impl UpdateRun {
    /// Whether "Cancel" still stops it: once the files move, they go to the end.
    pub fn offers_cancel(&self) -> bool {
        matches!(self.phase, RunPhase::Running(step) if step < AppStep::Replace)
    }

    /// The step under way or the one that failed. Ready waits for the restart.
    pub fn current_step(&self) -> AppStep {
        match self.phase {
            RunPhase::Running(step) | RunPhase::Failed { step, .. } => step,
            RunPhase::Ready(_) => AppStep::Restart,
        }
    }

    /// Why the run failed, when it did.
    pub fn failure(&self) -> Option<&str> {
        match &self.phase {
            RunPhase::Failed { message, .. } => Some(message),
            RunPhase::Running(_) | RunPhase::Ready(_) => None,
        }
    }

    /// Where `step` stands: done before the current step, failed or under way at it.
    pub fn mark(&self, step: AppStep) -> StepMark {
        match step.cmp(&self.current_step()) {
            Ordering::Less => StepMark::Done,
            Ordering::Equal if self.failure().is_some() => StepMark::Failed,
            Ordering::Equal => StepMark::Now,
            Ordering::Greater => StepMark::ToCome,
        }
    }

    /// The share done, for the sidebar's bar: the download is most of it.
    pub fn percent(&self) -> u8 {
        let downloaded = (self.downloaded.min(self.total) * 90)
            .checked_div(self.total)
            .unwrap_or(0);
        let percent = match self.phase {
            RunPhase::Running(AppStep::Download) => downloaded,
            RunPhase::Running(AppStep::Check) => 92,
            RunPhase::Running(AppStep::Replace | AppStep::Restart) | RunPhase::Ready(_) => 96,
            RunPhase::Failed { .. } => 0,
        };
        u8::try_from(percent).unwrap_or(100)
    }
}

/// Where the release check stands, for the line under the app's version.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum CheckState {
    /// No check ended since the app started.
    #[default]
    NotYet,
    Running,
    /// The last check got GitHub's answer, which named a newer release or not.
    Answered {
        newer: bool,
    },
    /// The last check failed, for this reason.
    Failed(String),
}

/// What the app knows of its own releases, and the update under way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppUpdate {
    pub install: InstallKind,
    /// The newest release the last check found, when it is newer than this app.
    pub release: Option<Release>,
    pub check: CheckState,
    /// The release whose sidebar note "Not now" hides until the app's next start. A newer one
    /// shows again.
    pub not_now: Option<ReleaseVersion>,
    pub run: Option<UpdateRun>,
    /// The download of dictation's files from this app's own release, which Settings' Voice tab
    /// offers to a Windows zip that came without them. Its steps are the update's, without the
    /// restart.
    pub speech_files: Option<UpdateRun>,
    /// Numbers the runs of both kinds.
    runs: u32,
    /// A cancelled run whose task still deletes its downloads. No run of either kind starts until
    /// it ends, so that it deletes none of the next run's files.
    stopping: Option<RunId>,
    /// A run that no task plays, which a demo screen shows. "Cancel" ends it at once.
    without_task: Option<RunId>,
    /// The demo's update plays made-up steps and never touches the network.
    pub demo: bool,
}

impl AppUpdate {
    pub fn new() -> Self {
        Self {
            install: InstallKind::of_this_build(),
            release: None,
            check: CheckState::NotYet,
            not_now: None,
            run: None,
            speech_files: None,
            runs: 0,
            stopping: None,
            without_task: None,
            demo: false,
        }
    }
}

impl Default for AppUpdate {
    fn default() -> Self {
        Self::new()
    }
}

/// How long the release check waits after the start: until a day after the last check, which
/// `last_check` gives in Unix seconds, and at least `FIRST_CHECK`. A last check the clock puts
/// after `now` counts for nothing.
pub fn first_check_delay(now: SystemTime, last_check: Option<u64>) -> Duration {
    let since_last = last_check
        .and_then(|seconds| SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(seconds)))
        .and_then(|last| now.duration_since(last).ok());
    match since_last {
        Some(since_last) => DAY.saturating_sub(since_last).max(FIRST_CHECK),
        None => FIRST_CHECK,
    }
}

/// A check got GitHub's answer at `now`: the next start waits a day from then.
pub fn checked(desktop: &mut DesktopState, now: SystemTime) {
    if let Ok(since_epoch) = now.duration_since(SystemTime::UNIX_EPOCH) {
        desktop.prefs.updates.last_check = Some(since_epoch.as_secs());
    }
}

/// A check found `release`. The app keeps it only when it is newer than this app, and keeps the
/// release of an update under way.
pub fn found(desktop: &mut DesktopState, release: Release) {
    if desktop.app_update.run.is_some() {
        return;
    }
    desktop.app_update.release = release.is_newer_than(APP_VERSION).then_some(release);
}

/// What asks for a check before its time of the day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckAsk {
    /// "Check now".
    Now,
    /// The setting turned on.
    SettingOn,
}

/// "Check now", or a check of the day, starts.
pub fn check_started(desktop: &mut DesktopState) {
    desktop.app_update.check = CheckState::Running;
}

/// A check got GitHub's answer, `release`, at `now`. A check that "Check now" `asked` for keeps
/// the release with the setting off. Any other keeps it only while the setting is on.
pub fn answered(
    desktop: &mut DesktopState,
    release: Release,
    now: SystemTime,
    asked: Option<CheckAsk>,
) {
    checked(desktop, now);
    desktop.app_update.check = CheckState::Answered {
        newer: release.is_newer_than(APP_VERSION),
    };
    if asked == Some(CheckAsk::Now) || desktop.prefs.updates.check {
        found(desktop, release);
    }
}

pub fn check_failed(desktop: &mut DesktopState, reason: String) {
    desktop.app_update.check = CheckState::Failed(reason);
}

/// The line under the app's version in Settings' About.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckLine {
    /// A check since the start found no newer release: "the latest" follows the version.
    pub latest: bool,
    /// "Checked 2 h ago.", "Checking for a new release…".
    pub text: String,
    pub failed: bool,
}

pub fn check_line(desktop: &DesktopState, now: SystemTime) -> CheckLine {
    let (text, failed) = match &desktop.app_update.check {
        CheckState::Running => ("Checking for a new release…".to_owned(), false),
        CheckState::Failed(reason) => (format!("The check failed: {reason}."), true),
        CheckState::NotYet | CheckState::Answered { .. } => {
            let text = match desktop.prefs.updates.last_check {
                Some(seconds) => {
                    let moment = Timestamp::from_unix_millis(seconds.saturating_mul(1000));
                    format!("Checked {}.", format::ago_in_sentence(moment, now))
                }
                None => "Not checked yet.".to_owned(),
            };
            (text, false)
        }
    };
    CheckLine {
        latest: desktop.app_update.check == CheckState::Answered { newer: false },
        text,
        failed,
    }
}

/// What a screen reader says as the check's state changes. Unlike `check_line`, it holds no time,
/// which would make it speak again each minute.
pub fn check_spoken(desktop: &DesktopState) -> String {
    match &desktop.app_update.check {
        CheckState::NotYet => String::new(),
        CheckState::Running => "Checking for a new release.".to_owned(),
        CheckState::Answered { newer: false } => "This app is the latest release.".to_owned(),
        CheckState::Answered { newer: true } => "A newer release is out.".to_owned(),
        CheckState::Failed(reason) => format!("The check failed: {reason}."),
    }
}

/// The newer release the app tells about, unless the user skipped it.
pub fn offered(desktop: &DesktopState) -> Option<&Release> {
    let release = desktop.app_update.release.as_ref()?;
    let skipped = desktop.prefs.updates.skipped.as_ref() == Some(&release.version);
    (!skipped).then_some(release)
}

/// The files of the update this app can run: it is the zip, and the release has its Windows
/// files.
fn update_assets(update: &AppUpdate) -> Option<WindowsAssets> {
    if !update.install.updates_itself() {
        return None;
    }
    update.release.as_ref()?.windows_assets()
}

/// Whether this app updates itself to the release it knows, or only tells how to.
pub fn can_update(desktop: &DesktopState) -> bool {
    update_assets(&desktop.app_update).is_some()
}

/// What the note at the sidebar's foot says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidebarNotice {
    /// "0.4.0 is out", with "Update" and the cross that skips it.
    Out(ReleaseVersion),
    /// "Downloading 0.4.0", with "Show" and a bar.
    Progress { text: String, percent: u8 },
    /// "0.4.0 is ready", with "Restart".
    Ready(ReleaseVersion),
    /// "Update failed", with "Show".
    Failed,
}

pub fn notice(desktop: &DesktopState) -> Option<SidebarNotice> {
    let update = &desktop.app_update;
    if let Some(run) = &update.run {
        let version = &run.version;
        return Some(match &run.phase {
            RunPhase::Running(AppStep::Download) => SidebarNotice::Progress {
                text: format!("Downloading {version}"),
                percent: run.percent(),
            },
            RunPhase::Running(_) => SidebarNotice::Progress {
                text: format!("Checking {version}"),
                percent: run.percent(),
            },
            RunPhase::Ready(_) => SidebarNotice::Ready(version.clone()),
            RunPhase::Failed { .. } if update.not_now.as_ref() == Some(version) => return None,
            RunPhase::Failed { .. } => SidebarNotice::Failed,
        });
    }
    let release = offered(desktop)?;
    let hidden = update.not_now.as_ref() == Some(&release.version);
    (!hidden).then(|| SidebarNotice::Out(release.version.clone()))
}

/// Opens the card. The window's other dialog gives way to it (`Cockpit::change_desktop`).
pub fn open_card(desktop: &mut DesktopState) {
    desktop.dialog = Some(DesktopDialog::AppUpdate);
}

/// "Not now": the card closes, and the note of this release hides until the next start.
pub fn not_now(desktop: &mut DesktopState) {
    desktop.app_update.not_now = desktop
        .app_update
        .release
        .as_ref()
        .map(|release| release.version.clone());
    close_card(desktop);
}

/// The note's cross, or "Skip this version": the app tells of this release no more, and of the
/// next one again.
pub fn skip(desktop: &mut DesktopState) {
    if let Some(release) = &desktop.app_update.release {
        desktop.prefs.updates.skipped = Some(release.version.clone());
    }
    close_card(desktop);
}

/// The note's cross after a failure: the note of this release hides until the next start, and
/// the card offers the release again. A failed restart stays: its new app is in place already.
pub fn dismiss_failure(desktop: &mut DesktopState) {
    let update = &mut desktop.app_update;
    let Some(run) = &update.run else {
        return;
    };
    update.not_now = Some(run.version.clone());
    if matches!(run.phase, RunPhase::Failed { step, .. } if step < AppStep::Restart) {
        update.run = None;
    }
}

fn close_card(desktop: &mut DesktopState) {
    desktop
        .dialog
        .take_if(|dialog| *dialog == DesktopDialog::AppUpdate);
}

/// Turned off, the setting forgets the release it found, unless an update of it runs.
pub fn set_check(desktop: &mut DesktopState, check: bool) {
    desktop.prefs.updates.check = check;
    if !check {
        desktop.prefs.updates.claude_code = None;
    }
    if !check && desktop.app_update.run.is_none() {
        desktop.app_update.release = None;
    }
}

/// An update that starts: its run and what it downloads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartedRun {
    pub id: RunId,
    pub assets: WindowsAssets,
}

/// "Update and restart", or "Try again" after a failure: the run starts at its download, and the
/// card shows it. Nothing starts while a run goes on, stops or is ready, once the new app is in
/// place, or when `can_update` says no.
pub fn start(desktop: &mut DesktopState) -> Option<StartedRun> {
    open_card(desktop);
    let update = &mut desktop.app_update;
    if update_busy(update) || speech_files_running(update) || update.stopping.is_some() {
        return None;
    }
    let assets = update_assets(update)?;
    let version = update.release.as_ref()?.version.clone();
    let id = next_id(update);
    update.run = Some(UpdateRun {
        id,
        version,
        downloaded: 0,
        total: assets.total_size(),
        phase: RunPhase::Running(AppStep::Download),
    });
    Some(StartedRun { id, assets })
}

/// Whether an update runs, or put its files in place. A run that failed before the restart can
/// start again.
fn update_busy(update: &AppUpdate) -> bool {
    update.run.as_ref().is_some_and(
        |run| !matches!(run.phase, RunPhase::Failed { step, .. } if step < AppStep::Restart),
    )
}

/// Whether the update put its files in place, and this app waits for its restart. A restart that
/// failed leaves them in place too.
pub fn files_placed(update: &AppUpdate) -> bool {
    update.run.as_ref().is_some_and(|run| {
        matches!(
            run.phase,
            RunPhase::Ready(_)
                | RunPhase::Failed {
                    step: AppStep::Restart,
                    ..
                }
        )
    })
}

/// Whether dictation's files download, which keeps the update from starting.
pub fn speech_files_running(update: &AppUpdate) -> bool {
    update
        .speech_files
        .as_ref()
        .is_some_and(|run| matches!(run.phase, RunPhase::Running(_)))
}

fn next_id(update: &mut AppUpdate) -> RunId {
    update.runs = update.runs.wrapping_add(1);
    RunId(update.runs)
}

/// Whether Settings' Voice tab offers to download dictation's files: this app is the Windows zip,
/// which updates itself, and its speech library is not in its folder. A zip updated by a version
/// that downloaded the program alone has no `speech\` folder.
pub fn offers_speech_files(update: &AppUpdate, dictation: &Dictation) -> bool {
    update.install.updates_itself()
        && matches!(
            dictation,
            Dictation::Unavailable(Unavailable::LibraryMissing(_))
        )
}

/// Whether "download them" starts a run now: no update runs or put its files in place, no run
/// stops, and dictation's files are not in place yet.
pub fn can_start_speech_files(update: &AppUpdate) -> bool {
    let placed_or_running = update
        .speech_files
        .as_ref()
        .is_some_and(|run| !matches!(run.phase, RunPhase::Failed { .. }));
    update.install.updates_itself()
        && !update_busy(update)
        && !placed_or_running
        && update.stopping.is_none()
}

/// "download them" in Settings' Voice tab, or again after a failure: the run that takes
/// dictation's files from this app's own release starts at its download, whose size it learns
/// from the release (`sized`).
pub fn start_speech_files(desktop: &mut DesktopState) -> Option<RunId> {
    let update = &mut desktop.app_update;
    if !can_start_speech_files(update) {
        return None;
    }
    let id = next_id(update);
    update.speech_files = Some(UpdateRun {
        id,
        version: ReleaseVersion::new(APP_VERSION.to_owned()),
        downloaded: 0,
        total: 0,
        phase: RunPhase::Running(AppStep::Download),
    });
    Some(id)
}

/// The run `id` downloads `total` bytes.
pub fn sized(desktop: &mut DesktopState, id: RunId, total: u64) {
    if let Some(run) = running(desktop, id) {
        run.total = total;
    }
}

/// The run `id` has no task: a demo screen shows it. Its "Cancel" ends it at once, since no task
/// deletes its downloads.
pub fn mark_without_task(desktop: &mut DesktopState, id: RunId) {
    desktop.app_update.without_task = Some(id);
}

/// The run `id`, of either kind, while it is under way.
fn running(desktop: &mut DesktopState, id: RunId) -> Option<&mut UpdateRun> {
    let update = &mut desktop.app_update;
    [update.run.as_mut(), update.speech_files.as_mut()]
        .into_iter()
        .flatten()
        .find(|run| run.id == id && matches!(run.phase, RunPhase::Running(_)))
}

/// Whether the run `id`, of either kind, still goes on: "Cancel" ends it.
pub fn is_current(desktop: &DesktopState, id: RunId) -> bool {
    let update = &desktop.app_update;
    [update.run.as_ref(), update.speech_files.as_ref()]
        .into_iter()
        .flatten()
        .any(|run| run.id == id && matches!(run.phase, RunPhase::Running(_)))
}

/// The download of the run `id` reached `bytes`.
pub fn downloaded(desktop: &mut DesktopState, id: RunId, bytes: u64) {
    if let Some(run) = running(desktop, id) {
        run.downloaded = bytes;
    }
}

pub fn step_started(desktop: &mut DesktopState, id: RunId, step: AppStep) {
    if let Some(run) = running(desktop, id) {
        run.phase = RunPhase::Running(step);
    }
}

/// The new app is at `app`, in place of this one.
pub fn ready(desktop: &mut DesktopState, id: RunId, app: PathBuf) {
    if let Some(run) = running(desktop, id) {
        run.downloaded = run.total;
        run.phase = RunPhase::Ready(app);
    }
}

pub fn failed(desktop: &mut DesktopState, id: RunId, step: AppStep, message: String) {
    if let Some(run) = running(desktop, id) {
        run.phase = RunPhase::Failed { step, message };
    }
}

/// The restart of a ready update failed: the new app is in place all the same.
pub fn restart_failed(desktop: &mut DesktopState, message: String) {
    if let Some(run) = &mut desktop.app_update.run
        && matches!(run.phase, RunPhase::Ready(_))
    {
        run.phase = RunPhase::Failed {
            step: AppStep::Restart,
            message,
        };
    }
}

/// "Cancel": the run ends before anything moved, and the card offers the release again once its
/// task deleted the downloads.
pub fn cancel(desktop: &mut DesktopState) {
    let update = &mut desktop.app_update;
    let cancelled = update.run.take_if(|run| run.offers_cancel());
    stop(update, cancelled);
}

/// "Cancel" under the steps of dictation's files: the run ends before anything moved, and the tab
/// offers the files again once its task deleted what it unpacked.
pub fn cancel_speech_files(desktop: &mut DesktopState) {
    let update = &mut desktop.app_update;
    let cancelled = update.speech_files.take_if(|run| run.offers_cancel());
    stop(update, cancelled);
}

/// The `cancelled` run's task still deletes its files, unless it has no task.
fn stop(update: &mut AppUpdate, cancelled: Option<UpdateRun>) {
    if let Some(run) = cancelled
        && update.without_task != Some(run.id)
    {
        update.stopping = Some(run.id);
    }
}

/// Whether a cancelled run still deletes its downloads.
pub fn is_stopping(desktop: &DesktopState) -> bool {
    desktop.app_update.stopping.is_some()
}

/// The task of the run `id` ended, and left none of its files behind.
pub fn ended(desktop: &mut DesktopState, id: RunId) {
    if desktop.app_update.stopping == Some(id) {
        desktop.app_update.stopping = None;
    }
}

/// How long ago a release came out, in whole days.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Released {
    Today,
    Yesterday,
    DaysAgo(u64),
}

pub fn released(published: Timestamp, now: SystemTime) -> Released {
    let age = published
        .to_system_time()
        .and_then(|moment| now.duration_since(moment).ok())
        .unwrap_or_default();
    match age.as_secs() / DAY.as_secs() {
        0 => Released::Today,
        1 => Released::Yesterday,
        days => Released::DaysAgo(days),
    }
}

/// A block of the release notes, as plain text: a heading, a list's items, or a paragraph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoteBlock {
    Heading(String),
    List(Vec<String>),
    Text(String),
}

/// The kind of line the notes' reader is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineKind {
    Heading,
    Item,
    Text,
}

/// Gathers the notes' lines into blocks, and stops at `NOTE_LINES` of them.
#[derive(Default)]
struct NoteReader {
    blocks: Vec<NoteBlock>,
    lines: usize,
    current: Option<(LineKind, String)>,
}

impl NoteReader {
    fn start(&mut self, kind: LineKind) {
        self.finish();
        self.current = Some((kind, String::new()));
    }

    /// Ends the current line. A blank one counts for nothing.
    fn finish(&mut self) {
        let Some((kind, text)) = self.current.take() else {
            return;
        };
        if text.trim().is_empty() || self.is_full() {
            return;
        }
        self.lines += 1;
        match (kind, self.blocks.last_mut()) {
            (LineKind::Item, Some(NoteBlock::List(items))) => items.push(text),
            (LineKind::Item, _) => self.blocks.push(NoteBlock::List(vec![text])),
            (LineKind::Heading, _) => self.blocks.push(NoteBlock::Heading(text)),
            (LineKind::Text, _) => self.blocks.push(NoteBlock::Text(text)),
        }
    }

    fn push(&mut self, text: &str) {
        if let Some((_, line)) = &mut self.current {
            line.push_str(text);
        }
    }

    fn is_full(&self) -> bool {
        self.lines >= NOTE_LINES
    }
}

/// The first lines of `markdown`, as plain text: its headings, lists and paragraphs, without
/// links, emphasis or code marks.
pub fn note_blocks(markdown: &str) -> Vec<NoteBlock> {
    let mut reader = NoteReader::default();
    for event in Parser::new(markdown) {
        match event {
            Event::Start(Tag::Heading { .. }) => reader.start(LineKind::Heading),
            Event::Start(Tag::Item) => reader.start(LineKind::Item),
            Event::Start(Tag::Paragraph | Tag::CodeBlock(_)) if reader.current.is_none() => {
                reader.start(LineKind::Text);
            }
            Event::End(
                TagEnd::Heading(_) | TagEnd::Item | TagEnd::Paragraph | TagEnd::CodeBlock,
            ) => reader.finish(),
            Event::Text(text) | Event::Code(text) => reader.push(&text.replace('\n', " ")),
            Event::SoftBreak | Event::HardBreak => reader.push(" "),
            _ => {}
        }
        if reader.is_full() {
            break;
        }
    }
    reader.finish();
    reader.blocks
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop_state::DesktopPrefs;

    /// A made-up answer, with the fields GitHub sends and more the app does not read.
    const RELEASE_JSON: &str = r#"{
  "url": "https://api.github.com/repos/Henauxg/yetack/releases/1",
  "html_url": "https://github.com/Henauxg/yetack/releases/tag/v9.1.0",
  "tag_name": "v9.1.0",
  "name": "Yetack 9.1.0",
  "draft": false,
  "prerelease": false,
  "published_at": "2026-11-12T10:00:00Z",
  "body": "- Made-up change one.\n- Made-up change two.",
  "assets": [
    {
      "name": "yetack-desktop-9.1.0-windows-x64.zip",
      "size": 28000000,
      "browser_download_url": "https://github.com/Henauxg/yetack/releases/download/v9.1.0/yetack-desktop-9.1.0-windows-x64.zip",
      "content_type": "application/zip"
    },
    {
      "name": "yetack-desktop-9.1.0-windows-x64.exe",
      "size": 14000000,
      "browser_download_url": "https://github.com/Henauxg/yetack/releases/download/v9.1.0/yetack-desktop-9.1.0-windows-x64.exe",
      "content_type": "application/octet-stream"
    },
    {
      "name": "yetack-9.1.0-x86_64-linux",
      "size": 9000000,
      "browser_download_url": "https://github.com/Henauxg/yetack/releases/download/v9.1.0/yetack-9.1.0-x86_64-linux"
    },
    {
      "name": "SHA256SUMS",
      "size": 400,
      "browser_download_url": "https://github.com/Henauxg/yetack/releases/download/v9.1.0/SHA256SUMS"
    }
  ]
}"#;

    fn release(version: &str) -> Release {
        let mut release = Release::from_github(RELEASE_JSON).unwrap();
        release.version = ReleaseVersion::new(version.to_owned());
        for asset in &mut release.assets {
            asset.name = asset.name.replace("9.1.0", version);
            asset.url = asset.url.replace("9.1.0", version);
        }
        release
    }

    fn version(text: &str) -> ReleaseVersion {
        ReleaseVersion::new(text.to_owned())
    }

    fn zip_state() -> DesktopState {
        let mut desktop = DesktopState::default();
        desktop.app_update.install = InstallKind::Zip;
        desktop
    }

    #[test]
    fn reads_githubs_answer() {
        let release = Release::from_github(RELEASE_JSON).unwrap();

        assert_eq!(release.version.as_str(), "9.1.0");
        assert_eq!(
            release.published,
            Some(Timestamp::from_unix_millis(1_794_477_600_000))
        );
        assert_eq!(
            release.notes,
            "- Made-up change one.\n- Made-up change two."
        );
        assert_eq!(
            release.page(),
            "https://github.com/Henauxg/yetack/releases/tag/v9.1.0"
        );
        assert_eq!(release.assets.len(), 4);
        assert_eq!(release.assets[2].name, "yetack-9.1.0-x86_64-linux");
        assert_eq!(release.assets[2].size, 9_000_000);
    }

    #[test]
    fn an_answer_without_a_body_or_a_date_still_reads() {
        let json = r#"{"tag_name": "9.2.0", "html_url": "https://example.org/elsewhere", "body": null, "published_at": "not a date"}"#;

        let release = Release::from_github(json).unwrap();

        assert_eq!(release.version.as_str(), "9.2.0");
        assert_eq!(release.notes, "");
        assert_eq!(release.published, None);
        assert!(release.assets.is_empty());
        assert_eq!(release.page(), RELEASES_URL);
        assert!(Release::from_github(r#"{"name": "no tag"}"#).is_err());
    }

    #[test]
    fn the_install_kind_comes_from_the_package_word() {
        let words: Vec<&str> = InstallKind::VARIANTS
            .iter()
            .map(|&kind| kind.into())
            .collect();

        assert_eq!(words, ["zip", "deb", "rpm", "tarball", "nix", "source"]);
        assert_eq!(InstallKind::from_package(Some("zip")), InstallKind::Zip);
        assert_eq!(InstallKind::from_package(Some("deb")), InstallKind::Deb);
        assert_eq!(InstallKind::from_package(Some("nix")), InstallKind::Nix);
        assert_eq!(InstallKind::from_package(Some("rpm")), InstallKind::Rpm);
        assert_eq!(
            InstallKind::from_package(Some("tarball")),
            InstallKind::Tarball
        );
        assert_eq!(InstallKind::from_package(Some("snap")), InstallKind::Source);
        assert_eq!(InstallKind::from_package(None), InstallKind::Source);
    }

    #[test]
    fn each_install_kind_says_how_it_updates() {
        let leads: Vec<String> = InstallKind::VARIANTS
            .iter()
            .map(|kind| kind.lead("0.3.0"))
            .collect();
        let about: Vec<&str> = InstallKind::VARIANTS
            .iter()
            .map(|kind| kind.about_line())
            .collect();

        assert_eq!(
            leads,
            [
                "You run 0.3.0.",
                "You run 0.3.0, from the .deb.",
                "You run 0.3.0, from the .rpm.",
                "You run 0.3.0, from the tarball.",
                "You run 0.3.0, from Nix.",
                "You run 0.3.0, built from source.",
            ]
        );
        assert_eq!(
            about,
            [
                "The update downloads it, checks it, and restarts the app.",
                "Install its .deb to update.",
                "Install its .rpm to update.",
                "Run its tarball's install.sh to update.",
                "Move to it in your Nix configuration to update.",
                "Build it from your checkout to update.",
            ]
        );
        assert!(InstallKind::Zip.updates_itself());
        assert!(!InstallKind::Deb.updates_itself());
        assert!(!InstallKind::Tarball.updates_itself());
        let version = ReleaseVersion::new("0.4.0".to_owned());
        assert_eq!(
            dnf_command(&version),
            "sudo dnf install ./yetack-0.4.0-1.x86_64.rpm"
        );
        assert_eq!(
            tarball_command(&version),
            "tar xzf yetack-desktop-0.4.0-x86_64-linux.tar.gz && ./yetack-desktop-0.4.0-x86_64-linux/install.sh"
        );
        assert_eq!(
            apt_command(&version),
            "sudo apt install ./yetack_0.4.0_amd64.deb"
        );
        assert_eq!(
            build_command(&version),
            "git fetch --tags && git checkout v0.4.0 && just build && just linux-daemon"
        );
    }

    #[test]
    fn only_a_newer_release_counts() {
        let mut desktop = zip_state();

        found(&mut desktop, release("0.0.1"));
        assert_eq!(desktop.app_update.release, None);

        found(&mut desktop, release(APP_VERSION));
        assert_eq!(desktop.app_update.release, None);

        found(&mut desktop, release("not a version"));
        assert_eq!(desktop.app_update.release, None);

        found(&mut desktop, release("999.0.0"));
        assert_eq!(
            offered(&desktop).map(|release| release.version.as_str()),
            Some("999.0.0")
        );
        assert_eq!(
            notice(&desktop),
            Some(SidebarNotice::Out(version("999.0.0")))
        );
    }

    #[test]
    fn a_skipped_release_hides_until_a_newer_one() {
        let mut desktop = zip_state();
        found(&mut desktop, release("999.0.0"));
        open_card(&mut desktop);

        skip(&mut desktop);

        assert_eq!(desktop.prefs.updates.skipped, Some(version("999.0.0")));
        assert_eq!(desktop.dialog, None);
        assert_eq!(offered(&desktop), None);
        assert_eq!(notice(&desktop), None);

        found(&mut desktop, release("999.1.0"));
        assert_eq!(
            notice(&desktop),
            Some(SidebarNotice::Out(version("999.1.0")))
        );
    }

    #[test]
    fn not_now_hides_the_note_and_keeps_the_offer() {
        let mut desktop = zip_state();
        found(&mut desktop, release("999.0.0"));
        open_card(&mut desktop);

        not_now(&mut desktop);

        assert_eq!(desktop.dialog, None);
        assert_eq!(notice(&desktop), None);
        assert!(offered(&desktop).is_some());
        assert_eq!(desktop.prefs.updates.skipped, None);
    }

    #[test]
    fn not_now_hides_only_its_version() {
        let mut desktop = zip_state();
        found(&mut desktop, release("999.0.0"));
        not_now(&mut desktop);
        assert_eq!(notice(&desktop), None);

        found(&mut desktop, release("999.1.0"));

        assert_eq!(
            notice(&desktop),
            Some(SidebarNotice::Out(version("999.1.0")))
        );
    }

    #[test]
    fn a_tag_with_other_characters_does_not_read() {
        let answer = |tag: &str| {
            format!(
                r#"{{"tag_name": "{tag}", "html_url": "https://github.com/Henauxg/yetack/releases"}}"#
            )
        };

        assert!(Release::from_github(&answer("v1.2.0-rc.1")).is_ok());
        assert!(Release::from_github(&answer("v1.2.0-x;whoami")).is_err());
        assert!(Release::from_github(&answer("v1.2.0 && echo")).is_err());
        assert!(Release::from_github(&answer("v")).is_err());
    }

    #[test]
    fn the_check_turned_off_offers_nothing() {
        let mut desktop = zip_state();
        found(&mut desktop, release("999.0.0"));

        set_check(&mut desktop, false);

        assert_eq!(offered(&desktop), None);
        assert_eq!(notice(&desktop), None);
    }

    #[test]
    fn the_check_turned_off_keeps_the_release_of_an_update_under_way() {
        let mut desktop = zip_state();
        found(&mut desktop, release("999.0.0"));
        start(&mut desktop).unwrap();

        set_check(&mut desktop, false);

        assert_eq!(
            offered(&desktop).map(|release| release.version.as_str()),
            Some("999.0.0")
        );
        assert!(matches!(
            notice(&desktop),
            Some(SidebarNotice::Progress { .. })
        ));
    }

    #[test]
    fn check_now_with_the_setting_off_offers_what_it_finds() {
        let mut desktop = zip_state();
        set_check(&mut desktop, false);

        check_started(&mut desktop);
        answered(
            &mut desktop,
            release("999.0.0"),
            SystemTime::now(),
            Some(CheckAsk::Now),
        );

        assert_eq!(
            offered(&desktop).map(|release| release.version.as_str()),
            Some("999.0.0")
        );
        assert_eq!(
            notice(&desktop),
            Some(SidebarNotice::Out(version("999.0.0")))
        );
    }

    #[test]
    fn a_daily_check_ending_after_the_setting_turned_off_offers_nothing() {
        let mut desktop = zip_state();
        check_started(&mut desktop);
        set_check(&mut desktop, false);

        answered(&mut desktop, release("999.0.0"), SystemTime::now(), None);

        assert_eq!(offered(&desktop), None);
        assert!(!check_line(&desktop, SystemTime::now()).latest);
    }

    #[test]
    fn a_check_the_setting_asked_for_offers_nothing_once_it_turned_off() {
        let mut desktop = zip_state();
        set_check(&mut desktop, true);
        check_started(&mut desktop);
        set_check(&mut desktop, false);

        answered(
            &mut desktop,
            release("999.0.0"),
            SystemTime::now(),
            Some(CheckAsk::SettingOn),
        );

        assert_eq!(offered(&desktop), None);
    }

    #[test]
    fn the_line_says_the_latest_only_after_a_check_that_found_nothing_newer() {
        let now = SystemTime::now();
        let mut desktop = zip_state();
        let line = |desktop: &DesktopState| {
            let line = check_line(desktop, now);
            (line.latest, line.text)
        };
        assert_eq!(line(&desktop), (false, "Not checked yet.".to_owned()));

        checked(&mut desktop, now - Duration::from_secs(5 * 60));
        assert_eq!(line(&desktop), (false, "Checked 5 min ago.".to_owned()));

        check_started(&mut desktop);
        assert_eq!(
            line(&desktop),
            (false, "Checking for a new release…".to_owned())
        );

        answered(&mut desktop, release(APP_VERSION), now, Some(CheckAsk::Now));
        assert_eq!(line(&desktop), (true, "Checked just now.".to_owned()));

        answered(&mut desktop, release("999.0.0"), now, Some(CheckAsk::Now));
        assert_eq!(line(&desktop), (false, "Checked just now.".to_owned()));
    }

    #[test]
    fn a_screen_reader_hears_each_outcome_of_the_check() {
        let now = SystemTime::now();
        let mut desktop = zip_state();
        let mut spoken = vec![check_spoken(&desktop)];

        check_started(&mut desktop);
        spoken.push(check_spoken(&desktop));
        answered(&mut desktop, release(APP_VERSION), now, Some(CheckAsk::Now));
        spoken.push(check_spoken(&desktop));
        answered(&mut desktop, release("999.0.0"), now, Some(CheckAsk::Now));
        spoken.push(check_spoken(&desktop));
        check_failed(&mut desktop, "cannot reach GitHub".to_owned());
        spoken.push(check_spoken(&desktop));

        assert_eq!(
            spoken,
            [
                "",
                "Checking for a new release.",
                "This app is the latest release.",
                "A newer release is out.",
                "The check failed: cannot reach GitHub.",
            ]
        );
    }

    #[test]
    fn a_failed_check_shows_its_reason_until_the_next_answer() {
        let now = SystemTime::now();
        let mut desktop = zip_state();
        check_started(&mut desktop);

        check_failed(&mut desktop, "cannot reach GitHub".to_owned());
        let failed = check_line(&desktop, now);
        answered(&mut desktop, release(APP_VERSION), now, Some(CheckAsk::Now));
        let answered = check_line(&desktop, now);

        assert_eq!(
            (failed.text.as_str(), failed.failed),
            ("The check failed: cannot reach GitHub.", true)
        );
        assert_eq!(
            (answered.text.as_str(), answered.failed),
            ("Checked just now.", false)
        );
    }

    #[test]
    fn checksums_read_text_and_binary_lines_and_skip_the_rest() {
        let sum = "AB".repeat(32);
        let text = format!(
            "{sum}  yetack-desktop-9.1.0-windows-x64.exe\n{}  yetack-9.1.0-x86_64-linux\r\n{} *yetack.service\nnot a line\n1234  short\n",
            "cd".repeat(32),
            "ef".repeat(32),
        );

        let sums = Checksums::from(text.as_str());

        assert_eq!(
            sums.of("yetack-desktop-9.1.0-windows-x64.exe"),
            Some("ab".repeat(32).as_str())
        );
        assert_eq!(
            sums.of("yetack-9.1.0-x86_64-linux"),
            Some("cd".repeat(32).as_str())
        );
        assert_eq!(sums.of("yetack.service"), Some("ef".repeat(32).as_str()));
        assert_eq!(sums.of("short"), None);
        assert_eq!(sums.of("missing"), None);
    }

    #[test]
    fn the_windows_files_must_download_from_the_repository() {
        let good = release("9.1.0");
        let assets = good.windows_assets().unwrap();
        assert_eq!(assets.zip.name, "yetack-desktop-9.1.0-windows-x64.zip");
        assert_eq!(assets.checksums.name, "SHA256SUMS");
        assert_eq!(assets.total_size(), 28_000_400);

        let mut elsewhere = good.clone();
        elsewhere.assets[0].url =
            "https://example.org/Henauxg/yetack/releases/download/v9.1.0/app.zip".to_owned();
        assert_eq!(elsewhere.windows_assets(), None);

        let mut lookalike = good.clone();
        lookalike.assets[0].url =
            "https://github.com/Henauxg/yetack-fork/releases/download/v9.1.0/app.zip".to_owned();
        assert_eq!(lookalike.windows_assets(), None);

        // The program alone, which older apps download, does not do.
        let mut without_zip = good.clone();
        without_zip.assets.remove(0);
        assert_eq!(without_zip.windows_assets(), None);

        let mut heavy = good;
        heavy.assets[0].size = MAX_DOWNLOAD_BYTES;
        assert_eq!(heavy.windows_assets(), None);
    }

    #[test]
    fn an_update_downloads_checks_and_gets_ready() {
        let mut desktop = zip_state();
        found(&mut desktop, release("999.0.0"));

        let started = start(&mut desktop).unwrap();
        assert_eq!(desktop.dialog, Some(DesktopDialog::AppUpdate));
        assert_eq!(
            desktop
                .app_update
                .run
                .as_ref()
                .map(|run| run.version.as_str()),
            Some("999.0.0")
        );
        assert!(start(&mut desktop).is_none(), "one run at a time");
        let id = started.id;

        downloaded(&mut desktop, id, 14_000_200);
        let run = desktop.app_update.run.clone().unwrap();
        assert_eq!(run.percent(), 45);
        assert!(run.offers_cancel());
        assert_eq!(
            notice(&desktop),
            Some(SidebarNotice::Progress {
                text: "Downloading 999.0.0".to_owned(),
                percent: 45
            })
        );

        step_started(&mut desktop, id, AppStep::Check);
        assert_eq!(
            notice(&desktop),
            Some(SidebarNotice::Progress {
                text: "Checking 999.0.0".to_owned(),
                percent: 92
            })
        );

        step_started(&mut desktop, id, AppStep::Replace);
        assert!(!desktop.app_update.run.as_ref().unwrap().offers_cancel());
        cancel(&mut desktop);
        assert!(
            is_current(&desktop, id),
            "a cancel during the move changes nothing"
        );

        ready(
            &mut desktop,
            id,
            PathBuf::from("/made-up/yetack-desktop.exe"),
        );
        let run = desktop.app_update.run.clone().unwrap();
        assert_eq!(
            run.phase,
            RunPhase::Ready(PathBuf::from("/made-up/yetack-desktop.exe"))
        );
        assert_eq!(run.current_step(), AppStep::Restart);
        assert_eq!(run.downloaded, run.total);
        assert_eq!(
            notice(&desktop),
            Some(SidebarNotice::Ready(version("999.0.0")))
        );

        found(&mut desktop, release("999.5.0"));
        assert_eq!(
            desktop
                .app_update
                .release
                .as_ref()
                .map(|release| release.version.as_str()),
            Some("999.0.0"),
            "a ready update keeps its release"
        );
    }

    #[test]
    fn a_failed_check_offers_another_try() {
        let mut desktop = zip_state();
        found(&mut desktop, release("999.0.0"));
        let first = start(&mut desktop).unwrap().id;
        step_started(&mut desktop, first, AppStep::Check);

        failed(
            &mut desktop,
            first,
            AppStep::Check,
            "The download does not match.".to_owned(),
        );

        let run = desktop.app_update.run.clone().unwrap();
        assert_eq!(run.current_step(), AppStep::Check);
        assert_eq!(notice(&desktop), Some(SidebarNotice::Failed));
        let again = start(&mut desktop).unwrap().id;
        assert_ne!(again, first);
        step_started(&mut desktop, first, AppStep::Replace);
        assert_eq!(
            desktop.app_update.run.as_ref().unwrap().phase,
            RunPhase::Running(AppStep::Download),
            "the earlier run's news changes nothing"
        );
    }

    #[test]
    fn cancel_ends_the_download_and_its_late_news() {
        let mut desktop = zip_state();
        found(&mut desktop, release("999.0.0"));
        let id = start(&mut desktop).unwrap().id;

        cancel(&mut desktop);

        assert_eq!(desktop.app_update.run, None);
        assert!(!is_current(&desktop, id));
        downloaded(&mut desktop, id, 5);
        ready(&mut desktop, id, PathBuf::from("/made-up/app.exe"));
        assert_eq!(desktop.app_update.run, None);
        assert_eq!(
            notice(&desktop),
            Some(SidebarNotice::Out(version("999.0.0")))
        );
        assert!(is_stopping(&desktop));
        assert!(
            start(&mut desktop).is_none(),
            "no run starts while the cancelled one deletes its files"
        );

        ended(&mut desktop, id);

        assert!(!is_stopping(&desktop));
        assert!(start(&mut desktop).is_some());
    }

    #[test]
    fn only_the_zip_with_its_files_starts() {
        let mut desktop = zip_state();
        desktop.app_update.install = InstallKind::Deb;
        found(&mut desktop, release("999.0.0"));
        assert!(start(&mut desktop).is_none());

        desktop.app_update.install = InstallKind::Zip;
        if let Some(release) = &mut desktop.app_update.release {
            release.assets.clear();
        }
        assert!(start(&mut desktop).is_none());
        assert_eq!(desktop.app_update.run, None);
    }

    #[test]
    fn a_failed_restart_and_its_dismissal() {
        let mut desktop = zip_state();
        found(&mut desktop, release("999.0.0"));
        let id = start(&mut desktop).unwrap().id;
        ready(&mut desktop, id, PathBuf::from("/made-up/app.exe"));

        restart_failed(&mut desktop, "cannot start".to_owned());
        assert_eq!(
            desktop.app_update.run.as_ref().unwrap().phase,
            RunPhase::Failed {
                step: AppStep::Restart,
                message: "cannot start".to_owned()
            }
        );

        assert!(
            start(&mut desktop).is_none(),
            "the new app is in place already"
        );

        dismiss_failure(&mut desktop);
        assert!(desktop.app_update.run.is_some());
        assert_eq!(notice(&desktop), None);
    }

    #[test]
    fn a_dismissed_download_failure_offers_the_release_again() {
        let mut desktop = zip_state();
        found(&mut desktop, release("999.0.0"));
        let id = start(&mut desktop).unwrap().id;
        failed(&mut desktop, id, AppStep::Download, "offline".to_owned());

        dismiss_failure(&mut desktop);

        assert_eq!(desktop.app_update.run, None);
        assert_eq!(notice(&desktop), None);
        assert!(offered(&desktop).is_some());
    }

    #[test]
    fn released_counts_whole_days() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(100 * 86_400);
        let days_before = |days: u64| Timestamp::from_unix_millis((100 - days) * 86_400_000);

        assert_eq!(released(days_before(0), now), Released::Today);
        assert_eq!(released(days_before(1), now), Released::Yesterday);
        assert_eq!(released(days_before(3), now), Released::DaysAgo(3));
    }

    #[test]
    fn the_notes_read_as_plain_lines() {
        let markdown = "## Yetack 0.4.0\n\n- The **app** tells you when a release is out.\n* Find with `Ctrl+F` in [the transcript](https://example.org).\n\nTested with Claude Code\n2.1.330.\n\n<b>raw html</b>\n";

        assert_eq!(
            note_blocks(markdown),
            [
                NoteBlock::Heading("Yetack 0.4.0".to_owned()),
                NoteBlock::List(vec![
                    "The app tells you when a release is out.".to_owned(),
                    "Find with Ctrl+F in the transcript.".to_owned(),
                ]),
                NoteBlock::Text("Tested with Claude Code 2.1.330.".to_owned()),
                NoteBlock::Text("raw html".to_owned()),
            ]
        );
    }

    #[test]
    fn the_notes_group_their_bullets() {
        let markdown = "## Yetack 9.1.0\n\n- One.\n- Two.\n\nTested.\n\n- Three.\n";

        assert_eq!(
            note_blocks(markdown),
            [
                NoteBlock::Heading("Yetack 9.1.0".to_owned()),
                NoteBlock::List(vec!["One.".to_owned(), "Two.".to_owned()]),
                NoteBlock::Text("Tested.".to_owned()),
                NoteBlock::List(vec!["Three.".to_owned()]),
            ]
        );
    }

    #[test]
    fn the_notes_keep_their_first_lines() {
        let markdown: String = (1..=20).map(|line| format!("- Change {line}\n")).collect();

        let blocks = note_blocks(&markdown);

        let expected: Vec<String> = (1..=NOTE_LINES)
            .map(|line| format!("Change {line}"))
            .collect();
        assert_eq!(blocks, [NoteBlock::List(expected)]);
    }

    #[test]
    fn the_first_check_waits_a_day_from_the_last_one() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(100 * 86_400);
        let seconds_before = |seconds: u64| Some(100 * 86_400 - seconds);
        let hour = Duration::from_secs(60 * 60);

        assert_eq!(first_check_delay(now, None), FIRST_CHECK);
        assert_eq!(first_check_delay(now, seconds_before(0)), DAY);
        assert_eq!(
            first_check_delay(now, seconds_before(3600)),
            DAY.checked_sub(hour).unwrap()
        );
        assert_eq!(
            first_check_delay(now, seconds_before(86_400 - 3)),
            FIRST_CHECK,
            "never sooner than the first check's wait"
        );
        assert_eq!(
            first_check_delay(now, seconds_before(3 * 86_400)),
            FIRST_CHECK
        );
        assert_eq!(
            first_check_delay(now, Some(101 * 86_400)),
            FIRST_CHECK,
            "a last check after now counts for nothing"
        );
        assert_eq!(first_check_delay(now, Some(u64::MAX)), FIRST_CHECK);
    }

    #[test]
    fn a_check_saves_its_time() {
        let mut desktop = zip_state();

        checked(
            &mut desktop,
            SystemTime::UNIX_EPOCH + Duration::from_secs(1_794_477_600),
        );

        assert_eq!(desktop.prefs.updates.last_check, Some(1_794_477_600));
    }

    #[test]
    fn each_step_is_marked_where_it_stands() {
        let mut desktop = zip_state();
        found(&mut desktop, release("999.0.0"));
        let id = start(&mut desktop).unwrap().id;
        let marks = |desktop: &DesktopState| -> Vec<StepMark> {
            let run = desktop.app_update.run.as_ref().unwrap();
            AppStep::VARIANTS
                .iter()
                .map(|&step| run.mark(step))
                .collect()
        };

        step_started(&mut desktop, id, AppStep::Check);
        assert_eq!(
            marks(&desktop),
            [
                StepMark::Done,
                StepMark::Now,
                StepMark::ToCome,
                StepMark::ToCome
            ]
        );

        failed(&mut desktop, id, AppStep::Check, "No match.".to_owned());
        assert_eq!(
            marks(&desktop),
            [
                StepMark::Done,
                StepMark::Failed,
                StepMark::ToCome,
                StepMark::ToCome
            ]
        );
        assert_eq!(
            desktop.app_update.run.as_ref().unwrap().failure(),
            Some("No match.")
        );
    }

    #[test]
    fn only_the_zip_with_the_windows_files_can_update() {
        let mut desktop = zip_state();
        assert!(!can_update(&desktop));

        found(&mut desktop, release("999.0.0"));
        assert!(can_update(&desktop));

        desktop.app_update.install = InstallKind::Nix;
        assert!(!can_update(&desktop));

        desktop.app_update.install = InstallKind::Zip;
        if let Some(release) = &mut desktop.app_update.release {
            release.assets.pop();
        }
        assert!(!can_update(&desktop));
    }

    #[test]
    fn a_run_without_a_task_ends_at_its_cancel() {
        let mut desktop = zip_state();
        found(&mut desktop, release("999.0.0"));
        let id = start(&mut desktop).unwrap().id;
        mark_without_task(&mut desktop, id);

        cancel(&mut desktop);

        assert_eq!(desktop.app_update.run, None);
        assert!(!is_stopping(&desktop));
        assert!(start(&mut desktop).is_some());
    }

    fn missing_library() -> Dictation {
        Dictation::Unavailable(Unavailable::LibraryMissing(
            r"speech\transcribe.dll is missing beside the app".to_owned(),
        ))
    }

    #[test]
    fn only_the_zip_without_its_speech_library_offers_dictations_files() {
        let mut desktop = zip_state();
        let damaged = Dictation::Unavailable(Unavailable::Library(
            r"speech\ggml.dll is damaged or not made for this computer".to_owned(),
        ));

        assert!(offers_speech_files(&desktop.app_update, &missing_library()));
        assert!(!offers_speech_files(&desktop.app_update, &damaged));
        assert!(!offers_speech_files(
            &desktop.app_update,
            &Dictation::Available
        ));
        for &install in InstallKind::VARIANTS {
            desktop.app_update.install = install;
            assert_eq!(
                offers_speech_files(&desktop.app_update, &missing_library()),
                install == InstallKind::Zip,
                "{install:?}"
            );
            assert_eq!(
                start_speech_files(&mut desktop).is_some(),
                install == InstallKind::Zip,
                "{install:?}"
            );
        }
    }

    #[test]
    fn dictations_files_download_check_and_get_in_place() {
        let mut desktop = zip_state();

        let id = start_speech_files(&mut desktop).unwrap();
        assert_eq!(desktop.dialog, None, "the Voice tab shows the run");
        assert!(
            start_speech_files(&mut desktop).is_none(),
            "one run at a time"
        );
        sized(&mut desktop, id, 28_000_400);
        downloaded(&mut desktop, id, 14_000_200);
        let run = desktop.app_update.speech_files.clone().unwrap();
        assert_eq!(run.version.as_str(), APP_VERSION);
        assert_eq!((run.downloaded, run.total), (14_000_200, 28_000_400));
        assert_eq!(notice(&desktop), None, "the sidebar shows only the update");

        step_started(&mut desktop, id, AppStep::Replace);
        ready(&mut desktop, id, PathBuf::from("/made-up/speech"));

        assert!(matches!(
            desktop.app_update.speech_files.as_ref().unwrap().phase,
            RunPhase::Ready(_)
        ));
        assert!(
            !can_start_speech_files(&desktop.app_update),
            "the files are in place"
        );
    }

    #[test]
    fn dictations_files_and_the_update_never_run_at_once() {
        let mut desktop = zip_state();
        found(&mut desktop, release("999.0.0"));
        let files = start_speech_files(&mut desktop).unwrap();

        assert!(start(&mut desktop).is_none(), "the files' run goes on");

        failed(&mut desktop, files, AppStep::Download, "offline".to_owned());
        let update = start(&mut desktop).unwrap().id;
        assert!(
            start_speech_files(&mut desktop).is_none(),
            "the update runs"
        );

        ready(&mut desktop, update, PathBuf::from("/made-up/app.exe"));
        assert!(
            start_speech_files(&mut desktop).is_none(),
            "the next release's files are in place"
        );
    }

    #[test]
    fn the_files_are_in_place_from_the_moves_end_until_the_restart() {
        let mut desktop = zip_state();
        found(&mut desktop, release("999.0.0"));
        let id = start(&mut desktop).unwrap().id;
        step_started(&mut desktop, id, AppStep::Replace);
        assert!(!files_placed(&desktop.app_update), "the move runs");

        ready(&mut desktop, id, PathBuf::from("/made-up/app.exe"));
        assert!(files_placed(&desktop.app_update));

        restart_failed(&mut desktop, "cannot start".to_owned());
        assert!(files_placed(&desktop.app_update));

        let mut other = zip_state();
        found(&mut other, release("999.0.0"));
        let id = start(&mut other).unwrap().id;
        failed(&mut other, id, AppStep::Check, "No match.".to_owned());
        assert!(!files_placed(&other.app_update));
        let files = start_speech_files(&mut other).unwrap();
        ready(&mut other, files, PathBuf::from("/made-up/speech"));
        assert!(
            !files_placed(&other.app_update),
            "dictation's files are this app's own"
        );
    }

    #[test]
    fn a_cancelled_download_of_dictations_files_offers_them_again_once_it_stopped() {
        let mut desktop = zip_state();
        found(&mut desktop, release("999.0.0"));
        let id = start_speech_files(&mut desktop).unwrap();

        cancel_speech_files(&mut desktop);

        assert_eq!(desktop.app_update.speech_files, None);
        assert!(!is_current(&desktop, id));
        assert!(!can_start_speech_files(&desktop.app_update));
        assert!(start(&mut desktop).is_none(), "its task still deletes");

        ended(&mut desktop, id);

        assert!(can_start_speech_files(&desktop.app_update));
        assert!(start_speech_files(&mut desktop).is_some());
    }

    #[test]
    fn a_failed_download_of_dictations_files_can_start_again() {
        let mut desktop = zip_state();
        let first = start_speech_files(&mut desktop).unwrap();
        step_started(&mut desktop, first, AppStep::Check);

        failed(&mut desktop, first, AppStep::Check, "No match.".to_owned());

        let run = desktop.app_update.speech_files.clone().unwrap();
        assert_eq!(run.mark(AppStep::Check), StepMark::Failed);
        let again = start_speech_files(&mut desktop).unwrap();
        assert_ne!(again, first);
        ready(&mut desktop, first, PathBuf::from("/made-up/speech"));
        assert!(
            is_current(&desktop, again),
            "the earlier run's news changes nothing"
        );
    }

    #[test]
    fn the_asset_names_carry_the_version() {
        let version = version("9.1.0");

        assert_eq!(
            zip_asset_name(&version),
            "yetack-desktop-9.1.0-windows-x64.zip"
        );
        assert_eq!(RELEASES_URL, "https://github.com/Henauxg/yetack/releases");
        assert_eq!(
            DOWNLOAD_PREFIX,
            "https://github.com/Henauxg/yetack/releases/download/"
        );
    }

    #[test]
    fn the_release_check_is_on_unless_turned_off() {
        let prefs: DesktopPrefs = serde_json::from_str("{}").unwrap();

        assert!(prefs.updates.check);
        assert_eq!(prefs.updates.skipped, None);
        let text = serde_json::to_string(&UpdatePrefs::default()).unwrap();
        assert_eq!(text, r#"{"check":true}"#);
    }
}
