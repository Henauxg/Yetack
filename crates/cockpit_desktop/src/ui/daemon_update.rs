//! The screens that update a machine's daemon: in the "No daemon answers" screen's place for this
//! computer alone, as a dialog otherwise, and the confirmation that names busy agents.
//!
//! Each screen is a card: the machine's icon with a title and a lead, then what the screen is
//! about, then its buttons, which "Details" starts when the screen has details to fold open.

use cockpit_app::daemon_label::DaemonPlace;
use cockpit_app::format;
use cockpit_app::machine::MachineId;
use cockpit_app::state::daemon_probe::{
    APP_BIN_FOLDER, DaemonOwner, DaemonProbe, PackageFormat, USER_BIN_FOLDER,
};
use cockpit_app::state::daemon_update::{self, DaemonUpdate, FailedUpdate, UpdateProgress};
use cockpit_app::state::machines::MachineName;
use cockpit_app::state::update_offer::{self, GapKind, ProgramBuild, UpdateOffer};
use cockpit_app::state::update_plan::ServerPlan;
use cockpit_app::state::update_view::{Confirmation, FailureText, StepPlace, StepRow};
use cockpit_app::state::{AppState, MachineState, accounts};
use cockpit_protocol::{AgentId, AgentStatus, PROGRAM, PROTOCOL_VERSION};
use dioxus::prelude::*;

use crate::connection::Cockpit;
use crate::no_daemon::{self, DaemonChoice};
use crate::service_restart::{self, Service, ServiceRestart};
use crate::ui::accounts::CommandBox;
use crate::ui::app_update::ZypperNote;
use crate::ui::icons::{Icon, IconKind};
use crate::ui::machines::machine_icon;
use crate::ui::no_daemon::{EveryTimeTick, IN_APP_DETAIL};
use crate::ui::presence::use_presence;

const TITLE_ID: &str = "no-daemon-title";

/// The releases, where the `.deb` and the `.rpm` of each are.
const RELEASES_URL: &str = "https://github.com/Henauxg/yetack/releases";

/// What happens to the agents on a restart, as the cards and the confirmation say it.
const AGENTS_RESUME: &str =
    "A working agent stops its current turn, and every agent resumes its conversation after.";

