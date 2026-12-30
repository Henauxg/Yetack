//! The connection task: a coroutine that owns the daemon session, applies its updates to the
//! state, and runs the requests the components ask for.

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use cockpit_app::daemon_label::DaemonLabel;
use cockpit_app::machine::MachineId;
use cockpit_app::machine_config::{MachineConfig, MachineSourceConfig};
use cockpit_app::prefs::NotificationLevel;
use cockpit_app::state::daemon_probe::{LinuxCpu, ProbeTarget};
use cockpit_app::state::daemon_start::{self, StartRun};
use cockpit_app::state::daemon_update::{self, OutputLine, OutputStream, UpdateStart};
use cockpit_app::state::machine_load::{LOAD_POLL, LoadView, ShownLoad};
use cockpit_app::state::machine_sources::{
    self, ListedState, SourceMachine, SourceState, SourceStep,
};
use cockpit_app::state::machines::{self, Adding, MachineChange, NewServer};
use cockpit_app::state::product::Product;
use cockpit_app::state::server_setup::{self, InstallReport, SetupRun};
use cockpit_app::state::source_stop::{self, StopRun};
use cockpit_app::state::update_offer::{self, VersionGap};
use cockpit_app::state::update_plan::{
    BusyAgents, DaemonSource, JobCheck, SendProgress, ServerPlan, ServicePlan, UpdatePlan,
    UpdateRun, UpdateStep,
};
use cockpit_app::state::{
    self, AgentEntry, Alert, AppState, Drafts, LastError, MachineState, Outgoing, Purpose,
    TitlePlace, Utf16Offset, actions, disconnect, field_palette, file_reread, notification_levels,
    past_sessions, terminals,
};
use cockpit_app::{format, sample};
use cockpit_client::{Backoff, RequestError, SessionError, Transport};
use cockpit_link::{Ended, Link, LinkMessage, Router, Shell, TerminalOutput, ToLink};
use cockpit_protocol::{AgentId, PROGRAM, Request};
use dioxus::desktop::DesktopContext;
use dioxus::dioxus_core::spawn_forever;
use dioxus::prelude::*;
use jiff::civil::Date;
use jiff::tz;
use tokio::sync::mpsc;

use crate::app_update::{self, APP_VERSION};
use crate::config::{DaemonConfig, save_daemon, save_machine_sources, save_machines};
use crate::demo::{self, LocalScene};
use crate::desktop_state::DesktopState;
use crate::in_app_host::InAppHost;
use crate::local::LocalDaemon;
use crate::local_start::{self, StartDaemon};
use crate::no_daemon::{self, Absence, Chosen, DaemonChoice, SERVICE_OFFERED};
use crate::notifications::Notifier;
use crate::reach::{self, Places, Reached, Unreached};
use crate::reach_label::{ReachLabel, ReachPlace};
use crate::service_update::{self, BusyCheck, SystemService};
use crate::source_runs::{self, Listed};
use crate::terminal_feed::{self, FeedSender, Output};
use crate::{bridge, browser, local, release_daemon, server_daemon, update_script};

/// What the window was started with.
#[derive(Debug, Clone, PartialEq)]
pub struct Startup {
    /// The state to start from. It holds this computer's daemon as the config names it.
    pub state: AppState,
    /// The desktop's own state to start from.
    pub desktop: DesktopState,
    /// The other machines the config names, reached over SSH.
    pub machines: Vec<(MachineId, MachineConfig)>,
    pub places: Places,
    /// The daemon the app runs itself, which the window's close stops.
    pub in_app: InAppHost,
    /// Whether the app can raise notifications at all: the demo never does. The levels in the
    /// preferences decide which ones it raises.
    pub notifications: bool,
    /// Answers requests from the sample state instead of a daemon.
    pub demo: bool,
    /// What the demo shows of where Local's agents run (`--demo-local`).
    pub demo_local: Option<LocalScene>,
    /// Where the preferences are saved, `None` without a home folder.
    pub prefs_file: Option<PathBuf>,
    /// The drafts to start from: the demo's reply under way, or none.
    pub drafts: Drafts,
}

/// The requests of one machine's connection task.
type Requests = mpsc::UnboundedReceiver<ToDaemon>;

/// How long a machine that does not answer waits before the app tries it again.
const REMOTE_RETRY: Duration = Duration::from_secs(10);

/// What components ask of the connection task.
pub enum ToDaemon {
    Send(Outgoing),
    /// A choice on the "No daemon answers" screen.
    Choose(Chosen),
    /// Writes the daemon this computer reaches from the next start, as Settings chose it.
    SaveStart(DaemonConfig),
    /// A server added or removed in the Machines page, or tried again.
    Machines(MachineChange),
    /// Runs or cancels the update of a machine's daemon, beside its connection: a daemon of an
    /// older protocol keeps refusing the app meanwhile.
    Update(UpdateCommand),
    /// The notification levels changed, or the window got the focus back: each machine's notifier
    /// closes what they no longer let through.
    Notifications,
}

