//! The app's own update: the note at the foot of the sidebar, the rows of Settings' About, the
//! card that offers a newer release and shows its update, and the offer of dictation's files in
//! Settings' Voice tab.

use std::cmp::Ordering;
use std::time::SystemTime;

use cockpit_app::format;
use cockpit_protocol::ReleaseVersion;
use dioxus::dioxus_core::spawn_forever;
use dioxus::prelude::*;
use strum::VariantArray;

use crate::app_update::{
    self, APP_VERSION, AppStep, CheckAsk, CheckState, InstallKind, NoteBlock, Release, Released,
    RunPhase, SidebarNotice, StepMark, UpdateRun,
};
use crate::connection::{Clock, Cockpit};
use crate::desktop_state::DesktopState;
use crate::ui::code::{CopyButton, CopyLook};
use crate::ui::icons::{Icon, IconKind};
use crate::ui::presence::{Presence, use_presence};
use crate::ui::profiles::CommandBox;
use crate::ui::settings::APP_ICON;
use crate::voice_desk::{VoiceCommand, VoiceDesk};
use crate::{APP_NAME, harness_release, self_update};

const TITLE_ID: &str = "app-update-title";
const CHECK_LABEL_ID: &str = "setting-release-check";

/// What a restart does to the agents, as the offer and the ready card say it.
const AGENTS_RESTART: &str = "Local's agents stop with the app and resume after the restart.";

/// Asks the release check to look now: "Check now", or the setting turned on.
#[derive(Clone, Copy)]
pub struct ReleaseChecks(Coroutine<CheckAsk>);

/// Starts the release check, and provides what asks it to look now.
pub fn use_release_checks(cockpit: Cockpit) -> ReleaseChecks {
    use_hook(move || {
        cockpit.update(|state| harness_release::publish(&cockpit.desktop.peek(), state));
    });
    let checks = use_coroutine(move |asked: UnboundedReceiver<CheckAsk>| {
        self_update::check_releases(cockpit.desktop, cockpit.state, asked)
    });
    use_context_provider(|| ReleaseChecks(checks))
}

/// "Update and restart", or "Try again": the update runs beside the window, and the card shows it.
fn start_update(cockpit: Cockpit) {
    let (started, demo) =
        cockpit.change_desktop(|desktop| (app_update::start(desktop), desktop.app_update.demo));
    let Some(started) = started else {
        return;
    };
    if demo {
        spawn_forever(self_update::play_demo(cockpit.desktop, started));
    } else {
        spawn_forever(self_update::run(cockpit.desktop, started));
    }
}

/// Starts the new app, then closes the window as its close button does, which stops the agents
/// that run in the app. The demo only closes the card.
fn restart_now(cockpit: Cockpit) {
    let (app, demo) = {
        let desktop = cockpit.desktop.read();
        let Some(UpdateRun {
            phase: RunPhase::Ready(app),
            ..
        }) = &desktop.app_update.run
        else {
            return;
        };
        (app.clone(), desktop.app_update.demo)
    };
    if demo {
        cockpit.change_desktop(|desktop| desktop.dialog = None);
        return;
    }
    match self_update::start_new_app(&app) {
        Ok(()) => dioxus::desktop::window().close(),
        Err(error) => cockpit.change_desktop(|desktop| {
            let message = format!("Cannot start {}: {error}.", app.display());
            app_update::restart_failed(desktop, message);
            app_update::open_card(desktop);
        }),
    }
}

/// "released 3 days ago", under the release's version.
fn released_words(released: Released) -> String {
    match released {
        Released::Today => "released today".to_owned(),
        Released::Yesterday => "released yesterday".to_owned(),
        Released::DaysAgo(days) => format!("released {days} days ago"),
    }
}

/// "Released 3 days ago.", in Settings' About.
fn released_sentence(released: Released) -> String {
    match released {
        Released::Today => "Released today.".to_owned(),
        Released::Yesterday => "Released yesterday.".to_owned(),
        Released::DaysAgo(days) => format!("Released {days} days ago."),
    }
}

