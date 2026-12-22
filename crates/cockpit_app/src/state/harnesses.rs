//! The programs each machine runs agents in, such as Claude Code: their versions, their updates,
//! and the restart of the idle agents that still run an older version. The Machines page marks a
//! machine with an update, and the machine's own page has a line per program. Also what each
//! program is called and can do.

use std::cmp::Ordering;
use std::collections::BTreeSet;

use cockpit_protocol::{
    AgentId, AgentParams, AgentStatus, AgentSummary, Capability, HarnessInfo, HarnessInstall,
    HarnessKind, HarnessParams, HarnessUpdate, HarnessVersion, MachineHarness, PermissionMode,
    Request,
};

use super::app_state::{AppState, MachineState};
use super::claude_code_version::TESTED_VERSION;
use super::requests::{Outgoing, Purpose};
use crate::machine::MachineId;
use crate::{format, version_order};

const CLAUDE_LOGO: &str = include_str!("harnesses_claude_code_logo.svgpath");
const CODEX_LOGO: &str = include_str!("harnesses_codex_logo.svgpath");

/// The newest version each program's maker published, as the app's daily check found it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PublishedVersions {
    pub claude_code: Option<HarnessVersion>,
}

impl PublishedVersions {
    fn of(&self, harness: HarnessKind) -> Option<&HarnessVersion> {
        match harness {
            HarnessKind::ClaudeCode => self.claude_code.as_ref(),
            HarnessKind::Codex => None,
        }
    }
}

/// What the app holds of one machine's programs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledHarnesses {
    listing: HarnessListing,
    /// `machine.harnesses` goes with the next requests. What it gave last stays on screen.
    wanted: bool,
    asking: bool,
    /// Why the daemon did not start the update asked for last.
    refused_update: Option<String>,
    restarts: Restarts,
}

