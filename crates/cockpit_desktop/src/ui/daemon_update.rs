//! The screens that update a machine's daemon: in the Machines page, in the "No daemon answers"
//! screen's place for this computer alone, and the confirmation that names busy agents.
//!
//! Each screen is the machine's icon with a title and a lead, then what the screen is about, then
//! its buttons, which "Details" starts when the screen has details to fold open. The "No daemon
//! answers" screen shows it as a card; the Machines page lays it out as the page, under the way
//! back to its list.

use std::cmp::Ordering;

use cockpit_app::daemon_label::DaemonPlace;
use cockpit_app::format;
use cockpit_app::machine::MachineId;
use cockpit_app::state::daemon_probe::{
    APP_BIN_FOLDER, DaemonOwner, DaemonProbe, PackageFormat, USER_BIN_FOLDER,
};
use cockpit_app::state::daemon_update::{
    self, Confirmation, DaemonUpdate, FailedUpdate, UpdateProgress, WaitingText,
};
use cockpit_app::state::machines::MachineName;
use cockpit_app::state::update_offer::{self, GapKind, ProgramBuild, UpdateOffer};
use cockpit_app::state::update_plan::{SendProgress, UpdatePlan, UpdateStep};
use cockpit_app::state::{AppState, accounts};
use cockpit_protocol::{AgentId, AgentStatus, PROGRAM, PROTOCOL_VERSION};
use dioxus::prelude::*;

use crate::connection::Cockpit;
use crate::no_daemon::{self, DaemonChoice};
use crate::ui::accounts::CommandBox;
use crate::ui::app_update::ZypperNote;
use crate::ui::icons::{Icon, IconKind};
use crate::ui::machines::machine_icon;
use crate::ui::no_daemon::{EveryTimeTick, IN_APP_DETAIL};
use crate::ui::presence::use_presence;
use crate::{app_update, local};

const TITLE_ID: &str = "no-daemon-title";

/// The releases, where the `.deb` and the `.rpm` of each are.
const RELEASES_URL: &str = "https://github.com/Henauxg/yetack/releases";

/// What happens to the agents on a restart, as the cards and the confirmation say it.
const AGENTS_RESUME: &str =
    "A working agent stops its current turn, and every agent resumes its conversation after.";

/// The Machines page shows its list again, in place of a machine's update screens.
fn back_to_machines(state: &mut AppState) {
    if let Some(view) = state.ui.pages.machines_mut() {
        view.update = None;
    }
}

/// Where the update screens show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreensPlace {
    /// In the Machines page's tab.
    Page,
    /// In the "No daemon answers" screen's place, on the window or in a dialog.
    NoDaemon,
}

impl ScreensPlace {
    fn role(self) -> &'static str {
        match self {
            Self::Page => "region",
            Self::NoDaemon => "dialog",
        }
    }
}

/// The screen `machine`'s state calls for: a card that offers the update, the update waiting or
/// under way, or how it failed. In the Machines page, the way back stays when there is none.
#[component]
pub fn DaemonUpdateScreens(machine: MachineId, place: ScreensPlace) -> Element {
    let cockpit: Cockpit = use_context();
    // The failure's "Update again" and a wait need the probe as much as the offer does.
    use_effect(move || {
        let due = daemon_update::probe_due(&cockpit.state.read(), machine);
        if due {
            cockpit.probe_daemon(machine);
        }
    });
    let (name, body) = screen(&cockpit.state.read(), machine).unzip();
    let body = body.flatten();
    let titled = body.is_some();
    match place {
        ScreensPlace::Page => rsx! {
            div {
                class: "page-form update-page",
                role: place.role(),
                aria_labelledby: titled.then_some(TITLE_ID),
                aria_label: (!titled).then_some("Machines"),
                div { class: "page-head",
                    nav { class: "update-crumbs", aria_label: "Breadcrumb",
                        button {
                            class: "crumb-link",
                            onclick: move |_| cockpit.update(back_to_machines),
                            "Machines"
                        }
                        if let Some(name) = name {
                            span { class: "crumb-arrow", aria_hidden: true,
                                Icon { kind: IconKind::ChevronRight, size: 12 }
                            }
                            span { class: "crumb-here", aria_current: "page", title: "{name}", "{name}" }
                        }
                    }
                }
                div { class: "page-body update-card", {body} }
            }
        },
        ScreensPlace::NoDaemon => match body {
            Some(body) => rsx! {
                div {
                    class: "no-daemon-card update-card",
                    role: place.role(),
                    aria_labelledby: TITLE_ID,
                    onclick: move |event| event.stop_propagation(),
                    {body}
                }
            },
            None => rsx! {},
        },
    }
}