/// The note at the foot of the sidebar: a newer release, its update under way, or how it ended.
/// It folds open and shut, so the foot's buttons move with it, and so does the bar of an update
/// under way.
#[component]
pub fn ReleaseNotice() -> Element {
    let cockpit: Cockpit = use_context();
    let notice = app_update::notice(&cockpit.desktop.read());
    let percent = match &notice {
        Some(SidebarNotice::Progress { percent, .. }) => Some(*percent),
        Some(SidebarNotice::Out(_) | SidebarNotice::Ready(_) | SidebarNotice::Failed) | None => {
            None
        }
    };
    let bar = use_presence(percent);
    let Some(shown) = use_presence(notice) else {
        return rsx! {};
    };
    let link = |label: &'static str, action: fn(Cockpit)| {
        rsx! {
            button { class: "link-button", onclick: move |_| action(cockpit), "{label}" }
        }
    };
    let cross = |title: &'static str, action: fn(&mut DesktopState)| {
        rsx! {
            button {
                class: "icon-button tiny release-note-close",
                title,
                aria_label: title,
                onclick: move |_| cockpit.change_desktop(action),
                Icon { kind: IconKind::Close, size: 12 }
            }
        }
    };
    let open: fn(Cockpit) = |cockpit| cockpit.change_desktop(app_update::open_card);
    rsx! {
        div {
            class: if shown.leaving { "release-note-fold leaving" } else { "release-note-fold" },
            inert: shown.leaving.then_some(true),
            div { class: "release-note-clip",
                div { class: "release-note", role: "status",
                    span { class: "release-dot", aria_hidden: true }
                    match shown.value {
                        SidebarNotice::Out(version) => rsx! {
                            span { class: "release-note-text", "{version} is out" }
                            {link("Update", open)}
                            {cross("Skip this version", app_update::skip)}
                        },
                        SidebarNotice::Progress { text, .. } => rsx! {
                            span { class: "release-note-text", "{text}" }
                            {link("Show", open)}
                        },
                        SidebarNotice::Ready(version) => rsx! {
                            span { class: "release-note-text", "{version} is ready" }
                            {link("Restart", restart_now)}
                        },
                        SidebarNotice::Failed => rsx! {
                            span { class: "release-note-text", "Update failed" }
                            {link("Show", open)}
                            {cross("Dismiss", app_update::dismiss_failure)}
                        },
                    }
                    if let Some(bar) = bar {
                        span {
                            class: if bar.leaving { "update-bar leaving" } else { "update-bar" },
                            role: "progressbar",
                            aria_valuenow: "{bar.value}",
                            aria_valuemin: "0",
                            aria_valuemax: "100",
                            span { style: format!("transform: scaleX({})", f32::from(bar.value) / 100.0) }
                        }
                    }
                }
            }
        }
    }
}