impl Default for InstalledHarnesses {
    fn default() -> Self {
        Self {
            listing: HarnessListing::Unknown,
            wanted: true,
            asking: false,
            refused_update: None,
            restarts: Restarts::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum HarnessListing {
    Unknown,
    Listed(Vec<MachineHarness>),
    /// The daemon answered `unknown method`: it predates the programs' versions.
    OlderDaemon,
    Failed(String),
}

/// The restarts of a machine's idle agents.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Restarts {
    under_way: BTreeSet<AgentId>,
    /// The agents of the same click that the daemon did not restart, and why, until a note says so.
    refused: Vec<(AgentId, String)>,
    /// The agents it did not restart. They no longer count as idle until the page opens again:
    /// another try would end the same way.
    kept: BTreeSet<AgentId>,
}

/// What `machine.harnesses` gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListAnswer {
    Listed(Vec<MachineHarness>),
    OlderDaemon,
    /// The connection dropped: the next one asks again.
    Lost,
    Failed(String),
}

/// The machine connected: its programs may have changed while the app was away, and the daemon
/// went on with the restarts asked for.
pub(super) fn connected(state: &mut AppState, machine: MachineId) {
    if let Some(known) = state.machines.get_mut(machine) {
        let harnesses = &mut known.installed_harnesses;
        harnesses.wanted = true;
        harnesses.asking = false;
        harnesses.refused_update = None;
        harnesses.restarts = Restarts::default();
    }
}

/// The Machines page shows: something else may have updated a program since the last answer.
pub(super) fn ask_again(state: &mut AppState) {
    for (_, known) in state.machines.all_mut() {
        known.installed_harnesses.wanted = true;
        known.installed_harnesses.restarts.kept.clear();
    }
}

/// `machine.harnesses` to each connected machine whose answer is wanted.
pub(super) fn needed_requests(state: &mut AppState) -> Vec<Outgoing> {
    if !state.ui.shown.harnesses {
        return Vec::new();
    }
    let mut requests = Vec::new();
    for (machine, known) in state.machines.all_mut() {
        let connected = known.is_connected();
        let harnesses = &mut known.installed_harnesses;
        if connected && harnesses.wanted && !harnesses.asking {
            harnesses.wanted = false;
            harnesses.asking = true;
            requests.push(Outgoing {
                request: Request::MachineHarnesses,
                purpose: Purpose::Harnesses,
                to: machine,
            });
        }
    }
    requests
}

pub(super) fn listed(state: &mut AppState, machine: MachineId, answer: ListAnswer) {
    let Some(known) = state.machines.get_mut(machine) else {
        return;
    };
    let harnesses = &mut known.installed_harnesses;
    harnesses.asking = false;
    harnesses.listing = match answer {
        ListAnswer::Listed(listed) => HarnessListing::Listed(listed),
        ListAnswer::OlderDaemon => HarnessListing::OlderDaemon,
        ListAnswer::Lost => {
            harnesses.wanted = true;
            return;
        }
        ListAnswer::Failed(message) => HarnessListing::Failed(message),
    };
}

/// `HarnessesChanged` from the machine's daemon.
pub fn changed(state: &mut AppState, machine: MachineId, listed: Vec<MachineHarness>) {
    if let Some(known) = state.machines.get_mut(machine) {
        let harnesses = &mut known.installed_harnesses;
        harnesses.refused_update = None;
        harnesses.listing = HarnessListing::Listed(listed);
        // An answer on its way may be older than this message.
        harnesses.wanted |= harnesses.asking;
    }
}

/// The program's Update button. It shows as running at once.
pub fn update(state: &mut AppState, machine: MachineId, harness: HarnessKind) -> Vec<Outgoing> {
    let Some(known) = state.machines.get_mut(machine) else {
        return Vec::new();
    };
    let HarnessListing::Listed(listed) = &mut known.installed_harnesses.listing else {
        return Vec::new();
    };
    let Some(shown) = listed.iter_mut().find(|shown| shown.kind == harness) else {
        return Vec::new();
    };
    if shown.update == HarnessUpdate::Running {
        return Vec::new();
    }
    shown.update = HarnessUpdate::Running;
    known.installed_harnesses.refused_update = None;
    vec![Outgoing {
        request: Request::MachineUpdateHarness(HarnessParams { harness }),
        purpose: Purpose::HarnessUpdate,
        to: machine,
    }]
}

/// The daemon did not start the update, or the connection dropped before it said so: what runs
/// there is asked again.
pub(super) fn update_refused(state: &mut AppState, machine: MachineId, reason: Option<String>) {
    if let Some(known) = state.machines.get_mut(machine) {
        known.installed_harnesses.wanted = true;
        known.installed_harnesses.refused_update = reason;
        if let HarnessListing::Listed(listed) = &mut known.installed_harnesses.listing {
            for shown in listed {
                if shown.update == HarnessUpdate::Running {
                    shown.update = HarnessUpdate::NotRun;
                }
            }
        }
    }
}

/// The agents of `machine` that run in `harness`.
fn agents_on(
    state: &AppState,
    machine: MachineId,
    harness: HarnessKind,
) -> impl Iterator<Item = &AgentSummary> {
    state
        .agents
        .values()
        .map(|entry| &entry.summary)
        .filter(move |summary| MachineId::of(summary.id) == machine && summary.harness == harness)
}

/// The agents of `harness` whose process runs a version older than `installed`.
fn behind<'state>(
    state: &'state AppState,
    machine: MachineId,
    harness: HarnessKind,
    installed: &HarnessVersion,
) -> Vec<&'state AgentSummary> {
    agents_on(state, machine, harness)
        .filter(|summary| summary.status != AgentStatus::Exited)
        .filter(|summary| {
            summary
                .harness_version
                .as_ref()
                .is_some_and(|runs| is_newer(installed, runs.as_str()))
        })
        .collect()
}

fn is_newer(version: &HarnessVersion, than: &str) -> bool {
    version_order::compare(version.as_str(), than) == Some(Ordering::Greater)
}

/// "Restart 6 idle": the idle agents that run an older version start again on the installed one.
pub fn restart_idle(state: &mut AppState, machine: MachineId) -> Vec<Outgoing> {
    let Some(known) = state.machines.get(machine) else {
        return Vec::new();
    };
    let agents: Vec<AgentId> = known
        .installed_harnesses
        .installed()
        .map(|(harness, installed)| restartable(known, &behind(state, machine, harness, installed)))
        .unwrap_or_default();
    if let Some(known) = state.machines.get_mut(machine) {
        known.installed_harnesses.restarts.under_way.extend(&agents);
    }
    agents
        .into_iter()
        .map(|agent| Outgoing {
            request: Request::AgentRestart(AgentParams { agent }),
            purpose: Purpose::Restart { agent },
            to: machine,
        })
        .collect()
}