impl LinkMessage for ToDaemon {
    fn into_link(self) -> Option<ToLink> {
        match self {
            Self::Send(outgoing) => Some(ToLink::Send(Box::new(outgoing))),
            Self::Machines(MachineChange::Retry(_)) => Some(ToLink::Retry),
            Self::Notifications => Some(ToLink::Notifications),
            Self::Choose(_) | Self::SaveStart(_) | Self::Machines(_) | Self::Update(_) => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCommand {
    /// Reads the raw logs of this computer's resting agents, then starts the update as
    /// `daemon_update::jobs_checked` says.
    CheckJobs(MachineId, JobCheck),
    Start(MachineId, UpdateRun),
    /// Asks a server's running script to stop before it installs.
    Cancel(MachineId, ServerPlan),
    /// Reads where a server's daemon is and who owns it: the host, and the daemon's path or
    /// command.
    Probe(MachineId, ProbeTarget),
    /// A step of a new server's setup, from "Add a server".
    Setup(SetupRun),
    /// "Start the daemon" on a server where none runs.
    StartDaemon(MachineId, StartRun),
    /// "Add it to my crontab" on a server's row in the Machines page, for the daemon named.
    BootStart(MachineId, StartRun),
}

/// What components hold to read and change the state and to reach the daemon. The drafts are a
/// signal of their own: typing changes them alone, so the views that read the state, the
/// transcript first, do not render again. The machine's load is one too: it changes every few
/// seconds, and only the views that show it render again.
#[derive(Clone, Copy)]
pub struct Cockpit {
    pub state: Signal<AppState>,
    /// What only the desktop has, beside the shared state.
    pub desktop: Signal<DesktopState>,
    pub drafts: Signal<Drafts>,
    pub load: Signal<ShownLoad>,
    daemon: Coroutine<ToDaemon>,
    search_pause: Coroutine<Cockpit>,
}

impl Cockpit {
    /// Changes the state, then sends the requests the change returns and the ones the open views
    /// now need.
    pub fn change(&self, change: impl FnOnce(&mut AppState) -> Vec<Outgoing>) {
        cockpit_link::change(self.state, change, self.sender());
        follow_shared_state(self.state, self.desktop);
    }

    /// The program `agent` runs in, without following the state: an agent keeps its program.
    pub fn product(&self, agent: AgentId) -> Product {
        Product::of_agent(&self.state.peek(), agent)
    }

    /// Takes a request to its machine's task, for a task of `cockpit_link` that changes the state
    /// on its own. The window follows those changes through `use_cockpit`'s effect.
    pub fn sender(self) -> impl FnMut(Outgoing) + Clone + 'static {
        move |request| self.daemon.send(ToDaemon::Send(request))
    }

    /// Sends a terminal's keys or size without writing the state, which would render the window
    /// again for each key. Only `Purpose::TerminalKeys` may skip the state.
    pub fn send_terminal_keys(&self, request: Outgoing) {
        debug_assert!(matches!(request.purpose, Purpose::TerminalKeys));
        self.daemon.send(ToDaemon::Send(request));
    }

    /// Adds or removes a server, or tries one again.
    pub fn change_machines(&self, change: MachineChange) {
        self.daemon.send(ToDaemon::Machines(change));
    }

    /// A choice in the Settings page of where Local's agents run from the next start, which the
    /// connection task writes to the config.
    pub fn choose_start(&self, choice: StartDaemon) {
        let next = self.change_desktop(|desktop| local_start::choose(&mut desktop.local, choice));
        if let Some(next) = next {
            self.daemon.send(ToDaemon::SaveStart(next));
        }
    }

    /// Starts the update of `machine`'s daemon, from a card, "Update again" or "Retry". Busy
    /// agents open the confirmation first. Before a restart of this computer's service, the app
    /// reads which agents may hold a scheduled job, beside the window. A click during that read does
    /// nothing.
    pub fn update_daemon(&self, machine: MachineId) {
        let mut signal = self.state;
        let check = daemon_update::jobs_to_check(&mut signal.write(), machine);
        match check {
            Some(check) => {
                self.daemon
                    .send(ToDaemon::Update(UpdateCommand::CheckJobs(machine, check)));
            }
            None => self.begin_update(machine, |state| daemon_update::start(state, machine)),
        }
    }

    /// "Update when they are idle", on the confirmation.
    pub fn update_daemon_when_idle(&self, machine: MachineId) {
        self.begin_update(machine, |state| {
            daemon_update::wait_for_idle(state, machine)
        });
    }

    /// "Update all", on the sidebar's line of several machines: each update starts once its
    /// machine's agents are idle.
    pub fn update_all(&self, machines: &[MachineId]) {
        let mut signal = self.state;
        let starts = daemon_update::update_all(&mut signal.write(), machines);
        for (machine, start) in starts {
            let command = match start {
                UpdateStart::Run(run) => UpdateCommand::Start(machine, run),
                UpdateStart::Probe(target) => UpdateCommand::Probe(machine, target),
            };
            self.daemon.send(ToDaemon::Update(command));
        }
    }

    /// "Update now": the restart ends the busy agents' turns.
    pub fn update_daemon_now(&self, machine: MachineId) {
        self.begin_update(machine, |state| daemon_update::start_now(state, machine));
    }

    fn begin_update(
        &self,
        machine: MachineId,
        begin: impl FnOnce(&mut AppState) -> Option<UpdateRun>,
    ) {
        let mut signal = self.state;
        let run = begin(&mut signal.write());
        if let Some(run) = run {
            self.daemon
                .send(ToDaemon::Update(UpdateCommand::Start(machine, run)));
        }
    }

    pub fn cancel_daemon_update(&self, machine: MachineId) {
        let mut signal = self.state;
        let plan = daemon_update::ask_cancel(&mut signal.write(), machine);
        if let Some(plan) = plan {
            self.daemon
                .send(ToDaemon::Update(UpdateCommand::Cancel(machine, plan)));
        }
    }

    /// Reads where `machine`'s daemon is installed and who owns it, when its update screens need
    /// it and the app has not looked yet.
    pub fn probe_daemon(&self, machine: MachineId) {
        let mut signal = self.state;
        // A write tells every reader, so it waits until a probe is due.
        if !daemon_update::probe_due(&signal.peek(), machine) {
            return;
        }
        let target = daemon_update::probe_to_run(&mut signal.write(), machine);
        if let Some(target) = target {
            self.daemon
                .send(ToDaemon::Update(UpdateCommand::Probe(machine, target)));
        }
    }

    /// "Add the server": the server joins the app, or without a path, the app looks for its
    /// daemon first.
    pub fn add_server(&self) {
        let mut signal = self.state;
        let adding = machines::add(&mut signal.write());
        match adding {
            Some(Adding::Add(change)) => self.change_machines(change),
            Some(Adding::Setup(run)) => self.run_setup(run),
            None => {}
        }
    }

    /// "Install on `<server>`", in the setup of a new server.
    pub fn install_server(&self) {
        let mut signal = self.state;
        let run = server_setup::install(&mut signal.write());
        if let Some(run) = run {
            self.run_setup(run);
        }
    }

    /// "Try again", once a setup failed.
    pub fn retry_server_setup(&self) {
        let mut signal = self.state;
        let run = server_setup::retry(&mut signal.write());
        if let Some(run) = run {
            self.run_setup(run);
        }
    }

    /// "Add it to my crontab", once the setup's install started the daemon without systemd.
    pub fn add_boot_start_on_server(&self) {
        let mut signal = self.state;
        let run = server_setup::add_boot_start(&mut signal.write());
        if let Some(run) = run {
            self.run_setup(run);
        }
    }

    /// "Check again", once the setup's install is done.
    pub fn check_server_again(&self) {
        let mut signal = self.state;
        let run = server_setup::check_again(&mut signal.write());
        if let Some(run) = run {
            self.run_setup(run);
        }
    }

    /// Runs a step of a server's setup beside the window: the Machines page may close before it
    /// ends.
    fn run_setup(&self, run: SetupRun) {
        self.daemon
            .send(ToDaemon::Update(UpdateCommand::Setup(run)));
    }

    /// "Start the daemon" on a server where none runs. Once it runs, the app connects again.
    pub fn start_daemon(&self, machine: MachineId) {
        let mut signal = self.state;
        let run = daemon_start::start(&mut signal.write(), machine);
        if let Some(run) = run {
            self.daemon
                .send(ToDaemon::Update(UpdateCommand::StartDaemon(machine, run)));
        }
    }

    /// "Stop" on a source machine's row, or an answer to the question it may ask first: `decide`
    /// returns the stop command to run now, if any.
    pub fn stop_source_machine(
        &self,
        machine: MachineId,
        decide: impl FnOnce(&mut AppState, MachineId) -> Option<StopRun>,
    ) {
        let mut signal = self.state;
        let run = decide(&mut signal.write(), machine);
        if let Some(run) = run {
            self.change_machines(MachineChange::StopSourceMachine(machine, run));
        }
    }

    /// "Add it to my crontab" on a server's row in the Machines page.
    pub fn add_boot_start_on_machine(&self, machine: MachineId) {
        let mut signal = self.state;
        let run = daemon_start::add_boot_start(&mut signal.write(), machine);
        if let Some(run) = run {
            self.daemon
                .send(ToDaemon::Update(UpdateCommand::BootStart(machine, run)));
        }
    }

    /// Tries a machine that does not answer again now. The update screens look at its daemon
    /// again too: the user may have updated it by hand.
    pub fn retry_machine(&self, machine: MachineId) {
        let mut signal = self.state;
        {
            let mut state = signal.write();
            daemon_update::forget_probe(&mut state, machine);
            machines::ask_attempt(&mut state, machine);
        }
        let retry = self.change_desktop(|desktop| retry_message(&mut desktop.local, machine));
        if let Some(retry) = retry {
            self.daemon.send(retry);
        }
    }

    /// Stops trying `machine` until the user connects it again, even after a restart of the app.
    pub fn disconnect_machine(&self, machine: MachineId) {
        let mut signal = self.state;
        if disconnect::disconnect(&mut signal.write(), machine) {
            self.change_machines(MachineChange::Disconnect(machine));
        }
    }

    /// Reaches a machine the user disconnected.
    pub fn connect_machine(&self, machine: MachineId) {
        let mut signal = self.state;
        if disconnect::connect(&mut signal.write(), machine) {
            self.change_machines(MachineChange::Connect(machine));
        }
    }

    /// A click on one of the "No daemon answers" screen's buttons.
    pub fn choose_daemon(&self, choice: DaemonChoice) {
        let chosen = self.change_desktop(|desktop| no_daemon::choose(&mut desktop.local, choice));
        if let Some(chosen) = chosen {
            self.daemon.send(ToDaemon::Choose(chosen));
        }
    }

    /// Sets the app's notification level.
    pub fn set_app_notifications(&self, level: NotificationLevel) {
        self.change_notifications(|state| notification_levels::set_app(state, level));
    }

    /// Sets the agent's override, or makes it follow the app with `None`.
    pub fn set_agent_notifications(&self, agent: AgentId, level: Option<NotificationLevel>) {
        self.change_notifications(|state| notification_levels::set_agent(state, agent, level));
    }

    /// A change of the levels, which the shown notifications follow.
    pub fn change_notifications(&self, change: impl FnOnce(&mut AppState)) {
        let mut signal = self.state;
        change(&mut signal.write());
        self.daemon.send(ToDaemon::Notifications);
    }

    /// The window gained or lost the focus. Back in front, it closes the app's notifications.
    pub fn set_window_focused(&self, focused: bool) {
        self.update(|state| file_reread::window_focused(state, focused));
        if focused {
            self.daemon.send(ToDaemon::Notifications);
        }
    }

    pub fn update(&self, change: impl FnOnce(&mut AppState)) {
        self.change(|state| {
            change(state);
            Vec::new()
        });
    }

    /// Changes the desktop's own state, which asks the daemon nothing. A dialog of the desktop
    /// that opens takes the place of the shared state's: the window shows one dialog at a time,
    /// as `change` keeps it the other way.
    pub fn change_desktop<R>(&self, change: impl FnOnce(&mut DesktopState) -> R) -> R {
        let mut desktop = self.desktop;
        let (result, opened) = {
            let mut desktop = desktop.write();
            let before = desktop.dialog;
            let result = change(&mut desktop);
            (result, desktop.dialog.is_some() && desktop.dialog != before)
        };
        if opened && self.state.peek().ui.dialog.is_some() {
            self.update(|state| state.ui.dialog = None);
        }
        result
    }

    /// Closes the dialog the window shows, the shared state's or the desktop's.
    pub fn close_dialog(&self) {
        self.update(|state| state.ui.close_dialog());
        self.change_desktop(|desktop| desktop.dialog = None);
    }

    /// Opens `url` in the browser, and reports a failure. The opening outlives the control that
    /// asked for it, which may leave the screen first.
    pub fn open_in_browser(self, url: String) {
        spawn_forever(async move {
            if let Err(error) = browser::open(&url).await {
                tracing::warn!("cannot open {url}: {error}");
                self.update(|state| state.ui.report(format!("Cannot open {url}: {error}")));
            }
        });
    }

    /// Changes the state and the drafts, then sends requests as `change` does.
    pub fn change_with_drafts(
        &self,
        change: impl FnOnce(&mut AppState, &mut Drafts) -> Vec<Outgoing>,
    ) {
        let mut drafts = self.drafts;
        self.change(|state| change(state, &mut drafts.write()));
    }

    pub fn update_with_drafts(&self, change: impl FnOnce(&mut AppState, &mut Drafts)) {
        self.change_with_drafts(|state, drafts| {
            change(state, drafts);
            Vec::new()
        });
    }

    /// Changes the drafts alone: the state is read without being written.
    pub fn with_drafts<R>(&self, change: impl FnOnce(&AppState, &mut Drafts) -> R) -> R {
        let mut drafts = self.drafts;
        let state = self.state.peek();
        change(&state, &mut drafts.write())
    }

    /// Typing in the composer changes the drafts, and the state only when the palette opens or
    /// closes.
    pub fn type_in_composer(&self, agent: AgentId, text: String, caret: Utf16Offset) {
        let palette = self.with_drafts(|state, drafts| {
            actions::composer_input(state, drafts, agent, text, caret)
        });
        if let Some(palette) = palette {
            self.change(|state| actions::change_palette(state, agent, palette));
        }
    }

    /// Typing in the new agent page's first message or a quote's comment changes the drafts,
    /// and the state only when its palette opens on commands the app has not asked for.
    pub fn type_in_field(&self, field: field_palette::Field, text: &str, caret: Utf16Offset) {
        let opened = self
            .with_drafts(|state, drafts| field_palette::typed(state, drafts, field, text, caret));
        if let Some(agent) = opened {
            self.change(|state| field_palette::ask_commands(state, agent));
        }
    }

    /// Typing in the "Resume a session" tab's search changes the drafts, and the state only when
    /// a search stops or an id is looked up. The search inside the conversations waits until the
    /// field stays still for `SEARCH_PAUSE`.
    pub fn type_session_query(&self, text: String) {
        let changes = self.with_drafts(|state, drafts| {
            actions::session_query(drafts, text, tokio_now());
            past_sessions::typed_needs_state(state, drafts)
        });
        if changes {
            self.update_with_drafts(|state, drafts| past_sessions::typed(state, drafts));
        }
        self.search_pause.send(*self);
    }

    /// Typing in a title field, the header's or a sidebar row's, changes the drafts alone.
    pub fn type_title(&self, text: String) {
        self.with_drafts(|state, drafts| actions::rename_text(state, drafts, text));
    }

    /// A title field at `place` lost the focus: the edit ends, unless the window lost it.
    pub fn title_field_blurred(self, place: TitlePlace) {
        bridge::save_on_blur(
            move || {
                self.change_with_drafts(|state, drafts| {
                    actions::finish_rename_at(state, drafts, place)
                });
            },
            move || self.update(|state| actions::set_title_kept_open(state, true)),
        );
    }

    /// A title field took the focus, as it opened or when the window got it back.
    pub fn title_field_focused(self) {
        let kept_open = self
            .state
            .peek()
            .ui
            .title_edit
            .as_ref()
            .is_some_and(|edit| edit.kept_open);
        if kept_open {
            self.update(|state| actions::set_title_kept_open(state, false));
        }
    }
}

/// Provides a window's signals over `state`, with no daemon behind them, for a component's test.
#[cfg(test)]
pub fn use_test_cockpit(state: impl FnOnce() -> AppState) -> Cockpit {
    let state = use_signal(state);
    let desktop = use_signal(DesktopState::default);
    let drafts = use_signal(Drafts::default);
    let load = use_signal(ShownLoad::default);
    let daemon = use_coroutine(|_: UnboundedReceiver<ToDaemon>| async {});
    let search_pause = use_search_pause();
    use_context_provider(|| Cockpit {
        state,
        desktop,
        drafts,
        load,
        daemon,
        search_pause,
    })
}

/// Times the pause after each keystroke in the "Resume a session" tab's search, in the main
/// window. The field may leave and come back, with the tab, before the pause ends, and the page
/// may leave a pop-out window, whose tasks end as it closes.
fn use_search_pause() -> Coroutine<Cockpit> {
    use_coroutine(|mut typed: UnboundedReceiver<Cockpit>| async move {
        use futures_util::StreamExt;

        while let Some(cockpit) = typed.next().await {
            spawn(async move {
                tokio::time::sleep(past_sessions::SEARCH_PAUSE).await;
                let due = past_sessions::pause_ended(
                    &cockpit.state.peek(),
                    &cockpit.drafts.peek(),
                    tokio_now(),
                );
                if due {
                    cockpit.update_with_drafts(|state, drafts| {
                        past_sessions::settle(state, drafts, tokio_now());
                    });
                }
            });
        }
    })
}

/// The time on tokio's clock, which a test pauses to pass the search's pause at once.
fn tokio_now() -> Instant {
    tokio::time::Instant::now().into_std()
}

/// What tries `machine` again now. This computer, while it shows its screen, goes through the
/// choice its connection task waits for. Otherwise the connection task starts a new attempt.
fn retry_message(local: &mut LocalDaemon, machine: MachineId) -> Option<ToDaemon> {
    if machine == local::THIS && local.screen.is_some() {
        no_daemon::choose(local, DaemonChoice::Retry).map(ToDaemon::Choose)
    } else {
        Some(ToDaemon::Machines(MachineChange::Retry(machine)))
    }
}

/// What the desktop keeps of this computer's daemon. A component that reads it alone does not
/// render again at the desktop state's other writes, such as each step of the app's own download.
pub fn use_local(cockpit: Cockpit) -> Memo<LocalDaemon> {
    use_memo(move || cockpit.desktop.read().local.clone())
}

/// The current time, which ticks every second for the timers on screen.
#[derive(Clone, Copy)]
pub struct Clock(pub Signal<SystemTime>);

const TICK: Duration = Duration::from_secs(1);

pub fn use_clock() -> Clock {
    let mut now = use_signal(SystemTime::now);
    use_future(move || async move {
        loop {
            tokio::time::sleep(TICK).await;
            // jiff caches the system's time zone for 5 minutes.
            tz::reset_system_time_zone_cache();
            now.set(SystemTime::now());
        }
    });
    use_today(now);
    use_context_provider(|| Clock(now))
}

/// The local day, which changes at midnight. A component that reads it renders again at midnight,
/// and not on each tick of the clock.
#[derive(Clone, Copy)]
pub struct Today(pub Memo<Date>);

fn use_today(now: Signal<SystemTime>) -> Today {
    let today = use_memo(move || format::local_day(now()));
    use_context_provider(|| Today(today))
}

/// Starts the connection, and provides the `Cockpit` to every component.
pub fn use_cockpit(startup: Startup) -> Cockpit {
    let Startup {
        state: initial,
        desktop: initial_desktop,
        machines,
        places,
        in_app,
        notifications,
        demo,
        demo_local,
        prefs_file: _,
        drafts: initial_drafts,
    } = startup;
    let state = use_signal(move || initial);
    let desktop = use_signal(move || initial_desktop);
    let drafts = use_signal(move || initial_drafts);
    let load = use_signal(ShownLoad::default);
    let (feed, feed_out) = use_hook(terminal_feed::channel);
    use_context_provider(|| feed_out);
    let daemon = use_coroutine(move |requests: UnboundedReceiver<ToDaemon>| {
        let live = Live {
            places: places.clone(),
            in_app: in_app.clone(),
            notify: notifications,
            desktop,
        };
        let machines = machines.clone();
        let feed = feed.clone();
        async move {
            if demo {
                run_demo(state, desktop, drafts, load, requests, feed, demo_local).await;
            } else {
                route(state, drafts, load, live, machines, requests, feed).await;
            }
        }
    });
    // The connection tasks and a few helpers write the state past `Cockpit::change`: the desktop
    // follows the shared dialog and the Settings page they change too, once the window has drawn
    // them.
    let shared = use_memo(move || {
        let state = state.read();
        (state.ui.dialog.is_some(), local_start::on_screen(&state))
    });
    use_effect(move || {
        // Reading the memo runs the effect again when either value changes.
        shared();
        follow_shared_state(state, desktop);
    });
    let search_pause = use_search_pause();
    use_context_provider(|| Cockpit {
        state,
        desktop,
        drafts,
        load,
        daemon,
        search_pause,
    })
}

/// Keeps the desktop's state in step with the shared state:
/// - The window shows one dialog at a time: a shared dialog that opens takes the place of the
///   desktop's, which does not come back when the shared one closes. `Cockpit::change_desktop`
///   keeps the rule the other way.
/// - Settings' line about a choice the config did not take goes when its section leaves the screen.
fn follow_shared_state(state: Signal<AppState>, mut desktop: Signal<DesktopState>) {
    let (shared_open, section_shows) = {
        let state = state.peek();
        (state.ui.dialog.is_some(), local_start::on_screen(&state))
    };
    if shared_open && desktop.peek().dialog.is_some() {
        desktop.write().dialog = None;
    }
    if !section_shows && desktop.peek().local.start_error.is_some() {
        desktop.write().local.start_error = None;
    }
}

/// Starts a connection task per machine, and hands each request to the task of the machine its
/// agent is on, or to the one it names when it is about no agent.
async fn route(
    mut state: Signal<AppState>,
    mut drafts: Signal<Drafts>,
    load: Signal<ShownLoad>,
    live: Live,
    machines: Vec<(MachineId, MachineConfig)>,
    mut requests: UnboundedReceiver<ToDaemon>,
    feed: FeedSender,
) {
    use futures_util::StreamExt;

    let notify = live.notify;
    let mut desktop = live.desktop;
    let config_file = live.places.config_file.clone();
    let (router, mut rerouted) = mpsc::unbounded_channel();
    let (retries, mut retried) = mpsc::unbounded_channel();
    let (this, this_requests) = mpsc::unbounded_channel();
    let this_task = Task {
        machine: local::THIS,
        notify,
        desktop,
        router: router.clone(),
        updates: retries.clone(),
        feed: feed.clone(),
    };
    spawn(run(state, drafts, load, live, this_requests, this_task));
    let (listed, mut listed_lists) = mpsc::unbounded_channel();
    let mut servers = Servers {
        desktop,
        tasks: BTreeMap::from([(local::THIS, this)]),
        configs: Vec::new(),
        next: 1,
        router,
        retries,
        feed,
        sources: BTreeMap::new(),
        listed,
    };
    for (machine, remote) in machines {
        servers.start(state, drafts, load, notify, machine, remote);
    }
    let sources: Vec<MachineSourceConfig> = state
        .peek()
        .machines
        .sources
        .iter()
        .map(|source| source.config.clone())
        .collect();
    for source in sources {
        servers.follow(state, source);
    }
    loop {
        let mut message = tokio::select! {
            message = requests.next() => match message {
                Some(message) => message,
                None => return,
            },
            Some(outgoing) = rerouted.recv() => ToDaemon::Send(outgoing),
            Some(retry) = retried.recv() => retry,
            Some(list) = listed_lists.recv() => {
                servers.apply_list(state, drafts, load, notify, list);
                continue;
            }
        };
        let machine = match &mut message {
            ToDaemon::Send(outgoing) => outgoing.machine(),
            ToDaemon::Choose(_) => local::THIS,
            ToDaemon::Machines(MachineChange::Retry(machine)) => *machine,
            ToDaemon::Machines(MachineChange::Add(server)) => {
                if servers.add(state, drafts, load, notify, server) {
                    servers.save(state, &config_file);
                }
                continue;
            }
            ToDaemon::Machines(MachineChange::Edit(machine, remote)) => {
                servers.restart(state, drafts, load, notify, *machine, remote.clone());
                servers.save(state, &config_file);
                continue;
            }
            ToDaemon::Machines(MachineChange::Remove(machine)) => {
                let machine = *machine;
                // Its task ends with its requests.
                servers.tasks.remove(&machine);
                servers.configs.retain(|(id, _)| *id != machine);
                // This computer stays, whatever a change says.
                if machine != local::THIS {
                    let mut state = state.write();
                    disconnect::removed(&mut state, machine);
                    machines::forget(&mut state, &mut drafts.write(), machine);
                }
                servers.save(state, &config_file);
                continue;
            }
            ToDaemon::Machines(MachineChange::Disconnect(machine)) => {
                servers.end_task(load, *machine);
                continue;
            }
            ToDaemon::Machines(MachineChange::Connect(machine)) => {
                servers.connect(state, drafts, load, notify, *machine);
                continue;
            }
            ToDaemon::SaveStart(next) => {
                let mut desktop = desktop.write();
                local_start::save(
                    &mut state.write(),
                    &mut desktop.local,
                    next.clone(),
                    |next| {
                        save_daemon(&config_file, next).map_err(|error| state::error_chain(&error))
                    },
                );
                continue;
            }
            ToDaemon::Update(command) => {
                servers.start_update_command(state, command.clone());
                continue;
            }
            ToDaemon::Notifications => {
                for task in servers.tasks.values() {
                    // A task that ended has no notifier.
                    let _ = task.send(ToDaemon::Notifications);
                }
                continue;
            }
            ToDaemon::Machines(MachineChange::Sources(configs)) => {
                let configs = std::mem::take(configs);
                servers.set_sources(state, drafts, configs);
                if let Err(error) =
                    save_machine_sources(&config_file, &servers.source_configs(state))
                {
                    state.write().ui.report(format!(
                        "The machine sources hold for this run only: {}",
                        state::error_chain(&error)
                    ));
                }
                continue;
            }
            ToDaemon::Machines(MachineChange::RefreshSource(source)) => {
                servers.refresh(source);
                continue;
            }
            ToDaemon::Machines(MachineChange::StartSourceMachine(machine)) => {
                servers.start_source_machine(state, *machine);
                continue;
            }
            ToDaemon::Machines(MachineChange::StopSourceMachine(machine, run)) => {
                servers.stop_source_machine(state, *machine, run.clone());
                continue;
            }
            ToDaemon::Machines(MachineChange::SourceInstall(machine)) => {
                let run = server_setup::install_on_source_machine(&mut state.write(), *machine);
                if let Some(run) = run {
                    servers.start_update_command(state, UpdateCommand::Setup(run));
                }
                continue;
            }
            ToDaemon::Machines(MachineChange::SourceReady(machine, path)) => {
                let (machine, path) = (*machine, path.clone());
                servers.source_ready(state, drafts, load, notify, machine, path);
                continue;
            }
        };
        servers.send_or_refuse(state, drafts, machine, message);
    }
}

/// The connection tasks of the machines, and the servers the config names.
struct Servers {
    desktop: Signal<DesktopState>,
    tasks: BTreeMap<MachineId, mpsc::UnboundedSender<ToDaemon>>,
    configs: Vec<(MachineId, MachineConfig)>,
    /// The number the next server takes. A removed server's number is not taken again.
    next: u16,
    router: Router,
    /// Takes an update's retry to the task the machine has when the update ends, which an edit
    /// may have replaced, and an update a task starts once its agents are idle.
    retries: mpsc::UnboundedSender<ToDaemon>,
    feed: FeedSender,
    /// Each machine source's runner, by the source's name: a message runs its list now.
    sources: BTreeMap<String, mpsc::UnboundedSender<()>>,
    /// Where the runners hand their lists.
    listed: mpsc::UnboundedSender<Listed>,
}

impl Servers {
    /// Starts the runner of a source's list command, which ends the one it had.
    fn follow(&mut self, state: Signal<AppState>, source: MachineSourceConfig) {
        let (refresh, refreshed) = mpsc::unbounded_channel();
        self.sources.insert(source.name.clone(), refresh);
        spawn(source_runs::follow_source(
            state,
            source,
            refreshed,
            self.listed.clone(),
        ));
    }

    fn refresh(&self, source: &str) {
        if let Some(runner) = self.sources.get(source) {
            let _ = runner.send(());
        }
    }

    fn source_configs(&self, state: Signal<AppState>) -> Vec<MachineSourceConfig> {
        state
            .peek()
            .machines
            .sources
            .iter()
            .map(|source| source.config.clone())
            .collect()
    }

    /// Takes the sources the Machines page left. A source that went takes its machines out of
    /// the app, which keeps what the preferences hold for them: they still run. A new or changed
    /// source lists its machines again.
    fn set_sources(
        &mut self,
        mut state: Signal<AppState>,
        mut drafts: Signal<Drafts>,
        configs: Vec<MachineSourceConfig>,
    ) {
        let gone: Vec<String> = self
            .sources
            .keys()
            .filter(|name| !configs.iter().any(|config| config.name == **name))
            .cloned()
            .collect();
        for name in &gone {
            self.sources.remove(name);
            let machines: Vec<MachineId> = state
                .peek()
                .machines
                .all()
                .filter(|(_, known)| {
                    known
                        .source
                        .as_ref()
                        .is_some_and(|from| from.source == *name)
                })
                .map(|(machine, _)| machine)
                .collect();
            for machine in machines {
                self.tasks.remove(&machine);
                forget_host_environment(state, machine);
                machines::forget(&mut state.write(), &mut drafts.write(), machine);
            }
        }
        let before: Vec<SourceState> = state.peek().machines.sources.clone();
        let mut commands_changed = Vec::new();
        let mut sources = Vec::with_capacity(configs.len());
        for config in configs {
            let kept = before
                .iter()
                .find(|source| source.config.name == config.name);
            match kept {
                Some(source) if source.config == config => sources.push(source.clone()),
                Some(source) => {
                    if source.config.claude_command != config.claude_command {
                        commands_changed.push(config.name.clone());
                    }
                    sources.push(SourceState {
                        config: config.clone(),
                        ..source.clone()
                    });
                    self.follow(state, config);
                }
                None => {
                    sources.push(SourceState::new(config.clone()));
                    self.follow(state, config);
                }
            }
        }
        let mut written = state.write();
        for source in &sources {
            let ours: Vec<MachineId> = written
                .machines
                .all()
                .filter(|(_, known)| {
                    known
                        .source
                        .as_ref()
                        .is_some_and(|from| from.source == source.config.name)
                })
                .map(|(machine, _)| machine)
                .collect();
            for machine in ours {
                let Some(known) = written.machines.get_mut(machine) else {
                    continue;
                };
                if let Some(server) = &known.server {
                    cockpit_client::set_host_environment(
                        &server.host,
                        source.config.ssh_environment.clone(),
                    );
                }
                if let Some(from) = known.source.as_mut() {
                    from.follow_config(&source.config);
                }
            }
        }
        written.machines.sources = sources;
        let mut requests = Vec::new();
        for source in commands_changed {
            requests.extend(machine_sources::claude_command_changed(
                &mut written,
                &source,
            ));
        }
        drop(written);
        for mut outgoing in requests {
            self.forward(outgoing.machine(), ToDaemon::Send(outgoing));
        }
    }

    /// Adds, updates and removes a source's machines as its new list says. A list from a source
    /// that was removed or edited since its run started changes nothing.
    fn apply_list(
        &mut self,
        mut state: Signal<AppState>,
        mut drafts: Signal<Drafts>,
        load: Signal<ShownLoad>,
        notify: bool,
        list: Listed,
    ) {
        let Listed { config, machines } = list;
        let current = state
            .peek()
            .machines
            .sources
            .iter()
            .any(|source| source.config == config);
        if !current {
            return;
        }
        let steps = machine_sources::steps(&state.peek(), &config, &machines);
        for step in steps {
            match step {
                SourceStep::Add {
                    name,
                    host,
                    machine: listed,
                } => {
                    let Some(machine) = self.next_machine() else {
                        state.write().ui.report(format!(
                            "{name} from {} cannot be added until the app starts again.",
                            config.name
                        ));
                        continue;
                    };
                    self.next = machine.get().saturating_add(1);
                    cockpit_client::set_host_environment(&host, config.ssh_environment.clone());
                    let mut known = MachineState::new(DaemonLabel::ssh(name.clone()));
                    known.server = Some(MachineConfig {
                        name,
                        host,
                        remote_command: config.remote_command.clone().unwrap_or_default(),
                        source_dir: None,
                    });
                    known.source = Some(SourceMachine {
                        source: config.name.clone(),
                        listed: listed.name.clone(),
                        state: listed.state.clone(),
                        startable: config.start.is_some(),
                        stoppable: config.stop.is_some(),
                        stop: None,
                        setup: None,
                    });
                    {
                        let mut state = state.write();
                        state.machines.insert(machine, known);
                        // One that does not run says that it is disconnected too.
                        disconnect::restore(&mut state, machine);
                    }
                    if listed.running() {
                        self.reach_source_machine(state, drafts, load, notify, machine);
                    }
                }
                SourceStep::Update {
                    machine,
                    host,
                    state: listed_state,
                } => {
                    let moved = {
                        let mut written = state.write();
                        let Some(known) = written.machines.get_mut(machine) else {
                            continue;
                        };
                        let moved = known
                            .server
                            .as_ref()
                            .is_some_and(|server| server.host != host);
                        if let Some(server) = known.server.as_mut() {
                            if moved {
                                cockpit_client::set_host_environment(&server.host, BTreeMap::new());
                            }
                            cockpit_client::set_host_environment(
                                &host,
                                config.ssh_environment.clone(),
                            );
                            server.host = host;
                        }
                        if let Some(from) = known.source.as_mut() {
                            from.listed_as(listed_state);
                        }
                        moved
                    };
                    let running = state
                        .peek()
                        .machines
                        .get(machine)
                        .and_then(|known| known.source.as_ref())
                        .is_some_and(SourceMachine::running);
                    let ended = (!running || moved) && self.end_task(load, machine);
                    if ended && !running {
                        // The ended task writes nothing more: the machine no longer answers.
                        if let Some(known) = state.write().machines.get_mut(machine) {
                            known.lost(
                                format!("{} lists it as not running.", config.name),
                                Some(Instant::now()),
                            );
                        }
                    }
                    if running && !self.tasks.contains_key(&machine) {
                        self.reach_source_machine(state, drafts, load, notify, machine);
                    }
                }
                SourceStep::Remove(machine) => {
                    self.tasks.remove(&machine);
                    forget_host_environment(state, machine);
                    let name = state
                        .peek()
                        .machines
                        .get(machine)
                        .map(|known| known.daemon.machine.clone());
                    machines::forget(&mut state.write(), &mut drafts.write(), machine);
                    if let Some(name) = name {
                        state.write().prefs.forget_machine(&name);
                    }
                }
            }
        }
    }

    /// Stops trying `machine`: its task ends with its requests. False when it had no task.
    fn end_task(&mut self, load: Signal<ShownLoad>, machine: MachineId) -> bool {
        let ended = self.tasks.remove(&machine).is_some();
        // The task was what measured the machine's load.
        if ended && load.peek().machine == machine {
            show_load(load, machine, LoadView::Waiting);
        }
        ended
    }

    /// Reaches a machine that the user connected again. A source machine that does not run waits
    /// for its source to list it as running.
    fn connect(
        &mut self,
        state: Signal<AppState>,
        drafts: Signal<Drafts>,
        load: Signal<ShownLoad>,
        notify: bool,
        machine: MachineId,
    ) {
        let (server, running) = {
            let state = state.peek();
            let Some(known) = state.machines.get(machine) else {
                return;
            };
            let running = known.source.as_ref().map(SourceMachine::running);
            (known.server.clone(), running)
        };
        match (server, running) {
            (Some(remote), None) => self.spawn_task(state, drafts, load, notify, machine, remote),
            (_, Some(true)) => self.reach_source_machine(state, drafts, load, notify, machine),
            (_, Some(false)) | (None, None) => {}
        }
    }

    /// Reaches a running source machine: through its daemon's path, else after the search for
    /// `yetack` there, which may install it. One the user disconnected stays so.
    fn reach_source_machine(
        &mut self,
        mut state: Signal<AppState>,
        drafts: Signal<Drafts>,
        load: Signal<ShownLoad>,
        notify: bool,
        machine: MachineId,
    ) {
        let remote = state
            .peek()
            .machines
            .get(machine)
            .and_then(|known| known.server.clone());
        let Some(remote) = remote else {
            return;
        };
        if disconnect::restore(&mut state.write(), machine) {
            return;
        }
        if remote.remote_command.is_empty() {
            let run = server_setup::start_on_source_machine(&mut state.write(), machine);
            if let Some(run) = run {
                self.start_update_command(state, UpdateCommand::Setup(run));
            }
            return;
        }
        self.spawn_task(state, drafts, load, notify, machine, remote);
    }

    /// The daemon of a source machine runs at `path`, found or installed: the app reaches it, unless
    /// its source listed it as stopped meanwhile.
    fn source_ready(
        &mut self,
        mut state: Signal<AppState>,
        drafts: Signal<Drafts>,
        load: Signal<ShownLoad>,
        notify: bool,
        machine: MachineId,
        path: String,
    ) {
        if let Some(server) = state
            .write()
            .machines
            .get_mut(machine)
            .and_then(|known| known.server.as_mut())
        {
            server.remote_command = path;
        }
        self.tasks.remove(&machine);
        let running = state
            .peek()
            .machines
            .get(machine)
            .and_then(|known| known.source.as_ref())
            .is_some_and(SourceMachine::running);
        if running {
            self.reach_source_machine(state, drafts, load, notify, machine);
        }
    }

    /// Runs the start command of a stopped source machine, then lists its source again.
    fn start_source_machine(&self, mut state: Signal<AppState>, machine: MachineId) {
        let command = {
            let mut written = state.write();
            let Some(config) =
                machine_sources::source_of(&written, machine).map(|source| source.config.clone())
            else {
                return;
            };
            let Some(from) = written
                .machines
                .get_mut(machine)
                .and_then(|known| known.source.as_mut())
            else {
                return;
            };
            let Some(command) = machine_sources::start_command(&config, &from.listed) else {
                let refused = config.start.is_some().then(|| {
                    format!(
                        "The app does not run the start command for {}: this computer's shell cannot take its name quoted.",
                        from.listed
                    )
                });
                if let Some(refused) = refused {
                    written.ui.report(refused);
                }
                return;
            };
            from.state = Some(ListedState::Starting.to_string());
            (command, config.name)
        };
        let (command, source) = command;
        let retries = self.retries.clone();
        spawn(async move {
            if let Err(error) = source_runs::start(&command).await {
                state.write().ui.report(error);
            }
            let _ = retries.send(ToDaemon::Machines(MachineChange::RefreshSource(source)));
        });
    }

    /// Runs the stop command `source_stop` decided on for a running source machine, then lists
    /// its source again.
    fn stop_source_machine(&self, mut state: Signal<AppState>, machine: MachineId, run: StopRun) {
        let retries = self.retries.clone();
        spawn(async move {
            let StopRun { command, source } = run;
            let result = source_runs::stop(&command).await;
            source_stop::stop_ended(&mut state.write(), machine, result);
            let _ = retries.send(ToDaemon::Machines(MachineChange::RefreshSource(source)));
        });
    }

    /// The number the next server takes, while app ids have room for it.
    fn next_machine(&self) -> Option<MachineId> {
        Some(MachineId::new(self.next)).filter(|machine| *machine <= MachineId::LAST)
    }

    /// Adds a server the user described, and reaches it. False when the app has no number left for
    /// it.
    #[must_use]
    fn add(
        &mut self,
        mut state: Signal<AppState>,
        drafts: Signal<Drafts>,
        load: Signal<ShownLoad>,
        notify: bool,
        server: &NewServer,
    ) -> bool {
        let Some(machine) = self.next_machine() else {
            state
                .write()
                .ui
                .report("No more servers can be added until the app starts again.".to_owned());
            return false;
        };
        disconnect::added(&mut state.write(), &server.config.name);
        self.start(state, drafts, load, notify, machine, server.config.clone());
        machines::added(&mut state.write(), machine, server);
        true
    }

    /// Adds a server to the app, and reaches it unless the user disconnected it.
    fn start(
        &mut self,
        mut state: Signal<AppState>,
        drafts: Signal<Drafts>,
        load: Signal<ShownLoad>,
        notify: bool,
        machine: MachineId,
        remote: MachineConfig,
    ) {
        let label = DaemonLabel::ssh(remote.name.clone());
        state
            .write()
            .machines
            .get_or_insert(machine, || MachineState::new(label))
            .server = Some(remote.clone());
        if !disconnect::restore(&mut state.write(), machine) {
            self.spawn_task(state, drafts, load, notify, machine, remote.clone());
        }
        self.configs.push((machine, remote));
        self.next = self.next.max(machine.get().saturating_add(1));
    }

    /// Reaches the server with its new config: its task ends with its requests, and a new one
    /// connects, unless the user disconnected the server. A new name takes the preferences the old
    /// one had.
    fn restart(
        &mut self,
        mut state: Signal<AppState>,
        drafts: Signal<Drafts>,
        load: Signal<ShownLoad>,
        notify: bool,
        machine: MachineId,
        remote: MachineConfig,
    ) {
        let Some((_, config)) = self.configs.iter_mut().find(|(id, _)| *id == machine) else {
            return;
        };
        config.clone_from(&remote);
        self.tasks.remove(&machine);
        let off = {
            let mut state = state.write();
            machines::apply_edit(&mut state, machine, &remote);
            disconnect::restore(&mut state, machine)
        };
        if !off {
            self.spawn_task(state, drafts, load, notify, machine, remote);
        }
    }

    /// Starts the task that connects to the server and carries its requests.
    fn spawn_task(
        &mut self,
        state: Signal<AppState>,
        drafts: Signal<Drafts>,
        load: Signal<ShownLoad>,
        notify: bool,
        machine: MachineId,
        remote: MachineConfig,
    ) {
        let (sender, requests) = mpsc::unbounded_channel();
        spawn(run_remote(
            state,
            drafts,
            load,
            Task {
                machine,
                notify,
                desktop: self.desktop,
                router: self.router.clone(),
                updates: self.retries.clone(),
                feed: self.feed.clone(),
            },
            remote,
            requests,
        ));
        self.tasks.insert(machine, sender);
    }

    /// Hands `message` to the machine's task.
    fn forward(&self, machine: MachineId, message: ToDaemon) {
        if let Some(task) = self.tasks.get(&machine) {
            // A task that ended takes no more requests.
            let _ = task.send(message);
        }
    }

    /// Hands `message` to the machine's task. A source machine that does not run, or whose
    /// `yetack` is being set up, has none: its requests fail at once, as during a task's wait.
    fn send_or_refuse(
        &self,
        state: Signal<AppState>,
        drafts: Signal<Drafts>,
        machine: MachineId,
        message: ToDaemon,
    ) {
        match self.tasks.get(&machine) {
            // A task that ended takes no more requests.
            Some(task) => drop(task.send(message)),
            None => refuse(state, drafts, machine, message),
        }
    }

    /// Runs an update or a cancel next to the machine's connection task.
    fn start_update_command(&self, mut state: Signal<AppState>, command: UpdateCommand) {
        match command {
            UpdateCommand::CheckJobs(machine, check) => {
                if !self.tasks.contains_key(&machine) {
                    daemon_update::job_check_dropped(&mut state.write(), machine);
                    return;
                }
                spawn(check_jobs(
                    state,
                    self.desktop,
                    machine,
                    check,
                    self.retries.clone(),
                ));
            }
            UpdateCommand::Start(machine, run) => {
                if !self.tasks.contains_key(&machine) {
                    daemon_update::not_run(&mut state.write(), machine);
                    return;
                }
                spawn(run_update(
                    state,
                    self.desktop,
                    machine,
                    run,
                    self.retries.clone(),
                ));
            }
            UpdateCommand::Cancel(machine, plan) => {
                spawn(cancel_update(state, machine, plan));
            }
            UpdateCommand::Probe(machine, target) => {
                let mut state = state;
                let updates = self.retries.clone();
                spawn(async move {
                    // GitHub may now say whether the release's daemons can be downloaded. It
                    // answers beside the probe, so the wait is the longer of the two.
                    let (read, carried) = tokio::join!(
                        server_daemon::probe(&target.host, &target.binary),
                        server_daemon::carried_daemons(),
                    );
                    let mut state = state.write();
                    daemon_update::carry(&mut state, machine, carried);
                    daemon_update::probed(&mut state, machine, &target, read);
                    // A wait for idle agents, or an update by itself, may have waited for this
                    // probe.
                    let run = daemon_update::start_when_idle(&mut state, machine)
                        .or_else(|| daemon_update::update_by_itself(&mut state, machine));
                    if let Some(run) = run {
                        let _ = updates.send(ToDaemon::Update(UpdateCommand::Start(machine, run)));
                    }
                });
            }
            UpdateCommand::Setup(run) => {
                spawn(run_setup(state, run, self.retries.clone()));
            }
            UpdateCommand::StartDaemon(machine, run) => {
                spawn(start_daemon(
                    state,
                    self.desktop,
                    machine,
                    run,
                    self.retries.clone(),
                ));
            }
            UpdateCommand::BootStart(machine, run) => {
                spawn(add_boot_start(state, machine, run));
            }
        }
    }

    /// Writes the servers to the config. A config the app cannot write keeps them for this run.
    fn save(&self, mut state: Signal<AppState>, file: &Path) {
        let configs: Vec<MachineConfig> = self
            .configs
            .iter()
            .map(|(_, config)| config.clone())
            .collect();
        if let Err(error) = save_machines(file, &configs) {
            state.write().ui.report(format!(
                "The servers hold for this run only: {}",
                state::error_chain(&error)
            ));
        }
    }
}

/// A machine's connection task: its machine, and where the requests for other machines go.
#[derive(Clone)]
struct Task {
    machine: MachineId,
    notify: bool,
    /// The desktop's own state, which follows this computer's connection.
    desktop: Signal<DesktopState>,
    router: Router,
    /// Starts the machine's waiting update beside the task, once its agents are idle.
    updates: mpsc::UnboundedSender<ToDaemon>,
    /// Takes terminal output to the page.
    feed: FeedSender,
}

impl Task {
    /// The machine's end of the state, for the link.
    fn link(&self, state: Signal<AppState>, drafts: Signal<Drafts>) -> Link {
        Link {
            machine: self.machine,
            state,
            drafts,
            router: self.router.clone(),
        }
    }
}

/// Runs the update and reports it to the machine's state, which outlives the connection's
/// attempts. Once it succeeds, the machine's connection task tries again at once. On a server,
/// the window's closing kills ssh, and the update goes on there.
async fn run_update(
    mut state: Signal<AppState>,
    mut desktop: Signal<DesktopState>,
    machine: MachineId,
    run: UpdateRun,
    retries: mpsc::UnboundedSender<ToDaemon>,
) {
    let UpdateRun { plan, busy } = run;
    let retry_now = match plan {
        UpdatePlan::Server(plan) => match update_server(state, machine, &plan, busy).await {
            ServerUpdateEnd::ScriptEnded(code) => {
                daemon_update::finished(&mut state.write(), machine, code)
            }
            ServerUpdateEnd::NotSent => {
                daemon_update::send_failed(&mut state.write(), machine);
                false
            }
        },
        UpdatePlan::Service(plan) => {
            let check = match busy {
                BusyAgents::Refuse => Some(BusyCheck {
                    resting: update_offer::resting_agents(&state.peek(), machine),
                    runs_something: Box::new(move || {
                        daemon_update::runs_something_now(&state.peek(), machine)
                    }),
                }),
                BusyAgents::Interrupt => None,
            };
            let restarted = service_update::restart(&SystemService, &plan, check, |step| {
                daemon_update::step_started(&mut state.write(), machine, step);
            })
            .await;
            daemon_update::restart_ended(&mut state.write(), machine, restarted)
        }
    };
    // A stop that waited for the update starts now, unless the app must reconnect to see the
    // agents: the session starts it then.
    let stop = source_stop::stop_if_idle(&mut state.write(), machine);
    if let Some(stop) = stop {
        let _ = retries.send(ToDaemon::Machines(MachineChange::StopSourceMachine(
            machine, stop,
        )));
    }
    if !retry_now {
        return;
    }
    machines::ask_attempt(&mut state.write(), machine);
    let retry = retry_message(&mut desktop.write().local, machine);
    if let Some(retry) = retry {
        // The window closed: nothing tries the machine again.
        let _ = retries.send(retry);
    }
}

/// Starts the daemon on a server where none runs, then connects again through `retries` once it
/// runs. A failure stays on the machine's line, with the script's last word.
async fn start_daemon(
    mut state: Signal<AppState>,
    mut desktop: Signal<DesktopState>,
    machine: MachineId,
    run: StartRun,
    retries: mpsc::UnboundedSender<ToDaemon>,
) {
    let mut lines = Vec::new();
    let code =
        server_daemon::start_daemon(&run.host, &run.binary, |batch| lines.extend(batch)).await;
    let result = server_setup::script_result(code, lines).map(drop);
    let ran = result.is_ok();
    {
        let mut state = state.write();
        daemon_start::started(&mut state, machine, result);
        if ran {
            machines::ask_attempt(&mut state, machine);
            if let Some(retry) = retry_message(&mut desktop.write().local, machine) {
                let _ = retries.send(retry);
            }
        }
    }
    if !ran {
        return;
    }
    // A daemon started on its own may need a start at boot, which the Machines page then offers.
    let mut lines = Vec::new();
    let code =
        server_daemon::check_needs(&run.host, Some(&run.binary), |batch| lines.extend(batch)).await;
    if let Ok(said) = server_setup::script_result(code, lines) {
        let report = InstallReport::read(said.iter().map(String::as_str));
        daemon_start::offer_boot_start(&mut state.write(), machine, &run, report);
    }
}

/// "Add it to my crontab" on a server's row, then the report again.
async fn add_boot_start(mut state: Signal<AppState>, machine: MachineId, run: StartRun) {
    let mut lines = Vec::new();
    let code =
        server_daemon::add_boot_start(&run.host, Some(&run.binary), |batch| lines.extend(batch))
            .await;
    let result = server_setup::script_result(code, lines);
    daemon_start::boot_start_added(&mut state.write(), machine, &run, result);
}

/// Runs a step of a server's setup. A server whose daemon runs joins the app through `added`.
async fn run_setup(
    mut state: Signal<AppState>,
    run: SetupRun,
    added: mpsc::UnboundedSender<ToDaemon>,
) {
    let change = match run {
        SetupRun::Look { host } => {
            let (found, carried) = tokio::join!(
                server_daemon::probe(&host, PROGRAM),
                server_daemon::carried_daemons(),
            );
            server_setup::looked(&mut state.write(), &host, found, &carried)
        }
        SetupRun::Install { host, cpu } => install_on(state, &host, cpu).await,
        SetupRun::Check { host } => {
            let mut lines = Vec::new();
            let code = server_daemon::check_needs(&host, None, |batch| lines.extend(batch)).await;
            let result = server_setup::script_result(code, lines);
            server_setup::checked(&mut state.write(), &host, result);
            None
        }
        SetupRun::AddBootStart { host } => {
            let mut lines = Vec::new();
            let code =
                server_daemon::add_boot_start(&host, None, |batch| lines.extend(batch)).await;
            let result = server_setup::script_result(code, lines);
            server_setup::checked(&mut state.write(), &host, result);
            None
        }
    };
    if let Some(change) = change {
        // The window closed: nothing adds the server.
        let _ = added.send(ToDaemon::Machines(change));
    }
}

/// The daemon file to send: a carried one, or the release's once it is downloaded.
async fn daemon_file(source: &DaemonSource) -> Result<PathBuf, String> {
    match source {
        DaemonSource::Carried(file) => Ok(file.clone()),
        DaemonSource::Release(cpu) => release_daemon::for_cpu(*cpu).await,
    }
}

/// Sends the daemon this app carries for `cpu` to `host` and installs it there. Returns the server
/// to add once its daemon runs.
async fn install_on(
    mut state: Signal<AppState>,
    host: &str,
    cpu: LinuxCpu,
) -> Option<MachineChange> {
    let Some(source) = server_daemon::carried_daemons().await.for_cpu(cpu) else {
        server_setup::send_failed(
            &mut state.write(),
            host,
            "This app carries no daemon to send.".to_owned(),
        );
        return None;
    };
    let file = match daemon_file(&source).await {
        Ok(file) => file,
        Err(error) => {
            server_setup::send_failed(&mut state.write(), host, error);
            return None;
        }
    };
    let sent = server_daemon::send(host, &file, |progress| {
        server_setup::sending(&mut state.write(), host, progress);
    })
    .await;
    let sent = match sent {
        Ok(sent) => sent,
        Err(error) => {
            server_setup::send_failed(&mut state.write(), host, error);
            return None;
        }
    };
    let mut said = Vec::new();
    let code = server_daemon::install(host, &sent, |lines| {
        let mut state = state.write();
        for line in lines {
            server_setup::output(&mut state, host, &line.text);
            said.push(line.text);
        }
    })
    .await;
    server_setup::installed(&mut state.write(), host, code, &said)
}

/// How a server's update ended.
enum ServerUpdateEnd {
    /// The script ran, and ended with this exit code: `None` when ssh lost it.
    ScriptEnded(Option<i32>),
    /// The send of the daemon failed, so the script did not run.
    NotSent,
}

/// Sends the daemon this app carries, if the plan has one, then runs the update script.
async fn update_server(
    mut state: Signal<AppState>,
    machine: MachineId,
    plan: &ServerPlan,
    busy: BusyAgents,
) -> ServerUpdateEnd {
    let file = match &plan.daemon {
        Some(source) => {
            if let DaemonSource::Release(cpu) = source {
                let line = OutputLine {
                    stream: OutputStream::Stdout,
                    text: format!(
                        "Downloading the {APP_VERSION} daemon for Linux on {} from the release",
                        cpu.word()
                    ),
                };
                daemon_update::output(&mut state.write(), machine, vec![line]);
            }
            match daemon_file(source).await {
                Ok(file) => Some(file),
                Err(error) => {
                    let line = OutputLine {
                        stream: OutputStream::Stderr,
                        text: format!(
                            "{error} The update builds the daemon on {} instead.",
                            plan.host
                        ),
                    };
                    let mut state = state.write();
                    daemon_update::output(&mut state, machine, vec![line]);
                    daemon_update::builds_instead(&mut state, machine);
                    None
                }
            }
        }
        None => None,
    };
    let sent = match &file {
        Some(file) => {
            let sent = server_daemon::send(&plan.host, file, |progress| {
                daemon_update::sending(&mut state.write(), machine, progress);
            })
            .await;
            match sent {
                Ok(sent) => Some(sent),
                Err(error) => {
                    let line = OutputLine {
                        stream: OutputStream::Stderr,
                        text: format!("Could not send the daemon: {error}"),
                    };
                    daemon_update::output(&mut state.write(), machine, vec![line]);
                    return ServerUpdateEnd::NotSent;
                }
            }
        }
        None => None,
    };
    let code = update_script::update(plan, busy, sent.as_ref(), |lines| {
        daemon_update::output(&mut state.write(), machine, lines);
    })
    .await;
    ServerUpdateEnd::ScriptEnded(code)
}

/// Reads which of this computer's resting agents may hold a scheduled job, then starts the update,
/// or opens the confirmation that names them.
async fn check_jobs(
    mut state: Signal<AppState>,
    desktop: Signal<DesktopState>,
    machine: MachineId,
    check: JobCheck,
    retries: mpsc::UnboundedSender<ToDaemon>,
) {
    let JobCheck { plan, agents } = check;
    let holders = service_update::read_job_holders(&SystemService, &plan, agents).await;
    let run = daemon_update::jobs_checked(&mut state.write(), machine, holders);
    if let Some(run) = run {
        run_update(state, desktop, machine, run, retries).await;
    }
}

async fn cancel_update(mut state: Signal<AppState>, machine: MachineId, plan: ServerPlan) {
    if let Err(error) = update_script::cancel(&plan).await {
        let said = format!("Could not cancel the update: {error}");
        daemon_update::cancel_failed(&mut state.write(), machine, said);
    }
}

/// Reaches a machine over SSH, and tries again after each failure, as long as the window lives.
async fn run_remote(
    mut state: Signal<AppState>,
    drafts: Signal<Drafts>,
    load: Signal<ShownLoad>,
    task: Task,
    remote: MachineConfig,
    mut requests: Requests,
) {
    let machine = task.machine;
    // A new task, as with a new config, shows no error of the last one's.
    let mut last_error = LastError::Forget;
    loop {
        if let Some(known) = state.write().machines.get_mut(machine) {
            known.connecting(1, last_error);
            known.update_plan = plan_for_machine(&remote);
        }
        last_error = LastError::Keep;
        let reached = Reached {
            transport: Transport::Ssh {
                host: remote.host.clone(),
                remote_command: remote.remote_command.clone(),
            },
            label: ReachLabel::ssh(remote.name.clone()),
            note: None,
        };
        let served = serve(state, drafts, load, reached, task.clone(), &mut requests);
        let (error, gap) = match served.await {
            Served::Closed => return,
            Served::NoAnswer { unreached, gap, .. } => (unreached.error, gap),
        };
        let retry_at = Instant::now() + REMOTE_RETRY;
        {
            let mut state = state.write();
            if let Some(known) = state.machines.get_mut(machine) {
                known.lost(error, Some(retry_at));
            }
            daemon_update::attempt_failed(&mut state, machine, gap);
            // A waiting update, and the update of a source machine that updates by itself, start
            // while the daemon refuses the app: its script checks the agents.
            let run = daemon_update::start_when_idle(&mut state, machine)
                .or_else(|| daemon_update::update_by_itself(&mut state, machine));
            if let Some(run) = run {
                let _ = task
                    .updates
                    .send(ToDaemon::Update(UpdateCommand::Start(machine, run)));
            } else if let Some(target) = daemon_update::probe_for_wait(&mut state, machine)
                .or_else(|| daemon_update::probe_for_update_by_itself(&mut state, machine))
            {
                let _ = task
                    .updates
                    .send(ToDaemon::Update(UpdateCommand::Probe(machine, target)));
            }
        }
        let link = task.link(state, drafts);
        let waited = link.refuse_until(&mut requests, tokio::time::sleep(REMOTE_RETRY));
        if !waited.await {
            return;
        }
    }
}

/// Takes away the ssh variables of a source machine's host.
fn forget_host_environment(state: Signal<AppState>, machine: MachineId) {
    let host = state
        .peek()
        .machines
        .get(machine)
        .and_then(|known| known.server.as_ref())
        .map(|server| server.host.clone());
    if let Some(host) = host {
        cockpit_client::set_host_environment(&host, BTreeMap::new());
    }
}

/// A source machine that stops answering may have stopped: its source lists its machines again,
/// so that the app stops trying it once the list says so.
fn ask_source_list(state: Signal<AppState>, task: &Task) {
    let source = state
        .peek()
        .machines
        .get(task.machine)
        .and_then(|known| known.source.as_ref())
        .map(|from| from.source.clone());
    if let Some(source) = source {
        let _ = task
            .updates
            .send(ToDaemon::Machines(MachineChange::RefreshSource(source)));
    }
}

/// Answers a request for `machine` with a failure, since no daemon takes it.
fn refuse(state: Signal<AppState>, drafts: Signal<Drafts>, machine: MachineId, message: ToDaemon) {
    if let Some(ToLink::Send(outgoing)) = message.into_link() {
        cockpit_link::refuse(state, drafts, machine, *outgoing);
    }
}

/// Shows `machine`'s load, unless the chip already shows it: setting a signal renders its
/// readers again.
fn show_load(mut load: Signal<ShownLoad>, machine: MachineId, view: LoadView) {
    let shown = ShownLoad { machine, view };
    if *load.peek() != shown {
        load.set(shown);
    }
}

/// Answers every request from the sample state, in order, and makes the live agent's
/// conversation grow.
async fn run_demo(
    mut state: Signal<AppState>,
    mut desktop: Signal<DesktopState>,
    mut drafts: Signal<Drafts>,
    load: Signal<ShownLoad>,
    mut requests: UnboundedReceiver<ToDaemon>,
    feed: FeedSender,
    local: Option<LocalScene>,
) {
    use futures_util::StreamExt;

    let mut ticks = tokio::time::interval(demo::LIVE_TICK);
    let mut load_ticks = tokio::time::interval(LOAD_POLL);
    let mut tick: u32 = 0;
    // The agents closed, which Undo brings back.
    let mut closed: Vec<AgentEntry> = Vec::new();
    let mut terminal_size = demo::machine_terminal_size();
    loop {
        tokio::select! {
            _ = load_ticks.tick() => {
                if let Some(machine) = state.peek().selected_machine() {
                    let answer = demo::answer_from(&state.peek(), machine, &Request::MachineLoad);
                    show_load(load, machine, LoadView::from_result(answer));
                }
            }
            outgoing = requests.next() => {
                let outgoing = match outgoing {
                    Some(ToDaemon::Send(outgoing)) => outgoing,
                    Some(ToDaemon::Update(UpdateCommand::Start(machine, run))) => {
                        spawn(play_demo_update(state, desktop, machine, run.plan));
                        continue;
                    }
                    // The demo's agents have no raw logs: none holds a job.
                    Some(ToDaemon::Update(UpdateCommand::CheckJobs(machine, _))) => {
                        let run = daemon_update::jobs_checked(&mut state.write(), machine, Vec::new());
                        if let Some(run) = run {
                            spawn(play_demo_update(state, desktop, machine, run.plan));
                        }
                        continue;
                    }
                    Some(ToDaemon::Machines(MachineChange::Edit(machine, config))) => {
                        machines::apply_edit(&mut state.write(), machine, &config);
                        continue;
                    }
                    Some(ToDaemon::Update(UpdateCommand::Probe(machine, target))) => {
                        let read = Ok(demo::probe_answer());
                        let run = {
                            let mut state = state.write();
                            daemon_update::probed(&mut state, machine, &target, read);
                            daemon_update::start_when_idle(&mut state, machine)
                        };
                        if let Some(run) = run {
                            spawn(play_demo_update(state, desktop, machine, run.plan));
                        }
                        continue;
                    }
                    Some(ToDaemon::Machines(
                        MachineChange::Connect(machine) | MachineChange::Retry(machine),
                    )) => {
                        spawn(demo::play_attempt(state, machine));
                        continue;
                    }
                    Some(ToDaemon::Machines(MachineChange::StartSourceMachine(machine))) => {
                        spawn(demo::play_source_start(state, machine));
                        continue;
                    }
                    Some(ToDaemon::Machines(MachineChange::StopSourceMachine(machine, _))) => {
                        spawn(demo::play_source_stop(state, machine));
                        continue;
                    }
                    Some(ToDaemon::Update(UpdateCommand::Setup(run))) => {
                        spawn(demo::play_setup(state, run));
                        continue;
                    }
                    // The demo's start works after a pause, and the server connects.
                    Some(ToDaemon::Update(UpdateCommand::StartDaemon(machine, run))) => {
                        spawn(demo::play_start(state, machine, run));
                        continue;
                    }
                    Some(ToDaemon::Update(UpdateCommand::BootStart(machine, run))) => {
                        spawn(demo::play_boot_start(state, machine, run));
                        continue;
                    }
                    // The demo writes no config.
                    Some(ToDaemon::SaveStart(next)) => {
                        let mut desktop = desktop.write();
                        local_start::save(&mut state.write(), &mut desktop.local, next, |_| {
                            demo::save_local(local)
                        });
                        continue;
                    }
                    Some(
                        ToDaemon::Choose(_)
                        | ToDaemon::Machines(_)
                        | ToDaemon::Update(UpdateCommand::Cancel(..))
                        | ToDaemon::Notifications,
                    ) => continue,
                    None => return,
                };
                let mut queue = VecDeque::from([outgoing]);
                while let Some(mut outgoing) = queue.pop_front() {
                    // A move on this computer plays its steps meanwhile.
                    if matches!(outgoing.request, Request::AgentChangeFolder(_)) {
                        spawn(demo::play_move(state, drafts, outgoing));
                        continue;
                    }
                    // A search sends its progress while the requests behind it go on.
                    if matches!(outgoing.request, Request::SessionsSearch(_)) {
                        spawn(demo::play_search(state, drafts, outgoing));
                        continue;
                    }
                    // A `claude` starts for it: the requests behind it do not wait.
                    if matches!(
                        outgoing.request,
                        Request::ClaudeDefaults(_) | Request::ProfilesRefreshUsage(_)
                    ) {
                        spawn(answer_aside(state, drafts, outgoing));
                        continue;
                    }
                    let machine = outgoing.machine();
                    let Outgoing { request, purpose, .. } = outgoing;
                    if matches!(request, Request::MachineUpdateHarness(_)) {
                        spawn(demo::harnesses::play_update(state, machine));
                    }
                    tokio::time::sleep(demo::latency(&request)).await;
                    if let Some(output) = demo::terminal_size_after(&mut terminal_size, &request) {
                        send_output(&feed, &state.peek(), output);
                    }
                    if let Purpose::Close { entry } = &purpose {
                        closed.push(entry.as_ref().clone());
                    }
                    let reopened = demo::reopen(&mut state.write(), &mut closed, &request);
                    let result = reopened
                        .unwrap_or_else(|| demo::answer_from(&state.read(), machine, &request));
                    let mut state = state.write();
                    if result.is_ok() {
                        demo::apply(&mut state, machine, &request);
                    }
                    let method = request.method();
                    state::apply_response(
                        &mut state,
                        &mut drafts.write(),
                        method,
                        purpose,
                        result,
                        machine,
                    );
                    queue.extend(state::follow_up(&mut state, Vec::new()));
                }
            }
            _ = ticks.tick() => {
                sample::live_tick(&mut state.write(), tick);
                tick = tick.wrapping_add(1);
            }
        }
    }
}

/// Answers a demo request after its latency, beside the queue of the others, and makes the change
/// the daemon's events would. Its answer asks for nothing more.
async fn answer_aside(
    mut state: Signal<AppState>,
    mut drafts: Signal<Drafts>,
    mut outgoing: Outgoing,
) {
    let machine = outgoing.machine();
    let Outgoing {
        request, purpose, ..
    } = outgoing;
    tokio::time::sleep(demo::latency(&request)).await;
    let result = demo::answer_from(&state.read(), machine, &request);
    let mut state = state.write();
    if result.is_ok() {
        demo::apply(&mut state, machine, &request);
    }
    state::apply_response(
        &mut state,
        &mut drafts.write(),
        request.method(),
        purpose,
        result,
        machine,
    );
}

/// Plays a successful update on the demo's screens: the script's lines or the service's steps,
/// then the first connection.
async fn play_demo_update(
    mut state: Signal<AppState>,
    mut desktop: Signal<DesktopState>,
    machine: MachineId,
    plan: UpdatePlan,
) {
    let reconnects = match plan {
        UpdatePlan::Server(plan) => {
            let lines = if plan.daemon.is_some() {
                for fifth in 1..=5 {
                    tokio::time::sleep(demo::UPDATE_LINE_PAUSE / 2).await;
                    let sent = SendProgress {
                        sent: demo::SENT_SIZE * fifth / 5,
                        total: demo::SENT_SIZE,
                    };
                    daemon_update::sending(&mut state.write(), machine, sent);
                }
                demo::SENT_OUTPUT
            } else {
                demo::UPDATE_OUTPUT
            };
            for line in lines {
                tokio::time::sleep(demo::UPDATE_LINE_PAUSE).await;
                let line = OutputLine {
                    stream: OutputStream::Stdout,
                    text: (*line).to_owned(),
                };
                daemon_update::output(&mut state.write(), machine, vec![line]);
            }
            daemon_update::finished(&mut state.write(), machine, Some(0))
        }
        UpdatePlan::Service(_) => {
            tokio::time::sleep(demo::UPDATE_LINE_PAUSE).await;
            daemon_update::step_started(&mut state.write(), machine, UpdateStep::Start);
            tokio::time::sleep(demo::UPDATE_LINE_PAUSE).await;
            daemon_update::restart_ended(&mut state.write(), machine, Ok(()))
        }
    };
    if reconnects {
        tokio::time::sleep(demo::UPDATE_LINE_PAUSE).await;
        demo::finish_update(&mut state.write(), &mut desktop.write(), machine);
    }
}

/// What the connection task needs to reach a daemon.
struct Live {
    places: Places,
    in_app: InAppHost,
    notify: bool,
    desktop: Signal<DesktopState>,
}

/// How a session ended.
enum Served {
    /// The window is gone.
    Closed,
    /// The first connection failed: the error says why.
    NoAnswer {
        unreached: Unreached,
        absence: Absence,
        /// The daemon refused the app for its protocol.
        gap: Option<VersionGap>,
    },
}

/// Reaches the config's daemon. When that fails before a first connection, shows the "No daemon
/// answers" screen and reaches the daemon the user picks there.
async fn run(
    mut state: Signal<AppState>,
    drafts: Signal<Drafts>,
    load: Signal<ShownLoad>,
    live: Live,
    mut requests: Requests,
    task: Task,
) {
    let Live {
        places,
        in_app,
        notify: _,
        mut desktop,
    } = live;
    let mut daemon = desktop.peek().local.configured.clone().unwrap_or_default();
    // The tick of the last choice on the screen.
    let mut every_time = None;
    loop {
        let (unreached, absence, gap) = match reach::reach(&daemon, &places, &in_app).await {
            Ok(reached) => {
                {
                    let mut state = state.write();
                    let plan = plan_for_this(&daemon, reached.label.place, &places);
                    local::reached(
                        &mut state,
                        &mut desktop.write(),
                        reached.label.clone(),
                        plan,
                    );
                    if let Some(note) = reached.note {
                        state.ui.inform(note.to_owned());
                    }
                }
                let served = serve(state, drafts, load, reached, task.clone(), &mut requests);
                match served.await {
                    Served::Closed => return,
                    Served::NoAnswer {
                        unreached,
                        absence,
                        gap,
                    } => (unreached, absence, gap),
                }
            }
            Err(unreached) => (unreached, Absence::Failed, None),
        };
        let plan = plan_for_this(&daemon, unreached.label.place, &places);
        {
            let mut state = state.write();
            show_no_daemon(
                &mut state,
                &mut desktop.write(),
                unreached,
                absence,
                every_time,
            );
            local::this_mut(&mut state).update_plan = plan;
            daemon_update::attempt_failed(&mut state, local::THIS, gap);
        }
        let Some(chosen) = next_choice(state, drafts, &mut requests).await else {
            return;
        };
        every_time = Some(chosen.every_time);
        // The Settings page may have changed it since the start.
        let (next, error) = reach::settle(
            chosen,
            &daemon,
            &mut desktop.write().local.configured,
            &places.config_file,
        );
        if let Some(error) = error {
            state
                .write()
                .ui
                .report(format!("Cannot keep the choice for next time: {error}"));
        }
        daemon = next;
    }
}

/// How an update of this computer's daemon runs, which the app reached at `place` for `daemon`:
/// the script over SSH, when the app knows its commit, or a restart of the background service,
/// where the app runs it. That covers another daemon at the socket of a state folder, and the one
/// the daemon in the app gave way to. The daemon in the app needs none: it runs this app's code.
fn plan_for_this(daemon: &DaemonConfig, place: ReachPlace, places: &Places) -> Option<UpdatePlan> {
    match place {
        ReachPlace::Ssh => match daemon {
            DaemonConfig::Ssh {
                host,
                remote_command,
                source_dir,
            } => server_plan(host, remote_command, source_dir.clone()),
            DaemonConfig::Local { .. } | DaemonConfig::InApp => None,
        },
        ReachPlace::Service | ReachPlace::Socket if SERVICE_OFFERED => {
            let state_dir = match daemon {
                DaemonConfig::Local { socket, .. } => {
                    reach::service_state_dir(socket.as_deref(), places)?
                }
                DaemonConfig::InApp => places.daemon_state.clone(),
                DaemonConfig::Ssh { .. } => return None,
            };
            Some(UpdatePlan::Service(ServicePlan {
                state_dir,
                log_folder: places.app_state.clone(),
            }))
        }
        ReachPlace::Service | ReachPlace::Socket | ReachPlace::InApp => None,
    }
}

fn plan_for_machine(remote: &MachineConfig) -> Option<UpdatePlan> {
    server_plan(
        &remote.host,
        &remote.remote_command,
        remote.source_dir.clone(),
    )
}

/// The script's plan on a server, when the app knows the commit it was built from.
fn server_plan(host: &str, remote_command: &str, source_dir: Option<String>) -> Option<UpdatePlan> {
    Some(UpdatePlan::Server(ServerPlan {
        host: host.to_owned(),
        remote_command: remote_command.to_owned(),
        source_dir,
        commit: app_update::app_commit()?,
        carried: server_daemon::carried_daemons_now(),
        daemon: None,
    }))
}

fn show_no_daemon(
    state: &mut AppState,
    desktop: &mut DesktopState,
    unreached: Unreached,
    absence: Absence,
    every_time: Option<bool>,
) {
    let Unreached { label, error } = unreached;
    no_daemon::show(
        state,
        &mut desktop.local,
        &label,
        error,
        absence,
        every_time,
    );
    local::set_label(state, &mut desktop.local, label);
}

/// Waits for a choice on the screen. No daemon answers the requests that come meanwhile.
async fn next_choice(
    mut state: Signal<AppState>,
    mut drafts: Signal<Drafts>,
    requests: &mut Requests,
) -> Option<Chosen> {
    loop {
        match requests.recv().await? {
            ToDaemon::Choose(chosen) => return Some(chosen),
            ToDaemon::Machines(_)
            | ToDaemon::Update(_)
            | ToDaemon::Notifications
            | ToDaemon::SaveStart(_) => {}
            ToDaemon::Send(Outgoing {
                purpose: Purpose::TerminalKeys,
                ..
            }) => {}
            ToDaemon::Send(Outgoing {
                request, purpose, ..
            }) => {
                let refused = Err(RequestError::NotConnected);
                let mut state = state.write();
                state::apply_response(
                    &mut state,
                    &mut drafts.write(),
                    request.method(),
                    purpose,
                    refused,
                    local::THIS,
                );
            }
        }
    }
}

/// Runs a session with the daemon reached, which reconnects after every drop once it connected,
/// until the window closes or a first connection fails.
async fn serve(
    state: Signal<AppState>,
    drafts: Signal<Drafts>,
    load: Signal<ShownLoad>,
    reached: Reached,
    task: Task,
    requests: &mut Requests,
) -> Served {
    let Reached {
        transport, label, ..
    } = reached;
    let link = task.link(state, drafts);
    let (opened_sender, opened) = mpsc::unbounded_channel::<AgentId>();
    let mut shell = DesktopShell {
        notifier: task.notify.then(|| Notifier::new(opened_sender)),
        opened: Some(opened),
        state,
        load,
        label,
        task,
    };
    match cockpit_link::serve(&link, transport, Backoff::default(), requests, &mut shell).await {
        Ended::Closed => Served::Closed,
        Ended::Stopped(served) => served,
    }
}

/// What the desktop does around a machine's session.
struct DesktopShell {
    task: Task,
    state: Signal<AppState>,
    load: Signal<ShownLoad>,
    label: ReachLabel,
    notifier: Option<Notifier>,
    opened: Option<mpsc::UnboundedReceiver<AgentId>>,
}

impl Shell for DesktopShell {
    type End = Served;

    /// A first connection that fails ends the session: the server's task waits before the next,
    /// and this computer's shows the "No daemon answers" screen.
    fn ends(&mut self, error: &SessionError, connected_before: bool) -> Option<Served> {
        if connected_before || !matches!(error, SessionError::Connect(_)) {
            return None;
        }
        Some(Served::NoAnswer {
            absence: no_daemon::absence(self.label.place, error),
            gap: update_offer::protocol_gap(error, local::older_daemon(self.label.place)),
            unreached: Unreached {
                label: self.label.clone(),
                error: state::error_chain(error),
            },
        })
    }

    fn disconnected(&mut self, _error: &SessionError) {
        ask_source_list(self.state, &self.task);
    }

    /// Starts what the update makes due beside the task: a waiting update, a probe before it, or
    /// the stop of an idle source machine. The window closed when nothing takes them.
    fn applied(&mut self, state: &mut AppState, new_connection: bool) {
        let machine = self.task.machine;
        if new_connection && machine == local::THIS {
            let mut desktop = self.task.desktop;
            local::connected(&mut desktop.write());
        }
        let updates = &self.task.updates;
        let idle_update = daemon_update::start_when_idle(state, machine)
            .or_else(|| daemon_update::update_by_itself(state, machine));
        if let Some(run) = idle_update {
            let _ = updates.send(ToDaemon::Update(UpdateCommand::Start(machine, run)));
        }
        if let Some(target) = daemon_update::probe_for_wait(state, machine) {
            let _ = updates.send(ToDaemon::Update(UpdateCommand::Probe(machine, target)));
        }
        if let Some(run) = source_stop::stop_if_idle(state, machine) {
            let _ = updates.send(ToDaemon::Machines(MachineChange::StopSourceMachine(
                machine, run,
            )));
        }
    }

    fn notify(&mut self, alerts: Vec<Alert>, state: &AppState) {
        if let Some(notifier) = &mut self.notifier {
            notifier.update(alerts, state);
        }
    }

    fn take_opened(&mut self) -> Option<mpsc::UnboundedReceiver<AgentId>> {
        self.opened.take()
    }

    fn bring_to_front(&self) {
        focus_window();
    }

    /// The load shows the selected agent's machine.
    fn wants_load(&self, state: &AppState) -> bool {
        state.selected_machine() == Some(self.task.machine)
    }

    fn show_load(&mut self, view: LoadView) {
        show_load(self.load, self.task.machine, view);
    }

    /// A terminal of the machine shows in its owner's docks, or nowhere yet: the page asks for its
    /// kept output once it shows it.
    fn terminal_output(&mut self, state: &AppState, output: TerminalOutput) {
        send_output(&self.task.feed, state, output);
    }
}

/// Takes `output` to the page, when a dock shows its terminal.
fn send_output(feed: &FeedSender, state: &AppState, output: TerminalOutput) {
    let TerminalOutput {
        agent,
        terminal,
        offset,
        part,
    } = output;
    if let Some(agent) = agent.or_else(|| terminals::docked_in(state, terminal)) {
        feed.send(Output {
            agent,
            terminal,
            offset,
            part,
        });
    }
}

fn focus_window() {
    if let Some(desktop) = try_consume_context::<DesktopContext>() {
        desktop.window.set_minimized(false);
        desktop.window.set_focus();
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::time::UNIX_EPOCH;

    use cockpit_app::machine_config::{InstallChoice, UpdateChoice};
    use cockpit_app::state::actions::Direction;
    use cockpit_app::state::folder_field::FieldOwner;
    use cockpit_app::state::pages::{self, PageKey};
    use cockpit_app::state::{
        ConnectionState, Dialog, NewAgentTab, SettingsTab, settings, state_with, summary,
    };
    use cockpit_protocol::AgentStatus;
    use dioxus::dioxus_core::{NoOpMutations, current_scope_id};

    use super::*;
    use crate::app_update;
    use crate::desktop_state::DesktopDialog;

    thread_local! {
        static COCKPIT: RefCell<Option<Cockpit>> = const { RefCell::new(None) };
        static TRANSCRIPT_RENDERS: Cell<u32> = const { Cell::new(0) };
    }

    /// The window's signals around a transcript, with a daemon that answers nothing.
    #[component]
    fn Window() -> Element {
        let state = use_signal(|| {
            let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
            state.ui.selected = Some(AgentId::new(1));
            state
        });
        let desktop = use_signal(DesktopState::default);
        let drafts = use_signal(Drafts::default);
        let load = use_signal(ShownLoad::default);
        let daemon = use_coroutine(|_: UnboundedReceiver<ToDaemon>| async {});
        let search_pause = use_search_pause();
        let cockpit = use_context_provider(|| Cockpit {
            state,
            desktop,
            drafts,
            load,
            daemon,
            search_pause,
        });
        COCKPIT.with(|slot| slot.replace(Some(cockpit)));
        rsx! {
            Transcript {}
        }
    }

    thread_local! {
        static SEARCH_FIELD: Cell<Option<ScopeId>> = const { Cell::new(None) };
    }

    /// The window's signals, with the "Resume a session" tab's search field while the new agent
    /// page shows that tab.
    #[component]
    fn ResumeWindow() -> Element {
        let state = use_signal(|| state_with(Vec::new()));
        let desktop = use_signal(DesktopState::default);
        let drafts = use_signal(Drafts::default);
        let load = use_signal(ShownLoad::default);
        let daemon = use_coroutine(|_: UnboundedReceiver<ToDaemon>| async {});
        let search_pause = use_search_pause();
        let cockpit = use_context_provider(|| Cockpit {
            state,
            desktop,
            drafts,
            load,
            daemon,
            search_pause,
        });
        COCKPIT.with(|slot| slot.replace(Some(cockpit)));
        let on_resume = matches!(
            state.read().ui.pages.new_agent(),
            Some(form) if form.tab == NewAgentTab::Resume
        );
        rsx! {
            if on_resume {
                SearchField {}
            }
        }
    }

    #[component]
    fn SearchField() -> Element {
        SEARCH_FIELD.with(|slot| slot.set(Some(current_scope_id())));
        rsx! {}
    }

    /// The field's timer outlives the field: the tab can change, and come back, before the
    /// pause ends.
    #[tokio::test(start_paused = true)]
    async fn a_search_typed_before_leaving_the_tab_settles_after_the_pause() {
        let mut dom = VirtualDom::new(ResumeWindow);
        dom.rebuild_in_place();
        let cockpit = COCKPIT
            .with(|slot| *slot.borrow())
            .expect("the window provides the cockpit");
        let show_tab = |tab: NewAgentTab| {
            move |state: &mut AppState| {
                if let Some(form) = state.ui.pages.new_agent_mut() {
                    form.tab = tab;
                }
            }
        };
        dom.in_runtime(|| {
            cockpit.update_with_drafts(actions::open_new_agent);
            cockpit.update(show_tab(NewAgentTab::Resume));
        });
        dom.render_immediate(&mut NoOpMutations);
        let field = SEARCH_FIELD
            .with(Cell::get)
            .expect("the tab shows its field");

        dom.in_scope(field, || cockpit.type_session_query("lexer".to_owned()));
        dom.in_runtime(|| cockpit.update(show_tab(NewAgentTab::Start)));
        dom.render_immediate(&mut NoOpMutations);
        dom.in_runtime(|| cockpit.update(show_tab(NewAgentTab::Resume)));
        dom.render_immediate(&mut NoOpMutations);
        let settled = |dom: &VirtualDom| {
            dom.in_runtime(|| {
                cockpit
                    .state
                    .peek()
                    .ui
                    .pages
                    .new_agent()
                    .and_then(|form| form.resume.settled.clone())
            })
        };
        let deadline = tokio::time::Instant::now() + past_sessions::SEARCH_PAUSE * 4;
        while settled(&dom).is_none() && tokio::time::Instant::now() < deadline {
            let _ = tokio::time::timeout(Duration::from_millis(50), dom.wait_for_work()).await;
            dom.render_immediate(&mut NoOpMutations);
        }

        assert_eq!(settled(&dom), Some("lexer".to_owned()));
    }

    /// A pop-out window's page, which takes the app's signals from the main window.
    #[component]
    fn PopoutStandIn() -> Element {
        rsx! {}
    }

    /// The page can leave its pop-out before the pause ends, and the window then closes with its
    /// own tasks.
    #[tokio::test(start_paused = true)]
    async fn a_search_typed_in_a_pop_out_settles_after_the_window_closed() {
        let mut main = VirtualDom::new(ResumeWindow);
        main.rebuild_in_place();
        let cockpit = COCKPIT
            .with(|slot| *slot.borrow())
            .expect("the window provides the cockpit");
        main.in_runtime(|| {
            cockpit.update_with_drafts(actions::open_new_agent);
            cockpit.update(|state| {
                if let Some(form) = state.ui.pages.new_agent_mut() {
                    form.tab = NewAgentTab::Resume;
                }
            });
        });
        main.render_immediate(&mut NoOpMutations);
        let mut popout = VirtualDom::new(PopoutStandIn).with_root_context(cockpit);
        popout.rebuild_in_place();

        popout.in_scope(ScopeId::ROOT, || {
            cockpit.type_session_query("lexer".to_owned());
        });
        drop(popout);
        let settled = |dom: &VirtualDom| {
            dom.in_runtime(|| {
                cockpit
                    .state
                    .peek()
                    .ui
                    .pages
                    .new_agent()
                    .and_then(|form| form.resume.settled.clone())
            })
        };
        let deadline = tokio::time::Instant::now() + past_sessions::SEARCH_PAUSE * 4;
        while settled(&main).is_none() && tokio::time::Instant::now() < deadline {
            let _ = tokio::time::timeout(Duration::from_millis(50), main.wait_for_work()).await;
            main.render_immediate(&mut NoOpMutations);
        }

        assert_eq!(settled(&main), Some("lexer".to_owned()));
    }

    /// Reads the state as the transcript view does, and counts its renders.
    #[component]
    fn Transcript() -> Element {
        let cockpit: Cockpit = use_context();
        let state = cockpit.state.read();
        let _items = state
            .selected()
            .map(|entry| entry.transcript.items().count());
        TRANSCRIPT_RENDERS.with(|renders| renders.set(renders.get() + 1));
        rsx! {}
    }

    #[test]
    fn retry_now_restarts_this_computers_connection_after_a_drop() {
        let retry = retry_message(&mut LocalDaemon::default(), local::THIS);

        assert!(matches!(
            retry,
            Some(ToDaemon::Machines(MachineChange::Retry(machine))) if machine == local::THIS
        ));
    }

    #[test]
    fn retry_on_this_computers_screen_goes_through_its_choice_once() {
        let mut local = LocalDaemon::default();
        no_daemon::show(
            &mut state_with(Vec::new()),
            &mut local,
            &ReachLabel::ssh("build-box".to_owned()),
            "refused".to_owned(),
            Absence::Failed,
            None,
        );

        let first = retry_message(&mut local, local::THIS);
        let second = retry_message(&mut local, local::THIS);

        assert!(matches!(
            first,
            Some(ToDaemon::Choose(Chosen {
                choice: DaemonChoice::Retry,
                ..
            }))
        ));
        assert!(second.is_none(), "the first retry is under way");
    }

    #[test]
    fn a_server_is_tried_again_by_its_connection_task() {
        let devbox = MachineId::new(1);

        let retry = retry_message(&mut LocalDaemon::default(), devbox);

        assert!(matches!(
            retry,
            Some(ToDaemon::Machines(MachineChange::Retry(machine))) if machine == devbox
        ));
    }

    /// Absolute on every platform.
    fn places() -> Places {
        let home = std::env::temp_dir().join("made-up-home");
        Places {
            config_file: home.join("config.toml"),
            daemon_state: home.join("state").join("yetack"),
            app_state: home.join("state").join("yetack-desktop"),
        }
    }

    #[test]
    fn this_computer_updates_over_ssh_or_by_restarting_its_service() {
        let places = places();
        let ssh = DaemonConfig::Ssh {
            host: "build-box".to_owned(),
            remote_command: "/opt/yetack".to_owned(),
            source_dir: None,
        };
        let service = DaemonConfig::Local {
            socket: None,
            start_service: true,
        };
        let socket = DaemonConfig::Local {
            socket: None,
            start_service: false,
        };
        let restart = SERVICE_OFFERED.then(|| {
            UpdatePlan::Service(ServicePlan {
                state_dir: places.daemon_state.clone(),
                log_folder: places.app_state.clone(),
            })
        });

        assert_eq!(
            plan_for_this(&ssh, ReachPlace::Ssh, &places).is_some(),
            app_update::app_commit().is_some(),
            "the script needs the app's commit"
        );
        assert_eq!(
            plan_for_this(&service, ReachPlace::Service, &places),
            restart
        );
        assert_eq!(plan_for_this(&socket, ReachPlace::Socket, &places), restart);
        assert_eq!(
            plan_for_this(&DaemonConfig::InApp, ReachPlace::Socket, &places),
            restart,
            "the daemon the app gave way to"
        );
        assert_eq!(
            plan_for_this(&DaemonConfig::InApp, ReachPlace::InApp, &places),
            None,
            "the app's own code"
        );
    }

    #[test]
    fn a_socket_outside_a_state_folder_has_no_service_to_restart() {
        let places = places();
        let elsewhere = DaemonConfig::Local {
            socket: Some(places.daemon_state.join("cockpit.sock")),
            start_service: false,
        };

        assert_eq!(plan_for_this(&elsewhere, ReachPlace::Socket, &places), None);
    }

    /// Servers of `cockpit`'s window with a task for `devbox`, and the receiver of the updates'
    /// retries.
    fn servers_with(
        cockpit: Cockpit,
        devbox: MachineId,
        task: mpsc::UnboundedSender<ToDaemon>,
    ) -> (Servers, mpsc::UnboundedReceiver<ToDaemon>) {
        let (router, _rerouted) = mpsc::unbounded_channel();
        let (retries, retried) = mpsc::unbounded_channel();
        let servers = Servers {
            desktop: cockpit.desktop,
            tasks: BTreeMap::from([(devbox, task)]),
            configs: Vec::new(),
            next: 2,
            router,
            retries,
            feed: terminal_feed::channel().0,
            sources: BTreeMap::new(),
            listed: mpsc::unbounded_channel().0,
        };
        (servers, retried)
    }

    #[test]
    fn an_update_under_way_lets_a_removed_servers_connection_task_end() {
        let (_dom, cockpit) = window();
        let devbox = MachineId::new(1);
        let (task, mut requests) = mpsc::unbounded_channel();
        let (mut servers, _retried) = servers_with(cockpit, devbox, task);

        let _held_by_the_update = servers.retries.clone();
        servers.tasks.remove(&devbox);

        assert_eq!(
            requests.try_recv().err(),
            Some(mpsc::error::TryRecvError::Disconnected)
        );
    }

    #[test]
    fn an_updates_retry_reaches_the_task_an_edit_started() {
        let (_dom, cockpit) = window();
        let devbox = MachineId::new(1);
        let (old_task, mut old_requests) = mpsc::unbounded_channel();
        let (mut servers, mut retried) = servers_with(cockpit, devbox, old_task);
        let held_by_the_update = servers.retries.clone();
        let (new_task, mut new_requests) = mpsc::unbounded_channel();

        // What an edit does to the tasks.
        servers.tasks.insert(devbox, new_task);
        let retry = ToDaemon::Machines(MachineChange::Retry(devbox));
        held_by_the_update.send(retry).unwrap();
        servers.forward(devbox, retried.try_recv().unwrap());

        assert!(matches!(
            new_requests.try_recv(),
            Ok(ToDaemon::Machines(MachineChange::Retry(machine))) if machine == devbox
        ));
        assert_eq!(
            old_requests.try_recv().err(),
            Some(mpsc::error::TryRecvError::Disconnected)
        );
    }

    #[test]
    fn a_server_past_the_last_number_an_app_id_holds_is_refused() {
        let (router, _rerouted) = mpsc::unbounded_channel();
        let (retries, _retried) = mpsc::unbounded_channel();
        let (_dom, cockpit) = window();
        let mut servers = Servers {
            desktop: cockpit.desktop,
            tasks: BTreeMap::new(),
            configs: Vec::new(),
            next: MachineId::LAST.get(),
            router,
            retries,
            feed: terminal_feed::channel().0,
            sources: BTreeMap::new(),
            listed: mpsc::unbounded_channel().0,
        };

        let last = servers.next_machine();
        servers.next = servers.next.saturating_add(1);

        assert_eq!(last, Some(MachineId::LAST));
        assert_eq!(servers.next_machine(), None);
    }

    fn lab_source(list: &str) -> MachineSourceConfig {
        MachineSourceConfig {
            name: "Lab".to_owned(),
            list: list.to_owned(),
            host: Some("{name}.lab.example".to_owned()),
            start: None,
            stop: None,
            remote_command: Some("/opt/yetack/bin/yetack".to_owned()),
            install: InstallChoice::Ask,
            update: UpdateChoice::Ask,
            claude_command: None,
            default_folder: None,
            ssh_environment: BTreeMap::new(),
        }
    }

    fn listed(name: &str, state: &str) -> machine_sources::ListedMachine {
        machine_sources::ListedMachine {
            name: name.to_owned(),
            host: None,
            state: Some(state.to_owned()),
        }
    }

    /// The window's cockpit, once its signals exist.
    fn window() -> (VirtualDom, Cockpit) {
        let mut dom = VirtualDom::new(Window);
        dom.rebuild_in_place();
        let cockpit = COCKPIT
            .with(|slot| *slot.borrow())
            .expect("the window provides the cockpit");
        (dom, cockpit)
    }

    #[test]
    fn a_list_from_before_an_edit_of_its_source_changes_no_machine() {
        let (dom, cockpit) = window();
        let (mut servers, _retried) =
            servers_with(cockpit, local::THIS, mpsc::unbounded_channel().0);
        let edited = lab_source("lab-machines --mine");
        let mut state = cockpit.state;
        dom.in_runtime(|| state.write().machines.sources = vec![SourceState::new(edited)]);

        // The run of the command before the edit ends after it.
        let list = Listed {
            config: lab_source("lab-machines --all"),
            machines: vec![listed("a1", "stopped")],
        };
        dom.in_runtime(|| {
            servers.apply_list(cockpit.state, cockpit.drafts, cockpit.load, false, list);
        });

        let sourced = dom.in_runtime(|| {
            cockpit
                .state
                .peek()
                .machines
                .all()
                .filter(|(_, known)| known.source.is_some())
                .count()
        });
        assert_eq!(sourced, 0);
    }

    #[cfg(unix)]
    #[test]
    fn a_runner_from_before_an_edit_of_its_source_writes_nothing_into_the_source() {
        let (dom, cockpit) = window();
        let mut state = cockpit.state;
        let edited = lab_source("printf '[]' # edited");
        dom.in_runtime(|| state.write().machines.sources = vec![SourceState::new(edited)]);
        let (refresh, refreshed) = mpsc::unbounded_channel();
        // The edit dropped the runner's sender: it ends after its run.
        drop(refresh);
        let (listed, _lists) = mpsc::unbounded_channel();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();

        dom.in_runtime(|| {
            runtime.block_on(source_runs::follow_source(
                cockpit.state,
                lab_source("printf '[]'"),
                refreshed,
                listed,
            ));
        });

        let source = dom.in_runtime(|| cockpit.state.peek().machines.sources.first().cloned());
        assert_eq!(source.and_then(|source| source.listed_at), None);
    }

    #[test]
    fn a_machine_its_source_lists_as_stopped_ends_its_task_and_stops_answering() {
        let (dom, cockpit) = window();
        let a1 = MachineId::new(1);
        let (task, mut requests) = mpsc::unbounded_channel();
        let (mut servers, _retried) = servers_with(cockpit, a1, task);
        let source = lab_source("lab-machines");
        let mut state = cockpit.state;
        dom.in_runtime(|| {
            let mut state = state.write();
            state.machines.sources = vec![SourceState::new(source.clone())];
            let mut known = MachineState::new(DaemonLabel::ssh("a1".to_owned()));
            known.connection = ConnectionState::Connected;
            known.server = Some(MachineConfig {
                name: "a1".to_owned(),
                host: "a1.lab.example".to_owned(),
                remote_command: "/opt/yetack/bin/yetack".to_owned(),
                source_dir: None,
            });
            known.source = Some(SourceMachine {
                source: "Lab".to_owned(),
                listed: "a1".to_owned(),
                state: Some("running".to_owned()),
                startable: false,
                stoppable: false,
                stop: None,
                setup: None,
            });
            state.machines.insert(a1, known);
        });

        let list = Listed {
            config: source,
            machines: vec![listed("a1", "stopping")],
        };
        dom.in_runtime(|| {
            show_load(cockpit.load, a1, LoadView::Unknown(None));
            servers.apply_list(cockpit.state, cockpit.drafts, cockpit.load, false, list);
        });

        assert_eq!(
            requests.try_recv().err(),
            Some(mpsc::error::TryRecvError::Disconnected)
        );
        let connected = dom.in_runtime(|| {
            cockpit
                .state
                .peek()
                .machines
                .get(a1)
                .is_some_and(MachineState::is_connected)
        });
        assert!(!connected);
        let load = dom.in_runtime(|| cockpit.load.peek().of(a1).clone());
        assert_eq!(load, LoadView::Waiting);
    }

    fn devbox_config() -> MachineConfig {
        MachineConfig {
            name: "devbox".to_owned(),
            host: "dev@devbox".to_owned(),
            remote_command: "/opt/yetack/bin/yetack".to_owned(),
            source_dir: None,
        }
    }

    /// Whether the app has a connection task for the machine, and whether the machine shows as
    /// disconnected.
    fn reached(servers: &Servers, cockpit: Cockpit, machine: MachineId) -> (bool, bool) {
        let state = cockpit.state.peek();
        let known = state.machines.get(machine);
        (
            servers.tasks.contains_key(&machine),
            known.is_some_and(MachineState::is_off),
        )
    }

    /// `cockpit`'s window, where the user disconnected a machine called `name` before.
    fn once_disconnected(name: &str) -> (VirtualDom, Cockpit, Servers) {
        let (dom, cockpit) = window();
        let (servers, _retried) = servers_with(cockpit, local::THIS, mpsc::unbounded_channel().0);
        let mut state = cockpit.state;
        dom.in_runtime(|| state.write().prefs.disconnected.insert(name.to_owned()));
        (dom, cockpit, servers)
    }

    #[test]
    fn a_disconnected_server_is_not_reached_at_the_start_nor_after_an_edit() {
        let (dom, cockpit, mut servers) = once_disconnected("devbox");
        let Cockpit {
            state,
            drafts,
            load,
            ..
        } = cockpit;
        let devbox = MachineId::new(1);

        let (started, edited, connected) = dom.in_scope(ScopeId::APP, || {
            servers.start(state, drafts, load, false, devbox, devbox_config());
            let started = reached(&servers, cockpit, devbox);
            let moved = MachineConfig {
                host: "dev@devbox.lab.example".to_owned(),
                ..devbox_config()
            };
            servers.restart(state, drafts, load, false, devbox, moved);
            let edited = reached(&servers, cockpit, devbox);
            let mut written = state;
            assert!(disconnect::connect(&mut written.write(), devbox));
            servers.connect(state, drafts, load, false, devbox);
            (started, edited, reached(&servers, cockpit, devbox))
        });

        assert_eq!(started, (false, true));
        assert_eq!(edited, (false, true));
        assert_eq!(connected, (true, false));
    }

    #[test]
    fn a_server_added_under_the_name_of_a_disconnected_machine_is_reached() {
        let (dom, cockpit, mut servers) = once_disconnected("devbox");
        let machine = MachineId::new(servers.next);
        let server = NewServer {
            config: devbox_config(),
            claude_command: None,
        };

        let added = dom.in_scope(ScopeId::APP, || {
            assert!(servers.add(cockpit.state, cockpit.drafts, cockpit.load, false, &server));
            reached(&servers, cockpit, machine)
        });

        assert_eq!(added, (true, false));
    }

    #[test]
    fn a_disconnected_source_machine_stays_so_whatever_its_source_lists() {
        let (dom, cockpit, mut servers) = once_disconnected("a1");
        let machine = MachineId::new(servers.next);
        let source = lab_source("lab-machines");
        let mut state = cockpit.state;

        let shown: Vec<(bool, bool)> = dom.in_scope(ScopeId::APP, || {
            state.write().machines.sources = vec![SourceState::new(source.clone())];
            ["stopped", "running", "running"]
                .into_iter()
                .map(|listed_as| {
                    let list = Listed {
                        config: source.clone(),
                        machines: vec![listed("a1", listed_as)],
                    };
                    servers.apply_list(state, cockpit.drafts, cockpit.load, false, list);
                    reached(&servers, cockpit, machine)
                })
                .collect()
        });

        assert_eq!(shown, [(false, true); 3]);
    }

    #[test]
    fn a_disconnect_ends_the_servers_task_and_its_load_is_no_longer_known() {
        let (dom, cockpit) = window();
        let devbox = MachineId::new(1);
        let (task, mut requests) = mpsc::unbounded_channel();
        let (mut servers, _retried) = servers_with(cockpit, devbox, task);

        let view = dom.in_runtime(|| {
            show_load(cockpit.load, devbox, LoadView::Unknown(None));
            servers.end_task(cockpit.load, devbox);
            cockpit.load.peek().of(devbox).clone()
        });

        assert_eq!(
            requests.try_recv().err(),
            Some(mpsc::error::TryRecvError::Disconnected)
        );
        assert_eq!(view, LoadView::Waiting);
    }

    #[test]
    fn start_leaves_a_machine_stopped_when_its_source_has_no_start_command_any_more() {
        let (dom, cockpit) = window();
        let a1 = MachineId::new(1);
        let (servers, _retried) = servers_with(cockpit, local::THIS, mpsc::unbounded_channel().0);
        let mut state = cockpit.state;
        dom.in_runtime(|| {
            let mut state = state.write();
            state.machines.sources = vec![SourceState::new(lab_source("lab-machines"))];
            let mut known = MachineState::new(DaemonLabel::ssh("a1".to_owned()));
            // The row's Start button, from before an edit took the start command away.
            known.source = Some(SourceMachine {
                source: "Lab".to_owned(),
                listed: "a1".to_owned(),
                state: Some("stopped".to_owned()),
                startable: true,
                stoppable: false,
                stop: None,
                setup: None,
            });
            state.machines.insert(a1, known);
        });

        dom.in_runtime(|| servers.start_source_machine(cockpit.state, a1));

        let shown = dom.in_runtime(|| {
            cockpit
                .state
                .peek()
                .machines
                .get(a1)
                .and_then(|known| known.source.as_ref())
                .and_then(|from| from.state.clone())
        });
        assert_eq!(shown.as_deref(), Some("stopped"));
    }

    #[test]
    fn a_machine_that_stopped_during_its_install_is_not_reached_once_yetack_runs() {
        let (dom, cockpit) = window();
        let a1 = MachineId::new(1);
        let (mut servers, _retried) =
            servers_with(cockpit, local::THIS, mpsc::unbounded_channel().0);
        let mut state = cockpit.state;
        dom.in_runtime(|| {
            let mut known = MachineState::new(DaemonLabel::ssh("a1".to_owned()));
            known.server = Some(MachineConfig {
                name: "a1".to_owned(),
                host: "a1.lab.example".to_owned(),
                remote_command: String::new(),
                source_dir: None,
            });
            known.source = Some(SourceMachine {
                source: "Lab".to_owned(),
                listed: "a1".to_owned(),
                state: Some("stopped".to_owned()),
                startable: false,
                stoppable: false,
                stop: None,
                setup: None,
            });
            state.write().machines.insert(a1, known);
        });

        dom.in_runtime(|| {
            servers.source_ready(
                cockpit.state,
                cockpit.drafts,
                cockpit.load,
                false,
                a1,
                "/opt/yetack/bin/yetack".to_owned(),
            );
        });

        assert!(!servers.tasks.contains_key(&a1));
        let path = dom.in_runtime(|| {
            cockpit
                .state
                .peek()
                .machines
                .get(a1)
                .and_then(|known| known.server.as_ref())
                .map(|server| server.remote_command.clone())
        });
        assert_eq!(path.as_deref(), Some("/opt/yetack/bin/yetack"));
    }

    /// The source lists a1 as stopped, and the router ends its task, between the start of its
    /// update and the router's turn to run it.
    #[test]
    fn an_update_whose_machine_lost_its_task_waits_again_instead_of_running_forever() {
        use cockpit_app::state::daemon_probe::{
            DaemonOwner, DaemonProbe, InstalledDaemon, ServerInstall,
        };
        use cockpit_app::state::daemon_update::DaemonUpdate;
        use cockpit_app::state::update_offer::GapKind;
        use cockpit_protocol::BuildCommit;

        let (dom, cockpit) = window();
        let a1 = MachineId::new(1);
        let (servers, _retried) = servers_with(cockpit, local::THIS, mpsc::unbounded_channel().0);
        let mut state = cockpit.state;
        let run = dom.in_runtime(|| {
            let mut state = state.write();
            let mut known = MachineState::new(DaemonLabel::ssh("a1".to_owned()));
            known.connection = ConnectionState::Disconnected {
                error: "the daemon refused the connection".to_owned(),
                retry_at: Some(Instant::now()),
            };
            known.version_gap = Some(VersionGap {
                kind: GapKind::OlderProtocol,
                details: String::new(),
                daemon: None,
                protocol: cockpit_protocol::PROTOCOL_VERSION - 1,
            });
            known.update_plan = Some(UpdatePlan::Server(ServerPlan {
                host: "a1.lab.example".to_owned(),
                remote_command: "/opt/yetack/bin/yetack".to_owned(),
                source_dir: None,
                commit: BuildCommit::new("3f9c2e1a7b4d5c6e".to_owned()),
                carried: Default::default(),
                daemon: None,
            }));
            known.daemon_probe = DaemonProbe::Read(ServerInstall {
                system: "Linux x86_64".to_owned(),
                daemon: Some(InstalledDaemon {
                    path: "/opt/yetack/bin/yetack".to_owned(),
                    command: "/opt/yetack/bin/yetack".to_owned(),
                    owner: DaemonOwner::App,
                    version: "yetack 0.0.1".to_owned(),
                }),
            });
            state.machines.insert(a1, known);
            daemon_update::start(&mut state, a1)
        });
        let run = run.expect("the refused server's update starts");

        dom.in_runtime(|| {
            servers.start_update_command(cockpit.state, UpdateCommand::Start(a1, run))
        });

        let update = dom.in_runtime(|| {
            cockpit
                .state
                .peek()
                .machines
                .get(a1)
                .and_then(|known| known.update.clone())
        });
        assert_eq!(update, Some(DaemonUpdate::Waiting(BusyAgents::Refuse)));
    }

    #[test]
    fn a_request_for_a_machine_without_a_task_fails_at_once() {
        let (dom, cockpit) = window();
        let a1 = MachineId::new(1);
        let (servers, _retried) = servers_with(cockpit, local::THIS, mpsc::unbounded_channel().0);
        let mut state = cockpit.state;
        dom.in_runtime(|| {
            let known = MachineState::new(DaemonLabel::ssh("a1".to_owned()));
            state.write().machines.insert(a1, known);
        });
        let interrupt = Outgoing {
            request: Request::AgentInterrupt(cockpit_protocol::AgentParams {
                agent: a1.app_agent(AgentId::new(1)),
            }),
            purpose: Purpose::Action,
            to: a1,
        };

        dom.in_runtime(|| {
            servers.send_or_refuse(cockpit.state, cockpit.drafts, a1, ToDaemon::Send(interrupt));
        });

        let notes = dom.in_runtime(|| cockpit.state.peek().ui.errors.len());
        assert_eq!(notes, 1);
    }

    thread_local! {
        static CLOCK: RefCell<Option<Signal<SystemTime>>> = const { RefCell::new(None) };
        static DAY_RENDERS: Cell<u32> = const { Cell::new(0) };
    }

    /// A clock the test sets, and the day it gives.
    #[component]
    fn Clocked() -> Element {
        let now = use_signal(|| UNIX_EPOCH + Duration::from_secs(1_794_480_000));
        use_today(now);
        CLOCK.with(|slot| slot.replace(Some(now)));
        rsx! {
            Day {}
        }
    }

    /// Reads the day, and counts its renders.
    #[component]
    fn Day() -> Element {
        let Today(today) = use_context::<Today>();
        let _today = today();
        DAY_RENDERS.with(|renders| renders.set(renders.get() + 1));
        rsx! {}
    }

    #[test]
    fn a_tick_of_the_clock_renders_what_shows_the_day_only_when_the_day_changes() {
        let mut dom = VirtualDom::new(Clocked);
        dom.rebuild_in_place();
        let mut now = CLOCK
            .with(|slot| *slot.borrow())
            .expect("the component provides the clock");
        let renders = || DAY_RENDERS.with(Cell::get);
        let opened = renders();

        dom.in_runtime(|| now.with_mut(|now| *now += Duration::from_secs(1)));
        dom.render_immediate(&mut NoOpMutations);
        let after_a_tick = renders();
        dom.in_runtime(|| now.with_mut(|now| *now += Duration::from_secs(24 * 3600)));
        dom.render_immediate(&mut NoOpMutations);

        assert_eq!(after_a_tick, opened);
        assert_eq!(renders(), opened + 1);
    }

    /// The window shows one dialog at a time, whichever opened last: the desktop's own or the
    /// shared state's.
    #[test]
    fn the_desktops_dialog_and_a_shared_one_take_each_others_place() {
        let mut dom = VirtualDom::new(Window);
        dom.rebuild_in_place();
        let cockpit = COCKPIT
            .with(|slot| *slot.borrow())
            .expect("the window provides the cockpit");
        let dialogs = || {
            dom.in_runtime(|| {
                (
                    cockpit.state.peek().ui.dialog.clone(),
                    cockpit.desktop.peek().dialog,
                )
            })
        };

        dom.in_runtime(|| cockpit.update_with_drafts(actions::toggle_switcher));
        dom.in_runtime(|| cockpit.change_desktop(app_update::open_card));
        let desktop_over_shared = dialogs();
        dom.in_runtime(|| cockpit.update_with_drafts(actions::toggle_switcher));
        let shared_over_desktop = dialogs();
        dom.in_runtime(|| cockpit.update_with_drafts(actions::toggle_switcher));

        assert_eq!(desktop_over_shared, (None, Some(DesktopDialog::AppUpdate)));
        assert_eq!(shared_over_desktop, (Some(Dialog::Switcher), None));
        assert_eq!(dialogs(), (None, None), "the desktop's does not come back");
    }

    /// The confirmation before an update is a shared dialog, and the question of where agents run
    /// is the desktop's: either closes the same way.
    #[test]
    fn close_dialog_closes_the_dialog_the_window_shows() {
        let mut dom = VirtualDom::new(Window);
        dom.rebuild_in_place();
        let cockpit = COCKPIT
            .with(|slot| *slot.borrow())
            .expect("the window provides the cockpit");
        let open = || {
            dom.in_runtime(|| {
                cockpit.state.peek().ui.dialog.is_some() || cockpit.desktop.peek().dialog.is_some()
            })
        };

        dom.in_runtime(|| {
            cockpit.change_desktop(|desktop| desktop.dialog = Some(DesktopDialog::NoDaemon));
            cockpit.close_dialog();
        });
        let after_the_desktops = open();
        dom.in_runtime(|| {
            cockpit.update(|state| state.ui.dialog = Some(Dialog::Switcher));
            cockpit.close_dialog();
        });

        assert!(!after_the_desktops);
        assert!(!open());
    }

    #[test]
    fn the_line_about_a_refused_start_goes_once_its_section_leaves_the_screen() {
        let mut dom = VirtualDom::new(Window);
        dom.rebuild_in_place();
        let cockpit = COCKPIT
            .with(|slot| *slot.borrow())
            .expect("the window provides the cockpit");
        let refused = || {
            cockpit.change_desktop(|desktop| {
                desktop.local.start_error = Some("Not saved".to_owned());
            });
        };
        let shown = || cockpit.desktop.peek().local.start_error.is_some();

        let (kept, other_tab, general_again, closed) = dom.in_runtime(|| {
            cockpit.update(settings::open);
            refused();
            cockpit.update(|state| state.ui.popover = None);
            let kept = shown();
            cockpit.update(|state| settings::show_tab(state, SettingsTab::Keyboard));
            let other_tab = shown();
            cockpit.update(|state| {
                settings::open(state);
                settings::show_tab(state, SettingsTab::General);
            });
            refused();
            let general_again = shown();
            cockpit.update(|state| pages::close(state, PageKey::Settings));
            (kept, other_tab, general_again, shown())
        });

        assert!(kept, "another change of the state leaves it");
        assert!(!other_tab);
        assert!(general_again, "the section shows it again");
        assert!(!closed, "the page closed");
    }

    #[test]
    fn typing_does_not_render_the_transcript_again() {
        let mut dom = VirtualDom::new(Window);
        dom.rebuild_in_place();
        let cockpit = COCKPIT
            .with(|slot| *slot.borrow())
            .expect("the window provides the cockpit");
        let renders = || TRANSCRIPT_RENDERS.with(Cell::get);
        let agent = AgentId::new(1);

        for text in ["R", "Ru", "Run the tests"] {
            dom.in_runtime(|| {
                cockpit.type_in_composer(agent, text.to_owned(), Utf16Offset::end_of(text))
            });
            dom.render_immediate(&mut NoOpMutations);
        }
        dom.in_runtime(|| {
            cockpit.change_with_drafts(|state, drafts| {
                actions::start_rename(state, drafts, agent);
                Vec::new()
            });
        });
        dom.render_immediate(&mut NoOpMutations);
        let after_opening_the_title = renders();
        for text in ["C", "Ca", "Cart total"] {
            dom.in_runtime(|| cockpit.type_title(text.to_owned()));
            dom.render_immediate(&mut NoOpMutations);
        }
        let after_typing = renders();
        // F2 moves the field to the agent's sidebar row, where typing changes the drafts alone too.
        dom.in_runtime(|| {
            cockpit.change_with_drafts(|state, drafts| {
                actions::rename_key(state, drafts);
                Vec::new()
            });
        });
        dom.render_immediate(&mut NoOpMutations);
        let after_moving_the_title = renders();
        for text in ["Cart total!", "Cart totals"] {
            dom.in_runtime(|| cockpit.type_title(text.to_owned()));
            dom.render_immediate(&mut NoOpMutations);
        }
        let after_typing_in_the_row = renders();
        // The dialogs' fields, through the calls their components make.
        dom.in_runtime(|| cockpit.update_with_drafts(actions::open_new_agent));
        dom.render_immediate(&mut NoOpMutations);
        let after_opening_the_dialog = renders();
        for text in ["/work/c", "/work/calc"] {
            dom.in_runtime(|| {
                cockpit.with_drafts(|_, drafts| {
                    drafts.folder_mut(FieldOwner::NewAgent).text = text.to_owned();
                });
                cockpit.with_drafts(|_, drafts| drafts.new_agent.prompt.text = text.to_owned());
                cockpit.with_drafts(|_, drafts| {
                    actions::session_query(drafts, text.to_owned(), Instant::now());
                });
                cockpit.with_drafts(|state, drafts| {
                    actions::session_move(state, drafts, Direction::Down);
                });
            });
            dom.render_immediate(&mut NoOpMutations);
        }
        dom.in_runtime(|| cockpit.update_with_drafts(actions::toggle_switcher));
        dom.render_immediate(&mut NoOpMutations);
        let after_opening_the_switcher = renders();
        for text in ["a", "ag"] {
            dom.in_runtime(|| {
                cockpit.with_drafts(|_, drafts| actions::switcher_query(drafts, text.to_owned()));
                cockpit.with_drafts(|state, drafts| {
                    actions::switcher_move(state, drafts, Direction::Down);
                });
            });
            dom.render_immediate(&mut NoOpMutations);
        }
        let after_typing_in_dialogs = renders();
        dom.in_runtime(|| cockpit.update(|state| state.ui.window_focused = false));
        dom.render_immediate(&mut NoOpMutations);

        // The first render, then only the ones the changes of the state call for: opening the
        // title field, moving it to the row, the new agent page and the switcher, then the
        // focus.
        assert_eq!(
            (
                after_opening_the_title,
                after_typing,
                after_moving_the_title,
                after_typing_in_the_row
            ),
            (2, 2, 3, 3)
        );
        assert_eq!(
            (
                after_opening_the_dialog,
                after_opening_the_switcher,
                after_typing_in_dialogs,
                renders()
            ),
            (4, 5, 5, 6)
        );
        let typed = dom.in_runtime(|| {
            let drafts = cockpit.drafts.peek();
            let draft = drafts.draft(agent).map(|draft| draft.text.clone());
            (draft, drafts.title.clone())
        });
        assert_eq!(
            typed,
            (Some("Run the tests".to_owned()), "Cart totals".to_owned())
        );
        let dialogs = dom.in_runtime(|| {
            let drafts = cockpit.drafts.peek();
            (
                drafts.folder(FieldOwner::NewAgent).to_owned(),
                drafts.new_agent.sessions.query.clone(),
                drafts.switcher.query.clone(),
            )
        });
        assert_eq!(
            dialogs,
            (
                "/work/calc".to_owned(),
                "/work/calc".to_owned(),
                "ag".to_owned()
            )
        );
    }
}