/// The machine's name, as the screens give it, and the screen its state calls for, if any. None
/// when the app no longer knows the machine.
fn screen(state: &AppState, machine: MachineId) -> Option<(String, Option<Element>)> {
    let known = state.machines.get(machine)?;
    let MachineName { name, local } = MachineName::new(known);
    let shown = name.clone();
    let body = match (known.update.clone(), update_offer::offer(state, machine)) {
        (Some(DaemonUpdate::Running(progress) | DaemonUpdate::Reconnecting(progress)), _) => {
            rsx! {
                ProgressCard { machine, name, local, progress }
            }
        }
        (Some(DaemonUpdate::Waiting(_)), _) => rsx! {
            WaitingCard { machine, name, local }
        },
        (Some(DaemonUpdate::Failed(failed)), _) => rsx! {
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
        (None, None) => return Some((shown, None)),
    };
    Some((shown, Some(body)))
}

/// What the machine's choice on the "No daemon answers" screen allows. Only this computer has one.
fn screen_choice(cockpit: Cockpit, machine: MachineId) -> (Option<DaemonChoice>, bool) {
    if machine != local::THIS {
        return (None, false);
    }
    let local = &cockpit.desktop.read().local;
    match &local.screen {
        Some(screen) => (screen.busy, no_daemon::every_time(local)),
        None => (None, false),
    }
}

/// What "Update" does to `name`, as the card's note says it.
fn what_the_update_does(plan: &UpdatePlan, name: &str, app: &ProgramBuild) -> String {
    match plan {
        UpdatePlan::Server(plan) if plan.daemon.is_some() => format!(
            "Sends {} to {name} and checks it there, then restarts {name}'s daemon. {AGENTS_RESUME}",
            app.version
        ),
        UpdatePlan::Server(_) => format!(
            "The update builds {} on {name} from its checkout, then restarts its daemon. {AGENTS_RESUME}",
            app.version
        ),
        UpdatePlan::Service(_) => format!(
            "The update restarts {name}'s background service with this app's program. {AGENTS_RESUME}"
        ),
    }
}

/// What the card says the update does. A server's waits for the probe of its daemon, which the
/// card starts: the app replaces only a daemon it owns, and says how to update any other.
#[component]
fn UpdateNote(machine: MachineId, name: String, plan: UpdatePlan, app: ProgramBuild) -> Element {
    let cockpit: Cockpit = use_context();
    let UpdatePlan::Server(server) = &plan else {
        return rsx! {
            Callout { text: what_the_update_does(&plan, &name, &app) }
        };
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
                    "The app finds no daemon at {} on {name}. Check the path in the Machines page, then retry.",
                    server.remote_command
                ),
            }
        };
    };
    match daemon.owner {
        DaemonOwner::App => {
            let runs = UpdatePlan::Server(install.plan_for(server.clone()));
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
    let on_this_computer = machine == local::THIS;
    let (over_ssh, ready, owned_elsewhere) =
        cockpit
            .state
            .read()
            .machines
            .get(machine)
            .map_or((false, false, false), |known| {
                (
                    known.daemon.place == DaemonPlace::Ssh,
                    daemon_update::update_ready(known),
                    daemon_update::owned_by_another(known),
                )
            });
    let package = package_owned(cockpit, machine);
    let lead =
        format!("The app can reach {name}'s agents again once {name} runs this app's version.");
    rsx! {
        CardHead { local, title: format!("{name} runs an older version"), lead }
        VersionPair { name: name.clone(), offer: offer.clone() }
        match &offer.plan {
            Some(plan) => rsx! {
                UpdateNote { machine, name: name.clone(), plan: plan.clone(), app: offer.app.clone() }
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
            RetryButton { machine, primary: offer.plan.is_none() || owned_elsewhere, busy }
            if offer.plan.is_some() && !owned_elsewhere {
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
            if machine == local::THIS {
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
    let Some(plan) = offer.plan.clone() else {
        return rsx! {};
    };
    let (ready, owned_elsewhere) =
        cockpit
            .state
            .read()
            .machines
            .get(machine)
            .map_or((false, false), |known| {
                (
                    daemon_update::update_ready(known),
                    daemon_update::owned_by_another(known)
                        || matches!(known.daemon_probe, DaemonProbe::Failed(_)),
                )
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
                onclick: move |_| cockpit.update(back_to_machines),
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
                onclick: move |_| cockpit.update(back_to_machines),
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
    let checking = cockpit
        .state
        .read()
        .machines
        .get(machine)
        .is_some_and(|known| known.checking_jobs);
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
pub struct BusyAgent {
    key: String,
    title: String,
    /// The status class of its dot.
    status_class: &'static str,
    /// What it does: "working", "waits for you", "runs 2 background tasks".
    doing: String,
}

/// `agents`, as the lists show them. An idle agent in such a list runs background tasks, or may
/// hold a scheduled job.
pub fn busy_rows(state: &AppState, agents: &[AgentId]) -> Vec<BusyAgent> {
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
pub fn BusyAgentList(agents: Vec<BusyAgent>) -> Element {
    rsx! {
        ul { class: "busy-agents",
            for agent in agents {
                li { key: "{agent.key}", class: "{agent.status_class}",
                    span { class: "status-dot", aria_hidden: true }
                    span { class: "busy-title", title: "{agent.title}", "{agent.title}" }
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
    let (text, agents) = {
        let state = cockpit.state.read();
        let Some(known) = state.machines.get(machine) else {
            return rsx! {};
        };
        let text = daemon_update::waiting_text(known, &name);
        let agents = busy_rows(&state, &update_offer::running_agents(&state, machine));
        (text, agents)
    };
    let WaitingText {
        title,
        lead,
        for_agents,
        offers_now,
    } = text;
    rsx! {
        CardHead { local, title, lead: lead.to_owned() }
        if for_agents {
            BusyAgentList { agents }
        }
        CardActions { details: None,
            button {
                class: if offers_now { "button" } else { "button primary" },
                onclick: move |_| cockpit.update(|state| daemon_update::cancel_wait(state, machine)),
                "Cancel"
            }
            if offers_now {
                button {
                    class: "button primary",
                    onclick: move |_| cockpit.update_daemon_now(machine),
                    "Update now"
                }
            }
        }
    }
}

/// Names the machine's busy agents before its update, and what the update does to them. For this
/// computer's service while the app cannot list its agents, it says so instead.
#[component]
pub fn ConfirmUpdateDialog(machine: MachineId) -> Element {
    let cockpit: Cockpit = use_context();
    let (name, confirmation, agents) = {
        let state = cockpit.state.read();
        let Some(known) = state.machines.get(machine) else {
            return rsx! {};
        };
        let name = MachineName::new(known).name;
        let Some(confirmation) = daemon_update::confirmation(&state, machine, &name) else {
            return rsx! {};
        };
        let agents = busy_rows(&state, &confirmation.agents);
        (name, confirmation, agents)
    };
    let Confirmation {
        text,
        list_note,
        offers_wait,
        ..
    } = confirmation;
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
    progress: UpdateProgress,
) -> Element {
    let cockpit: Cockpit = use_context();
    let app = cockpit.state.read().app_build.clone();
    let UpdateProgress {
        plan,
        step,
        replaces,
        output,
        sent,
        cancel_asked,
        ..
    } = &progress;
    let sends = matches!(plan, UpdatePlan::Server(plan) if plan.daemon.is_some());
    // This computer's screens fill the window while it reaches no daemon: there is nothing to
    // hide them behind.
    let hides = machine != local::THIS
        || cockpit
            .state
            .read()
            .machines
            .get(machine)
            .is_some_and(|known| !daemon_update::takes_the_window(known));
    let output = output
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join("\n");
    let lead = match plan {
        UpdatePlan::Server(_) if sends => format!(
            "Hiding this screen does not stop the update: the sidebar shows its progress under {name}. Once the file is checked, you can also close the app."
        ),
        UpdatePlan::Server(_) => {
            "The daemon keeps running until the new version is built. Hiding this screen does not stop the update, and neither does closing the app: the update continues on the server.".to_owned()
        }
        UpdatePlan::Service(_) => {
            format!("The agents resume once {name} runs version {}.", app.version)
        }
    };
    let labels = StepLabels {
        name: name.clone(),
        short_commit: match plan {
            UpdatePlan::Server(plan) => plan.commit.short().to_owned(),
            UpdatePlan::Service(_) => String::new(),
        },
        replaces: replaces.as_ref().map(ToString::to_string),
        app: app.to_string(),
        release: app.version.to_string(),
        sent: *sent,
    };
    rsx! {
        CardHead { local, title: format!("Updating {name}"), lead }
        ol { class: "update-steps",
            for shown in plan.steps().iter().copied() {
                StepRow {
                    key: "{shown:?}",
                    shown,
                    current: *step,
                    label: labels.of(shown),
                    detail: labels.detail(shown, *step),
                }
            }
        }
        if matches!(plan, UpdatePlan::Server(_)) {
            details { class: "no-daemon-details", open: !sends,
                summary { if sends { "Update output" } else { "Build output" } }
                ScrolledOutput { text: output }
            }
        }
        if progress.offers_cancel() || hides {
            CardActions { details: None,
                if progress.offers_cancel() {
                    button {
                        class: "button",
                        disabled: *cancel_asked,
                        onclick: move |_| cockpit.cancel_daemon_update(machine),
                        if !*cancel_asked {
                            "Cancel the update"
                        } else if sends {
                            "Cancelling…"
                        } else {
                            "Cancelling when the build ends…"
                        }
                    }
                }
                if hides {
                    button {
                        class: "button primary",
                        onclick: move |_| cockpit.update(back_to_machines),
                        "Hide"
                    }
                }
            }
        }
    }
}

/// What the steps of an update say.
struct StepLabels {
    /// The machine, as the screens name it.
    name: String,
    short_commit: String,
    /// The daemon's build the update replaces, when the app knew it.
    replaces: Option<String>,
    app: String,
    /// This app's release, which a send names.
    release: String,
    /// How far the send of the daemon has gone.
    sent: Option<SendProgress>,
}

impl StepLabels {
    fn of(&self, step: UpdateStep) -> String {
        match step {
            UpdateStep::GetVersion => format!("Get version {}", self.short_commit),
            UpdateStep::Build => format!("Build it on {}", self.name),
            UpdateStep::Send => format!("Send {} to {}", self.release, self.name),
            UpdateStep::Check => format!("Check it on {}", self.name),
            UpdateStep::Restart => "Restart the daemon".to_owned(),
            UpdateStep::Stop => match &self.replaces {
                Some(build) => format!("Stop version {build}"),
                None => "Stop the daemon".to_owned(),
            },
            UpdateStep::Start => format!("Start version {}", self.app),
            UpdateStep::Reconnect => "Reconnect".to_owned(),
        }
    }

    /// The line under a step, which says how it goes or went.
    fn detail(&self, step: UpdateStep, current: UpdateStep) -> Option<String> {
        match step {
            UpdateStep::Send => self.sent.map(SendProgress::detail),
            UpdateStep::Check if current == UpdateStep::Check => {
                Some("Its checksum, then its version".to_owned())
            }
            UpdateStep::GetVersion
            | UpdateStep::Build
            | UpdateStep::Check
            | UpdateStep::Restart
            | UpdateStep::Stop
            | UpdateStep::Start
            | UpdateStep::Reconnect => None,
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
fn StepRow(
    shown: UpdateStep,
    current: UpdateStep,
    label: String,
    detail: Option<String>,
) -> Element {
    let (class, mark) = match shown.cmp(&current) {
        Ordering::Less => ("done", rsx! { Icon { kind: IconKind::Check, size: 14 } }),
        Ordering::Equal => (
            "now",
            rsx! { span { class: "spinner", role: "status", aria_label: "In progress" } },
        ),
        Ordering::Greater => ("", rsx! { Icon { kind: IconKind::Circle, size: 12 } }),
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
fn FailedCard(machine: MachineId, name: String, local: bool, failed: FailedUpdate) -> Element {
    let cockpit: Cockpit = use_context();
    let text = daemon_update::failure_text(&failed, &name);
    let stop_hint = failed.stop_hint().map(str::to_owned);
    let listed = {
        let state = cockpit.state.read();
        busy_rows(
            &state,
            &daemon_update::failure_agents(&state, machine, &failed),
        )
    };
    let again = match failed.plan {
        UpdatePlan::Server(_) => "Update again",
        UpdatePlan::Service(_) => "Retry",
    };
    // A retry or an edit since the failure makes the app look at the daemon again.
    let (ready, check_again, app) = {
        let state = cockpit.state.read();
        let known = state.machines.get(machine);
        let ready = known.is_some_and(daemon_update::update_ready);
        let check_again = known.is_some_and(|known| {
            daemon_update::owned_by_another(known)
                || matches!(known.daemon_probe, DaemonProbe::Failed(_))
        });
        (ready, check_again, state.app_build.clone())
    };
    let note_plan = (!ready).then(|| failed.plan.clone());
    rsx! {
        CardHead { local, title: text.title, lead: text.lead }
        if !failed.message.is_empty() {
            ScrolledOutput { text: failed.message.clone() }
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
        if let Some(plan) = note_plan {
            UpdateNote { machine, name: name.clone(), plan, app }
        }
        CardActions { details: None,
            button {
                class: "button",
                onclick: move |_| cockpit.update(|state| daemon_update::back(state, machine)),
                "Back"
            }
            if check_again {
                button {
                    class: "button",
                    onclick: move |_| cockpit.update(|state| daemon_update::forget_probe(state, machine)),
                    "Check again"
                }
            }
            if failed.offers_update_now() {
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

#[cfg(test)]
mod tests {
    use dioxus::dioxus_core::{AttributeValue, Mutation};

    use super::*;

    /// The Machines page on the update screens of this computer, which needs no update.
    #[component]
    fn PageWithNoScreen() -> Element {
        crate::connection::use_test_cockpit(|| cockpit_app::state::state_with(Vec::new()));
        rsx! {
            DaemonUpdateScreens { machine: local::THIS, place: ScreensPlace::Page }
        }
    }

    /// With no screen to show, the page names its region itself: no title is there to name it.
    #[test]
    fn the_page_with_no_screen_names_its_region() {
        let mut dom = VirtualDom::new(PageWithNoScreen);
        let edits = dom.rebuild_to_vec().edits;
        let attribute = |wanted: &str| {
            edits.iter().find_map(|edit| match edit {
                Mutation::SetAttribute {
                    name,
                    value: AttributeValue::Text(value),
                    ..
                } if *name == wanted => Some(value.clone()),
                _ => None,
            })
        };

        assert_eq!(attribute("aria-labelledby"), None);
        assert_eq!(attribute("aria-label").as_deref(), Some("Machines"));
    }

    /// With no screen to show, the way back still names the machine the page was on.
    #[test]
    fn the_page_with_no_screen_keeps_the_machine_in_its_way_back() {
        let state = cockpit_app::state::state_with(Vec::new());
        let known = state
            .machines
            .get(local::THIS)
            .expect("this computer is known");
        let name = MachineName::new(known).name;
        let mut dom = VirtualDom::new(PageWithNoScreen);
        let edits = dom.rebuild_to_vec().edits;

        assert!(!name.is_empty());
        assert!(edits.iter().any(|edit| matches!(
            edit,
            Mutation::CreateTextNode { value, .. } if *value == name
        )));
    }
}