/// The agents of `behind` that a restart cuts nothing short for.
fn restartable(known: &MachineState, behind: &[&AgentSummary]) -> Vec<AgentId> {
    let restarts = &known.installed_harnesses.restarts;
    behind
        .iter()
        .filter(|summary| summary.can_restart())
        .map(|summary| summary.id)
        .filter(|agent| !restarts.under_way.contains(agent) && !restarts.kept.contains(agent))
        .collect()
}

/// The answer to `agent.restart`, `refusal` saying why the agent runs on as it was. Once every
/// restart answered, a note names those refused.
pub(super) fn restarted(
    state: &mut AppState,
    machine: MachineId,
    agent: AgentId,
    refusal: Option<String>,
) {
    let Some(known) = state.machines.get_mut(machine) else {
        return;
    };
    let restarts = &mut known.installed_harnesses.restarts;
    if !restarts.under_way.remove(&agent) {
        return;
    }
    if let Some(reason) = refusal {
        restarts.kept.insert(agent);
        restarts.refused.push((agent, reason));
    }
    if !restarts.under_way.is_empty() {
        return;
    }
    let refused = std::mem::take(&mut restarts.refused);
    let title = |agent: &AgentId| {
        state
            .agents
            .get(agent)
            .map_or("An agent".to_owned(), |entry| {
                format!("\"{}\"", entry.summary.title)
            })
    };
    let note = match refused.as_slice() {
        [(agent, reason)] => format!("{} did not restart: {reason}.", title(agent)),
        [(first, reason), ..] => format!(
            "{} agents did not restart. {}: {reason}.",
            refused.len(),
            title(first)
        ),
        [] => return,
    };
    state.ui.report(note);
}

impl InstalledHarnesses {
    /// The programs as the daemon gave them last.
    pub fn listed(&self) -> Option<&[MachineHarness]> {
        match &self.listing {
            HarnessListing::Listed(listed) => Some(listed),
            HarnessListing::Unknown | HarnessListing::OlderDaemon | HarnessListing::Failed(_) => {
                None
            }
        }
    }

    fn installed(&self) -> Option<(HarnessKind, &HarnessVersion)> {
        let first = self.listed()?.first()?;
        Some((first.kind, first.install.version()?))
    }
}

/// What the machine's daemon lists of `harness`, `None` when it lists no such program.
fn info(state: &AppState, machine: MachineId, harness: HarnessKind) -> Option<&HarnessInfo> {
    let known = state.machines.get(machine)?;
    known.harnesses.iter().find(|info| info.kind == harness)
}

/// Whether the machine's daemon lists `harness` with `capability`.
pub(super) fn offers(
    state: &AppState,
    machine: MachineId,
    harness: HarnessKind,
    capability: Capability,
) -> bool {
    info(state, machine, harness).is_some_and(|info| info.offers(capability))
}

/// Whether the machine's daemon lists `harness` without `capability`.
pub(super) fn lacks(
    state: &AppState,
    machine: MachineId,
    harness: HarnessKind,
    capability: Capability,
) -> bool {
    info(state, machine, harness).is_some_and(|info| !info.offers(capability))
}

/// The program `agent` runs in: Claude Code for an agent the app does not know.
pub fn of_agent(state: &AppState, agent: AgentId) -> HarnessKind {
    state
        .agents
        .get(&agent)
        .map_or_else(HarnessKind::default, |entry| entry.summary.harness)
}

/// Whether the program `agent` runs in lacks `capability`, as its machine's daemon says: what
/// needs it does not show.
pub fn agent_lacks(state: &AppState, agent: AgentId, capability: Capability) -> bool {
    state.agents.get(&agent).is_some_and(|entry| {
        lacks(
            state,
            MachineId::of(agent),
            entry.summary.harness,
            capability,
        )
    })
}

/// `mode` for an agent of `harness`. Codex lacks two of the modes: it asks first in their place,
/// which gives it no right the user did not choose.
pub(super) fn accepted_mode(
    harness: HarnessKind,
    mode: Option<PermissionMode>,
) -> Option<PermissionMode> {
    match (harness, mode) {
        (HarnessKind::Codex, Some(PermissionMode::Plan | PermissionMode::DontAsk)) => {
            Some(PermissionMode::Default)
        }
        (HarnessKind::ClaudeCode | HarnessKind::Codex, mode) => mode,
    }
}