/// Settings' About: the app's version with the last check and "Check now", the newer release with
/// its buttons, and the setting of the check.
#[component]
pub fn AboutRelease() -> Element {
    let cockpit: Cockpit = use_context();
    let checks: ReleaseChecks = use_context();
    let Clock(now) = use_context::<Clock>();
    let (offered, check, line, spoken, checking) = {
        let desktop = cockpit.desktop.read();
        (
            app_update::offered(&desktop).cloned(),
            desktop.prefs.updates.check,
            app_update::check_line(&desktop, now()),
            app_update::check_spoken(&desktop),
            desktop.app_update.check == CheckState::Running,
        )
    };
    let shown = use_presence(offered);
    let set_check = move |on: bool| {
        cockpit.change_desktop(|desktop| app_update::set_check(desktop, on));
        cockpit.update(|state| harness_release::publish(&cockpit.desktop.peek(), state));
        if on && !check {
            checks.0.send(CheckAsk::SettingOn);
        }
    };
    let check_now = move |_| {
        cockpit.change_desktop(app_update::check_started);
        checks.0.send(CheckAsk::Now);
    };
    rsx! {
        div { class: "setting-row",
            img { class: "about-icon", src: APP_ICON.as_str(), alt: "" }
            div { class: "setting-text",
                span { class: "setting-label", "{APP_NAME}" }
                span { class: "visually-hidden", role: "status", "{spoken}" }
                span { class: "setting-help",
                    "Version "
                    span { class: "mono", "{APP_VERSION}" }
                    if line.latest {
                        ", the latest"
                    }
                    ". "
                    span { class: if line.failed { "about-check-failed" } else { "" },
                        "{line.text}"
                    }
                }
            }
            div { class: "about-actions",
                button {
                    class: "button small",
                    disabled: checking,
                    onclick: check_now,
                    if checking {
                        span { class: "spinner", aria_hidden: true }
                    } else {
                        Icon { kind: IconKind::Reconnect, size: 14 }
                    }
                    "Check now"
                }
                CopyButton {
                    text: format!("{APP_NAME} {APP_VERSION}"),
                    label: "Copy the app's version",
                    look: CopyLook::Worded,
                }
            }
        }
        if let Some(shown) = shown {
            div {
                class: if shown.leaving { "release-row-fold leaving" } else { "release-row-fold" },
                inert: shown.leaving.then_some(true),
                div { class: "release-row-clip",
                    ReleaseRow { release: shown.value, now: now() }
                }
            }
        }
        div { class: "setting-row",
            div { class: "setting-text",
                span { id: CHECK_LABEL_ID, class: "setting-label", "Look for new releases" }
                span { class: "setting-help",
                    "Once a day, the app asks GitHub for its latest release, and Anthropic for the newest Claude Code. Each sees your IP address, as it does for any visit."
                }
            }
            div { class: "segmented", role: "group", aria_labelledby: CHECK_LABEL_ID,
                for (on, label) in [(true, "On"), (false, "Off")] {
                    button {
                        key: "{label}",
                        class: if on == check { "segment chosen" } else { "segment" },
                        aria_pressed: on == check,
                        onclick: move |_| set_check(on),
                        "{label}"
                    }
                }
            }
        }
    }
}

#[component]
fn ReleaseRow(release: Release, now: SystemTime) -> Element {
    let cockpit: Cockpit = use_context();
    let (install, running, updates) = {
        let desktop = cockpit.desktop.read();
        (
            desktop.app_update.install,
            desktop.app_update.run.is_some(),
            app_update::can_update(&desktop),
        )
    };
    let help = match release.published {
        Some(published) => format!(
            "{} {}",
            released_sentence(app_update::released(published, now)),
            install.about_line()
        ),
        None => install.about_line().to_owned(),
    };
    let page = release.page().to_owned();
    rsx! {
        div { class: "setting-row release-row",
            div { class: "setting-text",
                span { class: "setting-label", "Yetack {release.version} is out" }
                span { class: "setting-help", "{help}" }
            }
            div { class: "about-actions",
                button {
                    class: "button",
                    onclick: move |_| cockpit.open_in_browser(page.clone()),
                    "What's new"
                }
                if running {
                    button {
                        class: "button primary",
                        onclick: move |_| cockpit.change_desktop(app_update::open_card),
                        "Show"
                    }
                } else if updates {
                    StartButton { label: "Update and restart" }
                } else {
                    button {
                        class: "button primary",
                        onclick: move |_| cockpit.change_desktop(app_update::open_card),
                        "See how"
                    }
                }
            }
        }
    }
}

