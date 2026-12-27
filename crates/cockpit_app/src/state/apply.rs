//! How the daemon's events and the connection's changes update the state. Pure: the caller shows
//! the returned alerts.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::time::{Duration, Instant};

use cockpit_client::{SessionError, SessionUpdate, Welcome};
use cockpit_protocol::{
    AgentId, AgentStatus, AgentSummary, AnswerState, Catchup, Event, EventRecord, ItemBody,
    PendingId, ProfileId, SignInWait, Snapshot, TranscriptItem,
};

use super::app_state::{AgentEntry, AppState, Arrival, ConnectionState, HeldFinish, LastError};
use super::drafts::Drafts;
use super::profiles::{self, SignIns};
use super::sending::Sending;
use super::transcript::Transcript;
use super::{
    actions, claude_command, code_sign_in, daemon_start, daemon_update, details_updates,
    file_reread, file_tree, git, grouping, harnesses, machine_sources, model_servers,
    move_progress, notification_levels, pages, past_sessions, profile_usage, project_menu,
    projects, resume, saved_files, sending, speech_hints, tasks, terminal_menu, terminals,
};
use crate::machine::MachineId;

/// How long the app waits to announce that an idle agent's last background task ended. Claude
/// Code usually starts a turn to read the task's result, and that turn's end is the finish.
const FINISH_HOLD: Duration = Duration::from_secs(10);

/// A desktop notification to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alert {
    pub agent: AgentId,
    pub kind: AlertKind,
    pub title: String,
    pub body: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertKind {
    NeedsYou,
    Finished,
}

/// Applies an update from `machine`'s daemon, whose agent ids are already the app's.
pub fn apply_update(
    state: &mut AppState,
    drafts: &mut Drafts,
    update: SessionUpdate,
    now: Instant,
    machine: MachineId,
) -> Vec<Alert> {
    let alerts = apply_session_update(state, drafts, update, now, machine);
    // An agent may have changed project: its folder moved, or its repository arrived.
    project_menu::prune(state);
    alerts
}

fn apply_session_update(
    state: &mut AppState,
    drafts: &mut Drafts,
    update: SessionUpdate,
    now: Instant,
    machine: MachineId,
) -> Vec<Alert> {
    let Some(known) = state.machines.get_mut(machine) else {
        return Vec::new();
    };
    match update {
        SessionUpdate::Connecting { attempt } => {
            // The task that runs the session marked its first attempt already: what comes here
            // follows a failure, or that first mark.
            known.connecting(attempt, LastError::Keep);
            known.caught_up = false;
            Vec::new()
        }
        SessionUpdate::Connected(Welcome {
            daemon_version,
            daemon_commit,
            catchup,
            replayed_through,
            agent_tools,
            agent_session: _,
            claude_command,
            home,
            daemon_id,
            harnesses,
        }) => {
            known.connection = ConnectionState::Connected;
            known.retry_error = None;
            known.agent_tools = agent_tools;
            known.daemon_id = Some(daemon_id);
            known.harnesses = harnesses;
            known.claude_command = claude_command;
            known.home = home;
            known.daemon_version = Some(daemon_version);
            known.daemon_commit = daemon_commit;
            known.replayed_through = match catchup {
                Catchup::Replay => replayed_through,
                Catchup::Snapshot(_) => None,
            };
            known.caught_up = match known.replayed_through {
                Some(through) => known.last_event.is_some_and(|last| last >= through),
                None => true,
            };
            // The daemon may have been updated.
            known.folders_unknown = false;
            known.claude_defaults.forget();
            known.models.forget();
            known.code_sign_ins.forget();
            daemon_start::connected(known);
            daemon_update::connected(state, machine);
            apply_catchup(state, drafts, catchup, machine);
            terminals::connected(state, machine);
            git::connected(state, machine);
            speech_hints::connected(state, machine);
            file_tree::connected(state, machine);
            tasks::connected(state, machine);
            model_servers::connected(state, machine);
            harnesses::connected(state, machine);
            machine_sources::connected(state, machine);
            Vec::new()
        }
        SessionUpdate::Disconnected { error, retry_in } => {
            known.caught_up = false;
            known.connection = ConnectionState::Disconnected {
                error: error_chain(&error),
                retry_at: Some(now.checked_add(retry_in).unwrap_or(now)),
            };
            Vec::new()
        }
        SessionUpdate::Event(record) => {
            let arrival = if known
                .replayed_through
                .is_some_and(|last| record.seq <= last)
            {
                Arrival::Replayed
            } else {
                Arrival::Live
            };
            known.last_event = Some(record.seq);
            if known
                .replayed_through
                .is_none_or(|through| record.seq >= through)
            {
                known.caught_up = true;
            }
            note_turn_start(state, &record.event, now);
            hold_finish(state, &record.event, now, arrival);
            let alert = apply(state, drafts, record, machine);
            match arrival {
                Arrival::Live => alert.into_iter().collect(),
                Arrival::Replayed => Vec::new(),
            }
        }
        SessionUpdate::Terminal(update) => {
            terminals::apply_update(state, update);
            Vec::new()
        }
        SessionUpdate::MoveProgress(progress) => {
            move_progress::arrived(state, progress);
            Vec::new()
        }
        SessionUpdate::TasksChanged(listed) => {
            tasks::changed(state, machine, listed);
            Vec::new()
        }
        SessionUpdate::ModelServersChanged(servers) => {
            model_servers::changed(state, machine, servers);
            Vec::new()
        }
        SessionUpdate::HarnessesChanged(listed) => {
            harnesses::changed(state, machine, listed);
            Vec::new()
        }
        SessionUpdate::SessionSearch(progress) => {
            past_sessions::progress(state, machine, progress);
            Vec::new()
        }
    }
}

/// Keeps when the app saw the agent's turn start, for a daemon that does not send its own. A
/// turn runs while the agent works or waits for an answer. The daemon sends a queued prompt as a
/// turn ends, so the agent works on without a pause: a turn's end starts the next one, until the
/// agent idles. An agent that waits only for its profile's sign-in runs no turn.
fn note_turn_start(state: &mut AppState, event: &Event, now: Instant) {
    let in_turn = |summary: &AgentSummary| {
        matches!(
            profiles::turn_status(summary),
            AgentStatus::Working | AgentStatus::NeedsYou
        )
    };
    match event {
        Event::AgentUpdated(summary) => {
            let Some(entry) = state.agents.get_mut(&summary.id) else {
                return;
            };
            match (in_turn(&entry.summary), in_turn(summary)) {
                (false, true) => entry.turn_started = Some(now),
                (_, false) => entry.turn_started = None,
                (true, true) => {}
            }
        }
        Event::TranscriptAppended { agent, item } if matches!(item.body, ItemBody::TurnEnd(_)) => {
            if let Some(entry) = state.agents.get_mut(agent)
                && in_turn(&entry.summary)
            {
                entry.turn_started = Some(now);
            }
        }
        _ => {}
    }
}

/// With a snapshot, `machine`'s agents are replaced and what came by request (transcripts,
/// details, file texts) is forgotten, to be asked for again. With a replay, the events that
/// follow catch up.
pub fn apply_catchup(
    state: &mut AppState,
    drafts: &mut Drafts,
    catchup: Catchup,
    machine: MachineId,
) {
    let Catchup::Snapshot(snapshot) = catchup else {
        return;
    };
    let Snapshot {
        agents,
        plan_usage,
        settings,
        last_seq: _,
        profiles,
        other_plan_usage,
    } = snapshot;
    // The messages the app still holds have not left: they stay with their agent.
    let held: BTreeMap<AgentId, Sending> = state
        .agents
        .iter()
        .filter(|(agent, _)| MachineId::of(**agent) == machine)
        .map(|(agent, entry)| (*agent, sending::keep_held(&entry.sending)))
        .collect();
    state
        .agents
        .retain(|agent, _| MachineId::of(*agent) != machine);
    state.agents.extend(agents.into_iter().map(|summary| {
        let mut entry = AgentEntry::new(summary);
        if let Some(kept) = held.get(&entry.id()) {
            entry.sending = kept.clone();
        }
        (entry.id(), entry)
    }));
    if let Some(known) = state.machines.get_mut(machine) {
        known.plan_usage = plan_usage;
        known.settings = settings;
        past_sessions::profiles_changed(known, &profiles);
        known.profiles = profiles;
        // A new connection may reach another daemon: its profiles' sign-ins are asked again.
        known.sign_ins = SignIns::default();
        known.other_plan_usage = other_plan_usage
            .into_iter()
            .map(|profile| (profile.profile, profile.usage))
            .collect();
    }
    profile_usage::snapshot_arrived(state, machine);
    // The snapshot holds the agents the daemon still has, closed or not.
    state
        .ui
        .closing
        .retain(|agent| MachineId::of(*agent) != machine);
    let agents = &state.agents;
    state.ui.dialog.take_if(|dialog| {
        dialog
            .agent()
            .is_some_and(|agent| !agents.contains_key(&agent))
    });
    state
        .ui
        .pages
        .retain_agents(|agent| agents.contains_key(&agent));
    state.ui.unread.retain(|agent| agents.contains_key(agent));
    state
        .ui
        .terminal_docks
        .retain(|(agent, _)| agents.contains_key(agent));
    state
        .ui
        .side_terminal
        .retain(|agent, _| agents.contains_key(agent));
    state
        .ui
        .side_terminal_wanted
        .retain(|agent| agents.contains_key(agent));
    state
        .ui
        .mcp_reconnects
        .retain(|(agent, _), _| agents.contains_key(agent));
    state
        .ui
        .mcp_sign_ins
        .retain(|(agent, _), _| agents.contains_key(agent));
    state
        .ui
        .mcp_auth_checks
        .retain(|(agent, _), _| agents.contains_key(agent));
    state
        .ui
        .mcp
        .retain_agents(|agent| agents.contains_key(&agent));
    state
        .ui
        .title_edit
        .take_if(|edit| !agents.contains_key(&edit.agent));
    state
        .ui
        .file_views
        .retain(|(agent, _), _| agents.contains_key(agent));
    state
        .ui
        .pressed_dock
        .retain(|agent, _| agents.contains_key(agent));
    state
        .ui
        .bottom_picks_file
        .retain(|agent| agents.contains_key(agent));
    state
        .ui
        .closed_files
        .retain(|agent, _| agents.contains_key(agent));
    state
        .ui
        .closed_tabs
        .retain(|agent, _| agents.contains_key(agent));
    state
        .ui
        .closed_dock
        .take_if(|closed| !agents.contains_key(&closed.agent));
    state
        .ui
        .layouts
        .retain(|agent, _| agents.contains_key(agent));
    state
        .failed_moves
        .retain(|run| agents.contains_key(&run.to.agent));
    let gone: Vec<AgentId> = state
        .ui
        .popout_agents()
        .into_iter()
        .filter(|agent| !agents.contains_key(agent))
        .collect();
    state
        .page_copies
        .retain_agents(|agent| agents.contains_key(&agent));
    state
        .ui
        .finished_tasks_unfolded
        .retain(|agent| agents.contains_key(agent));
    state
        .ui
        .chat_scrolled_up
        .retain(|agent, _| agents.contains_key(agent));
    state
        .ui
        .chat_new_from
        .retain(|agent, _| agents.contains_key(agent));
    state
        .ui
        .chat_finds
        .retain(|agent| agents.contains_key(agent));
    // The agents of a machine that has not answered yet are unknown, not gone.
    drafts.retain_agents(|agent| MachineId::of(agent) != machine || agents.contains_key(&agent));
    for agent in gone {
        actions::forget_in_windows(state, agent);
    }
    forget_unlisted_agents(state, machine);
    let arrived: Vec<AgentId> = state
        .ui
        .picked_projects
        .keys()
        .copied()
        .filter(|agent| state.agents.contains_key(agent))
        .collect();
    for agent in arrived {
        projects::apply_pick(state, agent);
    }
    file_tree::keep_listed_panes(state, machine);
    saved_files::keep_listed(state, machine);
    let listed: Vec<AgentId> = state
        .agents
        .keys()
        .copied()
        .filter(|agent| MachineId::of(*agent) == machine)
        .collect();
    for agent in listed {
        saved_files::restore(state, agent);
    }
    terminals::keep_listed_places(state, machine);
    state.fix_selection();
    actions::follow_hidden_title_edit(state, drafts);
    actions::follow_stop_dialog(state);
}