/// The screen `machine`'s state calls for: a card that offers the update, the update waiting or
/// under way, or how it failed.
#[component]
pub fn DaemonUpdateScreens(machine: MachineId) -> Element {
    let cockpit: Cockpit = use_context();
    // The failure's "Update again" and a wait need the probe as much as the offer does.
    use_effect(move || {
        let due = daemon_update::probe_due(&cockpit.state.read(), machine);
        if due {
            cockpit.probe_daemon(machine);
        }
    });
    let state = cockpit.state.read();
    let Some(known) = state.machines.get(machine) else {
        return rsx! {};
    };
    let MachineName { name, local } = MachineName::new(known);
    let desktop = cockpit.desktop.read();
    let service = local::service_of(&desktop.local, machine, known);
    let screen = match service {
        Some(service) => service_screen(&state, service, &name),
        None => server_screen(known, &name, &state.app_build),
    };
    let offer = update_offer::offer(&state, machine);
    let body = match (screen, offer) {
        (Some(UpdateScreen::Progress(progress)), _) => rsx! {
            ProgressCard { machine, name, local, progress }
        },
        (Some(UpdateScreen::Waiting), _) => rsx! {
            WaitingCard { machine, name, local }
        },
        (Some(UpdateScreen::Failed(failed)), _) => rsx! {
            FailedCard { machine, name, local, failed }
        },
        (None, Some(offer)) => match offer.kind {
            GapKind::OlderProtocol => rsx! {
                OlderCard { machine, name, local, offer }
            },
            GapKind::NewerProtocol => rsx! {
                NewerCard { machine, name, local, offer }
            },
            GapKind::OtherBuild => rsx! {
                AvailableCard { machine, name, local, offer }
            },
            GapKind::NewerRelease => rsx! {
                NewerReleaseCard { name, local, offer }
            },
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

/// An update as its screens show it, whatever runs it.
#[derive(Debug, Clone, PartialEq)]
enum UpdateScreen {
    Progress(ProgressView),
    Waiting,
    Failed(FailedView),
}

/// An update under way.
#[derive(Debug, Clone, PartialEq)]
struct ProgressView {
    lead: String,
    steps: Vec<StepRow>,
    output: Option<OutputView>,
    cancel: Option<CancelView>,
}

/// The output of a server's script.
#[derive(Debug, Clone, PartialEq)]
struct OutputView {
    title: &'static str,
    open: bool,
    text: String,
}

#[derive(Debug, Clone, PartialEq)]
struct CancelView {
    label: &'static str,
    asked: bool,
}

/// An update that failed.
#[derive(Debug, Clone, PartialEq)]
struct FailedView {
    text: FailureText,
    message: String,
    /// The agents it lists.
    agents: Vec<AgentId>,
    /// The agent that the hint tells how to stop on the server.
    stop_hint: Option<String>,
    /// The button that tries again.
    again: &'static str,
    ready: bool,
    /// The app looks at the server's daemon again first.
    check_again: bool,
    /// The plan of an update that is not ready, whose note says what it needs.
    needs: Option<OfferedPlan>,
    offers_update_now: bool,
}

fn server_screen(known: &MachineState, name: &str, app: &ProgramBuild) -> Option<UpdateScreen> {
    Some(match known.update.as_ref()? {
        DaemonUpdate::Running(progress) | DaemonUpdate::Reconnecting(progress) => {
            UpdateScreen::Progress(server_progress(progress, name, app))
        }
        DaemonUpdate::Waiting => UpdateScreen::Waiting,
        DaemonUpdate::Failed(failed) => UpdateScreen::Failed(server_failure(known, failed, name)),
    })
}

fn server_progress(progress: &UpdateProgress, name: &str, app: &ProgramBuild) -> ProgressView {
    let sends = progress.plan.daemon.is_some();
    let lead = if sends {
        format!(
            "Hiding this card does not stop the update: the sidebar shows its progress under {name}. Once the file is checked, you can also close the app."
        )
    } else {
        "The daemon keeps running until the new version is built. Hiding this card does not stop the update, and neither does closing the app: the update continues on the server.".to_owned()
    };
    let output: Vec<&str> = progress.output.iter().map(String::as_str).collect();
    ProgressView {
        lead,
        steps: progress.rows(name, app),
        output: Some(OutputView {
            title: if sends { "Update output" } else { "Build output" },
            open: !sends,
            text: output.join("\n"),
        }),
        cancel: progress.offers_cancel().then_some(CancelView {
            label: if !progress.cancel_asked {
                "Cancel the update"
            } else if sends {
                "Cancelling…"
            } else {
                "Cancelling when the build ends…"
            },
            asked: progress.cancel_asked,
        }),
    }
}

/// A retry or an edit since the failure makes the app look at the daemon again.
fn server_failure(known: &MachineState, failed: &FailedUpdate, name: &str) -> FailedView {
    let ready = daemon_update::update_ready(known);
    FailedView {
        text: daemon_update::failure_text(failed, name),
        message: failed.message.clone(),
        agents: Vec::new(),
        stop_hint: failed.stop_hint().map(str::to_owned),
        again: "Update again",
        ready,
        check_again: daemon_update::owned_by_another(known)
            || matches!(known.daemon_probe, DaemonProbe::Failed(_)),
        needs: (!ready).then(|| OfferedPlan::Server(failed.plan.clone())),
        offers_update_now: failed.offers_update_now(),
    }
}

fn service_screen(state: &AppState, service: &Service, name: &str) -> Option<UpdateScreen> {
    let app = &state.app_build;
    Some(match service.restart.as_ref()? {
        ServiceRestart::Running(progress) | ServiceRestart::Reconnecting(progress) => {
            UpdateScreen::Progress(ProgressView {
                lead: format!(
                    "The agents resume once {name} runs version {}.",
                    app.version
                ),
                steps: progress.rows(app),
                output: None,
                cancel: None,
            })
        }
        ServiceRestart::Waiting => UpdateScreen::Waiting,
        ServiceRestart::Failed(failed) => UpdateScreen::Failed(FailedView {
            text: failed.text(name),
            message: failed.message.clone(),
            agents: failed.agents(state, service),
            stop_hint: None,
            again: "Retry",
            ready: service.plan.is_some(),
            check_again: false,
            needs: service.plan.is_none().then_some(OfferedPlan::Service),
            offers_update_now: failed.offers_update_now(),
        }),
    })
}

/// How the app updates a machine's daemon.
#[derive(Debug, Clone, PartialEq)]
enum OfferedPlan {
    Server(ServerPlan),
    /// Restarts this computer's background service.
    Service,
}

/// The plan of `machine`'s update, when the app can update its daemon.
fn offered_plan(cockpit: Cockpit, machine: MachineId) -> Option<OfferedPlan> {
    let state = cockpit.state.read();
    let known = state.machines.get(machine)?;
    match local::service_of(&cockpit.desktop.read().local, machine, known) {
        Some(service) => service.plan.as_ref().map(|_| OfferedPlan::Service),
        None => known.update_plan.clone().map(OfferedPlan::Server),
    }
}

/// Whether "Update" can start now.
fn update_ready(cockpit: Cockpit, machine: MachineId) -> bool {
    match offered_plan(cockpit, machine) {
        Some(OfferedPlan::Service) => true,
        Some(OfferedPlan::Server(_)) => cockpit
            .state
            .read()
            .machines
            .get(machine)
            .is_some_and(daemon_update::update_ready),
        None => false,
    }
}

/// What the machine's choice on the "No daemon answers" screen allows. Only this computer has one.
fn screen_choice(cockpit: Cockpit, machine: MachineId) -> (Option<DaemonChoice>, bool) {
    if machine != MachineId::THIS {
        return (None, false);
    }
    let local = &cockpit.desktop.read().local;
    match &local.screen {
        Some(screen) => (screen.busy, no_daemon::every_time(local)),
        None => (None, false),
    }
}

/// What "Update" does to the server `name`, as the card's note says it.
fn what_the_update_does(plan: &ServerPlan, name: &str, app: &ProgramBuild) -> String {
    if plan.daemon.is_some() {
        format!(
            "Sends {} to {name} and checks it there, then restarts {name}'s daemon. {AGENTS_RESUME}",
            app.version
        )
    } else {
        format!(
            "The update builds {} on {name} from its checkout, then restarts its daemon. {AGENTS_RESUME}",
            app.version
        )
    }
}

/// What the card says the update does. A server's waits for the probe of its daemon, which the
/// card starts: the app replaces only a daemon it owns, and says how to update any other.
#[component]
fn UpdateNote(machine: MachineId, name: String, plan: OfferedPlan, app: ProgramBuild) -> Element {
    let cockpit: Cockpit = use_context();
    let server = match plan {
        OfferedPlan::Server(plan) => plan,
        OfferedPlan::Service => {
            return rsx! {
                Callout {
                    text: format!(
                        "The update restarts {name}'s background service with this app's program. {AGENTS_RESUME}"
                    ),
                }
            };
        }
    };
    let probe = cockpit
        .state
        .read()
        .machines
        .get(machine)
        .map(|known| known.daemon_probe.clone())
        .unwrap_or_default();
    let release = app.version.to_string();
    let install = match probe {
        DaemonProbe::Unknown | DaemonProbe::Probing(_) => {
            return rsx! {
                Callout { text: format!("Looking at {name}'s daemon…") }
            };
        }
        DaemonProbe::Failed(error) => {
            return rsx! {
                p { class: "no-daemon-failed", "The app could not look at {name}'s daemon: {error}" }
            };
        }
        DaemonProbe::Read(install) => install,
    };
    let Some(daemon) = install.daemon.clone() else {
        return rsx! {
            Callout {
                text: format!(
                    "The app finds no daemon at {} on {name}. Check the path in the Machines dialog, then retry.",
                    server.remote_command
                ),
            }
        };
    };
    match daemon.owner {
        DaemonOwner::App => {
            let runs = install.plan_for(server);
            rsx! {
                Callout { text: what_the_update_does(&runs, &name, &app) }
            }
        }
        DaemonOwner::Nix => rsx! {
            Callout {
                text: format!(
                    "{name}'s daemon comes from Nix, so the app does not replace it. Move {name} to {release} in its flake or its system configuration, then retry."
                ),
            }
        },
        DaemonOwner::Package {
            name: package,
            format,
        } => {
            let (file, command) = match format {
                PackageFormat::Deb => (".deb", app_update::apt_command(&app.version)),
                PackageFormat::Rpm => (".rpm", app_update::dnf_command(&app.version)),
            };
            rsx! {
                div { class: "owner-steps",
                    p {
                        "{name}'s daemon comes from the "
                        code { "{package}" }
                        " package, so the app does not replace it. Download the {release} "
                        code { "{file}" }
                        " from the release page onto {name}, then run:"
                    }
                    CommandBox { command }
                    if format == PackageFormat::Rpm {
                        ZypperNote {}
                    }
                }
            }
        }
        DaemonOwner::Other => rsx! {
            div { class: "update-callout",
                span { class: "callout-icon", aria_hidden: true,
                    Icon { kind: IconKind::Info, size: 16 }
                }
                span {
                    "{name}'s daemon is "
                    code { "{daemon.path}" }
                    ". The app only replaces daemons in "
                    code { "{APP_BIN_FOLDER}" }
                    " or "
                    code { "{USER_BIN_FOLDER}" }
                    ". Replace it with {release} by hand, then retry."
                }
            }
        },
    }
}

/// "Open the release page", beside the command that installs a `.deb`.
#[component]
fn ReleasePageButton() -> Element {
    let cockpit: Cockpit = use_context();
    rsx! {
        button {
            class: "button",
            onclick: move |_| cockpit.open_in_browser(RELEASES_URL.to_owned()),
            "Open the release page"
        }
    }
}

/// Whether the probe says a package owns the machine's daemon.
fn package_owned(cockpit: Cockpit, machine: MachineId) -> bool {
    cockpit
        .state
        .read()
        .machines
        .get(machine)
        .is_some_and(|known| {
            matches!(&known.daemon_probe, DaemonProbe::Read(install) if install.package().is_some())
        })
}

/// A card's head: the machine's icon, then the title over what it means.
#[component]
fn CardHead(local: bool, title: String, lead: String) -> Element {
    rsx! {
        div { class: "update-card-head",
            span { class: "update-card-icon", aria_hidden: true,
                Icon { kind: machine_icon(local), size: 20 }
            }
            div { class: "update-card-titles",
                h1 { id: TITLE_ID, "{title}" }
                p { class: "update-card-lead", "{lead}" }
            }
        }
    }
}

/// The daemon's build beside this app's. An arrow between them shows the way an update goes,
/// when the daemon is the older one.
#[component]
fn VersionPair(name: String, offer: UpdateOffer) -> Element {
    let daemon_class = match offer.kind {
        GapKind::OlderProtocol => "version-box behind-protocol",
        GapKind::OtherBuild => "version-box behind",
        GapKind::NewerRelease | GapKind::NewerProtocol => "version-box",
    };
    rsx! {
        div { class: "version-pair",
            VersionBox {
                class: daemon_class,
                who: name,
                program: offer.daemon.clone(),
                protocol: offer.daemon_protocol,
            }
            span { class: "version-arrow", aria_hidden: true,
                if !offer.kind.is_newer() {
                    Icon { kind: IconKind::ArrowRight, size: 18 }
                }
            }
            VersionBox {
                class: "version-box",
                who: "This app".to_owned(),
                program: Some(offer.app.clone()),
                protocol: PROTOCOL_VERSION,
            }
        }
    }
}

/// One side of the pair: who runs it, its release, its commit and its protocol. A daemon of
/// protocol 8 or older does not name its build as it refuses the app.
#[component]
fn VersionBox(
    class: &'static str,
    who: String,
    program: Option<ProgramBuild>,
    protocol: u16,
) -> Element {
    let release = program.as_ref().map_or_else(
        || "Unknown version".to_owned(),
        |build| build.version.to_string(),
    );
    let meta = match program.as_ref().and_then(|build| build.commit.as_ref()) {
        Some(commit) => format!("{} · protocol {protocol}", commit.short()),
        None => format!("protocol {protocol}"),
    };
    rsx! {
        div { class,
            span { class: "version-who", "{who}" }
            span { class: "version-number", "{release}" }
            span { class: "version-meta mono", "{meta}" }
        }
    }
}

/// A note that explains what the card's main button does.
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

/// A card's buttons, at its end. "Details" starts the row when the card has details: it folds
/// them open under the row, and the card grows with them.
#[component]
fn CardActions(details: Option<String>, children: Element) -> Element {
    let mut open = use_signal(|| false);
    let unfolded = details.clone().filter(|_| open());
    let shown = use_presence(unfolded);
    rsx! {
        div { class: "update-card-actions",
            if details.is_some() {
                button {
                    class: if open() { "details-link open" } else { "details-link" },
                    aria_expanded: open(),
                    onclick: move |_| open.toggle(),
                    Icon { kind: IconKind::ChevronRight, size: 12 }
                    "Details"
                }
            }
            {children}
        }
        if let Some(shown) = shown {
            div {
                class: if shown.leaving { "update-details-fold leaving" } else { "update-details-fold" },
                inert: shown.leaving.then_some(true),
                div { class: "update-details-clip",
                    pre { class: "update-details", "{shown.value}" }
                }
            }
        }
    }
}

#[component]
fn OlderCard(machine: MachineId, name: String, local: bool, offer: UpdateOffer) -> Element {
    let cockpit: Cockpit = use_context();
    let (busy, every_time) = screen_choice(cockpit, machine);
    let waiting = busy.is_some();
    let on_this_computer = machine == MachineId::THIS;
    let plan = offered_plan(cockpit, machine);
    let ready = update_ready(cockpit, machine);
    let (over_ssh, owned_elsewhere) = cockpit
        .state
        .read()
        .machines
        .get(machine)
        .map_or((false, false), |known| {
            (
                known.daemon.place == DaemonPlace::Ssh,
                daemon_update::owned_by_another(known),
            )
        });
    let package = package_owned(cockpit, machine);
    let lead =
        format!("The app can reach {name}'s agents again once {name} runs this app's version.");
    rsx! {
        CardHead { local, title: format!("{name} runs an older version"), lead }
        VersionPair { name: name.clone(), offer: offer.clone() }
        match plan.clone() {
            Some(plan) => rsx! {
                UpdateNote { machine, name: name.clone(), plan, app: offer.app.clone() }
            },
            None => rsx! {
                p { class: "no-daemon-hint",
                    if over_ssh {
                        "This app does not know which version it is, so it cannot update {name}."
                    } else {
                        "This app cannot tell which state folder this daemon serves, so it cannot restart it."
                    }
                }
            },
        }
        CardActions { details: Some(offer.details.clone()),
            if on_this_computer {
                InAppButton { busy }
            }
            if package {
                ReleasePageButton {}
            }
            RetryButton { machine, primary: plan.is_none() || owned_elsewhere, busy }
            if plan.is_some() && !owned_elsewhere {
                UpdateButton { machine, label: format!("Update {name}"), disabled: waiting || !ready }
            }
        }
        if on_this_computer {
            EveryTimeTick { every_time, waiting }
        }
    }
}

#[component]
fn NewerCard(machine: MachineId, name: String, local: bool, offer: UpdateOffer) -> Element {
    let cockpit: Cockpit = use_context();
    let (busy, _) = screen_choice(cockpit, machine);
    rsx! {
        CardHead {
            local,
            title: format!("{name} runs a newer version"),
            lead: format!("This app is older than the daemon on {name}, so they cannot connect. Update this app to connect."),
        }
        VersionPair { name: name.clone(), offer: offer.clone() }
        CardActions { details: Some(offer.details.clone()),
            if machine == MachineId::THIS {
                InAppButton { busy }
            }
            RetryButton { machine, primary: true, busy }
        }
    }
}

/// A machine the app uses, whose daemon runs another build than the app's.
#[component]
fn AvailableCard(machine: MachineId, name: String, local: bool, offer: UpdateOffer) -> Element {
    let cockpit: Cockpit = use_context();
    let Some(plan) = offered_plan(cockpit, machine) else {
        return rsx! {};
    };
    let ready = update_ready(cockpit, machine);
    let owned_elsewhere = cockpit
        .state
        .read()
        .machines
        .get(machine)
        .is_some_and(|known| {
            daemon_update::owned_by_another(known)
                || matches!(known.daemon_probe, DaemonProbe::Failed(_))
        });
    let package = package_owned(cockpit, machine);
    rsx! {
        CardHead {
            local,
            title: format!("Update available for {name}"),
            lead: format!("{name}'s agents keep working until you update it."),
        }
        VersionPair { name: name.clone(), offer: offer.clone() }
        UpdateNote { machine, name: name.clone(), plan, app: offer.app.clone() }
        CardActions { details: Some(offer.details.clone()),
            button {
                class: "button",
                onclick: move |_| cockpit.close_dialog(),
                "Not now"
            }
            if package {
                ReleasePageButton {}
            }
            if owned_elsewhere {
                button {
                    class: "button primary",
                    onclick: move |_| cockpit.update(|state| daemon_update::forget_probe(state, machine)),
                    "Check again"
                }
            } else {
                UpdateButton { machine, label: format!("Update {name}"), disabled: !ready }
            }
        }
    }
}

/// A machine the app uses, whose daemon is of a newer release than the app.
#[component]
fn NewerReleaseCard(name: String, local: bool, offer: UpdateOffer) -> Element {
    let cockpit: Cockpit = use_context();
    rsx! {
        CardHead {
            local,
            title: format!("{name} runs a newer version"),
            lead: "Update this app to match it.".to_owned(),
        }
        VersionPair { name: name.clone(), offer: offer.clone() }
        CardActions { details: Some(offer.details.clone()),
            button {
                class: "button",
                onclick: move |_| cockpit.close_dialog(),
                "Close"
            }
        }
    }
}

/// The button that starts `machine`'s update. On this computer the app reads the agents' raw logs
/// first, and the button says so meanwhile.
#[component]
fn UpdateButton(machine: MachineId, label: String, disabled: bool) -> Element {
    let cockpit: Cockpit = use_context();
    let checking = machine == MachineId::THIS && cockpit.desktop.read().local.service.checking_jobs;
    rsx! {
        button {
            class: "button primary",
            disabled: disabled || checking,
            onclick: move |_| cockpit.update_daemon(machine),
            if checking { "Checking jobs…" } else { "{label}" }
        }
    }
}

/// "Retry", as the older-version and the newer-version cards offer it.
#[component]
fn RetryButton(machine: MachineId, primary: bool, busy: Option<DaemonChoice>) -> Element {
    let cockpit: Cockpit = use_context();
    let retrying = busy == Some(DaemonChoice::Retry);
    rsx! {
        button {
            class: if primary { "button primary" } else { "button" },
            disabled: busy.is_some(),
            onclick: move |_| cockpit.retry_machine(machine),
            if retrying { "Retrying…" } else { "Retry" }
        }
    }
}

/// "Run agents in this app", which only this computer's cards offer.
#[component]
fn InAppButton(busy: Option<DaemonChoice>) -> Element {
    let cockpit: Cockpit = use_context();
    let starting = busy == Some(DaemonChoice::InApp);
    rsx! {
        button {
            class: "button",
            disabled: busy.is_some(),
            title: IN_APP_DETAIL,
            onclick: move |_| cockpit.choose_daemon(DaemonChoice::InApp),
            if starting { "Starting…" } else { "Run in this app" }
        }
    }
}

/// A busy agent, as the confirmation and the wait list it.
#[derive(Debug, Clone, PartialEq)]
struct BusyAgent {
    key: String,
    title: String,
    /// The status class of its dot.
    status_class: &'static str,
    /// What it does: "working", "waits for you", "runs 2 background tasks".
    doing: String,
}

/// `agents`, as the lists show them. An idle agent in such a list runs background tasks, or may
/// hold a scheduled job.
fn busy_rows(state: &AppState, agents: &[AgentId]) -> Vec<BusyAgent> {
    agents
        .iter()
        .filter_map(|agent| state.agents.get(agent))
        .map(|entry| {
            let background = usize::from(entry.summary.background_running);
            let (status, doing) = match accounts::turn_status(&entry.summary) {
                AgentStatus::NeedsYou => (AgentStatus::NeedsYou, "waits for you".to_owned()),
                AgentStatus::Idle if background > 0 => (
                    AgentStatus::Idle,
                    format!(
                        "runs {}",
                        format::count(background, "background task", "background tasks")
                    ),
                ),
                AgentStatus::Idle => (AgentStatus::Idle, "may hold a scheduled job".to_owned()),
                AgentStatus::Working | AgentStatus::Exited => {
                    (AgentStatus::Working, "working".to_owned())
                }
            };
            BusyAgent {
                key: entry.id().get().to_string(),
                title: entry.summary.title.clone(),
                status_class: format::status_class(status),
                doing,
            }
        })
        .collect()
}

#[component]
fn BusyAgentList(agents: Vec<BusyAgent>) -> Element {
    rsx! {
        ul { class: "busy-agents",
            for agent in agents {
                li { key: "{agent.key}", class: "{agent.status_class}",
                    span { class: "status-dot", aria_hidden: true }
                    span { class: "busy-title", "{agent.title}" }
                    span { class: "busy-doing", "{agent.doing}" }
                }
            }
        }
    }
}

/// An update that starts once the machine's agents are idle.
#[component]
fn WaitingCard(machine: MachineId, name: String, local: bool) -> Element {
    let cockpit: Cockpit = use_context();
    let agents = {
        let state = cockpit.state.read();
        busy_rows(&state, &update_offer::running_agents(&state, machine))
    };
    rsx! {
        CardHead {
            local,
            title: format!("{name} updates once its agents are idle"),
            lead: "The update starts by itself once none of these agents works, waits for an answer or runs background tasks.".to_owned(),
        }
        BusyAgentList { agents }
        CardActions { details: None,
            button {
                class: "button",
                onclick: move |_| cockpit.cancel_update_wait(machine),
                "Cancel"
            }
            button {
                class: "button primary",
                onclick: move |_| cockpit.update_daemon_now(machine),
                "Update now"
            }
        }
    }
}

/// Names a server's busy agents before its update, and what the update does to them.
#[component]
pub fn ConfirmUpdateDialog(machine: MachineId) -> Element {
    let cockpit: Cockpit = use_context();
    let state = cockpit.state.read();
    let name = MachineName::of(&state, machine).name;
    let Some(confirmation) = daemon_update::confirmation(&state, machine, &name) else {
        return rsx! {};
    };
    rsx! {
        ConfirmDialog { machine, name, confirmation }
    }
}

/// Names the busy agents before the restart of this computer's background service, and what the
/// restart does to them. While the app cannot list its agents, it says so instead.
#[component]
pub fn ConfirmRestartDialog() -> Element {
    let cockpit: Cockpit = use_context();
    let state = cockpit.state.read();
    let name = MachineName::of(&state, MachineId::THIS).name;
    let confirmation =
        service_restart::confirmation(&state, &cockpit.desktop.read().local.service, &name);
    rsx! {
        ConfirmDialog { machine: MachineId::THIS, name, confirmation }
    }
}

#[component]
fn ConfirmDialog(machine: MachineId, name: String, confirmation: Confirmation) -> Element {
    let cockpit: Cockpit = use_context();
    let Confirmation {
        text,
        list_note,
        agents,
        offers_wait,
    } = confirmation;
    let agents = busy_rows(&cockpit.state.read(), &agents);
    let close = move |_| cockpit.close_dialog();
    let focus = move |event: MountedEvent| async move {
        // The dialog may have closed already: nothing to focus then.
        let _ = event.data().set_focus(true).await;
    };
    rsx! {
        div {
            class: "dialog confirm-update",
            role: "alertdialog",
            aria_label: "Update {name}?",
            onclick: move |event| event.stop_propagation(),
            div { class: "dialog-head",
                h2 { "Update {name}?" }
                button { class: "icon-button small", aria_label: "Close", onclick: close,
                    Icon { kind: IconKind::Close, size: 14 }
                }
            }
            p { class: "dialog-text", "{text}" }
            if let Some(note) = list_note {
                p { class: "dialog-text list-note", "{note}" }
            }
            if !agents.is_empty() {
                BusyAgentList { agents }
            }
            div { class: "dialog-actions",
                button { class: "button", onclick: close, "Cancel" }
                if offers_wait {
                    button {
                        class: "button",
                        onclick: move |_| cockpit.update_daemon_now(machine),
                        "Update now"
                    }
                    button {
                        class: "button primary",
                        onmounted: focus,
                        onclick: move |_| cockpit.update_daemon_when_idle(machine),
                        "Update when they are idle"
                    }
                } else {
                    button {
                        class: "button primary",
                        onmounted: focus,
                        onclick: move |_| cockpit.update_daemon_now(machine),
                        "Update now"
                    }
                }
            }
        }
    }
}

#[component]
fn ProgressCard(
    machine: MachineId,
    name: String,
    local: bool,
    progress: ProgressView,
) -> Element {
    let cockpit: Cockpit = use_context();
    let ProgressView {
        lead,
        steps,
        output,
        cancel,
    } = progress;
    // This computer's screens fill the window while it reaches no daemon: there is nothing to
    // hide them behind.
    let hides = machine != MachineId::THIS
        || !local::update_takes_the_window(&cockpit.state.read(), &cockpit.desktop.read().local);
    rsx! {
        CardHead { local, title: format!("Updating {name}"), lead }
        ol { class: "update-steps",
            for row in steps {
                StepRowView { key: "{row.label}", row }
            }
        }
        if let Some(output) = output {
            details { class: "no-daemon-details", open: output.open,
                summary { "{output.title}" }
                ScrolledOutput { text: output.text }
            }
        }
        if cancel.is_some() || hides {
            CardActions { details: None,
                if let Some(cancel) = cancel {
                    button {
                        class: "button",
                        disabled: cancel.asked,
                        onclick: move |_| cockpit.cancel_daemon_update(machine),
                        "{cancel.label}"
                    }
                }
                if hides {
                    button {
                        class: "button primary",
                        onclick: move |_| cockpit.close_dialog(),
                        "Hide"
                    }
                }
            }
        }
    }
}

/// A block of the script's output, which stays at its end as it grows.
#[component]
fn ScrolledOutput(text: String) -> Element {
    rsx! {
        div { class: "update-output",
            pre { "{text}" }
        }
    }
}

#[component]
fn StepRowView(row: StepRow) -> Element {
    let StepRow {
        label,
        detail,
        place,
    } = row;
    let (class, mark) = match place {
        StepPlace::Done => ("done", rsx! { Icon { kind: IconKind::Check, size: 14 } }),
        StepPlace::UnderWay => (
            "now",
            rsx! { span { class: "spinner", role: "status", aria_label: "In progress" } },
        ),
        StepPlace::ToCome => ("", rsx! { Icon { kind: IconKind::Circle, size: 12 } }),
    };
    rsx! {
        li { class,
            span { class: "update-mark", {mark} }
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
fn FailedCard(machine: MachineId, name: String, local: bool, failed: FailedView) -> Element {
    let cockpit: Cockpit = use_context();
    let FailedView {
        text,
        message,
        agents,
        stop_hint,
        again,
        ready,
        check_again,
        needs,
        offers_update_now,
    } = failed;
    let (listed, app) = {
        let state = cockpit.state.read();
        (busy_rows(&state, &agents), state.app_build.clone())
    };
    rsx! {
        CardHead { local, title: text.title, lead: text.lead }
        if !message.is_empty() {
            ScrolledOutput { text: message }
        }
        if !listed.is_empty() {
            BusyAgentList { agents: listed }
        }
        if let Some(agent) = stop_hint {
            p { class: "no-daemon-hint",
                "To stop one now, run "
                code { "{PROGRAM} stop {agent}" }
                " on the server."
            }
        }
        if let Some(hint) = &text.hint {
            p { class: "no-daemon-hint", "{hint}" }
        }
        if let Some(plan) = needs {
            UpdateNote { machine, name: name.clone(), plan, app }
        }
        CardActions { details: None,
            button {
                class: "button",
                onclick: move |_| cockpit.leave_failed_update(machine),
                "Back"
            }
            if check_again {
                button {
                    class: "button",
                    onclick: move |_| cockpit.update(|state| daemon_update::forget_probe(state, machine)),
                    "Check again"
                }
            }
            if offers_update_now {
                button {
                    class: "button",
                    onclick: move |_| cockpit.update_daemon_now(machine),
                    "Update now"
                }
            }
            UpdateButton { machine, label: again.to_owned(), disabled: !ready }
        }
    }
}