/// The card of `Dialog::AppUpdate`: the offer, the update under way, ready or failed.
#[component]
pub fn AppUpdateCard() -> Element {
    let cockpit: Cockpit = use_context();
    let update = cockpit.desktop.read().app_update.clone();
    let body = match (update.run, update.release) {
        (Some(run), _) => match run.phase.clone() {
            RunPhase::Running(_) => rsx! {
                RunningCard { run }
            },
            RunPhase::Ready(_) => rsx! {
                ReadyCard { run }
            },
            RunPhase::Failed { step, .. } => rsx! {
                FailedCard { run, step }
            },
        },
        (None, Some(release)) => rsx! {
            OfferCard { release, install: update.install }
        },
        (None, None) => return rsx! {},
    };
    rsx! {
        div {
            class: "no-daemon-card update-card",
            role: "dialog",
            aria_labelledby: TITLE_ID,
            onclick: move |event| event.stop_propagation(),
            {body}
        }
    }
}

/// The card's head: the app's icon, then the title over what it means.
#[component]
fn CardHead(title: String, lead: String) -> Element {
    rsx! {
        div { class: "update-card-head",
            span { class: "update-card-icon app-mark", aria_hidden: true,
                img { src: APP_ICON.as_str(), alt: "" }
            }
            div { class: "update-card-titles",
                h1 { id: TITLE_ID, "{title}" }
                p { class: "update-card-lead", "{lead}" }
            }
        }
    }
}

#[component]
fn Callout(text: String) -> Element {
    rsx! {
        div { class: "update-callout",
            span { class: "callout-icon", aria_hidden: true,
                Icon { kind: IconKind::Info, size: 16 }
            }
            span { "{text}" }
        }
    }
}

/// This app's build beside the release.
#[component]
fn VersionPair(release: Release) -> Element {
    let Clock(now) = use_context::<Clock>();
    let commit = app_update::app_commit();
    let released = release
        .published
        .map(|published| released_words(app_update::released(published, now())));
    rsx! {
        div { class: "version-pair",
            div { class: "version-box behind",
                span { class: "version-who", "This app" }
                span { class: "version-number", "{APP_VERSION}" }
                if let Some(commit) = commit {
                    span { class: "version-meta mono", "{commit.short()}" }
                }
            }
            span { class: "version-arrow", aria_hidden: true,
                Icon { kind: IconKind::ArrowRight, size: 18 }
            }
            div { class: "version-box",
                span { class: "version-who", "Latest release" }
                span { class: "version-number", "{release.version}" }
                if let Some(released) = released {
                    span { class: "version-meta mono", "{released}" }
                }
            }
        }
    }
}

/// The first lines of the release notes, which fade at the box's foot, and the link to the rest.
#[component]
fn ReleaseNotes(release: Release) -> Element {
    let cockpit: Cockpit = use_context();
    let blocks = app_update::note_blocks(&release.notes);
    let page = release.page().to_owned();
    rsx! {
        div { class: "release-notes",
            if !blocks.is_empty() {
                div { class: "release-notes-text",
                    for block in blocks {
                        match block {
                            NoteBlock::Heading(text) => rsx! {
                                b { "{text}" }
                            },
                            NoteBlock::List(items) => rsx! {
                                ul {
                                    for item in items {
                                        li { "{item}" }
                                    }
                                }
                            },
                            NoteBlock::Text(text) => rsx! {
                                p { "{text}" }
                            },
                        }
                    }
                }
            }
            button {
                class: "release-notes-link",
                onclick: move |_| cockpit.open_in_browser(page.clone()),
                "The full notes on GitHub"
                Icon { kind: IconKind::External, size: 12 }
            }
        }
    }
}

/// "Skip this version", at the left of an offer's buttons.
#[component]
fn SkipButton() -> Element {
    let cockpit: Cockpit = use_context();
    rsx! {
        button {
            class: "details-link",
            onclick: move |_| cockpit.change_desktop(app_update::skip),
            "Skip this version"
        }
    }
}