/// Drops what the preferences keep for an agent of `machine` its snapshot no longer lists: the
/// agent was removed while the app was away, so no `AgentRemoved` dropped it.
fn forget_unlisted_agents(state: &mut AppState, machine: MachineId) {
    let Some(name) = state
        .machines
        .get(machine)
        .map(|known| known.daemon.machine.clone())
    else {
        return;
    };
    let listed: BTreeSet<AgentId> = state
        .agents
        .keys()
        .filter(|agent| MachineId::of(**agent) == machine)
        .map(|agent| MachineId::daemon_agent(*agent))
        .collect();
    let prefs = &mut state.prefs;
    prefs
        .agent_order
        .retain(|key| key.machine != name || listed.contains(&key.agent));
    if let Some(chosen) = prefs.projects.agents.get_mut(&name) {
        chosen.retain(|agent, _| listed.contains(agent));
        if chosen.is_empty() {
            prefs.projects.agents.remove(&name);
        }
    }
    if let Some(levels) = prefs.notifications.agents.get_mut(&name) {
        levels.retain(|agent, _| listed.contains(agent));
        if levels.is_empty() {
            prefs.notifications.agents.remove(&name);
        }
    }
}

pub fn apply(
    state: &mut AppState,
    drafts: &mut Drafts,
    record: EventRecord,
    machine: MachineId,
) -> Option<Alert> {
    match record.event {
        Event::AgentAdded(summary) if state.ui.closing.contains(&summary.id) => None,
        Event::AgentAdded(summary) => {
            let agent = summary.id;
            state.agents.insert(agent, AgentEntry::new(summary));
            // A new entry has no terminals: a menu open on the old one's goes.
            terminal_menu::close_if(state, |spot| spot.agent == agent);
            saved_files::restore(state, agent);
            projects::apply_pick(state, agent);
            if state.ui.selected.is_none() {
                state.fix_selection();
            }
            None
        }
        Event::AgentUpdated(summary) => {
            let alert = update_agent(state, summary);
            actions::follow_hidden_title_edit(state, drafts);
            actions::follow_stop_dialog(state);
            alert
        }
        Event::AgentRemoved { agent } => {
            forget_agent(state, drafts, agent);
            notification_levels::forget_agent(state, agent);
            file_tree::forget_pane(state, agent);
            saved_files::forget(state, agent);
            terminals::forget_place(state, agent);
            grouping::forget(state, agent);
            projects::forget_agent(state, agent);
            state.ui.picked_projects.remove(&agent);
            state.ui.closing.remove(&agent);
            if state.ui.selected == Some(agent) {
                state.ui.selected = None;
                state.fix_selection();
            }
            None
        }
        Event::TranscriptAppended { agent, item } => {
            let looked_at = state.ui.selected == Some(agent);
            file_reread::item_finished(state, agent, &item);
            file_tree::item_finished(state, agent, &item);
            if let Some(entry) = state.agents.get_mut(&agent) {
                sending::item_appended(entry, &item);
                entry.note_call(&item, Instant::now());
                // A call the turn left running, as after a stop, has no end of its own.
                if matches!(item.body, ItemBody::TurnEnd(_)) {
                    entry.calls_running_since.clear();
                }
                entry.transcript.append(item);
                if !looked_at {
                    entry.transcript.trim(state.ui.kept_items_away(agent));
                }
            }
            None
        }
        Event::TranscriptChanged { agent, item } => {
            let looked_at = state.ui.selected == Some(agent);
            file_reread::item_finished(state, agent, &item);
            file_tree::item_finished(state, agent, &item);
            if let ItemBody::Question(question) = &item.body
                && question.answer != AnswerState::Waiting
            {
                drafts.questions.remove(&question.pending);
            }
            if let Some(entry) = state.agents.get_mut(&agent) {
                if let Some(pending) = closed_card(&item.body) {
                    entry.answers_sent.remove(pending);
                    entry.answers_refused.remove(pending);
                }
                entry.drop_cards_left();
                if looked_at && answers_a_waiting_request(&entry.transcript, &item) {
                    entry.cards_leaving.insert(item.id, Instant::now());
                }
                entry.note_call(&item, Instant::now());
                entry.transcript.change(item);
            }
            None
        }
        Event::DetailsChanged { agent, details } => {
            if let Some(entry) = state.agents.get_mut(&agent) {
                details_updates::replace(entry, record.seq, details);
                sending::waiting_changed(entry);
            }
            None
        }
        Event::DetailsUpdated { agent, changes } => {
            if let Some(entry) = state.agents.get_mut(&agent) {
                details_updates::update(entry, record.seq, changes);
                sending::waiting_changed(entry);
            }
            None
        }
        Event::CommandsChanged { agent, commands } => {
            actions::commands_arrived(state, drafts, agent, commands);
            None
        }
        Event::PlanUsageChanged(plan_usage) => {
            if let Some(known) = state.machines.get_mut(machine) {
                known.plan_usage = plan_usage;
            }
            profile_usage::usage_arrived(state, machine, ProfileId::DEFAULT);
            None
        }
        Event::SettingsChanged(settings) => {
            if let Some(known) = state.machines.get_mut(machine) {
                known.settings = settings;
            }
            None
        }
        Event::ProfilePlanUsageChanged(changed) => {
            let profile = changed.profile;
            if let Some(known) = state.machines.get_mut(machine) {
                known.other_plan_usage.insert(profile, changed.usage);
            }
            profile_usage::usage_arrived(state, machine, profile);
            None
        }
        Event::ProfileSignInEnded { profile, error } => {
            code_sign_in::ended(state, machine, profile, error);
            None
        }
        Event::ProfileSpendChanged { profile, spend } => {
            profile_usage::spend_changed(state, machine, profile, spend);
            None
        }
        Event::ProfilesChanged { profiles } => {
            if let Some(known) = state.machines.get_mut(machine) {
                past_sessions::profiles_changed(known, &profiles);
                known.profiles = profiles;
                known.sign_ins.refresh();
            }
            None
        }
        Event::ClaudeCommandChanged { command } => {
            claude_command::changed(state, machine, command);
            None
        }
    }
}

/// Whether `item` answers a request the transcript holds as waiting: its card leaves.
fn answers_a_waiting_request(transcript: &Transcript, item: &TranscriptItem) -> bool {
    let waited = transcript.get(item.id).is_some_and(|held| {
        matches!(&held.body, ItemBody::Approval(approval) if approval.answer == AnswerState::Waiting)
    });
    waited
        && matches!(&item.body, ItemBody::Approval(approval) if approval.answer != AnswerState::Waiting)
}

/// The pending id of an approval, question or plan that no longer waits.
fn closed_card(body: &ItemBody) -> Option<&PendingId> {
    let (pending, waiting) = match body {
        ItemBody::Approval(approval) => {
            (&approval.pending, approval.answer == AnswerState::Waiting)
        }
        ItemBody::Question(question) => {
            (&question.pending, question.answer == AnswerState::Waiting)
        }
        ItemBody::Plan(plan) => (&plan.pending, plan.answer == AnswerState::Waiting),
        _ => return None,
    };
    (!waiting).then_some(pending)
}

/// Forgets an agent the daemon removed or the app closed: its entry, which it returns, its drafts,
/// its file view, and an edit or a dialog about it.
pub fn forget_agent(
    state: &mut AppState,
    drafts: &mut Drafts,
    agent: AgentId,
) -> Option<AgentEntry> {
    let entry = state.agents.remove(&agent);
    let items = entry.iter().flat_map(|entry| entry.transcript.items());
    for item in items {
        if let ItemBody::Question(question) = &item.body {
            drafts.questions.remove(&question.pending);
        }
    }
    state.ui.unread.remove(&agent);
    state
        .ui
        .mcp_reconnects
        .retain(|(owner, _), _| *owner != agent);
    state
        .ui
        .mcp_sign_ins
        .retain(|(owner, _), _| *owner != agent);
    state
        .ui
        .mcp_auth_checks
        .retain(|(owner, _), _| *owner != agent);
    state.ui.mcp.retain_agents(|owner| owner != agent);
    state.ui.file_views.retain(|(owner, _), _| *owner != agent);
    state.ui.pressed_dock.remove(&agent);
    state.ui.bottom_picks_file.remove(&agent);
    state.ui.closed_files.remove(&agent);
    state.ui.closed_tabs.remove(&agent);
    state.ui.closed_dock.take_if(|closed| closed.agent == agent);
    state.ui.layouts.remove(&agent);
    state.ui.terminal_docks.retain(|(shown, _)| *shown != agent);
    state.ui.side_terminal.remove(&agent);
    state.ui.side_terminal_wanted.remove(&agent);
    actions::forget_in_windows(state, agent);
    state.page_copies.retain_agents(|kept| kept != agent);
    state.ui.finished_tasks_unfolded.remove(&agent);
    state.ui.chat_scrolled_up.remove(&agent);
    state.ui.chat_new_from.remove(&agent);
    state.ui.chat_finds.remove(&agent);
    drafts.retain_agents(|kept| kept != agent);
    state.ui.title_edit.take_if(|edit| edit.agent == agent);
    state.ui.terminal_rename.take_if(|edit| edit.agent == agent);
    state.failed_moves.retain(|run| run.to.agent != agent);
    // A card left open makes the next row show its card at once, without waiting for a rest.
    state.ui.branch_card.take_if(|card| card.agent == agent);
    project_menu::prune(state);
    state
        .ui
        .dialog
        .take_if(|dialog| dialog.agent() == Some(agent));
    state.ui.pages.retain_agents(|kept| kept != agent);
    pages::settle_windows(state);
    entry
}

fn update_agent(state: &mut AppState, summary: AgentSummary) -> Option<Alert> {
    let agent = summary.id;
    if state.ui.closing.contains(&agent) {
        return None;
    }
    let profile = profiles::profile(state, MachineId::of(agent), summary.profile);
    let refused = profile.is_some_and(model_servers::needs_no_login);
    let profile_name = profile.map(|profile| profile.name.clone());
    let Some(entry) = state.agents.get_mut(&agent) else {
        state.agents.insert(agent, AgentEntry::new(summary));
        saved_files::restore(state, agent);
        return None;
    };
    let before = entry.summary.status;
    let turns_before = entry.summary.turns;
    entry.summary = summary;
    resume::summary_changed(entry);
    let summary = &entry.summary;
    let after = summary.status;
    if after == AgentStatus::NeedsYou && before != AgentStatus::NeedsYou {
        let body = if summary.sign_in_wait == SignInWait::Waiting {
            match profile_name {
                _ if refused => format!("{}.", model_servers::REFUSED_LINE),
                Some(name) => format!("The profile {name} is not signed in."),
                None => "Its profile is not signed in.".to_owned(),
            }
        } else {
            summary.activity.clone().unwrap_or_else(|| {
                "An approval, a question or a plan waits for your answer.".to_owned()
            })
        };
        return Some(Alert {
            agent,
            kind: AlertKind::NeedsYou,
            title: format!("{} needs you", summary.title),
            body,
        });
    }
    let was_busy = matches!(before, AgentStatus::Working | AgentStatus::NeedsYou);
    if after != AgentStatus::Idle || !was_busy {
        return None;
    }
    if summary.background_running > 0 {
        // The finish comes later, through `hold_finish`. A background subagent can ask between
        // turns: its answered approval ends no turn, and leaves nothing new to read.
        let turn_ended = before == AgentStatus::Working || summary.turns > turns_before;
        if turn_ended {
            mark_unread_out_of_sight(state, agent);
        }
        return None;
    }
    finished(state, agent)
}