/// A program as the interface names it.
pub fn name(harness: HarnessKind) -> &'static str {
    match harness {
        HarnessKind::ClaudeCode => "Claude Code",
        HarnessKind::Codex => "Codex",
    }
}

/// Who speaks in the chat of an agent of `harness`: "Claude asks to run a command".
pub fn speaker(harness: HarnessKind) -> &'static str {
    match harness {
        HarnessKind::ClaudeCode => "Claude",
        HarnessKind::Codex => "Codex",
    }
}

/// The program's process, as the interface names it.
pub fn process(harness: HarnessKind) -> &'static str {
    match harness {
        HarnessKind::ClaudeCode => "claude",
        HarnessKind::Codex => "codex",
    }
}

/// Whether the program tells when its prompt cache expires, which the composer counts down to.
pub fn has_cache_timer(harness: HarnessKind) -> bool {
    match harness {
        HarnessKind::ClaudeCode => true,
        HarnessKind::Codex => false,
    }
}

/// When a busy agent of `harness` reads a message sent to it: "Claude reads it at its next step".
/// Codex takes the message into its turn even while a command runs.
pub fn read_moment(harness: HarnessKind) -> &'static str {
    match harness {
        HarnessKind::ClaudeCode => "at its next step",
        HarnessKind::Codex => "at once",
    }
}

/// The program's logo, as the path of a drawing 24 by 24, from Lobe Icons (MIT license,
/// copyright 2023 LobeHub).
pub fn logo_path(harness: HarnessKind) -> &'static str {
    match harness {
        HarnessKind::ClaudeCode => CLAUDE_LOGO,
        HarnessKind::Codex => CODEX_LOGO,
    }
}

/// The version an update of `harness` would install, when the app knows of a newer one.
fn newer<'state>(
    state: &'state AppState,
    harness: &MachineHarness,
) -> Option<&'state HarnessVersion> {
    let installed = harness.install.version()?;
    state
        .published
        .of(harness.kind)
        .filter(|published| is_newer(published, installed.as_str()))
}

/// What a machine's row in the list says of its programs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HarnessNote {
    /// "Updating Claude Code…".
    Updating(String),
    /// "Claude Code update failed".
    Failed(String),
}

pub fn list_note(known: &MachineState) -> Option<HarnessNote> {
    known
        .installed_harnesses
        .listed()?
        .iter()
        .find_map(|harness| {
            let name = name(harness.kind);
            match harness.update {
                HarnessUpdate::Running => Some(HarnessNote::Updating(format!("Updating {name}…"))),
                HarnessUpdate::Failed { .. } => {
                    Some(HarnessNote::Failed(format!("{name} update failed")))
                }
                HarnessUpdate::NotRun
                | HarnessUpdate::Updated
                | HarnessUpdate::Unchanged { .. } => None,
            }
        })
}

/// "Claude Code 2.1.354 is available", for the mark on a machine's row. A program whose update
/// ran and found nothing newer shows no mark: it follows another channel, or something else
/// installs it, and each new version would mark it for good.
pub fn available(state: &AppState, known: &MachineState) -> Option<String> {
    let texts: Vec<String> = known
        .installed_harnesses
        .listed()?
        .iter()
        .filter(|harness| {
            matches!(
                harness.update,
                HarnessUpdate::NotRun | HarnessUpdate::Updated
            )
        })
        .filter_map(|harness| {
            let version = newer(state, harness)?;
            Some(format!("{} {version} is available", name(harness.kind)))
        })
        .collect();
    (!texts.is_empty()).then(|| texts.join(". "))
}

/// The programs of a machine's page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HarnessLines {
    Lines(Vec<HarnessLine>),
    /// Why the page has none, in place of the lines.
    Missing(String),
}

/// A program's line in its machine's page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessLine {
    pub kind: HarnessKind,
    pub version: Option<String>,
    /// The version Update installs.
    pub newer: Option<String>,
    /// The tooltip of "untested", for a version newer than this release was tested with.
    pub untested: Option<String>,
    pub state: LineState,
    /// "Restart 6 idle".
    pub restart: Option<String>,
    pub button: Option<&'static str>,
    pub under: Option<UnderLine>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineState {
    Text(String),
    /// With a spinner.
    Busy(String),
    Failed(&'static str),
}

/// What shows under a program's line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnderLine {
    Error(String),
    /// What an update that installed nothing wrote.
    Output(String),
}