/// "Not now", a primary button when the card offers nothing else to do.
#[component]
fn NotNowButton(class: &'static str) -> Element {
    let cockpit: Cockpit = use_context();
    rsx! {
        button {
            class,
            onclick: move |_| cockpit.change_desktop(app_update::not_now),
            "Not now"
        }
    }
}

#[component]
fn ReleasePageButton(page: String) -> Element {
    let cockpit: Cockpit = use_context();
    rsx! {
        button {
            class: "button primary",
            onclick: move |_| cockpit.open_in_browser(page.clone()),
            "Open the release page"
        }
    }
}

/// The line under the `dnf` command that installs an `.rpm`, for openSUSE, which has no `dnf`.
#[component]
pub fn ZypperNote() -> Element {
    rsx! {
        p {
            "On openSUSE, run it with "
            code { "zypper" }
            " in place of "
            code { "dnf" }
            "."
        }
    }
}

/// The offer of a newer release, as this app's install takes it.
#[component]
fn OfferCard(release: Release, install: InstallKind) -> Element {
    let cockpit: Cockpit = use_context();
    let version = release.version.clone();
    let page = release.page().to_owned();
    let updates = app_update::can_update(&cockpit.desktop.read());
    rsx! {
        CardHead { title: format!("Yetack {version} is out"), lead: install.lead(APP_VERSION) }
        if install == InstallKind::Zip {
            VersionPair { release: release.clone() }
        }
        if matches!(
            install,
            InstallKind::Zip | InstallKind::Deb | InstallKind::Rpm | InstallKind::Tarball
        ) {
            ReleaseNotes { release: release.clone() }
        }
        match install {
            InstallKind::Zip if updates => rsx! {
                Callout {
                    text: format!(
                        "Downloads {version} from GitHub and checks it against the release's checksums, then restarts the app. {AGENTS_RESTART} Your servers keep running: update their daemons after, from the sidebar."
                    ),
                }
            },
            InstallKind::Zip => rsx! {
                Callout {
                    text: format!(
                        "The {version} release lacks files the Windows app's update needs. Its page may have them later."
                    ),
                }
            },
            InstallKind::Deb => rsx! {
                div { class: "owner-steps",
                    p {
                        "apt installed this app, so it does not replace itself. Download the {version} "
                        code { ".deb" }
                        " from the release page, then run:"
                    }
                    CommandBox { command: app_update::apt_command(&version) }
                }
            },
            InstallKind::Rpm => rsx! {
                div { class: "owner-steps",
                    p {
                        "dnf or zypper installed this app, so it does not replace itself. Download the {version} "
                        code { ".rpm" }
                        " from the release page, then run:"
                    }
                    CommandBox { command: app_update::dnf_command(&version) }
                    ZypperNote {}
                }
            },
            InstallKind::Tarball => rsx! {
                div { class: "owner-steps",
                    p {
                        "Download the {version} tarball from the release page, then run in its folder:"
                    }
                    CommandBox { command: app_update::tarball_command(&version) }
                }
            },
            InstallKind::Nix => rsx! {
                Callout {
                    text: format!(
                        "Nix installed this app, so it does not replace itself. Move it to {version} in your flake or your system configuration."
                    ),
                }
            },
            InstallKind::Source => rsx! {
                div { class: "owner-steps",
                    p { "In your checkout, build the release, then start the app again:" }
                    CommandBox { command: app_update::build_command(&version) }
                }
            },
        }
        div { class: "update-card-actions",
            SkipButton {}
            match install {
                InstallKind::Zip if updates => rsx! {
                    NotNowButton { class: "button" }
                    StartButton { label: "Update and restart" }
                },
                InstallKind::Zip
                | InstallKind::Deb
                | InstallKind::Rpm
                | InstallKind::Tarball => rsx! {
                    NotNowButton { class: "button" }
                    ReleasePageButton { page }
                },
                InstallKind::Nix | InstallKind::Source => rsx! {
                    NotNowButton { class: "button primary" }
                },
            }
        }
    }
}