/// Holds the finish of an idle agent whose last background task ends, until [`FINISH_HOLD`] has
/// passed: [`release_finishes`] announces it then. Any other status drops the hold.
fn hold_finish(state: &mut AppState, event: &Event, now: Instant, arrival: Arrival) {
    let Event::AgentUpdated(summary) = event else {
        return;
    };
    let Some(entry) = state.agents.get_mut(&summary.id) else {
        return;
    };
    let idle = |summary: &AgentSummary| summary.status == AgentStatus::Idle;
    if !idle(summary) || summary.background_running > 0 {
        entry.held_finish = None;
    } else if idle(&entry.summary) && entry.summary.background_running > 0 {
        entry.held_finish = Some(HeldFinish {
            due: now.checked_add(FINISH_HOLD).unwrap_or(now),
            arrival,
        });
    }
}

/// When the next held finish of `machine`'s agents is due.
pub fn next_finish_due(state: &AppState, machine: MachineId) -> Option<Instant> {
    state
        .agents
        .iter()
        .filter(|(agent, _)| MachineId::of(**agent) == machine)
        .filter_map(|(_, entry)| entry.held_finish.map(|held| held.due))
        .min()
}

/// `machine`'s connection stopped on `error` until the user acts: nothing tries again by itself.
pub fn stop_for_user(state: &mut AppState, machine: MachineId, error: &SessionError) {
    if let Some(known) = state.machines.get_mut(machine) {
        known.caught_up = false;
        known.connection = ConnectionState::Disconnected {
            error: error_chain(error),
            retry_at: None,
        };
    }
}

/// Announces the held finishes of `machine`'s agents that are due at `now`. A finish held by a
/// replayed event marks its agent unread, without an alert.
pub fn release_finishes(state: &mut AppState, machine: MachineId, now: Instant) -> Vec<Alert> {
    let due: Vec<(AgentId, Arrival)> = state
        .agents
        .iter_mut()
        .filter(|(agent, _)| MachineId::of(**agent) == machine)
        .filter_map(|(agent, entry)| {
            let held = entry.held_finish.take_if(|held| held.due <= now)?;
            Some((*agent, held.arrival))
        })
        .collect();
    let mut alerts = Vec::new();
    for (agent, arrival) in due {
        if state.ui.closing.contains(&agent) {
            continue;
        }
        let alert = finished(state, agent);
        if arrival == Arrival::Live {
            alerts.extend(alert);
        }
    }
    alerts
}

/// Marks the agent unread unless it is selected.
fn mark_unread_out_of_sight(state: &mut AppState, agent: AgentId) {
    if state.ui.selected != Some(agent) {
        state.ui.unread.insert(agent);
    }
}

/// Marks the finished agent unread unless it is selected, and announces it.
fn finished(state: &mut AppState, agent: AgentId) -> Option<Alert> {
    let summary = &state.agents.get(&agent)?.summary;
    let mut body = summary.activity.clone().unwrap_or_default();
    if let Some(progress) = summary.task_progress {
        if !body.is_empty() {
            body.push_str(". ");
        }
        body.push_str(&format!(
            "{} of {} tasks done.",
            progress.done, progress.total
        ));
    }
    let title = format!("{} finished", summary.title);
    mark_unread_out_of_sight(state, agent);
    Some(Alert {
        agent,
        kind: AlertKind::Finished,
        title,
        body,
    })
}