pub fn lines(state: &AppState, machine: MachineId) -> HarnessLines {
    let Some(known) = state.machines.get(machine) else {
        return HarnessLines::Lines(Vec::new());
    };
    match &known.installed_harnesses.listing {
        HarnessListing::Listed(listed) => HarnessLines::Lines(
            listed
                .iter()
                .map(|harness| line(state, machine, known, harness))
                .collect(),
        ),
        _ if !known.is_connected() => {
            HarnessLines::Missing("Shows once the machine answers.".to_owned())
        }
        HarnessListing::Unknown => HarnessLines::Missing("Reading their versions…".to_owned()),
        HarnessListing::OlderDaemon => HarnessLines::Missing(
            "This machine's daemon is older than the app: update it to see them here.".to_owned(),
        ),
        HarnessListing::Failed(message) => HarnessLines::Missing(message.clone()),
    }
}

fn line(
    state: &AppState,
    machine: MachineId,
    known: &MachineState,
    harness: &MachineHarness,
) -> HarnessLine {
    let connected = known.is_connected();
    let blank = HarnessLine {
        kind: harness.kind,
        version: harness.install.version().map(ToString::to_string),
        newer: None,
        untested: None,
        state: LineState::Text(String::new()),
        restart: None,
        button: None,
        under: None,
    };
    let version = match &harness.install {
        HarnessInstall::Installed { version } => version,
        HarnessInstall::Unknown { error } => {
            return HarnessLine {
                state: LineState::Failed("Version unknown"),
                under: Some(UnderLine::Error(error.clone())),
                ..blank
            };
        }
    };
    let newer = newer(state, harness);
    let untested = is_newer(version, TESTED_VERSION).then(|| {
        format!(
            "Yetack {} was tested with {} {TESTED_VERSION}",
            state.app_build.version,
            name(harness.kind)
        )
    });
    let newer_text = newer.map(ToString::to_string);
    if harness.update == HarnessUpdate::Running {
        return HarnessLine {
            untested,
            state: LineState::Busy(newer_text.map_or("Updating…".to_owned(), |version| {
                format!("Updating to {version}…")
            })),
            ..blank
        };
    }
    let failure = match &harness.update {
        HarnessUpdate::Failed { error } => Some(error),
        _ => known.installed_harnesses.refused_update.as_ref(),
    };
    if let Some(error) = failure {
        return HarnessLine {
            newer: newer_text,
            untested,
            state: LineState::Failed("Update failed"),
            button: connected.then_some("Try again"),
            under: Some(UnderLine::Error(error.clone())),
            ..blank
        };
    }
    let behind = behind(state, machine, harness.kind, version);
    let restarting = known.installed_harnesses.restarts.under_way.len();
    let idle = restartable(known, &behind).len();
    let mut text = agents_text(agents_on(state, machine, harness.kind).count(), &behind);
    let kept = matches!(harness.update, HarnessUpdate::Unchanged { .. });
    match (newer, state.published.of(harness.kind)) {
        (Some(_), _) if kept => text.push_str(" · the last update changed nothing"),
        (None, Some(_)) if behind.is_empty() => text.push_str(" · up to date"),
        _ => {}
    }
    // What the update said tells why it left an older version, such as another installer.
    let under = match &harness.update {
        HarnessUpdate::Unchanged { output } if newer.is_some() && !output.is_empty() => {
            Some(UnderLine::Output(output.clone()))
        }
        _ => None,
    };
    // Without the daily check, only the update itself knows whether a newer version is out.
    let may_update = newer.is_some() || state.published.of(harness.kind).is_none();
    HarnessLine {
        newer: newer_text,
        untested,
        state: if restarting > 0 {
            LineState::Busy(format!(
                "Restarting {}…",
                format::count(restarting, "agent", "agents")
            ))
        } else {
            LineState::Text(text)
        },
        restart: (connected && restarting == 0 && idle > 0).then(|| format!("Restart {idle} idle")),
        button: (connected && may_update).then_some("Update"),
        under,
        ..blank
    }
}