/// The button that starts the update. It waits while a cancelled run deletes its downloads, and
/// while dictation's files download.
#[component]
fn StartButton(label: &'static str) -> Element {
    let cockpit: Cockpit = use_context();
    let (stopping, speech_files) = {
        let desktop = cockpit.desktop.read();
        (
            app_update::is_stopping(&desktop),
            app_update::speech_files_running(&desktop.app_update),
        )
    };
    rsx! {
        button {
            class: "button primary update-start",
            disabled: stopping || speech_files,
            onclick: move |_| start_update(cockpit),
            if stopping { "Cancelling…" } else { "{label}" }
        }
    }
}

/// What a run does, which names its steps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunOf {
    Update,
    /// The download of dictation's files, which ends without a restart.
    SpeechFiles,
}

/// The steps of a run, each marked done, under way, failed or to come.
#[component]
fn Steps(run: UpdateRun, of: RunOf) -> Element {
    let steps = AppStep::VARIANTS
        .iter()
        .filter(|&&step| of == RunOf::Update || step != AppStep::Restart);
    rsx! {
        ol { class: "update-steps",
            for &step in steps {
                StepRow {
                    key: "{step:?}",
                    mark: run.mark(step),
                    label: step_label(of, step, &run.version),
                    detail: step_detail(step, &run),
                }
            }
        }
    }
}

fn step_label(of: RunOf, step: AppStep, version: &ReleaseVersion) -> String {
    match (of, step) {
        (RunOf::Update, AppStep::Download) => format!("Download {version}"),
        (RunOf::SpeechFiles, AppStep::Download) => format!("Download the zip of {version}"),
        (_, AppStep::Check) => "Check it and unpack it".to_owned(),
        (RunOf::Update, AppStep::Replace) => "Put it in place of this app".to_owned(),
        (RunOf::SpeechFiles, AppStep::Replace) => "Put dictation's files in place".to_owned(),
        (_, AppStep::Restart) => "Restart".to_owned(),
    }
}

/// The line under a step: the bytes of the download, or why the step failed. A download whose
/// size the run does not know yet says nothing.
fn step_detail(step: AppStep, run: &UpdateRun) -> Option<String> {
    let current = run.current_step();
    if step == current
        && let Some(failure) = run.failure()
    {
        return Some(failure.to_owned());
    }
    if run.total == 0 {
        return None;
    }
    match (step, step.cmp(&current)) {
        (AppStep::Download, Ordering::Equal) => Some(format!(
            "{} of {}",
            format::bytes(run.downloaded),
            format::bytes(run.total)
        )),
        (AppStep::Download, Ordering::Less) => Some(format::bytes(run.total)),
        _ => None,
    }
}

#[component]
fn StepRow(mark: StepMark, label: String, detail: Option<String>) -> Element {
    let (class, icon) = match mark {
        StepMark::Done => (
            "done",
            rsx! {
                Icon { kind: IconKind::Check, size: 14 }
            },
        ),
        StepMark::Now => (
            "now",
            rsx! {
                span { class: "spinner", role: "status", aria_label: "In progress" }
            },
        ),
        StepMark::Failed => (
            "failed",
            rsx! {
                Icon { kind: IconKind::Close, size: 14 }
            },
        ),
        StepMark::ToCome => (
            "",
            rsx! {
                Icon { kind: IconKind::Circle, size: 12 }
            },
        ),
    };
    rsx! {
        li { class,
            span { class: "update-mark", {icon} }
            span { class: "step-text",
                "{label}"
                if let Some(detail) = detail {
                    span { class: "step-detail",
                        span { "{detail}" }
                    }
                }
            }
        }
    }
}