/// An error with its causes, as one line for a person.
pub fn error_chain(error: &dyn Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        let part = cause.to_string();
        if !text.ends_with(&part) {
            text.push_str(": ");
            text.push_str(&part);
        }
        source = cause.source();
    }
    text
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::Duration;

    use cockpit_client::ConnectError;
    use cockpit_protocol::{
        AgentDetails, AllowOnce, Approval, ApprovalAnswer, ApprovalDecision, Base64, BuildCommit,
        Capability, CostUsd, Decline, HarnessInfo, HarnessKind, Image, ImageMediaType, ItemId,
        NoticeKind, PendingId, PlanUsage, Question, ReleaseVersion, Seq, Settings, TaskProgress,
        TerminalId, TokenUsage, TranscriptItem, TurnEnd, TurnOutcome,
    };

    use super::*;
    use crate::daemon_label::DaemonLabel;
    use crate::prefs::{Dock, GroupBy, HiddenStatuses, NotificationLevel};
    use crate::state::find::{self, FindPane};
    use crate::state::fixtures::{
        DAEMON_COMMIT, DAEMON_VERSION, MACHINE, connected_update, connected_with_home, placed,
        state_with, summary, the_machine, the_machine_mut,
    };
    use crate::state::folder_field::FieldOwner;
    use crate::state::pages::PageKey;
    use crate::state::projects::ProjectKey;
    use crate::state::terminals::DockedTerminal;
    use crate::state::transcript::KEPT_ITEMS_AWAY;
    use crate::state::ui_state::{
        Block, Dialog, McpTab, PaletteOrigin, Popover, TitleEdit, TitlePlace,
    };
    use crate::state::{
        Loadable, MachineState, agent_map, chat_images, machine_status, mcp_reconnect, page_copy,
    };

    #[test]
    fn a_snapshot_closes_the_stop_dialog_of_a_turn_that_ended_meanwhile() {
        let mut state = state_with(vec![summary(1, AgentStatus::Working)]);
        state.ui.dialog = Some(Dialog::StopAgent(AgentId::new(1)));

        apply_catchup(
            &mut state,
            &mut Drafts::default(),
            Catchup::Snapshot(Snapshot {
                agents: vec![summary(1, AgentStatus::Idle)],
                plan_usage: PlanUsage::default(),
                settings: Settings::default(),
                last_seq: None,
                profiles: Vec::new(),
                other_plan_usage: Vec::new(),
            }),
            MACHINE,
        );

        assert_eq!(state.ui.dialog, None);
    }

    #[test]
    fn a_snapshot_forgets_the_page_copies_of_the_agents_it_no_longer_lists() {
        let mut state = state_with(vec![
            summary(1, AgentStatus::Idle),
            summary(2, AgentStatus::Idle),
        ]);
        let page = "/srv/site/index.html";
        let html = r#" <img src="a.png">"#;
        for agent in [1, 2] {
            page_copy::start(&mut state, AgentId::new(agent), page, html.to_owned());
        }

        apply_catchup(
            &mut state,
            &mut Drafts::default(),
            Catchup::Snapshot(Snapshot {
                agents: vec![summary(1, AgentStatus::Idle)],
                plan_usage: PlanUsage::default(),
                settings: Settings::default(),
                last_seq: None,
                profiles: Vec::new(),
                other_plan_usage: Vec::new(),
            }),
            MACHINE,
        );

        assert!(state.page_copies.is_reading(AgentId::new(1), page));
        assert!(!state.page_copies.is_reading(AgentId::new(2), page));
    }

    #[test]
    fn a_snapshot_forgets_the_reconnects_of_the_agents_it_no_longer_lists() {
        let mut state = state_with(vec![
            summary(1, AgentStatus::Idle),
            summary(2, AgentStatus::Idle),
        ]);
        mcp_reconnect::start(&mut state, AgentId::new(1), "search");
        mcp_reconnect::start(&mut state, AgentId::new(2), "search");

        apply_catchup(
            &mut state,
            &mut Drafts::default(),
            Catchup::Snapshot(Snapshot {
                agents: vec![summary(2, AgentStatus::Idle)],
                plan_usage: PlanUsage::default(),
                settings: Settings::default(),
                last_seq: Some(Seq::new(40)),
                profiles: Vec::new(),
                other_plan_usage: Vec::new(),
            }),
            MACHINE,
        );

        let kept: Vec<AgentId> = state
            .ui
            .mcp_reconnects
            .keys()
            .map(|(agent, _)| *agent)
            .collect();
        assert_eq!(kept, [AgentId::new(2)]);
    }

    #[test]
    fn a_removed_agent_forgets_its_reconnects() {
        let mut state = state_with(vec![
            summary(1, AgentStatus::Idle),
            summary(2, AgentStatus::Idle),
        ]);
        mcp_reconnect::start(&mut state, AgentId::new(1), "search");
        mcp_reconnect::start(&mut state, AgentId::new(2), "search");

        apply(
            &mut state,
            &mut Drafts::default(),
            record(Event::AgentRemoved {
                agent: AgentId::new(1),
            }),
            MACHINE,
        );

        let kept: Vec<AgentId> = state
            .ui
            .mcp_reconnects
            .keys()
            .map(|(agent, _)| *agent)
            .collect();
        assert_eq!(kept, [AgentId::new(2)]);
    }

    #[test]
    fn a_snapshot_drops_the_saved_choices_of_agents_the_daemon_no_longer_has() {
        let mut state = state_with(vec![
            summary(1, AgentStatus::Idle),
            summary(2, AgentStatus::Idle),
        ]);
        state.prefs.sidebar.group_by = GroupBy::None;
        actions::move_agent(&mut state, AgentId::new(2), Some(AgentId::new(1)));
        let work = ProjectKey::Kept(projects::create(&mut state, "Work"));
        for agent in [AgentId::new(1), AgentId::new(2)] {
            projects::move_agent(&mut state, agent, &work);
            notification_levels::set_agent(&mut state, agent, Some(NotificationLevel::Off));
        }

        apply_catchup(
            &mut state,
            &mut Drafts::default(),
            Catchup::Snapshot(Snapshot {
                agents: vec![summary(1, AgentStatus::Idle)],
                plan_usage: PlanUsage::default(),
                settings: Settings::default(),
                last_seq: None,
                profiles: Vec::new(),
                other_plan_usage: Vec::new(),
            }),
            MACHINE,
        );

        let prefs = &state.prefs;
        let ordered: Vec<AgentId> = prefs.agent_order.iter().map(|key| key.agent).collect();
        let chosen: Vec<AgentId> = prefs.projects.agents["build-box"].keys().copied().collect();
        let levels: Vec<AgentId> = prefs.notifications.agents["build-box"]
            .keys()
            .copied()
            .collect();
        assert_eq!(ordered, [AgentId::new(1)]);
        assert_eq!(chosen, [AgentId::new(1)]);
        assert_eq!(levels, [AgentId::new(1)]);
    }

    #[test]
    fn a_snapshot_drops_the_panes_of_agents_the_daemon_no_longer_has() {
        let mut state = state_with(vec![
            summary(1, AgentStatus::Idle),
            summary(2, AgentStatus::Idle),
        ]);
        for agent in [AgentId::new(1), AgentId::new(2)] {
            state.ui.selected = Some(agent);
            file_tree::toggle_pane(&mut state);
            keep_terminals_beside(&mut state, agent);
        }

        apply_catchup(
            &mut state,
            &mut Drafts::default(),
            Catchup::Snapshot(Snapshot {
                agents: vec![summary(2, AgentStatus::Idle)],
                plan_usage: PlanUsage::default(),
                settings: Settings::default(),
                last_seq: None,
                profiles: Vec::new(),
                other_plan_usage: Vec::new(),
            }),
            MACHINE,
        );

        let kept: Vec<AgentId> = state
            .prefs
            .files_pane
            .agents
            .values()
            .flat_map(|panes| panes.keys().copied())
            .collect();
        let places: Vec<AgentId> = state
            .prefs
            .terminal
            .agents
            .values()
            .flat_map(|places| places.keys().copied())
            .collect();
        assert_eq!(kept, [AgentId::new(2)]);
        assert_eq!(places, [AgentId::new(2)]);
        assert_eq!(
            state.ui.terminal_docks,
            BTreeSet::from([(AgentId::new(2), Dock::Side)])
        );
    }

    #[test]
    fn a_snapshot_closes_the_windows_of_agents_the_daemon_no_longer_has() {
        let mut state = state_with(vec![
            summary(1, AgentStatus::Idle),
            summary(2, AgentStatus::Idle),
        ]);
        for agent in [AgentId::new(1), AgentId::new(2)] {
            let path = Path::new("notes.md");
            actions::open_file(&mut state, agent, path.to_owned(), None);
            actions::pop_out_file(&mut state, agent, path);
        }

        apply_catchup(
            &mut state,
            &mut Drafts::default(),
            Catchup::Snapshot(Snapshot {
                agents: vec![summary(2, AgentStatus::Idle)],
                plan_usage: PlanUsage::default(),
                settings: Settings::default(),
                last_seq: None,
                profiles: Vec::new(),
                other_plan_usage: Vec::new(),
            }),
            MACHINE,
        );

        let kept: Vec<AgentId> = state.ui.popout_agents().into_iter().collect();
        assert_eq!(kept, [AgentId::new(2)]);
    }

    /// The agent's terminals open in the side dock, and show.
    fn keep_terminals_beside(state: &mut AppState, agent: AgentId) {
        let machine = state.daemon_machine(agent).unwrap().to_owned();
        state
            .prefs
            .terminal
            .set_agent(&machine, MachineId::daemon_agent(agent), Dock::Side);
        state.ui.terminal_docks.insert((agent, Dock::Side));
    }

    fn record(event: Event) -> EventRecord {
        EventRecord {
            seq: Seq::new(1),
            event,
        }
    }

    fn with_status(id: u32, status: AgentStatus) -> AgentSummary {
        let mut summary = summary(id, status);
        summary.activity = Some("Running the tests".to_owned());
        summary
    }

    fn notice(id: u32, text: &str) -> TranscriptItem {
        TranscriptItem {
            id: ItemId::new(id),
            parent: None,
            body: ItemBody::Notice {
                text: text.to_owned(),
                detail: None,
                kind: NoticeKind::Plain,
            },
        }
    }

    #[test]
    fn a_snapshot_keeps_the_messages_for_the_agents_of_a_machine_not_connected_yet() {
        let (devbox, atlas) = (MachineId::new(1), MachineId::new(2));
        let mut state = state_with(Vec::new());
        for machine in [devbox, atlas] {
            let label = DaemonLabel::ssh("server".to_owned());
            state.machines.insert(machine, MachineState::new(label));
        }
        let mut listed = summary(1, AgentStatus::Idle);
        listed.id = devbox.app_agent(AgentId::new(1));
        let mut drafts = Drafts::default();
        let gone = devbox.app_agent(AgentId::new(2));
        let unknown = atlas.app_agent(AgentId::new(1));
        for agent in [listed.id, gone, unknown] {
            drafts.draft_mut(agent).text = "Fix the tide offset.".to_owned();
        }
        let kept = [listed.id, unknown];

        apply_update(
            &mut state,
            &mut drafts,
            connected_update(Catchup::Snapshot(Snapshot {
                agents: vec![listed],
                plan_usage: PlanUsage::default(),
                settings: Settings::default(),
                last_seq: None,
                profiles: Vec::new(),
                other_plan_usage: Vec::new(),
            })),
            Instant::now(),
            devbox,
        );

        let left: Vec<AgentId> = drafts.composer.keys().copied().collect();
        assert_eq!(left, kept, "only the agent its own machine dropped goes");
    }

    #[test]
    fn a_machines_snapshot_and_events_leave_the_other_machines_alone() {
        let devbox = MachineId::new(1);
        let on_devbox = |id| devbox.app_agent(AgentId::new(id));
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        state.machines.insert(
            devbox,
            MachineState::new(DaemonLabel::ssh("devbox".to_owned())),
        );
        let mut remote = summary(1, AgentStatus::Working);
        remote.id = on_devbox(1);

        apply_update(
            &mut state,
            &mut Drafts::default(),
            connected_update(Catchup::Snapshot(Snapshot {
                agents: vec![remote],
                plan_usage: PlanUsage::default(),
                settings: Settings::default(),
                last_seq: None,
                profiles: Vec::new(),
                other_plan_usage: Vec::new(),
            })),
            Instant::now(),
            devbox,
        );
        apply(
            &mut state,
            &mut Drafts::default(),
            record(Event::SettingsChanged(Settings {
                hidden_mcp_servers: BTreeSet::from(["notes".to_owned()]),
            })),
            devbox,
        );

        let agents: Vec<AgentId> = state.agents.keys().copied().collect();
        assert_eq!(agents, [AgentId::new(1), on_devbox(1)]);
        assert_eq!(
            the_machine(&state).connection,
            ConnectionState::Connecting { attempt: 1 }
        );
        assert!(state.machines.get(devbox).unwrap().is_connected());
        assert!(the_machine(&state).settings.hidden_mcp_servers.is_empty());
        assert!(
            state
                .machines
                .get(devbox)
                .unwrap()
                .settings
                .hidden_mcp_servers
                .contains("notes")
        );
    }

    #[test]
    fn needing_you_raises_an_alert_once() {
        let mut state = state_with(vec![summary(1, AgentStatus::Working)]);
        state.ui.selected = Some(AgentId::new(1));

        let alert = apply(
            &mut state,
            &mut Drafts::default(),
            record(Event::AgentUpdated(with_status(1, AgentStatus::NeedsYou))),
            MACHINE,
        );
        let again = apply(
            &mut state,
            &mut Drafts::default(),
            record(Event::AgentUpdated(with_status(1, AgentStatus::NeedsYou))),
            MACHINE,
        );

        let alert = alert.unwrap();
        assert_eq!(alert.kind, AlertKind::NeedsYou);
        assert_eq!(alert.title, "Agent 1 needs you");
        assert_eq!(alert.body, "Running the tests");
        assert_eq!(again, None);
    }

    #[test]
    fn an_agent_the_filter_hides_still_raises_its_alerts() {
        let mut state = state_with(vec![
            summary(1, AgentStatus::Idle),
            summary(2, AgentStatus::Working),
        ]);
        state.ui.selected = Some(AgentId::new(1));
        state.prefs.sidebar.hidden = HiddenStatuses::all_but(AgentStatus::Idle);

        let alert = apply(
            &mut state,
            &mut Drafts::default(),
            record(Event::AgentUpdated(with_status(2, AgentStatus::NeedsYou))),
            MACHINE,
        );

        assert_eq!(alert.map(|alert| alert.kind), Some(AlertKind::NeedsYou));
    }

    #[test]
    fn finishing_elsewhere_marks_unread_and_alerts() {
        let mut state = state_with(vec![
            summary(1, AgentStatus::Working),
            summary(2, AgentStatus::Idle),
        ]);
        state.ui.selected = Some(AgentId::new(2));
        let mut finished = with_status(1, AgentStatus::Idle);
        finished.task_progress = Some(TaskProgress { done: 4, total: 4 });

        let alert = apply(
            &mut state,
            &mut Drafts::default(),
            record(Event::AgentUpdated(finished)),
            MACHINE,
        )
        .unwrap();

        assert_eq!(alert.kind, AlertKind::Finished);
        assert_eq!(alert.body, "Running the tests. 4 of 4 tasks done.");
        assert!(state.is_unread(AgentId::new(1)));
    }

    /// Applies an update of agent 1 at `now`, with `background_running` tasks.
    fn update_at(
        state: &mut AppState,
        status: AgentStatus,
        background_running: u16,
        now: Instant,
    ) -> Vec<Alert> {
        let mut summary = with_status(1, status);
        summary.background_running = background_running;
        apply_update(
            state,
            &mut Drafts::default(),
            SessionUpdate::Event(record(Event::AgentUpdated(summary))),
            now,
            MACHINE,
        )
    }

    #[test]
    fn an_agent_finishes_a_while_after_its_last_background_task_ends() {
        let start = Instant::now();
        let mut state = state_with(vec![summary(1, AgentStatus::Working)]);

        let turn_ended = update_at(&mut state, AgentStatus::Idle, 2, start);
        // The user reads the turn's answer meanwhile.
        state.ui.unread.clear();
        let one_left = update_at(&mut state, AgentStatus::Idle, 1, start);
        let all_ended = update_at(&mut state, AgentStatus::Idle, 0, start);
        let due = next_finish_due(&state, MACHINE);
        let early = release_finishes(&mut state, MACHINE, start);
        let unread_early = state.is_unread(AgentId::new(1));
        let late = release_finishes(&mut state, MACHINE, start + FINISH_HOLD);
        let again = release_finishes(&mut state, MACHINE, start + FINISH_HOLD * 2);

        assert!(turn_ended.is_empty());
        assert!(one_left.is_empty());
        assert!(all_ended.is_empty());
        assert_eq!(due, Some(start + FINISH_HOLD));
        assert!(early.is_empty());
        assert!(!unread_early);
        assert_eq!(
            late.iter().map(|alert| alert.kind).collect::<Vec<_>>(),
            [AlertKind::Finished]
        );
        assert!(again.is_empty());
        assert!(state.is_unread(AgentId::new(1)));
    }

    #[test]
    fn a_turn_that_reads_the_background_result_takes_the_finish_over() {
        let start = Instant::now();
        let mut state = state_with(vec![summary(1, AgentStatus::Working)]);
        update_at(&mut state, AgentStatus::Idle, 1, start);
        update_at(&mut state, AgentStatus::Idle, 0, start);

        // Claude Code starts a turn to read the task's result.
        update_at(
            &mut state,
            AgentStatus::Working,
            0,
            start + Duration::from_secs(1),
        );
        let held = release_finishes(&mut state, MACHINE, start + FINISH_HOLD);
        let turn_ended = update_at(&mut state, AgentStatus::Idle, 0, start + FINISH_HOLD);

        assert_eq!(next_finish_due(&state, MACHINE), None);
        assert!(held.is_empty());
        assert_eq!(
            turn_ended
                .iter()
                .map(|alert| alert.kind)
                .collect::<Vec<_>>(),
            [AlertKind::Finished]
        );
    }

    #[test]
    fn a_background_task_that_starts_during_the_hold_drops_it() {
        let start = Instant::now();
        let mut state = state_with(vec![summary(1, AgentStatus::Working)]);
        update_at(&mut state, AgentStatus::Idle, 1, start);
        state.ui.unread.clear();
        update_at(&mut state, AgentStatus::Idle, 0, start);

        update_at(
            &mut state,
            AgentStatus::Idle,
            1,
            start + Duration::from_secs(1),
        );
        let held = release_finishes(&mut state, MACHINE, start + FINISH_HOLD);

        assert_eq!(next_finish_due(&state, MACHINE), None);
        assert!(held.is_empty());
        assert!(!state.is_unread(AgentId::new(1)));
    }

    #[test]
    fn a_turn_that_ends_with_background_work_marks_unread_without_an_alert() {
        for busy in [AgentStatus::Working, AgentStatus::NeedsYou] {
            let mut state = state_with(vec![summary(1, busy), summary(2, AgentStatus::Idle)]);
            state.ui.selected = Some(AgentId::new(2));
            let mut ended = with_background(1, AgentStatus::Idle, 1);
            ended.turns += 1;

            let alerts = updated(&mut state, 1, ended, Instant::now());

            assert!(alerts.is_empty(), "{busy:?}");
            assert!(state.is_unread(AgentId::new(1)), "{busy:?}");
        }
    }

    /// Work can end without a turn's record, which leaves the count of turns as it was.
    #[test]
    fn work_that_ends_without_a_counted_turn_marks_unread() {
        let mut state = state_with(vec![summary(1, AgentStatus::Working)]);

        update_at(&mut state, AgentStatus::Idle, 1, Instant::now());

        assert!(state.is_unread(AgentId::new(1)));
    }

    #[test]
    fn an_answered_approval_of_a_background_subagent_leaves_a_read_agent_read() {
        let now = Instant::now();
        let mut state = state_with(vec![summary(1, AgentStatus::Working)]);
        update_at(&mut state, AgentStatus::Idle, 1, now);
        state.ui.unread.clear();

        update_at(&mut state, AgentStatus::NeedsYou, 1, now);
        update_at(&mut state, AgentStatus::Idle, 1, now);

        assert!(!state.is_unread(AgentId::new(1)));
    }

    #[test]
    fn the_selected_agent_stays_read_when_its_turn_ends_with_background_work() {
        let mut state = state_with(vec![summary(1, AgentStatus::Working)]);
        state.ui.selected = Some(AgentId::new(1));

        update_at(&mut state, AgentStatus::Idle, 1, Instant::now());

        assert!(!state.is_unread(AgentId::new(1)));
    }

    #[test]
    fn background_work_alone_leaves_a_read_agent_read() {
        let now = Instant::now();
        let mut state = state_with(vec![summary(1, AgentStatus::Working)]);
        update_at(&mut state, AgentStatus::Idle, 2, now);
        state.ui.unread.clear();

        update_at(&mut state, AgentStatus::Idle, 1, now);
        update_at(&mut state, AgentStatus::Idle, 3, now);

        assert!(!state.is_unread(AgentId::new(1)));
    }

    #[test]
    fn another_machines_timer_leaves_a_held_finish_alone() {
        let start = Instant::now();
        let devbox = MachineId::new(1);
        let mut state = state_with(vec![summary(1, AgentStatus::Working)]);
        update_at(&mut state, AgentStatus::Idle, 1, start);
        update_at(&mut state, AgentStatus::Idle, 0, start);

        let other_due = next_finish_due(&state, devbox);
        let other = release_finishes(&mut state, devbox, start + FINISH_HOLD);
        let own = release_finishes(&mut state, MACHINE, start + FINISH_HOLD);

        assert_eq!(other_due, None);
        assert!(other.is_empty());
        assert_eq!(
            own.iter().map(|alert| alert.kind).collect::<Vec<_>>(),
            [AlertKind::Finished]
        );
    }

    /// The daemon accepted the connection with a replay that ends at `through`.
    fn replay_through(through: u64) -> SessionUpdate {
        let mut update = connected_update(Catchup::Replay);
        if let SessionUpdate::Connected(welcome) = &mut update {
            welcome.replayed_through = Some(Seq::new(through));
        }
        update
    }

    fn connect(state: &mut AppState, update: SessionUpdate) {
        apply_update(
            state,
            &mut Drafts::default(),
            update,
            Instant::now(),
            MACHINE,
        );
    }

    /// Each welcome gives the machine's home folder, and a daemon that does not say leaves none.
    #[test]
    fn the_welcome_gives_the_machines_home_folder() {
        let mut state = state_with(Vec::new());

        connect(&mut state, connected_with_home("/home/dev"));
        let with_home = the_machine(&state).home.clone();
        connect(&mut state, connected_update(Catchup::Replay));
        let without = the_machine(&state).home.clone();

        assert_eq!(with_home, Some(PathBuf::from("/home/dev")));
        assert_eq!(without, None);
    }

    /// Each welcome gives the machine's harnesses, in place of those the last one gave.
    #[test]
    fn the_welcome_gives_the_machines_harnesses() {
        let mut state = state_with(Vec::new());
        let with = |capabilities| {
            let harnesses = vec![HarnessInfo {
                kind: HarnessKind::ClaudeCode,
                capabilities,
            }];
            let mut update = connected_update(Catchup::Replay);
            if let SessionUpdate::Connected(welcome) = &mut update {
                welcome.harnesses.clone_from(&harnesses);
            }
            (update, harnesses)
        };
        let (first, first_harnesses) = with(vec![Capability::Fork, Capability::Cost]);
        let (second, second_harnesses) = with(vec![Capability::Cost]);

        connect(&mut state, first);
        let stored_first = the_machine(&state).harnesses.clone();
        connect(&mut state, second);
        let stored_second = the_machine(&state).harnesses.clone();

        assert_eq!(stored_first, first_harnesses);
        assert_eq!(stored_second, second_harnesses);
    }

    /// Applies `summary` as the event numbered `seq`, at `now`.
    fn updated(state: &mut AppState, seq: u64, summary: AgentSummary, now: Instant) -> Vec<Alert> {
        let record = EventRecord {
            seq: Seq::new(seq),
            event: Event::AgentUpdated(summary),
        };
        apply_update(
            state,
            &mut Drafts::default(),
            SessionUpdate::Event(record),
            now,
            MACHINE,
        )
    }

    fn with_background(id: u32, status: AgentStatus, background_running: u16) -> AgentSummary {
        AgentSummary {
            background_running,
            ..with_status(id, status)
        }
    }

    fn kinds(alerts: &[Alert]) -> Vec<AlertKind> {
        alerts.iter().map(|alert| alert.kind).collect()
    }

    #[test]
    fn the_events_of_a_replay_raise_no_alert_but_mark_unread() {
        let now = Instant::now();
        let mut state = state_with(vec![
            summary(1, AgentStatus::Working),
            summary(2, AgentStatus::Working),
        ]);
        state.ui.selected = Some(AgentId::new(1));
        connect(&mut state, replay_through(10));

        let needs_you = updated(&mut state, 9, with_status(1, AgentStatus::NeedsYou), now);
        let finished = updated(&mut state, 10, with_status(2, AgentStatus::Idle), now);

        assert!(needs_you.is_empty());
        assert!(finished.is_empty());
        assert!(state.is_unread(AgentId::new(2)));
    }

    #[test]
    fn a_finish_the_replay_held_marks_unread_without_an_alert() {
        let start = Instant::now();
        let mut state = state_with(vec![summary(1, AgentStatus::Working)]);
        connect(&mut state, replay_through(10));
        updated(
            &mut state,
            9,
            with_background(1, AgentStatus::Idle, 1),
            start,
        );
        updated(
            &mut state,
            10,
            with_background(1, AgentStatus::Idle, 0),
            start,
        );

        let unread_at_the_turns_end = state.is_unread(AgentId::new(1));
        state.ui.unread.clear();
        let due = next_finish_due(&state, MACHINE);
        let released = release_finishes(&mut state, MACHINE, start + FINISH_HOLD);

        assert!(unread_at_the_turns_end);
        assert_eq!(due, Some(start + FINISH_HOLD));
        assert!(released.is_empty());
        assert!(state.is_unread(AgentId::new(1)));
        assert_eq!(next_finish_due(&state, MACHINE), None);
    }

    #[test]
    fn the_events_after_a_replay_raise_alerts() {
        let start = Instant::now();
        let mut state = state_with(vec![
            summary(1, AgentStatus::Working),
            summary(2, AgentStatus::Working),
        ]);
        connect(&mut state, replay_through(10));

        let needs_you = updated(&mut state, 11, with_status(2, AgentStatus::NeedsYou), start);
        let turn_ended = updated(
            &mut state,
            12,
            with_background(1, AgentStatus::Idle, 1),
            start,
        );
        let all_ended = updated(
            &mut state,
            13,
            with_background(1, AgentStatus::Idle, 0),
            start,
        );
        let released = release_finishes(&mut state, MACHINE, start + FINISH_HOLD);

        assert_eq!(kinds(&needs_you), [AlertKind::NeedsYou]);
        assert!(turn_ended.is_empty());
        assert!(all_ended.is_empty());
        assert_eq!(kinds(&released), [AlertKind::Finished]);
    }

    /// A daemon restarted without the terminal tools, as the app's own, takes the sharing away.
    #[test]
    fn each_welcome_says_whether_the_agents_read_terminals() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        let mut with_tools = connected_update(Catchup::Replay);
        if let SessionUpdate::Connected(welcome) = &mut with_tools {
            welcome.agent_tools = true;
        }

        let before = state.agent_reads_terminals(AgentId::new(1));
        connect(&mut state, with_tools);
        let with = state.agent_reads_terminals(AgentId::new(1));
        connect(&mut state, connected_update(Catchup::Replay));
        let without = state.agent_reads_terminals(AgentId::new(1));

        assert!(!before, "no sharing before the daemon says");
        assert!(with);
        assert!(!without);
    }

    #[test]
    fn a_replay_that_does_not_say_where_it_ends_raises_alerts() {
        let mut state = state_with(vec![summary(1, AgentStatus::Working)]);
        connect(&mut state, connected_update(Catchup::Replay));

        let needs_you = updated(
            &mut state,
            9,
            with_status(1, AgentStatus::NeedsYou),
            Instant::now(),
        );

        assert_eq!(kinds(&needs_you), [AlertKind::NeedsYou]);
    }

    /// A daemon that started on another state folder numbers its events from 1 again.
    #[test]
    fn a_snapshot_forgets_where_an_earlier_replay_ended() {
        let mut state = state_with(vec![summary(1, AgentStatus::Working)]);
        connect(&mut state, replay_through(10));
        connect(
            &mut state,
            connected_update(Catchup::Snapshot(Snapshot {
                agents: vec![summary(1, AgentStatus::Working)],
                plan_usage: PlanUsage::default(),
                settings: Settings::default(),
                last_seq: Some(Seq::new(2)),
                profiles: Vec::new(),
                other_plan_usage: Vec::new(),
            })),
        );

        let needs_you = updated(
            &mut state,
            3,
            with_status(1, AgentStatus::NeedsYou),
            Instant::now(),
        );

        assert_eq!(kinds(&needs_you), [AlertKind::NeedsYou]);
    }

    #[test]
    fn the_selected_agent_finishing_is_announced_but_not_unread() {
        let mut state = state_with(vec![summary(1, AgentStatus::Working)]);
        state.ui.selected = Some(AgentId::new(1));

        let alert = apply(
            &mut state,
            &mut Drafts::default(),
            record(Event::AgentUpdated(with_status(1, AgentStatus::Idle))),
            MACHINE,
        );

        // The notifier decides whether it shows: not while the window has the focus.
        assert_eq!(alert.map(|alert| alert.kind), Some(AlertKind::Finished));
        assert!(!state.is_unread(AgentId::new(1)));
    }

    #[test]
    fn transcript_events_reach_the_agent() {
        let mut state = state_with(vec![summary(1, AgentStatus::Working)]);
        let agent = AgentId::new(1);

        apply(
            &mut state,
            &mut Drafts::default(),
            record(Event::TranscriptAppended {
                agent,
                item: notice(1, "first"),
            }),
            MACHINE,
        );
        apply(
            &mut state,
            &mut Drafts::default(),
            record(Event::TranscriptChanged {
                agent,
                item: notice(1, "changed"),
            }),
            MACHINE,
        );

        let transcript = &state.agents[&agent].transcript;
        assert_eq!(transcript.get(ItemId::new(1)), Some(&notice(1, "changed")));
    }

    #[test]
    fn an_agent_you_do_not_look_at_keeps_its_newest_items() {
        let mut state = state_with(vec![
            summary(1, AgentStatus::Working),
            summary(2, AgentStatus::Working),
            summary(3, AgentStatus::Working),
        ]);
        state.ui.selected = Some(AgentId::new(2));
        // The chat goes back to the place of an agent left scrolled up, among its older items.
        state.ui.chat_scrolled_up.insert(AgentId::new(3), None);
        let last = u32::try_from(KEPT_ITEMS_AWAY).unwrap() + 3;
        for id in 1..=last {
            for agent in [AgentId::new(1), AgentId::new(2), AgentId::new(3)] {
                apply(
                    &mut state,
                    &mut Drafts::default(),
                    record(Event::TranscriptAppended {
                        agent,
                        item: notice(id, "live"),
                    }),
                    MACHINE,
                );
            }
        }

        let away = &state.agents[&AgentId::new(1)].transcript;
        let looked_at = &state.agents[&AgentId::new(2)].transcript;
        assert_eq!(away.items().count(), KEPT_ITEMS_AWAY);
        assert_eq!(away.first_id(), Some(ItemId::new(4)));
        assert_eq!(looked_at.items().count(), KEPT_ITEMS_AWAY + 3);
        let scrolled_up = &state.agents[&AgentId::new(3)].transcript;
        assert_eq!(scrolled_up.items().count(), KEPT_ITEMS_AWAY + 3);
    }

    /// A process started again by a resume can ask under an id an earlier one used.
    #[test]
    fn a_card_closed_by_the_daemon_lets_a_new_card_under_its_id_answer() {
        let agent = AgentId::new(1);
        let pending = PendingId::new("perm-1".to_owned());
        let mut state = state_with(vec![summary(1, AgentStatus::NeedsYou)]);
        let card = |id, answer| TranscriptItem {
            id: ItemId::new(id),
            parent: None,
            body: ItemBody::Approval(Approval {
                pending: pending.clone(),
                tool: "Bash".to_owned(),
                summary: "cargo build".to_owned(),
                input: serde_json::Value::Null,
                edit: None,
                reason: None,
                answer,
                tool_call: None,
                always: Vec::new(),
                allow_once: AllowOnce::Offered,
            }),
        };
        let allowed = AnswerState::Answered(ApprovalAnswer {
            decision: ApprovalDecision::Allow,
            message: None,
            always: None,
        });
        let send_allow = |state: &mut AppState| {
            let mut requests =
                actions::answer_approval(agent, pending.clone(), ApprovalDecision::Allow);
            crate::state::keep_first_answers(state, &mut requests);
            requests.len()
        };

        let first = send_allow(&mut state);
        let events = [
            Event::TranscriptChanged {
                agent,
                item: card(1, allowed),
            },
            Event::TranscriptAppended {
                agent,
                item: card(2, AnswerState::Waiting),
            },
        ];
        for event in events {
            apply(&mut state, &mut Drafts::default(), record(event), MACHINE);
        }
        let second = send_allow(&mut state);

        assert_eq!((first, second), (1, 1));
    }

    #[test]
    fn a_request_answered_while_shown_keeps_its_card_for_its_exit() {
        let mut state = state_with(vec![
            summary(1, AgentStatus::NeedsYou),
            summary(3, AgentStatus::NeedsYou),
        ]);
        state.ui.selected = Some(AgentId::new(1));
        let request = |answer| TranscriptItem {
            id: ItemId::new(2),
            parent: None,
            body: ItemBody::Approval(Approval {
                pending: PendingId::new("request-2".to_owned()),
                tool: "Bash".to_owned(),
                summary: "cargo test".to_owned(),
                input: serde_json::Value::Null,
                edit: None,
                reason: None,
                answer,
                tool_call: Some(ItemId::new(1)),
                always: Vec::new(),
                allow_once: AllowOnce::Offered,
            }),
        };
        let allowed = || {
            AnswerState::Answered(ApprovalAnswer {
                decision: ApprovalDecision::Allow,
                message: None,
                always: None,
            })
        };
        for entry in state.agents.values_mut() {
            entry.transcript.append(request(AnswerState::Waiting));
        }
        let change = |state: &mut AppState, agent: u32, answer| {
            let agent = AgentId::new(agent);
            apply(
                state,
                &mut Drafts::default(),
                record(Event::TranscriptChanged {
                    agent,
                    item: request(answer),
                }),
                MACHINE,
            );
            state.agents[&agent].cards_leaving_ids()
        };

        let answered = change(&mut state, 1, allowed());
        let away = change(&mut state, 3, allowed());
        let again = {
            state
                .agents
                .get_mut(&AgentId::new(1))
                .unwrap()
                .cards_leaving
                .clear();
            change(&mut state, 1, allowed())
        };

        assert_eq!(answered, BTreeSet::from([ItemId::new(2)]));
        assert!(
            away.is_empty(),
            "the chat shows another agent: no card leaves when it switches back"
        );
        assert!(
            again.is_empty(),
            "an answer to a request already answered leaves no card"
        );
    }

    #[test]
    fn an_answered_question_drops_its_draft() {
        let mut state = state_with(vec![summary(1, AgentStatus::NeedsYou)]);
        let mut drafts = Drafts::default();
        let pending = PendingId::new("request-1".to_owned());
        drafts.questions.insert(pending.clone(), Default::default());
        let question = Question {
            pending: pending.clone(),
            questions: Vec::new(),
            answer: AnswerState::Cancelled,
            decline: Decline::Unavailable,
        };

        apply(
            &mut state,
            &mut drafts,
            record(Event::TranscriptChanged {
                agent: AgentId::new(1),
                item: TranscriptItem {
                    id: ItemId::new(1),
                    parent: None,
                    body: ItemBody::Question(question),
                },
            }),
            MACHINE,
        );

        assert!(!drafts.questions.contains_key(&pending));
    }

    #[test]
    fn a_question_that_closes_drops_why_its_answer_was_refused() {
        let mut state = state_with(vec![summary(1, AgentStatus::NeedsYou)]);
        let agent = AgentId::new(1);
        let pending = PendingId::new("request-1".to_owned());
        if let Some(entry) = state.agents.get_mut(&agent) {
            let why = "Hours takes a whole number".to_owned();
            entry.answers_refused.insert(pending.clone(), why);
        }
        let mut change = |answer| {
            let question = Question {
                pending: pending.clone(),
                questions: Vec::new(),
                answer,
                decline: Decline::Unavailable,
            };
            let changed = Event::TranscriptChanged {
                agent,
                item: TranscriptItem {
                    id: ItemId::new(1),
                    parent: None,
                    body: ItemBody::Question(question),
                },
            };
            apply(&mut state, &mut Drafts::default(), record(changed), MACHINE);
            state.agents[&agent].answers_refused.len()
        };

        assert_eq!(change(AnswerState::Waiting), 1);
        assert_eq!(change(AnswerState::Cancelled), 0);
    }

    /// The question of an agent that is gone is never answered, so its draft would stay.
    #[test]
    fn a_removed_agent_leaves_no_question_draft() {
        let mut state = state_with(vec![
            summary(1, AgentStatus::NeedsYou),
            summary(2, AgentStatus::NeedsYou),
        ]);
        let mut drafts = Drafts::default();
        for agent in [1, 2] {
            let pending = PendingId::new(format!("request-{agent}"));
            drafts.questions.insert(pending.clone(), Default::default());
            let question = Question {
                pending,
                questions: Vec::new(),
                answer: AnswerState::Waiting,
                decline: Decline::Unavailable,
            };
            if let Some(entry) = state.agents.get_mut(&AgentId::new(agent)) {
                entry.transcript.append(TranscriptItem {
                    id: ItemId::new(4),
                    parent: Some(ItemId::new(3)),
                    body: ItemBody::Question(question),
                });
            }
        }

        apply(
            &mut state,
            &mut drafts,
            record(Event::AgentRemoved {
                agent: AgentId::new(1),
            }),
            MACHINE,
        );

        let kept: Vec<&PendingId> = drafts.questions.keys().collect();
        assert_eq!(kept, [&PendingId::new("request-2".to_owned())]);
    }

    /// Ids are not reused, so a removed agent's marks would stay for the app's life.
    #[test]
    fn a_removed_agent_leaves_no_chat_marks() {
        let marked = || {
            let mut state = state_with(vec![
                summary(1, AgentStatus::Idle),
                summary(2, AgentStatus::Idle),
            ]);
            for agent in [AgentId::new(1), AgentId::new(2)] {
                state
                    .ui
                    .chat_scrolled_up
                    .insert(agent, Some(ItemId::new(3)));
                state.ui.chat_new_from.insert(agent, ItemId::new(4));
            }
            state
        };
        let mut removed = marked();
        let mut dropped = marked();

        apply(
            &mut removed,
            &mut Drafts::default(),
            record(Event::AgentRemoved {
                agent: AgentId::new(1),
            }),
            MACHINE,
        );
        apply_catchup(
            &mut dropped,
            &mut Drafts::default(),
            Catchup::Snapshot(Snapshot {
                agents: vec![summary(2, AgentStatus::Idle)],
                plan_usage: PlanUsage::default(),
                settings: Settings::default(),
                last_seq: Some(Seq::new(40)),
                profiles: Vec::new(),
                other_plan_usage: Vec::new(),
            }),
            MACHINE,
        );

        for state in [&removed, &dropped] {
            let scrolled: Vec<&AgentId> = state.ui.chat_scrolled_up.keys().collect();
            let new_from: Vec<&AgentId> = state.ui.chat_new_from.keys().collect();
            assert_eq!(
                (scrolled, new_from),
                (vec![&AgentId::new(2)], vec![&AgentId::new(2)])
            );
        }
    }

    #[test]
    fn a_removed_agent_leaves_no_find() {
        let found = || {
            let mut state = state_with(vec![
                summary(1, AgentStatus::Idle),
                summary(2, AgentStatus::Idle),
            ]);
            let mut drafts = Drafts::default();
            for agent in [AgentId::new(1), AgentId::new(2)] {
                state.ui.selected = Some(agent);
                find::open(&mut state, &mut drafts, FindPane::Chat, "column");
                drafts.finds.get_mut(FindPane::File, agent).query = "lexer".to_owned();
            }
            (state, drafts)
        };
        let (mut removed, mut removed_drafts) = found();
        let (mut dropped, mut dropped_drafts) = found();

        apply(
            &mut removed,
            &mut removed_drafts,
            record(Event::AgentRemoved {
                agent: AgentId::new(1),
            }),
            MACHINE,
        );
        apply_catchup(
            &mut dropped,
            &mut dropped_drafts,
            Catchup::Snapshot(Snapshot {
                agents: vec![summary(2, AgentStatus::Idle)],
                plan_usage: PlanUsage::default(),
                settings: Settings::default(),
                last_seq: Some(Seq::new(40)),
                profiles: Vec::new(),
                other_plan_usage: Vec::new(),
            }),
            MACHINE,
        );

        for (state, drafts) in [(&removed, &removed_drafts), (&dropped, &dropped_drafts)] {
            let open: Vec<&AgentId> = state.ui.chat_finds.iter().collect();
            let chat: Vec<&AgentId> = drafts.finds.chat.keys().collect();
            let file: Vec<&AgentId> = drafts.finds.file.keys().collect();
            assert_eq!(open, [&AgentId::new(2)]);
            assert_eq!(
                (chat, file),
                (vec![&AgentId::new(2)], vec![&AgentId::new(2)])
            );
        }
    }

    #[test]
    fn a_removed_agent_closes_its_map_and_leaves_another_agents_map_open() {
        let mapped = |agent| {
            let mut state = state_with(vec![
                summary(1, AgentStatus::Working),
                summary(2, AgentStatus::Working),
            ]);
            state.ui.selected = Some(AgentId::new(agent));
            agent_map::toggle(&mut state);
            state
        };
        let mut removed = mapped(1);
        let mut dropped = mapped(1);
        let mut other = mapped(2);

        apply(
            &mut removed,
            &mut Drafts::default(),
            record(Event::AgentRemoved {
                agent: AgentId::new(1),
            }),
            MACHINE,
        );
        apply_catchup(
            &mut dropped,
            &mut Drafts::default(),
            Catchup::Snapshot(Snapshot {
                agents: vec![summary(2, AgentStatus::Working)],
                plan_usage: PlanUsage::default(),
                settings: Settings::default(),
                last_seq: Some(Seq::new(40)),
                profiles: Vec::new(),
                other_plan_usage: Vec::new(),
            }),
            MACHINE,
        );
        apply(
            &mut other,
            &mut Drafts::default(),
            record(Event::AgentRemoved {
                agent: AgentId::new(1),
            }),
            MACHINE,
        );

        assert!(removed.ui.pages.is_empty());
        assert!(dropped.ui.pages.is_empty());
        let open: Vec<PageKey> = other.ui.pages.iter().map(|open| open.key).collect();
        assert_eq!(open, [PageKey::AgentMap(AgentId::new(2))]);
    }

    #[test]
    fn a_removed_agent_closes_the_page_of_its_image() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        let image = Image {
            media_type: ImageMediaType::Png,
            data: Base64::new("iVBORw0KGgo=".to_owned()),
        };
        chat_images::open_attached_image(&mut state, AgentId::new(1), Arc::new(image));
        assert!(!state.ui.pages.is_empty());

        apply(
            &mut state,
            &mut Drafts::default(),
            record(Event::AgentRemoved {
                agent: AgentId::new(1),
            }),
            MACHINE,
        );

        assert!(state.ui.pages.is_empty());
    }

    #[test]
    fn a_removed_agent_leaves_no_folder_of_its_move_page() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        let mut drafts = Drafts::default();
        let field = FieldOwner::Relocate(AgentId::new(1));
        drafts.folder_mut(field).text = "/work/shop".to_owned();

        apply(
            &mut state,
            &mut drafts,
            record(Event::AgentRemoved {
                agent: AgentId::new(1),
            }),
            MACHINE,
        );

        assert!(!drafts.folders.contains_key(&field));
    }

    #[test]
    fn removing_the_selected_agent_selects_the_sidebars_first() {
        let mut state = state_with(vec![
            placed(1, AgentStatus::Idle, 1024),
            placed(2, AgentStatus::Working, 3072),
            placed(3, AgentStatus::NeedsYou, 2048),
        ]);
        state.ui.selected = Some(AgentId::new(3));

        apply(
            &mut state,
            &mut Drafts::default(),
            record(Event::AgentRemoved {
                agent: AgentId::new(3),
            }),
            MACHINE,
        );

        assert_eq!(state.ui.selected, Some(AgentId::new(2)));
        assert!(!state.agents.contains_key(&AgentId::new(3)));
    }

    #[test]
    fn a_removed_agent_forgets_its_server_tabs() {
        let mut state = state_with(vec![
            summary(1, AgentStatus::Idle),
            summary(2, AgentStatus::Working),
        ]);
        let (removed, kept) = (AgentId::new(1), AgentId::new(2));
        for agent in [removed, kept] {
            state
                .ui
                .mcp
                .set_tab(agent, "search".to_owned(), McpTab::Details);
        }

        forget_agent(&mut state, &mut Drafts::default(), removed);

        assert_eq!(state.ui.mcp.tab(removed, "search"), McpTab::Tools);
        assert_eq!(state.ui.mcp.tab(kept, "search"), McpTab::Details);
    }

    /// The palette typed in the removed agent's composer would stay open over the next agent's,
    /// and Enter there would pick a command instead of sending.
    #[test]
    fn removing_the_selected_agent_closes_its_popovers() {
        let mut removed = state_with(vec![
            summary(1, AgentStatus::Idle),
            summary(2, AgentStatus::Working),
        ]);
        removed.ui.selected = Some(AgentId::new(1));
        removed.ui.popover = Some(Popover::Palette(PaletteOrigin::Typed));
        removed.ui.badge = Some(Block::Mcp);
        removed.ui.mcp.detail = Some("search".to_owned());
        let mut dropped = removed.clone();
        let mut other = removed.clone();

        apply(
            &mut removed,
            &mut Drafts::default(),
            record(Event::AgentRemoved {
                agent: AgentId::new(1),
            }),
            MACHINE,
        );
        apply_catchup(
            &mut dropped,
            &mut Drafts::default(),
            Catchup::Snapshot(Snapshot {
                agents: vec![summary(2, AgentStatus::Working)],
                plan_usage: PlanUsage::default(),
                settings: Settings::default(),
                last_seq: Some(Seq::new(40)),
                profiles: Vec::new(),
                other_plan_usage: Vec::new(),
            }),
            MACHINE,
        );
        apply(
            &mut other,
            &mut Drafts::default(),
            record(Event::AgentRemoved {
                agent: AgentId::new(2),
            }),
            MACHINE,
        );

        for state in [&removed, &dropped] {
            assert_eq!(state.ui.selected, Some(AgentId::new(2)));
            assert_eq!(
                (
                    state.ui.popover,
                    state.ui.badge,
                    state.ui.mcp.detail.as_deref()
                ),
                (None, None, None)
            );
        }
        assert_eq!(
            other.ui.popover,
            Some(Popover::Palette(PaletteOrigin::Typed)),
            "another agent's removal leaves the shown one's palette open"
        );
    }

    /// A title edit left open for a removed agent would take the first Esc meant to stop the next
    /// agent.
    #[test]
    fn removing_the_agent_being_renamed_ends_the_rename() {
        let renamed = |agent: u32| TitleEdit {
            agent: AgentId::new(agent),
            title: format!("Agent {agent}"),
            place: TitlePlace::Header,
            select_all: true,
            kept_open: false,
        };
        let mut removed = state_with(vec![
            summary(1, AgentStatus::Idle),
            summary(2, AgentStatus::Working),
        ]);
        removed.ui.selected = Some(AgentId::new(1));
        removed.ui.title_edit = Some(renamed(1));
        let mut dropped = removed.clone();
        let mut other = removed.clone();
        other.ui.title_edit = Some(renamed(2));

        apply(
            &mut removed,
            &mut Drafts::default(),
            record(Event::AgentRemoved {
                agent: AgentId::new(1),
            }),
            MACHINE,
        );
        apply_catchup(
            &mut dropped,
            &mut Drafts::default(),
            Catchup::Snapshot(Snapshot {
                agents: vec![summary(2, AgentStatus::Working)],
                plan_usage: PlanUsage::default(),
                settings: Settings::default(),
                last_seq: Some(Seq::new(40)),
                profiles: Vec::new(),
                other_plan_usage: Vec::new(),
            }),
            MACHINE,
        );
        apply(
            &mut other,
            &mut Drafts::default(),
            record(Event::AgentRemoved {
                agent: AgentId::new(1),
            }),
            MACHINE,
        );

        assert_eq!(removed.ui.title_edit, None);
        assert_eq!(dropped.ui.title_edit, None);
        assert_eq!(other.ui.title_edit, Some(renamed(2)));
        assert!(!removed.ui.close_overlays(), "nothing is left open for Esc");
    }

    /// A terminal rename left open for a removed agent shows in no tab, and would take the first
    /// Esc meant to stop the next agent.
    #[test]
    fn removing_the_agent_whose_terminal_is_renamed_ends_the_rename() {
        let renamed = |agent: u32| DockedTerminal {
            agent: AgentId::new(agent),
            terminal: TerminalId::new(3),
        };
        let mut removed = state_with(vec![
            summary(1, AgentStatus::Idle),
            summary(2, AgentStatus::Working),
        ]);
        removed.ui.terminal_rename = Some(renamed(1));
        let mut other = removed.clone();
        other.ui.terminal_rename = Some(renamed(2));

        for state in [&mut removed, &mut other] {
            apply(
                state,
                &mut Drafts::default(),
                record(Event::AgentRemoved {
                    agent: AgentId::new(1),
                }),
                MACHINE,
            );
        }

        assert_eq!(removed.ui.terminal_rename, None);
        assert_eq!(other.ui.terminal_rename, Some(renamed(2)));
        assert!(!removed.ui.close_overlays(), "nothing is left open for Esc");
    }

    /// The row's title field would leave the page in the middle of a word, and no field would
    /// show the edit.
    #[test]
    fn a_title_edited_in_a_row_the_filter_then_hides_moves_to_the_header_with_its_text() {
        let working = |id| placed(id, AgentStatus::Working, id * 1024);
        let mut updated = state_with(vec![working(1), working(2)]);
        let mut drafts = Drafts::default();
        updated.ui.selected = Some(AgentId::new(1));
        updated.prefs.sidebar.hidden = HiddenStatuses::all_but(AgentStatus::Working);
        actions::rename_key(&mut updated, &mut drafts);
        actions::rename_text(&updated, &mut drafts, "Cart tot".to_owned());
        let mut dropped = updated.clone();
        let mut dropped_drafts = drafts.clone();

        apply(
            &mut updated,
            &mut drafts,
            record(Event::AgentUpdated(with_status(1, AgentStatus::Idle))),
            MACHINE,
        );
        apply_catchup(
            &mut dropped,
            &mut dropped_drafts,
            Catchup::Snapshot(Snapshot {
                agents: vec![
                    placed(1, AgentStatus::Idle, 1024),
                    placed(2, AgentStatus::Working, 2048),
                ],
                plan_usage: PlanUsage::default(),
                settings: Settings::default(),
                last_seq: Some(Seq::new(40)),
                profiles: Vec::new(),
                other_plan_usage: Vec::new(),
            }),
            MACHINE,
        );

        let header = Some(TitleEdit {
            agent: AgentId::new(1),
            title: "Cart tot".to_owned(),
            place: TitlePlace::Header,
            select_all: false,
            kept_open: false,
        });
        assert_eq!(updated.ui.title_edit, header);
        assert_eq!(dropped.ui.title_edit, header);
        assert_eq!(drafts.title, "Cart tot");
    }

    #[test]
    fn the_first_agent_added_is_selected() {
        let mut state = state_with(Vec::new());

        apply(
            &mut state,
            &mut Drafts::default(),
            record(Event::AgentAdded(summary(7, AgentStatus::Working))),
            MACHINE,
        );

        assert_eq!(state.ui.selected, Some(AgentId::new(7)));
    }

    #[test]
    fn a_snapshot_replaces_agents_and_forgets_requested_data() {
        let mut state = state_with(vec![
            summary(1, AgentStatus::Idle),
            summary(2, AgentStatus::Idle),
        ]);
        let first = AgentId::new(1);
        state.ui.selected = Some(AgentId::new(2));
        state.ui.unread.insert(AgentId::new(2));
        if let Some(entry) = state.agents.get_mut(&first) {
            entry.transcript.append(notice(1, "old"));
            entry.details = Loadable::Loaded(AgentDetails::default());
        }
        let mut settings = Settings::default();
        settings.hidden_mcp_servers.insert("search".to_owned());

        apply_catchup(
            &mut state,
            &mut Drafts::default(),
            Catchup::Snapshot(Snapshot {
                agents: vec![summary(1, AgentStatus::Working)],
                plan_usage: PlanUsage::default(),
                settings: settings.clone(),
                last_seq: Some(Seq::new(40)),
                profiles: Vec::new(),
                other_plan_usage: Vec::new(),
            }),
            MACHINE,
        );

        let entry = &state.agents[&first];
        assert_eq!(entry.transcript.items().count(), 0);
        assert_eq!(entry.details, Loadable::NotRequested);
        assert_eq!(entry.summary.status, AgentStatus::Working);
        assert_eq!(state.ui.selected, Some(first));
        assert!(state.ui.unread.is_empty());
        assert_eq!(the_machine(&state).settings, settings);
    }

    #[test]
    fn a_turn_starts_when_the_agent_starts_working() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        let agent = AgentId::new(1);
        let start = Instant::now();
        let later = start + Duration::from_secs(30);
        let mut change = |status, now| {
            apply_update(
                &mut state,
                &mut Drafts::default(),
                SessionUpdate::Event(record(Event::AgentUpdated(summary(1, status)))),
                now,
                MACHINE,
            );
            state.agents[&agent].turn_started
        };

        assert_eq!(change(AgentStatus::Working, start), Some(start));
        assert_eq!(change(AgentStatus::NeedsYou, later), Some(start));
        assert_eq!(change(AgentStatus::Working, later), Some(start));
        assert_eq!(change(AgentStatus::Idle, later), None);
        assert_eq!(change(AgentStatus::Working, later), Some(later));
    }

    #[test]
    fn a_wait_for_the_profiles_sign_in_runs_no_turn() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        let agent = AgentId::new(1);
        let start = Instant::now();
        let mut waiting = summary(1, AgentStatus::NeedsYou);
        waiting.sign_in_wait = SignInWait::Waiting;
        let mut update = |summary, now| {
            apply_update(
                &mut state,
                &mut Drafts::default(),
                SessionUpdate::Event(record(Event::AgentUpdated(summary))),
                now,
                MACHINE,
            );
            state.agents[&agent].turn_start()
        };

        update(summary(1, AgentStatus::Working), start);
        let after_the_failed_turn = update(waiting, start + Duration::from_secs(1));

        assert_eq!(after_the_failed_turn, None);
    }

    /// The daemon sends a queued prompt as the turn before it ends: the agent goes on working,
    /// and the working line counts from the end of the last turn.
    #[test]
    fn a_queued_prompt_starts_its_turn_when_the_last_one_ends() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        let agent = AgentId::new(1);
        let start = Instant::now();
        let ended = start + Duration::from_secs(360);
        let mut update = |event, now| {
            apply_update(
                &mut state,
                &mut Drafts::default(),
                SessionUpdate::Event(record(event)),
                now,
                MACHINE,
            );
            state.agents[&agent].turn_started
        };
        let turn_end = || TranscriptItem {
            id: ItemId::new(9),
            parent: None,
            body: ItemBody::TurnEnd(TurnEnd {
                duration: Duration::from_secs(360),
                cost: CostUsd::new(0.4),
                usage: TokenUsage::default(),
                outcome: TurnOutcome::Completed,
                error: None,
                ended_at: None,
            }),
        };

        update(Event::AgentUpdated(summary(1, AgentStatus::Working)), start);
        let after_the_end = update(
            Event::TranscriptAppended {
                agent,
                item: turn_end(),
            },
            ended,
        );
        let next_turn = update(
            Event::AgentUpdated(summary(1, AgentStatus::Working)),
            ended + Duration::from_secs(1),
        );
        let idle = update(Event::AgentUpdated(summary(1, AgentStatus::Idle)), ended);
        let ended_while_idle = update(
            Event::TranscriptAppended {
                agent,
                item: turn_end(),
            },
            ended,
        );

        assert_eq!((after_the_end, next_turn), (Some(ended), Some(ended)));
        assert_eq!((idle, ended_while_idle), (None, None));
    }

    #[test]
    fn a_replay_keeps_the_state() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        let before = state.clone();

        apply_catchup(&mut state, &mut Drafts::default(), Catchup::Replay, MACHINE);

        assert_eq!(state, before);
    }

    #[test]
    fn a_stop_for_the_user_plans_no_retry() {
        let mut state = state_with(Vec::new());
        let connected = connected_update(Catchup::Replay);
        apply_update(
            &mut state,
            &mut Drafts::default(),
            connected,
            Instant::now(),
            MACHINE,
        );
        let refused = SessionError::Connect(ConnectError::Ssh {
            stderr: "Host key verification failed.".to_owned(),
        });

        stop_for_user(&mut state, MACHINE, &refused);

        let known = the_machine(&state);
        assert!(!known.caught_up);
        assert_eq!(
            known.connection,
            ConnectionState::Disconnected {
                error: "ssh failed: Host key verification failed.".to_owned(),
                retry_at: None,
            }
        );
    }

    /// The row under a machine's line keeps the last attempt's error while the next one runs,
    /// instead of folding shut and open on each retry.
    #[test]
    fn a_retry_keeps_the_last_error_under_the_line_until_it_connects() {
        let mut state = state_with(Vec::new());
        let now = Instant::now();
        let error_under_the_line = |state: &AppState| {
            machine_status::status(the_machine(state))
                .line
                .and_then(|line| line.error)
        };
        let update = |state: &mut AppState, update| {
            apply_update(state, &mut Drafts::default(), update, now, MACHINE);
        };

        update(
            &mut state,
            SessionUpdate::Disconnected {
                error: SessionError::Connect(ConnectError::Ssh {
                    stderr: "connect to host build-box port 24: Connection timed out".to_owned(),
                }),
                retry_in: Duration::from_secs(4),
            },
        );
        update(&mut state, SessionUpdate::Connecting { attempt: 2 });
        assert_eq!(
            error_under_the_line(&state),
            Some("ssh failed: connect to host build-box port 24: Connection timed out".to_owned())
        );

        update(&mut state, connected_update(Catchup::Replay));
        update(&mut state, SessionUpdate::Connecting { attempt: 1 });
        assert_eq!(error_under_the_line(&state), None);
    }

    /// A machine that never answered is tried again by the connection task, which marks each
    /// attempt as connecting before the session says so: the row keeps the last error then too.
    /// A new config's first attempt shows none of the old one's.
    #[test]
    fn the_tasks_own_retry_keeps_the_last_error_and_a_new_config_drops_it() {
        let mut state = state_with(Vec::new());
        let now = Instant::now();
        let error_under_the_line = |state: &AppState| {
            machine_status::status(the_machine(state))
                .line
                .and_then(|line| line.error)
        };
        let timed_out = "ssh failed: connect to host build-box port 24: Connection timed out";
        let failed = |state: &mut AppState| {
            the_machine_mut(state).connection = ConnectionState::Disconnected {
                error: timed_out.to_owned(),
                retry_at: Some(now),
            };
        };

        failed(&mut state);
        the_machine_mut(&mut state).connecting(1, LastError::Keep);
        apply_update(
            &mut state,
            &mut Drafts::default(),
            SessionUpdate::Connecting { attempt: 1 },
            now,
            MACHINE,
        );
        assert_eq!(error_under_the_line(&state), Some(timed_out.to_owned()));

        failed(&mut state);
        the_machine_mut(&mut state).connecting(1, LastError::Forget);
        assert_eq!(error_under_the_line(&state), None);
    }

    #[test]
    fn connection_updates_set_the_connection_state() {
        let mut state = state_with(Vec::new());
        let now = Instant::now();

        apply_update(
            &mut state,
            &mut Drafts::default(),
            SessionUpdate::Connecting { attempt: 3 },
            now,
            MACHINE,
        );
        assert_eq!(
            the_machine(&state).connection,
            ConnectionState::Connecting { attempt: 3 }
        );

        apply_update(
            &mut state,
            &mut Drafts::default(),
            SessionUpdate::Disconnected {
                error: SessionError::Connect(ConnectError::Ssh {
                    stderr: "Permission denied (publickey).".to_owned(),
                }),
                retry_in: Duration::from_secs(4),
            },
            now,
            MACHINE,
        );
        assert_eq!(
            the_machine(&state).connection,
            ConnectionState::Disconnected {
                error: "ssh failed: Permission denied (publickey).".to_owned(),
                retry_at: Some(now + Duration::from_secs(4)),
            }
        );

        apply_update(
            &mut state,
            &mut Drafts::default(),
            connected_update(Catchup::Replay),
            now,
            MACHINE,
        );
        assert!(the_machine(&state).is_connected());
        assert_eq!(
            the_machine(&state).daemon_version,
            Some(ReleaseVersion::new(DAEMON_VERSION.to_owned()))
        );
        assert_eq!(
            the_machine(&state).daemon_commit,
            Some(BuildCommit::new(DAEMON_COMMIT.to_owned()))
        );

        let mut without_commit = connected_update(Catchup::Replay);
        if let SessionUpdate::Connected(welcome) = &mut without_commit {
            welcome.daemon_commit = None;
        }
        apply_update(
            &mut state,
            &mut Drafts::default(),
            without_commit,
            now,
            MACHINE,
        );
        assert_eq!(
            the_machine(&state).daemon_commit,
            None,
            "a daemon built without its commit"
        );
    }

    #[test]
    fn a_machine_is_caught_up_once_the_last_event_of_its_replay_applied() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        let mut drafts = Drafts::default();
        let mut welcome = connected_update(Catchup::Replay);
        if let SessionUpdate::Connected(welcome) = &mut welcome {
            welcome.replayed_through = Some(Seq::new(2));
        }
        let event = |seq: u64| {
            SessionUpdate::Event(EventRecord {
                seq: Seq::new(seq),
                event: Event::AgentRemoved {
                    agent: AgentId::new(9),
                },
            })
        };

        apply_update(&mut state, &mut drafts, welcome, Instant::now(), MACHINE);
        let at_welcome = the_machine(&state).caught_up;
        apply_update(&mut state, &mut drafts, event(1), Instant::now(), MACHINE);
        let midway = the_machine(&state).caught_up;
        apply_update(&mut state, &mut drafts, event(2), Instant::now(), MACHINE);
        let at_end = the_machine(&state).caught_up;
        apply_update(
            &mut state,
            &mut drafts,
            connected_update(Catchup::Replay),
            Instant::now(),
            MACHINE,
        );
        let replaying_nothing = the_machine(&state).caught_up;

        assert!(!at_welcome && !midway, "the replay is on its way");
        assert!(at_end);
        assert!(replaying_nothing, "a welcome with nothing to replay");
    }
}