/// "5 agents", "9 agents still on 2.1.330", or "9 agents, 3 still on 2.1.330".
fn agents_text(all: usize, behind: &[&AgentSummary]) -> String {
    let agents = if all == 0 {
        "No agent".to_owned()
    } else {
        format::count(all, "agent", "agents")
    };
    let versions: BTreeSet<&str> = behind
        .iter()
        .filter_map(|summary| summary.harness_version.as_ref())
        .map(HarnessVersion::as_str)
        .collect();
    let on = match versions.iter().collect::<Vec<_>>().as_slice() {
        [] => return agents,
        [version] => (*version).to_string(),
        _ => "older versions".to_owned(),
    };
    if behind.len() == all {
        format!("{agents} still on {on}")
    } else {
        format!("{agents}, {} still on {on}", behind.len())
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use cockpit_client::SessionUpdate;
    use cockpit_protocol::{Catchup, ErrorBody, ErrorCode, Method};

    use super::*;
    use crate::state::fixtures::{MACHINE, connected_update, state_with, summary, the_machine};
    use crate::state::{Drafts, apply_response, apply_update};

    const OLD: &str = "2.1.330";
    const NEW: &str = "2.1.354";

    fn version(text: &str) -> HarnessVersion {
        HarnessVersion::new(text.to_owned())
    }

    fn claude(installed: &str, update: HarnessUpdate) -> Vec<MachineHarness> {
        vec![MachineHarness {
            kind: HarnessKind::ClaudeCode,
            install: HarnessInstall::Installed {
                version: version(installed),
            },
            update,
        }]
    }

    fn agent(id: u32, status: AgentStatus, runs: &str) -> AgentSummary {
        AgentSummary {
            harness_version: Some(version(runs)),
            ..summary(id, status)
        }
    }

    fn connected_with(agents: Vec<AgentSummary>, listed: Vec<MachineHarness>) -> AppState {
        let mut state = state_with(agents);
        apply_update(
            &mut state,
            &mut Drafts::default(),
            connected_update(Catchup::Replay),
            Instant::now(),
            MACHINE,
        );
        changed(&mut state, MACHINE, listed);
        state.published.claude_code = Some(version(NEW));
        state
    }

    fn line_of(state: &AppState) -> HarnessLine {
        match lines(state, MACHINE) {
            HarnessLines::Lines(mut lines) => lines.remove(0),
            HarnessLines::Missing(why) => panic!("no line: {why}"),
        }
    }

    fn mark(state: &AppState) -> Option<String> {
        available(state, the_machine(state))
    }

    #[test]
    fn a_newer_version_marks_the_machine_and_offers_its_update() {
        let agents = vec![agent(1, AgentStatus::Idle, OLD)];
        let mut state = connected_with(agents, claude(OLD, HarnessUpdate::NotRun));

        let offered = line_of(&state);
        let marked = mark(&state);
        changed(&mut state, MACHINE, claude(NEW, HarnessUpdate::NotRun));
        let current = line_of(&state);

        assert_eq!(marked.as_deref(), Some("Claude Code 2.1.354 is available"));
        assert_eq!(offered.version.as_deref(), Some(OLD));
        assert_eq!(offered.newer.as_deref(), Some(NEW));
        assert_eq!(offered.button, Some("Update"));
        assert_eq!(offered.untested, None);
        assert_eq!(offered.state, LineState::Text("1 agent".to_owned()));
        assert_eq!(mark(&state), None);
        assert_eq!((current.newer, current.button), (None, None));
        assert!(
            current
                .untested
                .is_some_and(|text| text.contains(TESTED_VERSION))
        );
    }

    /// The stable channel, or another installer, leaves an older version for good.
    #[test]
    fn an_update_that_changed_nothing_ends_the_mark_and_says_why() {
        let output = "Claude Code is managed by another installer".to_owned();
        let listed = claude(
            OLD,
            HarnessUpdate::Unchanged {
                output: output.clone(),
            },
        );
        let mut state = connected_with(Vec::new(), listed);

        let line = line_of(&state);
        let marked = mark(&state);
        state.published.claude_code = Some(version(OLD));
        let current = line_of(&state);

        assert_eq!(marked, None);
        assert_eq!(
            line.state,
            LineState::Text("No agent · the last update changed nothing".to_owned())
        );
        assert_eq!(line.under, Some(UnderLine::Output(output)));
        assert_eq!(line.button, Some("Update"));
        assert_eq!(
            (current.state, current.under),
            (LineState::Text("No agent · up to date".to_owned()), None)
        );
    }

    #[test]
    fn without_the_daily_check_the_update_is_always_offered() {
        let mut state = connected_with(Vec::new(), claude(OLD, HarnessUpdate::NotRun));
        state.published.claude_code = None;

        let line = line_of(&state);

        assert_eq!(line.button, Some("Update"));
        assert_eq!(line.state, LineState::Text("No agent".to_owned()));
        assert_eq!(mark(&state), None);
    }

    #[test]
    fn an_update_shows_as_running_at_once_and_a_failure_says_why() {
        let mut state = connected_with(Vec::new(), claude(OLD, HarnessUpdate::NotRun));

        let requests = update(&mut state, MACHINE, HarnessKind::ClaudeCode);
        let again = update(&mut state, MACHINE, HarnessKind::ClaudeCode);
        let running = line_of(&state);
        let note = list_note(the_machine(&state));
        let failed = HarnessUpdate::Failed {
            error: "no network".to_owned(),
        };
        changed(&mut state, MACHINE, claude(OLD, failed));
        let line = line_of(&state);

        assert_eq!(requests.len(), 1);
        assert_eq!(again, []);
        assert_eq!(
            running.state,
            LineState::Busy("Updating to 2.1.354…".to_owned())
        );
        assert_eq!(running.button, None);
        assert_eq!(
            note,
            Some(HarnessNote::Updating("Updating Claude Code…".to_owned()))
        );
        assert_eq!(line.state, LineState::Failed("Update failed"));
        assert_eq!(line.button, Some("Try again"));
        assert_eq!(line.under, Some(UnderLine::Error("no network".to_owned())));
        assert_eq!(
            list_note(the_machine(&state)),
            Some(HarnessNote::Failed("Claude Code update failed".to_owned()))
        );
    }

    #[test]
    fn a_refused_update_shows_its_reason_and_asks_what_runs() {
        let mut state = connected_with(Vec::new(), claude(OLD, HarnessUpdate::NotRun));
        update(&mut state, MACHINE, HarnessKind::ClaudeCode);
        needed_requests(&mut state);
        listed(&mut state, MACHINE, ListAnswer::Lost);
        needed_requests(&mut state);
        let refusal = ErrorBody::new(ErrorCode::HarnessFailed, "cannot run claude".to_owned());

        apply_response(
            &mut state,
            &mut Drafts::default(),
            Method::MachineUpdateHarness,
            Purpose::HarnessUpdate,
            Err(cockpit_client::RequestError::Failed(refusal)),
            MACHINE,
        );

        let line = line_of(&state);
        assert_eq!(line.state, LineState::Failed("Update failed"));
        assert!(
            matches!(line.under, Some(UnderLine::Error(error)) if error.contains("cannot run claude"))
        );
        assert!(the_machine(&state).installed_harnesses.wanted);
    }

    /// The agents of an updated machine: 1 and 2 idle on the old version, 3 at work on it, 4 idle
    /// with a background task, 5 waiting for you, 6 exited, and 7 idle on the new one.
    fn updated_machine() -> AppState {
        let mut background = agent(4, AgentStatus::Idle, OLD);
        background.background_running = 1;
        let agents = vec![
            agent(1, AgentStatus::Idle, OLD),
            agent(2, AgentStatus::Idle, OLD),
            agent(3, AgentStatus::Working, OLD),
            background,
            agent(5, AgentStatus::NeedsYou, OLD),
            agent(6, AgentStatus::Exited, OLD),
            agent(7, AgentStatus::Idle, NEW),
        ];
        connected_with(agents, claude(NEW, HarnessUpdate::Updated))
    }

    /// Codex numbers its versions its own way, all below Claude Code's.
    #[test]
    fn claude_codes_line_leaves_out_the_agents_of_codex() {
        let codex = AgentSummary {
            harness: HarnessKind::Codex,
            ..agent(1, AgentStatus::Idle, "0.9.1")
        };
        let agents = vec![codex, agent(2, AgentStatus::Idle, NEW)];
        let mut state = connected_with(agents, claude(NEW, HarnessUpdate::Updated));

        let line = line_of(&state);
        let restarted = restart_idle(&mut state, MACHINE);

        assert_eq!(
            line.state,
            LineState::Text("1 agent · up to date".to_owned())
        );
        assert_eq!(line.restart, None);
        assert_eq!(restarted, []);
    }

    #[test]
    fn only_idle_agents_on_an_older_version_restart() {
        let mut state = updated_machine();

        let before = line_of(&state);
        let requests: Vec<Request> = restart_idle(&mut state, MACHINE)
            .into_iter()
            .map(|outgoing| outgoing.request)
            .collect();
        let during = line_of(&state);
        let again = restart_idle(&mut state, MACHINE);

        assert_eq!(
            before.state,
            LineState::Text("7 agents, 5 still on 2.1.330".to_owned())
        );
        assert_eq!(before.restart.as_deref(), Some("Restart 2 idle"));
        let restart = |id| {
            Request::AgentRestart(AgentParams {
                agent: AgentId::new(id),
            })
        };
        assert_eq!(requests, [restart(1), restart(2)]);
        assert_eq!(
            during.state,
            LineState::Busy("Restarting 2 agents…".to_owned())
        );
        assert_eq!(during.restart, None);
        assert_eq!(again, []);
    }

    #[test]
    fn a_refused_restart_is_told_once_and_no_longer_counts_as_idle() {
        let mut state = updated_machine();
        restart_idle(&mut state, MACHINE);

        restarted(
            &mut state,
            MACHINE,
            AgentId::new(1),
            Some("it may hold a scheduled job".to_owned()),
        );
        let early = state.ui.errors.len();
        restarted(&mut state, MACHINE, AgentId::new(2), None);

        let restart_left = line_of(&state).restart;
        let second = restart_idle(&mut state, MACHINE).len();
        restarted(&mut state, MACHINE, AgentId::new(2), None);

        assert_eq!(early, 0, "the note waits for every answer");
        let notes: Vec<&str> = state
            .ui
            .errors
            .iter()
            .map(|note| note.text.as_str())
            .collect();
        assert!(
            matches!(notes.as_slice(), [note] if note.contains("did not restart: it may hold a scheduled job.")),
            "{notes:?}"
        );
        assert_eq!(restart_left.as_deref(), Some("Restart 1 idle"));
        assert_eq!(second, 1);
    }

    #[test]
    fn an_older_daemon_says_what_to_do_and_is_not_asked_twice() {
        let mut state = connected_with(Vec::new(), Vec::new());
        needed_requests(&mut state);
        let unknown = ErrorBody::new(
            ErrorCode::InvalidRequest,
            Method::unknown_message(Method::MachineHarnesses.as_str()),
        );

        apply_response(
            &mut state,
            &mut Drafts::default(),
            Method::MachineHarnesses,
            Purpose::Harnesses,
            Err(cockpit_client::RequestError::Failed(unknown)),
            MACHINE,
        );

        assert!(
            matches!(lines(&state, MACHINE), HarnessLines::Missing(why) if why.contains("update it"))
        );
        assert_eq!(mark(&state), None);
        assert_eq!(list_note(the_machine(&state)), None);
        assert_eq!(needed_requests(&mut state), []);
    }

    /// The answer and the message come over separate queues: the answer may be the older one.
    #[test]
    fn an_answer_that_crosses_a_message_is_asked_again() {
        let mut state = connected_with(Vec::new(), claude(OLD, HarnessUpdate::Running));
        needed_requests(&mut state);

        changed(&mut state, MACHINE, claude(NEW, HarnessUpdate::Updated));
        let before = ListAnswer::Listed(claude(OLD, HarnessUpdate::Running));
        listed(&mut state, MACHINE, before);

        assert_eq!(needed_requests(&mut state).len(), 1);
    }

    #[test]
    fn an_agent_closed_while_it_restarts_is_no_refusal() {
        let mut state = updated_machine();
        restart_idle(&mut state, MACHINE);

        for agent in [1, 2] {
            let gone = ErrorBody::new(ErrorCode::NotFound, "no agent".to_owned());
            apply_response(
                &mut state,
                &mut Drafts::default(),
                Method::AgentRestart,
                Purpose::Restart {
                    agent: AgentId::new(agent),
                },
                Err(cockpit_client::RequestError::Failed(gone)),
                MACHINE,
            );
        }

        assert!(state.ui.errors.is_empty());
    }

    #[test]
    fn a_message_of_the_daemon_replaces_the_versions() {
        let mut state = connected_with(Vec::new(), claude(OLD, HarnessUpdate::Running));

        apply_update(
            &mut state,
            &mut Drafts::default(),
            SessionUpdate::HarnessesChanged(claude(NEW, HarnessUpdate::Updated)),
            Instant::now(),
            MACHINE,
        );

        assert_eq!(line_of(&state).version.as_deref(), Some(NEW));
    }
}