#[component]
fn RunningCard(run: UpdateRun) -> Element {
    let cockpit: Cockpit = use_context();
    let lead = format!(
        "Hiding this card does not stop the download. Once {} is in place, the app asks to restart.",
        run.version
    );
    let cancels = run.offers_cancel();
    rsx! {
        CardHead { title: "Updating Yetack".to_owned(), lead }
        Steps { run, of: RunOf::Update }
        div { class: "update-card-actions",
            Presence { open: cancels,
                button {
                    class: "button",
                    onclick: move |_| cockpit.change_desktop(app_update::cancel),
                    "Cancel"
                }
            }
            button {
                class: "button primary",
                onclick: move |_| cockpit.change_desktop(|desktop| desktop.dialog = None),
                "Hide"
            }
        }
    }
}

#[component]
fn ReadyCard(run: UpdateRun) -> Element {
    let cockpit: Cockpit = use_context();
    rsx! {
        CardHead {
            title: format!("Yetack {} is ready", run.version),
            lead: format!("Restart to run it. {AGENTS_RESTART}"),
        }
        Steps { run, of: RunOf::Update }
        div { class: "update-card-actions",
            button {
                class: "button",
                onclick: move |_| cockpit.change_desktop(|desktop| desktop.dialog = None),
                "Restart later"
            }
            button {
                class: "button primary",
                onclick: move |_| restart_now(cockpit),
                "Restart now"
            }
        }
    }
}

#[component]
fn FailedCard(run: UpdateRun, step: AppStep) -> Element {
    let cockpit: Cockpit = use_context();
    let lead = match step {
        AppStep::Download | AppStep::Check => {
            format!("Nothing changed: you still run {APP_VERSION}.")
        }
        AppStep::Replace => "The app could not put the new files in place.".to_owned(),
        AppStep::Restart => format!(
            "{} is in place, but the app could not start it. Start the app again to run it.",
            run.version
        ),
    };
    rsx! {
        CardHead { title: "The update failed".to_owned(), lead }
        Steps { run, of: RunOf::Update }
        div { class: "update-card-actions",
            button {
                class: if step == AppStep::Restart { "button primary" } else { "button" },
                onclick: move |_| cockpit.change_desktop(|desktop| desktop.dialog = None),
                "Close"
            }
            if step != AppStep::Restart {
                StartButton { label: "Try again" }
            }
        }
    }
}

/// "download them": the download of dictation's files runs beside the window, and once they are in
/// place the speech library loads. A run that failed may have left part of them, and a load would
/// keep that part until the app ends. The demo plays made-up steps.
fn start_speech_files(cockpit: Cockpit, voice: VoiceDesk) {
    let (started, demo) = cockpit.change_desktop(|desktop| {
        (
            app_update::start_speech_files(desktop),
            desktop.app_update.demo,
        )
    });
    let Some(id) = started else {
        return;
    };
    spawn_forever(async move {
        if demo {
            self_update::play_speech_demo(cockpit.desktop, id).await;
        } else {
            self_update::fetch_speech_files(cockpit.desktop, id).await;
        }
        let placed = cockpit
            .desktop
            .peek()
            .app_update
            .speech_files
            .as_ref()
            .is_some_and(|run| run.id == id && matches!(run.phase, RunPhase::Ready(_)));
        if placed {
            voice.send(VoiceCommand::LookForLibrary);
        }
    });
}

/// Settings' Voice tab, on a Windows zip that came without dictation's files: `why` dictation is
/// off, the line that offers them, then the steps of their download as the update's card shows its
/// own. The link starts the download again after a failure.
#[component]
pub fn SpeechFilesOffer(why: String) -> Element {
    let cockpit: Cockpit = use_context();
    let voice: VoiceDesk = use_context();
    let (run, can_start) = {
        let desktop = cockpit.desktop.read();
        (
            desktop.app_update.speech_files.clone(),
            app_update::can_start_speech_files(&desktop.app_update),
        )
    };
    let cancels = run.as_ref().is_some_and(UpdateRun::offers_cancel);
    let shown = use_presence(run);
    let cancel = use_presence(cancels.then_some(()));
    rsx! {
        p { class: "dialog-note speech-files-offer",
            "Dictation is off on this computer: {why}."
            br {}
            "Dictation's files are missing: "
            button {
                class: "link-button",
                disabled: !can_start,
                onclick: move |_| start_speech_files(cockpit, voice),
                "download them"
            }
        }
        if let Some(shown) = shown {
            div {
                class: if shown.leaving { "speech-files-fold leaving" } else { "speech-files-fold" },
                inert: shown.leaving.then_some(true),
                div { class: "speech-files-clip",
                    Steps { run: shown.value, of: RunOf::SpeechFiles }
                    if let Some(cancel) = cancel {
                        div {
                            class: if cancel.leaving { "speech-files-cancel leaving" } else { "speech-files-cancel" },
                            inert: cancel.leaving.then_some(true),
                            div { class: "speech-files-cancel-clip",
                                button {
                                    class: "button small",
                                    onclick: move |_| cockpit.change_desktop(app_update::cancel_speech_files),
                                    "Cancel"
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::demo;

    /// A run of the demo's release, under way at its download.
    fn run() -> UpdateRun {
        let mut desktop = DesktopState::default();
        desktop.app_update.install = InstallKind::Zip;
        desktop.app_update.release = Some(demo::app_release());
        app_update::start(&mut desktop).unwrap();
        desktop.app_update.run.unwrap()
    }

    #[test]
    fn the_download_step_says_its_bytes_and_a_failed_step_its_reason() {
        let mut run = run();
        run.downloaded = 5_452_595;
        run.total = 14_784_921;
        assert_eq!(
            step_detail(AppStep::Download, &run).as_deref(),
            Some("5.2 MB of 14 MB")
        );
        assert_eq!(step_detail(AppStep::Check, &run), None);

        run.phase = RunPhase::Ready(PathBuf::from("/made-up/app.exe"));
        assert_eq!(
            step_detail(AppStep::Download, &run).as_deref(),
            Some("14 MB")
        );

        run.phase = RunPhase::Failed {
            step: AppStep::Check,
            message: "No match.".to_owned(),
        };
        assert_eq!(
            step_detail(AppStep::Check, &run).as_deref(),
            Some("No match.")
        );
        let version = ReleaseVersion::new("9.1.0".to_owned());
        assert_eq!(
            step_label(RunOf::Update, AppStep::Download, &version),
            "Download 9.1.0"
        );
        assert_eq!(
            step_label(RunOf::SpeechFiles, AppStep::Download, &version),
            "Download the zip of 9.1.0"
        );
        for of in [RunOf::Update, RunOf::SpeechFiles] {
            assert_eq!(
                step_label(of, AppStep::Check, &version),
                "Check it and unpack it"
            );
        }
    }

    #[test]
    fn dictations_files_say_no_bytes_until_their_release_gives_the_size() {
        let mut desktop = DesktopState::default();
        desktop.app_update.install = InstallKind::Zip;
        let id = app_update::start_speech_files(&mut desktop).unwrap();
        let detail = |desktop: &DesktopState| {
            let run = desktop.app_update.speech_files.as_ref().unwrap();
            step_detail(AppStep::Download, run)
        };

        assert_eq!(detail(&desktop), None);

        app_update::sized(&mut desktop, id, 28_311_552);
        assert_eq!(detail(&desktop).as_deref(), Some("0 B of 27 MB"));
    }

    #[test]
    fn the_release_date_reads_as_words_and_as_a_sentence() {
        assert_eq!(released_words(Released::Today), "released today");
        assert_eq!(released_words(Released::DaysAgo(3)), "released 3 days ago");
        assert_eq!(
            released_sentence(Released::Yesterday),
            "Released yesterday."
        );
        assert_eq!(
            released_sentence(Released::DaysAgo(3)),
            "Released 3 days ago."
        );
    }
}
