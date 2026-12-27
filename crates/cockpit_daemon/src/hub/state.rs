//! The hub's state, its loop, and how an event goes out.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use cockpit_protocol::{
    AgentDetails, AgentId, DaemonId, DetailsChange, Event, EventRecord, Frame, HistoryParams,
    PastSession, PlanUsage, ProfileId, ProfilePlanUsage, Prompt, PromptId, Seq, ServerMessage,
    SignIn, Snapshot, TaskId, Timestamp,
};
#[cfg(test)]
use cockpit_protocol::{ErrorBody, Request, ResponseBody, ResponseResult};
use tokio::runtime::Handle;
#[cfg(test)]
use tokio::sync::oneshot;
use tokio::sync::{Mutex, Semaphore, mpsc};
use tokio::time::MissedTickBehavior;

use crate::agent_tools::AgentTools;
use crate::daemon_config::DaemonConfig;
use crate::harness::{Harness, Line};
use crate::hub::clients::{Clients, OutputOf};
use crate::hub::closed_choices::ClosedChoices;
use crate::hub::code_sign_in::CodeSignIn;
use crate::hub::folders::{Clearing, ForkCopy, PendingMove};
use crate::hub::harnesses::ClaudeCodeStatus;
#[cfg(unix)]
use crate::hub::input::AgentSession;
use crate::hub::input::{ControlPurpose, HubInput, Joined, Registration, Reply};
use crate::hub::model_servers::{ModelGate, ModelServers};
use crate::hub::past_sessions::ListWait;
use crate::hub::restart::{OldLogin, Restart};
use crate::hub::restore::{Restored, RestoredAgent};
use crate::hub::start::StartingAgent;
use crate::hub::terminals::{self, Terminals};
use crate::hub::transfers::Transfers;
use crate::hub::{claude_probe, spend, tasks};
use crate::machine_load::LoadSampler;
use crate::model_server::StartedServers;
use crate::process::ProcessHandle;
use crate::profiles::KnownLogin;
use crate::session_copy;
use crate::store::{
    AgentRecord, AgentsFile, DaemonSettings, DetailsFrame, EventLogs, LogName, ScheduledFile,
    SpendFile, StateDir, TakenUp, TasksFile,
};
use crate::transcript::AgentView;

/// Live events a client's queue holds. A client this far behind is dropped, and catches up when
/// it reconnects.
pub(super) const CLIENT_QUEUE: usize = 4096;

/// How often the hub checks whether each profile signed in or out: two files' metadata per
/// profile, and `claude auth status` for a profile whose files changed.
const SIGN_IN_CHECK: Duration = Duration::from_secs(3);
/// How often the hub looks for working agents that turned quiet.
const QUIET_CHECK: Duration = Duration::from_secs(1);
/// How often the hub deletes the sessions set aside long ago.
const ASIDE_CHECK: Duration = Duration::from_secs(24 * 60 * 60);

/// The least time between two details events of one agent. A subagent's burst of tool calls
/// changes the details many times a second.
const DETAILS_SPACING: Duration = Duration::from_millis(200);

/// Owns every agent and the daemon's state. Only its task touches them.
pub(crate) struct Hub {
    pub(super) state: StateDir,
    /// The id the welcome gives each client.
    pub(super) daemon_id: DaemonId,
    pub(super) config: DaemonConfig,
    /// The daemon's MCP server each agent's `claude` gets. `None` when the daemon's caller gave
    /// none.
    pub(super) agent_tools: Option<AgentTools>,
    pub(super) agents: BTreeMap<AgentId, Agent>,
    pub(super) next_agent: AgentId,
    pub(super) replay_floor: Option<Seq>,
    pub(super) settings: DaemonSettings,
    /// Each profile's plan usage, once one of its agents reported it.
    pub(super) plan_usage: BTreeMap<ProfileId, PlanUsage>,
    /// What each profile's agents spent, as `account-spend.json` keeps it.
    pub(super) spend: SpendFile,
    pub(super) logs: EventLogs,
    pub(super) last_seq: Option<Seq>,
    pub(super) clients: Clients,
    /// For the process tasks and the helper tasks, which report to the hub.
    pub(super) inputs: mpsc::Sender<HubInput>,
    /// Samples the machine's load while clients ask for it.
    pub(super) load: LoadSampler,
    /// Whether each profile was signed in at the last periodic check.
    pub(super) sign_ins: BTreeMap<ProfileId, SignIn>,
    /// What the last checks found of each profile's login, which the next periodic check asks
    /// Claude Code about again only once its files changed.
    pub(super) known_logins: BTreeMap<ProfileId, KnownLogin>,
    /// A periodic check of the profiles' logins runs.
    pub(super) checking_sign_ins: bool,
    /// The profiles that signed in since the check that runs began.
    pub(super) signed_in_now: BTreeSet<ProfileId>,
    pub(super) terminals: Terminals,
    /// Where a terminal of the machine starts when the client names no folder.
    pub(super) home: Option<PathBuf>,
    /// What the agents closed a moment ago were given, for an undo that resumes their session.
    pub(super) closed_choices: ClosedChoices,
    /// The sessions each ACP profile's program listed last, newest first.
    pub(super) program_sessions: BTreeMap<ProfileId, Vec<PastSession>>,
    /// The requests that wait for the program of an ACP profile, which lists its sessions now.
    pub(super) program_lists: BTreeMap<ProfileId, Vec<ListWait>>,
    /// The agents' folders whose repository a task reads: one task per folder, however many
    /// agents it holds.
    pub(super) repository_reads: BTreeSet<PathBuf>,
    /// The new agents whose first `claude` starts. Each is listed once it runs.
    pub(super) new_agents: BTreeMap<AgentId, StartingAgent>,
    /// The forks whose copy of the session is under way. They are not agents yet.
    pub(super) fork_copies: Vec<ForkCopy>,
    /// The places a task takes a session out of.
    pub(super) clearing: Vec<Clearing>,
    /// Taken by each copy of a Codex thread.
    pub(super) thread_copies: Arc<Mutex<()>>,
    pub(super) transfers: Transfers,
    /// The places of the `claude` and `codex` processes started for one question each.
    pub(super) harness_probes: Arc<Semaphore>,
    /// The sign-ins from the app that wait for the user.
    pub(super) code_sign_ins: BTreeMap<ProfileId, CodeSignIn>,
    /// Numbers them, so that the end of an earlier one ends no later one.
    pub(super) code_sign_ins_started: u64,
    /// The version of Claude Code on the machine, and its update.
    pub(super) claude_code: ClaudeCodeStatus,
    /// The scheduled tasks, as `tasks.json` keeps them.
    pub(super) tasks: TasksFile,
    /// The tasks whose run starts a new agent now.
    pub(super) task_runs_starting: BTreeSet<TaskId>,
    pub(super) model_servers: ModelServers,
}

pub(super) struct Agent {
    pub(super) record: AgentRecord,
    pub(super) harness: Harness,
    pub(super) view: AgentView,
    /// `None` while the agent is exited. A stopped agent keeps it, with its stdin closed and
    /// `record.running` false, until the process ends.
    pub(super) process: Option<ProcessHandle<ControlPurpose>>,
    /// When `process` started, once one did.
    pub(super) process_since: Option<SystemTime>,
    /// Counts the agent's processes, so that a late event of an old one is ignored.
    pub(super) generation: u32,
    /// A task starts `claude` for the agent, as process `generation`. Prompts wait in `queue`
    /// until it runs.
    pub(super) starting: bool,
    /// Prompts held while the agent works, or while its model starts, sent one per turn.
    pub(super) queue: VecDeque<QueuedPrompt>,
    pub(super) model_gate: ModelGate,
    /// Set while its process has the login of before its profile's change: when to try a restart.
    pub(super) old_login: Option<OldLogin>,
    /// The move `agent.change_folder` asked for, until the agent runs in its new place.
    pub(super) moving: Option<PendingMove>,
    /// The restart that waits for the agent's process to end.
    pub(super) restarting: Option<Restart>,
    /// The `agent.history` requests that wait for the program to repeat the conversation.
    pub(super) history_waits: Vec<HistoryWait>,
    pub(super) details_out: DetailsOut,
    /// The prompts the daemon sends at a set time, which outlive `claude`, as its file keeps them.
    pub(super) scheduled: ScheduledFile,
}

impl Agent {
    /// The conversation the agent goes on with is still to come from its program.
    pub(super) fn awaits_past(&self) -> bool {
        self.record.taken_up == Some(TakenUp::ToShow) && (self.starting || self.process.is_some())
    }
}

/// An `agent.history` request that waits for the conversation.
pub(super) struct HistoryWait {
    pub(super) params: HistoryParams,
    pub(super) reply: Reply,
}

/// How an agent's details go out: whole in the agent's first details event, then as updates of
/// the parts that changed.
#[derive(Default)]
pub(super) struct DetailsOut {
    /// The whole details as the last details event left them, as a `DetailsChanged` frame at
    /// that event's seq, which a replay sends in place of the details events before it.
    latest: Option<DetailsFrame>,
    /// What the clients hold since the last details event. `None` before the first one since
    /// the daemon started: a client may hold any details then, so the first one goes out whole.
    sent: Option<SentDetails>,
    /// A change that waits for [`DETAILS_SPACING`] to pass since the last one. A later change
    /// replaces it.
    held: Option<AgentDetails>,
}

/// The details of an agent's last details event.
struct SentDetails {
    details: AgentDetails,
    at: Instant,
}

/// What becomes of a details change.
#[derive(Debug, PartialEq)]
enum Spaced {
    /// It goes out now, as these events.
    Send(Vec<Event>),
    /// It waits. The first change held asks to be woken in `wake_in`; a later one replaces it.
    Held { wake_in: Option<Duration> },
    /// The clients already hold these details.
    Unchanged,
}

impl DetailsOut {
    /// Sends a change at once, unless the last one went out less than [`DETAILS_SPACING`] before
    /// `now`. A change of the waiting prompts goes out at once, in its place among the transcript
    /// events: a client matches the two to show a message once. So does a change of the scheduled
    /// prompts, which the user waits to see after a click.
    fn space(&mut self, agent: AgentId, details: AgentDetails, now: Instant) -> Spaced {
        let wait = self
            .sent
            .as_ref()
            .filter(|sent| {
                sent.details.waiting_prompts == details.waiting_prompts
                    && sent.details.scheduled_prompts == details.scheduled_prompts
            })
            .map(|sent| DETAILS_SPACING.saturating_sub(now.saturating_duration_since(sent.at)))
            .filter(|wait| !wait.is_zero());
        let Some(wait) = wait else {
            return self.send(agent, details, now);
        };
        let first = self.held.replace(details).is_none();
        Spaced::Held {
            wake_in: first.then_some(wait),
        }
    }

    /// The change held, which goes out at `now`.
    fn take_held(&mut self, agent: AgentId, now: Instant) -> Spaced {
        match self.held.take() {
            Some(details) => self.send(agent, details, now),
            None => Spaced::Unchanged,
        }
    }

    /// The events that bring the clients from the details they hold to `details`. A change of the
    /// scheduled prompts goes alone, after the others: an app that predates them cannot read that
    /// event, and skips it alone.
    fn send(&mut self, agent: AgentId, details: AgentDetails, now: Instant) -> Spaced {
        self.held = None;
        let events = match &self.sent {
            None => vec![Event::DetailsChanged {
                agent,
                details: details.clone(),
            }],
            Some(sent) => {
                let changes = details.changes_since(&sent.details);
                if changes.is_empty() {
                    return Spaced::Unchanged;
                }
                let (scheduled, others): (Vec<DetailsChange>, Vec<DetailsChange>) = changes
                    .into_iter()
                    .partition(|change| matches!(change, DetailsChange::ScheduledPrompts { .. }));
                [others, scheduled]
                    .into_iter()
                    .filter(|changes| !changes.is_empty())
                    .map(|changes| Event::DetailsUpdated { agent, changes })
                    .collect()
            }
        };
        self.sent = Some(SentDetails { details, at: now });
        Spaced::Send(events)
    }
}

impl Agent {
    /// The details as the clients hold them from the last details event. Before the first one,
    /// which goes out whole, the view's.
    pub(super) fn sent_details(&self) -> &AgentDetails {
        self.details_out
            .sent
            .as_ref()
            .map_or(self.view.details(), |sent| &sent.details)
    }
}

pub(super) struct QueuedPrompt {
    /// `None` for a prompt the transcript does not show, such as `/effort high`.
    pub(super) id: Option<PromptId>,
    pub(super) line: Line,
    pub(super) prompt: Prompt,
}

impl Hub {
    pub(crate) fn new(
        state: StateDir,
        config: DaemonConfig,
        agent_tools: Option<AgentTools>,
        restored: Restored,
        started_servers: StartedServers,
        inputs: mpsc::Sender<HubInput>,
    ) -> Self {
        let logs = EventLogs::new(state.events(), state.details());
        let mut details = restored.details;
        let agents: BTreeMap<AgentId, Agent> = restored
            .agents
            .into_iter()
            .map(|restored_agent| {
                let RestoredAgent {
                    record,
                    mut view,
                    harness,
                } = restored_agent;
                let latest = details.remove(&record.id).map(|latest| DetailsFrame {
                    seq: latest.seq,
                    frame: latest.frame,
                });
                let scheduled = load_scheduled(&state, record.id);
                view.set_scheduled_prompts(scheduled.summaries());
                let agent = Agent {
                    record,
                    harness,
                    view,
                    scheduled,
                    process: None,
                    process_since: None,
                    generation: 0,
                    starting: false,
                    queue: VecDeque::new(),
                    model_gate: ModelGate::default(),
                    old_login: None,
                    moving: None,
                    restarting: None,
                    history_waits: Vec::new(),
                    details_out: DetailsOut {
                        latest,
                        ..DetailsOut::default()
                    },
                };
                (agent.record.id, agent)
            })
            .collect();
        let closed_choices = ClosedChoices::load(state.closed_sessions_file());
        let runs = agents.values().filter_map(|agent| agent.record.task);
        let mut tasks = tasks::load_tasks(&state.tasks_file(), runs);
        tasks::count_task_images(&state, &mut tasks);
        let spend = spend::load_spend(&state.spend_file());
        Self {
            state,
            daemon_id: restored.daemon_id,
            config,
            agent_tools,
            agents,
            next_agent: restored.next_agent,
            replay_floor: restored.replay_floor,
            settings: restored.settings,
            plan_usage: restored.plan_usage,
            spend,
            logs,
            last_seq: restored.last_seq,
            clients: Clients::default(),
            inputs,
            load: LoadSampler::default(),
            sign_ins: BTreeMap::new(),
            known_logins: BTreeMap::new(),
            checking_sign_ins: false,
            signed_in_now: BTreeSet::new(),
            terminals: Terminals::default(),
            home: terminals::home_folder(),
            closed_choices,
            program_sessions: BTreeMap::new(),
            program_lists: BTreeMap::new(),
            repository_reads: BTreeSet::new(),
            new_agents: BTreeMap::new(),
            fork_copies: Vec::new(),
            clearing: Vec::new(),
            thread_copies: Arc::default(),
            transfers: Transfers::default(),
            harness_probes: Arc::new(Semaphore::new(claude_probe::MAX_PROBES)),
            code_sign_ins: BTreeMap::new(),
            code_sign_ins_started: 0,
            claude_code: ClaudeCodeStatus::default(),
            tasks,
            task_runs_starting: BTreeSet::new(),
            model_servers: ModelServers::new(started_servers),
        }
    }

    /// Resumes the agents that were running, then serves inputs until the daemon stops. Every
    /// [`SIGN_IN_CHECK`], it checks whether each profile signed in or out.
    pub(crate) async fn run(mut self, mut inputs: mpsc::Receiver<HubInput>) {
        if let Err(error) = self.state.clear_incoming() {
            tracing::warn!(%error, "cannot delete the transfers of an earlier daemon");
        }
        self.end_unfinished_copies();
        self.take_over_model_servers();
        self.start_restored_agents();
        self.send_due_scheduled(now());
        self.run_due_tasks(now());
        let mut checks = tokio::time::interval(SIGN_IN_CHECK);
        checks.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut quiet = tokio::time::interval(QUIET_CHECK);
        quiet.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut aside = tokio::time::interval(ASIDE_CHECK);
        aside.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                input = inputs.recv() => match input {
                    Some(input) => self.handle(input),
                    None => return,
                },
                _ = checks.tick() => self.check_sign_ins(),
                _ = quiet.tick() => {
                    self.check_quiet();
                    self.send_due_scheduled(now());
                    self.run_due_tasks(now());
                    self.end_idle_transfers(Instant::now());
                    self.stop_idle_model_servers(Instant::now());
                    self.restart_with_old_login(Instant::now());
                }
                _ = aside.tick() => self.clean_set_aside(),
            }
        }
    }

    /// Deletes the sessions set aside long ago, in a task.
    fn clean_set_aside(&self) {
        let folder = self.state.set_aside();
        tokio::task::spawn_blocking(move || {
            if let Err(error) = session_copy::clean_aside(&folder, SystemTime::now()) {
                tracing::warn!(%error, "cannot delete the sessions set aside");
            }
        });
    }

    /// Marks the working agents that turned quiet, and publishes each one that did.
    fn check_quiet(&mut self) {
        let now = now();
        let mut quiet: Vec<AgentId> = Vec::new();
        for (id, agent) in &mut self.agents {
            if agent.view.check_quiet(now) {
                quiet.push(*id);
            }
        }
        for agent in quiet {
            self.publish(agent);
        }
    }

    pub(super) fn handle(&mut self, input: HubInput) {
        match input {
            HubInput::Connect {
                last_seq,
                attached_output_only,
                reply,
            } => {
                let output_of = if attached_output_only {
                    OutputOf::Attached(BTreeSet::new())
                } else {
                    OutputOf::EveryTerminal
                };
                let registration = self.register(last_seq, output_of);
                // The connection may have closed meanwhile.
                let _ = reply.send(registration);
            }
            HubInput::Request { request, reply } => self.request(request, reply),
            HubInput::SessionsSearch {
                params,
                cancel,
                progress,
                reply,
            } => self.sessions_search(params, cancel, progress, reply),
            HubInput::ClientRequest {
                client,
                request,
                reply,
            } => self.client_request(client, request, reply),
            HubInput::ClientLeft { client } => {
                self.clients.remove(client);
                let resized = self.terminals.client_left(client);
                self.send_resized(resized);
            }
            #[cfg(unix)]
            HubInput::AgentOfProcess { process, reply } => {
                // The connection may have closed meanwhile.
                let session = self.agent_of_process(process).map(|agent| AgentSession {
                    agent,
                    daemon_id: self.daemon_id.clone(),
                    agent_tools: self.agent_tools.is_some(),
                });
                let _ = reply.send(session);
            }
            HubInput::Process {
                agent,
                generation,
                event,
            } => self.process_event(agent, generation, event),
            HubInput::SessionFound {
                found,
                folder,
                asked_at,
                reply,
            } => self.resume_session(*found, folder, asked_at, reply),
            HubInput::ProgramSessionsListed { asked, listed } => {
                self.program_sessions_listed(&asked, listed);
            }
            HubInput::FolderResolved {
                folder,
                request,
                reply,
            } => self.folder_resolved(folder, request, reply),
            HubInput::ProcessStarted { start, started } => self.process_started(*start, started),
            HubInput::ForkCopied {
                fork,
                copied,
                reply,
            } => self.fork_copied(*fork, copied, reply),
            HubInput::MoveCopied {
                agent,
                before,
                there,
                copied,
                reply,
            } => self.move_copied(agent, before, there, copied, reply),
            HubInput::OriginalSetAside {
                agent,
                clearing,
                kept,
                reply,
            } => {
                self.place_cleared(&clearing);
                self.original_set_aside(agent, kept, reply);
            }
            HubInput::PlaceCleared { clearing } => self.place_cleared(&clearing),
            HubInput::ModelServer { server, news } => self.model_server_news(server, news),
            HubInput::CopyProgress(progress) => self.copy_progress(progress),
            HubInput::ExportListed {
                agent,
                action,
                files,
                reply,
            } => self.export_listed(agent, action, files, reply),
            HubInput::Left { agent, kept, reply } => self.left(agent, kept, reply),
            HubInput::ImportWritten {
                transfer,
                incoming,
                answer,
                reply,
            } => self.import_written(transfer, incoming, answer, reply),
            HubInput::ImportLanded {
                transfer,
                landed,
                reply,
            } => self.import_landed(transfer, landed, reply),
            HubInput::ProfilesChecked {
                profiles,
                logins,
                reply,
            } => self.profiles_checked(profiles, &logins, reply),
            HubInput::SignInsChecked(check) => self.sign_ins_checked(check),
            HubInput::UsageRead {
                profile,
                read,
                reply,
            } => self.usage_read(profile, read, reply),
            HubInput::CodeSignInEnded {
                profile,
                serial,
                error,
            } => self.code_sign_in_ended(profile, serial, error),
            HubInput::VersionRead { version, then } => self.version_read(version, then),
            HubInput::HarnessUpdated { ran, version } => self.harness_updated(ran, version),
            HubInput::RestartChecked { checked, restart } => self.restart_checked(checked, restart),
            HubInput::TaskRunStarted {
                task,
                at,
                result,
                reply,
            } => self.task_run_started(task, at, result, reply),
            HubInput::RestoredCost {
                agent,
                generation,
                cost,
            } => self.restored_cost(agent, generation, cost),
            HubInput::DetailsDue { agent } => self.send_held_details(agent),
            HubInput::RepositoryRead { folder, read } => self.repository_read(&folder, read),
            HubInput::ShellsFound {
                agent,
                shells,
                reply,
            } => self.shells_found(agent, shells, reply),
            HubInput::TerminalSpawned {
                client,
                kind,
                terminal,
                spawned,
                reply,
            } => self.terminal_spawned(client, kind, terminal, spawned, reply),
            HubInput::TerminalOutput { terminal, data } => self.terminal_output(terminal, &data),
            HubInput::TerminalExited { terminal, code } => self.terminal_exited(terminal, code),
        }
    }

    fn register(&mut self, last_seq: Option<Seq>, output_of: OutputOf) -> Registration {
        let (sender, frames) = mpsc::channel(CLIENT_QUEUE);
        let joined = match last_seq {
            Some(after) if self.can_replay(after) => Joined::Replay {
                after,
                upto: self.last_seq,
                events: self.logs.folder().to_owned(),
                details: self
                    .agents
                    .values()
                    .filter_map(|agent| agent.details_out.latest.clone())
                    .filter(|latest| latest.seq > after)
                    .collect(),
            },
            Some(_) | None => Joined::Snapshot(Box::new(self.snapshot())),
        };
        Registration {
            client: self.clients.add(sender, output_of),
            joined,
            daemon_id: self.daemon_id.clone(),
            frames,
            agent_tools: self.agent_tools.is_some(),
            claude_command: self.claude_command_text(),
            home: self.home.clone(),
        }
    }

    /// Whether the logs hold every event after `after`.
    fn can_replay(&self, after: Seq) -> bool {
        // A client ahead of the daemon saw another state folder.
        let known = self.last_seq.is_some_and(|last| after <= last);
        let kept = self.replay_floor.is_none_or(|floor| after >= floor);
        known && kept
    }

    pub(super) fn snapshot(&self) -> Snapshot {
        let profiles = self.profiles();
        let other_plan_usage: Vec<ProfilePlanUsage> = profiles
            .iter()
            .filter(|profile| !profile.id.is_default())
            .filter_map(|profile| {
                let usage = self.plan_usage.get(&profile.id)?.clone();
                Some(ProfilePlanUsage {
                    profile: profile.id,
                    usage,
                })
            })
            .collect();
        Snapshot {
            agents: self
                .agents
                .values()
                .map(|agent| agent.view.summary().clone())
                .collect(),
            plan_usage: self
                .plan_usage
                .get(&ProfileId::DEFAULT)
                .cloned()
                .unwrap_or_default(),
            settings: self.settings.shared.clone(),
            last_seq: self.last_seq,
            profiles,
            other_plan_usage,
        }
    }

    /// Numbers an event, logs it, and sends it to every client.
    pub(super) fn emit(&mut self, log: LogName, event: Event) {
        let Some((seq, frame)) = self.number(event) else {
            return;
        };
        if let Err(error) = self.logs.append(log, &frame) {
            tracing::error!(error = %crate::hub::errors::chain(&error), "cannot log an event");
            self.lost_from_logs(seq);
        }
        self.clients.send_event(&frame);
    }

    fn emit_all_details(&mut self, agent: AgentId, events: Vec<Event>) {
        for event in events {
            self.emit_details(agent, event);
        }
    }

    /// Numbers an agent's details event and sends it to every client. Its details file takes the
    /// whole details instead of its log, as a `DetailsChanged` frame at the event's seq.
    fn emit_details(&mut self, agent: AgentId, event: Event) {
        let Some((seq, frame)) = self.number(event) else {
            // The clients did not get the change: the next details go out whole.
            if let Some(found) = self.agents.get_mut(&agent) {
                found.details_out.sent = None;
            }
            return;
        };
        self.save_details(agent, seq);
        self.clients.send_event(&frame);
    }

    /// Saves an agent's whole details at `seq`, for a replay and for a restart.
    fn save_details(&mut self, agent: AgentId, seq: Seq) {
        let Some(found) = self.agents.get_mut(&agent) else {
            return;
        };
        let whole = ServerMessage::Event(EventRecord {
            seq,
            event: Event::DetailsChanged {
                agent,
                details: found.sent_details().clone(),
            },
        });
        let saved = match Frame::encode(&whole) {
            Ok(frame) => {
                found.details_out.latest = Some(DetailsFrame {
                    seq,
                    frame: frame.as_bytes().to_vec(),
                });
                self.logs
                    .save_details(agent, &frame)
                    .map_err(|error| crate::hub::errors::chain(&error))
            }
            Err(error) => Err(error.to_string()),
        };
        if let Err(error) = saved {
            tracing::error!(%error, "cannot save an agent's details");
            self.lost_from_logs(seq);
        }
    }

    /// Gives an event the next sequence number, and encodes it. `None` when it cannot go out.
    fn number(&mut self, event: Event) -> Option<(Seq, Frame)> {
        let seq = match self.last_seq {
            Some(last) => last.next(),
            None => Some(Seq::new(1)),
        };
        let Some(seq) = seq else {
            tracing::error!("no sequence number left: an event is lost");
            return None;
        };
        let frame = match Frame::encode(&ServerMessage::Event(EventRecord { seq, event })) {
            Ok(frame) => frame,
            Err(error) => {
                tracing::error!(%error, "cannot encode an event: it is lost");
                return None;
            }
        };
        self.last_seq = Some(seq);
        Some((seq, frame))
    }

    /// The logs lack the event `seq`: a client that saw less can no longer replay from them.
    fn lost_from_logs(&mut self, seq: Seq) {
        self.replay_floor = Some(seq);
        self.save_agents();
    }

    /// Emits what changed in an agent's view. A details change waits when the last one went out
    /// less than [`DETAILS_SPACING`] ago.
    pub(super) fn publish(&mut self, agent: AgentId) {
        let Some(found) = self.agents.get_mut(&agent) else {
            return;
        };
        let events = found.view.take_events();
        for event in events {
            match event {
                Event::DetailsChanged { agent, details } => self.space_details(agent, details),
                event => self.emit(LogName::Agent(agent), event),
            }
        }
        self.answer_history_waits(agent);
    }

    /// Sends what changed in the details now, or holds them until [`DETAILS_SPACING`] passed since
    /// the last ones. Details held replace those held before.
    fn space_details(&mut self, agent: AgentId, details: AgentDetails) {
        self.space_details_at(agent, details, Instant::now());
    }

    /// [`Hub::space_details`] at `now`, which a test fixes so that its changes fall within the
    /// spacing however slow the machine.
    fn space_details_at(&mut self, agent: AgentId, details: AgentDetails, now: Instant) {
        let Some(found) = self.agents.get_mut(&agent) else {
            return;
        };
        // Without a runtime, as in some tests, nothing would send them later.
        let Ok(runtime) = Handle::try_current() else {
            if let Spaced::Send(events) = found.details_out.send(agent, details, now) {
                self.emit_all_details(agent, events);
            }
            return;
        };
        match found.details_out.space(agent, details, now) {
            Spaced::Send(events) => self.emit_all_details(agent, events),
            Spaced::Held {
                wake_in: Some(wait),
            } => {
                let inputs = self.inputs.clone();
                runtime.spawn(async move {
                    tokio::time::sleep(wait).await;
                    // The hub may have stopped meanwhile.
                    let _ = inputs.send(HubInput::DetailsDue { agent }).await;
                });
            }
            Spaced::Held { wake_in: None } | Spaced::Unchanged => {}
        }
    }

    /// Sends the details change that waited, if any.
    pub(super) fn send_held_details(&mut self, agent: AgentId) {
        let Some(found) = self.agents.get_mut(&agent) else {
            return;
        };
        if let Spaced::Send(events) = found.details_out.take_held(agent, Instant::now()) {
            self.emit_all_details(agent, events);
        }
    }

    pub(super) fn save_agents(&self) {
        let file = AgentsFile {
            next_agent: self.next_agent,
            replay_floor: self.replay_floor,
            agents: self.agents.values().filter_map(saved_record).collect(),
        };
        if let Err(error) = file.save(&self.state.agents_file()) {
            tracing::error!(error = %crate::hub::errors::chain(&error), "cannot save the agents");
        }
    }

    pub(super) fn raw_log_path(&self, agent: AgentId) -> PathBuf {
        self.state.raw_log(agent)
    }

    /// A hub on the state folder `folder`, whose `claude` cannot start, and with no task.
    #[cfg(test)]
    pub(super) fn for_tests(folder: &std::path::Path) -> Self {
        Self::for_tests_with_inputs(folder).0
    }

    /// A hub for tests, and the inputs its tasks send it, for the test to hand back.
    #[cfg(test)]
    pub(super) fn for_tests_with_inputs(
        folder: &std::path::Path,
    ) -> (Self, mpsc::Receiver<HubInput>) {
        let state = StateDir::create(folder).unwrap();
        let restored = crate::hub::restore(&state, &folder.join("claude")).unwrap();
        let config = DaemonConfig {
            state_dir: folder.to_owned(),
            claude_program: folder.join("no-claude"),
            codex_program: folder.join("no-codex"),
            claude_config_dir: folder.join("claude"),
            claude_config_source: crate::daemon_config::ClaudeConfigSource::Home,
        };
        let (inputs, received) = mpsc::channel(16);
        let started = StartedServers::new(state.model_servers_file());
        (
            Self::new(state, config, None, restored, started, inputs),
            received,
        )
    }

    /// Hands the hub what its tasks send it until `answered` has its answer.
    #[cfg(test)]
    pub(super) async fn await_answer(
        &mut self,
        inputs: &mut mpsc::Receiver<HubInput>,
        mut answered: oneshot::Receiver<ResponseResult>,
    ) -> Result<ResponseBody, ErrorBody> {
        loop {
            // A task may answer by itself, with no input to the hub.
            tokio::select! {
                biased;
                result = &mut answered => {
                    return result.expect("the request was dropped").into_result();
                }
                input = tokio::time::timeout(Duration::from_secs(10), inputs.recv()) => {
                    let input = input
                        .expect("the hub got no input in time")
                        .expect("the hub's inputs closed");
                    self.handle(input);
                }
            }
        }
    }

    /// Sends `request` to the hub, then hands the hub what its tasks send it until it answers.
    #[cfg(test)]
    pub(super) async fn ask(
        &mut self,
        inputs: &mut mpsc::Receiver<HubInput>,
        request: Request,
    ) -> Result<ResponseBody, ErrorBody> {
        use crate::hub::ClientId;

        let (reply, answered) = oneshot::channel();
        self.client_request(ClientId::for_test(0), request, reply);
        self.await_answer(inputs, answered).await
    }
}

/// The record a restarted daemon goes on with. Until Claude Code answers, an agent that moves is
/// still in its old place, and one that comes from another machine still there.
fn saved_record(agent: &Agent) -> Option<AgentRecord> {
    let mut record = agent.record.clone();
    if let Some(pending) = &agent.moving {
        if pending.is_landing() {
            return None;
        }
        if let Some(place) = pending.goes_back_to() {
            record.folder.clone_from(&place.folder);
            record.profile = place.profile;
        }
    }
    Some(record)
}

/// The scheduled prompts of `agent`, or none when its file does not read.
fn load_scheduled(state: &StateDir, agent: AgentId) -> ScheduledFile {
    ScheduledFile::load(&state.scheduled_file(agent)).unwrap_or_else(|error| {
        tracing::error!(
            error = %crate::hub::errors::chain(&error),
            "cannot read an agent's scheduled prompts"
        );
        ScheduledFile::default()
    })
}

pub(super) fn now() -> Timestamp {
    Timestamp::from_system_time(SystemTime::now()).unwrap_or(Timestamp::from_unix_millis(0))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use cockpit_protocol::{
        AgentParams, BackgroundTaskId, HarnessKind, ItemId, Mark, Position, PromptId, Request,
        ResponseBody, ResponseResult, ScheduledPrompt, ScheduledPromptId, SendTrigger, Settings,
        Subagent, SubagentRun, SubagentStatus, SubagentToolCall, TaskListItem, TaskStatus,
        WaitingPrompt, WaitingState,
    };
    use tokio::sync::oneshot;

    use crate::store::{ResumeAs, for_each_event};

    use super::*;

    /// A state folder at `folder` with one stopped agent, 1.
    fn state_with_agent(folder: &Path) -> AgentId {
        let state = StateDir::create(folder).unwrap();
        let agent = AgentId::new(1);
        AgentsFile {
            next_agent: AgentId::new(2),
            replay_floor: None,
            agents: vec![AgentRecord {
                id: agent,
                title: "Fix the cart".to_owned(),
                folder: folder.join("work"),
                session: None,
                model: None,
                effort: None,
                mode: None,
                running: false,
                started_at: Timestamp::from_unix_millis(0),
                past: None,
                position: Position::default(),
                process: None,
                profile: ProfileId::DEFAULT,
                harness: HarnessKind::ClaudeCode,
                mark: Mark::Unmarked,
                resume_as: ResumeAs::Same,
                task: None,
                named: false,
                taken_up: None,
                options: Vec::new(),
                subagent_calls: Vec::new(),
            }],
        }
        .save(&state.agents_file())
        .unwrap();
        agent
    }

    /// A client of `hub`, which gets every frame it sends from now on.
    fn client(hub: &mut Hub) -> mpsc::Receiver<Frame> {
        let (client, frames) = mpsc::channel(16);
        hub.clients.push(client);
        frames
    }

    /// An event a client got.
    #[derive(Debug)]
    struct Received {
        seq: u64,
        event: Event,
        /// The size of its frame.
        bytes: usize,
    }

    fn received(frames: &mut mpsc::Receiver<Frame>) -> Vec<Received> {
        let mut received = Vec::new();
        while let Ok(frame) = frames.try_recv() {
            let Ok(ServerMessage::Event(record)) = serde_json::from_slice(frame.as_bytes()) else {
                panic!("expected an event");
            };
            received.push(Received {
                seq: record.seq.get(),
                event: record.event,
                bytes: frame.as_bytes().len(),
            });
        }
        received
    }

    /// The events the client got.
    fn received_events(frames: &mut mpsc::Receiver<Frame>) -> Vec<Event> {
        received(frames)
            .into_iter()
            .map(|received| received.event)
            .collect()
    }

    /// The seq and the details of each details frame a replay after `after` sends.
    fn replayed_details(hub: &mut Hub, after: u64) -> Vec<(u64, AgentDetails)> {
        let Joined::Replay { details, .. } = hub
            .register(Some(Seq::new(after)), OutputOf::EveryTerminal)
            .joined
        else {
            panic!("expected a replay");
        };
        details
            .into_iter()
            .map(|latest| {
                let Ok(ServerMessage::Event(EventRecord {
                    event: Event::DetailsChanged { details, .. },
                    ..
                })) = serde_json::from_slice(&latest.frame)
                else {
                    panic!("expected a details frame");
                };
                (latest.seq.get(), details)
            })
            .collect()
    }

    fn with_task(task: &str) -> AgentDetails {
        AgentDetails {
            tasks: vec![TaskListItem {
                content: task.to_owned(),
                status: TaskStatus::Pending,
                active_form: String::new(),
            }],
            ..AgentDetails::default()
        }
    }

    /// The details of an agent that ran many subagents, as many as the daemon keeps.
    fn busy_details() -> AgentDetails {
        let subagents = (1..=200)
            .map(|index: u32| Subagent {
                item: ItemId::new(index * 10),
                parent: index
                    .is_multiple_of(4)
                    .then(|| ItemId::new(index * 10 - 10)),
                description: format!("Review the checkout flow, part {index}"),
                agent_type: Some("general-purpose".to_owned()),
                run: if index.is_multiple_of(3) {
                    SubagentRun::Background
                } else {
                    SubagentRun::Foreground
                },
                status: SubagentStatus::Done,
                started_at: Timestamp::from_unix_millis(1_700_000_000_000 + u64::from(index)),
                ended_at: Some(Timestamp::from_unix_millis(1_700_000_090_000)),
                tokens: Some(24_800),
                tool_calls: 37,
                last_tool: Some(SubagentToolCall {
                    item: Some(ItemId::new(index * 10 + 7)),
                    tool: "Bash".to_owned(),
                    summary: "cargo test -p shop_cart checkout::tests".to_owned(),
                }),
                error: None,
                turn: 4,
                task: Some(BackgroundTaskId::new(format!("task-{index:04}"))),
            })
            .collect();
        AgentDetails {
            subagents,
            ..with_task("Review the checkout")
        }
    }

    #[test]
    fn a_subagents_tool_call_sends_that_subagent_alone() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("state");
        let agent = state_with_agent(&folder);
        let mut hub = Hub::for_tests(&folder);
        let mut frames = client(&mut hub);
        let before = busy_details();
        let mut after = before.clone();
        let busy = &mut after.subagents[150];
        busy.status = SubagentStatus::Running;
        busy.tool_calls += 1;
        busy.last_tool = Some(SubagentToolCall {
            item: Some(ItemId::new(9_001)),
            tool: "Grep".to_owned(),
            summary: "fn apply_discount".to_owned(),
        });
        let busy = busy.clone();

        hub.space_details(agent, before.clone());
        hub.space_details(agent, after.clone());

        let received = received(&mut frames);
        let [whole, update] = received.as_slice() else {
            panic!("expected two events, got {received:?}");
        };
        assert_eq!((whole.seq, update.seq), (1, 2));
        assert_eq!(
            whole.event,
            Event::DetailsChanged {
                agent,
                details: before,
            }
        );
        assert_eq!(
            update.event,
            Event::DetailsUpdated {
                agent,
                changes: vec![DetailsChange::Subagents {
                    changed: vec![busy],
                    removed: Vec::new(),
                }],
            }
        );
        let (whole, update) = (whole.bytes, update.bytes);
        assert!(whole > 50_000, "the whole details weigh {whole} bytes");
        assert!(update < 1_000, "the update weighs {update} bytes");
        assert_eq!(replayed_details(&mut hub, 1), [(2, after)]);
    }

    #[test]
    fn details_stay_out_of_the_log_and_a_replay_or_a_restart_gets_the_latest_whole() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("state");
        let agent = state_with_agent(&folder);
        let mut hub = Hub::for_tests(&folder);

        hub.space_details(agent, with_task("one"));
        hub.emit(LogName::Daemon, Event::SettingsChanged(Settings::default()));
        hub.space_details(agent, with_task("two"));
        let live = replayed_details(&mut hub, 0);
        let mut logged = Vec::new();
        for_each_event(&hub.logs.path(LogName::Agent(agent)), |record| {
            logged.push(record.seq.get());
        })
        .unwrap();
        let mut restarted = Hub::for_tests(&folder);

        assert_eq!(live, [(3, with_task("two"))]);
        assert!(logged.is_empty(), "the log holds details: {logged:?}");
        assert_eq!(restarted.last_seq, Some(Seq::new(3)));
        assert_eq!(replayed_details(&mut restarted, 2), [(3, with_task("two"))]);
        assert!(replayed_details(&mut restarted, 3).is_empty());
    }

    /// A client may hold details that the restarted daemon lost, as when the details file could
    /// not be written: the whole details bring it back to the daemon's.
    #[test]
    fn the_first_details_after_a_restart_go_out_whole() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("state");
        let agent = state_with_agent(&folder);
        let mut hub = Hub::for_tests(&folder);
        hub.space_details(agent, with_task("one"));
        hub.space_details(agent, with_task("two"));
        let mut restarted = Hub::for_tests(&folder);
        let mut frames = client(&mut restarted);

        restarted.space_details(agent, with_task("three"));
        restarted.space_details(agent, with_task("four"));

        let events = received_events(&mut frames);
        assert_eq!(
            events,
            [
                Event::DetailsChanged {
                    agent,
                    details: with_task("three"),
                },
                Event::DetailsUpdated {
                    agent,
                    changes: vec![DetailsChange::Tasks {
                        tasks: with_task("four").tasks,
                    }],
                },
            ]
        );
    }

    /// A change too large for a frame never reaches the clients, so the next one cannot build on
    /// it.
    #[test]
    fn after_a_change_that_cannot_go_out_the_next_details_go_out_whole() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("state");
        let agent = state_with_agent(&folder);
        let mut hub = Hub::for_tests(&folder);
        let mut frames = client(&mut hub);
        let first = AgentDetails {
            subagents: busy_details().subagents.into_iter().take(2).collect(),
            ..AgentDetails::default()
        };
        let mut lost = first.clone();
        lost.subagents[0].description = "x".repeat(cockpit_protocol::MAX_LINE_BYTES);
        lost.subagents[1].tool_calls += 1;
        let mut last = lost.clone();
        last.subagents[0]
            .description
            .clone_from(&first.subagents[0].description);

        hub.space_details(agent, first.clone());
        hub.space_details(agent, lost);
        hub.space_details(agent, last.clone());

        let events = received_events(&mut frames);
        assert_eq!(
            events,
            [
                Event::DetailsChanged {
                    agent,
                    details: first,
                },
                Event::DetailsChanged {
                    agent,
                    details: last,
                },
            ]
        );
    }

    #[test]
    fn a_quiet_stretch_publishes_one_summary_however_many_checks_see_it() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("state");
        let agent = state_with_agent(&folder);
        let mut hub = Hub::for_tests(&folder);
        let prompt = Prompt {
            text: "Fix the cart total".to_owned(),
            images: Vec::new(),
        };
        let started = Timestamp::from_unix_millis(1_000);
        hub.agents
            .get_mut(&agent)
            .unwrap()
            .view
            .add_prompt(&prompt, started);
        hub.publish(agent);

        hub.check_quiet();
        hub.check_quiet();

        let mut quiet = Vec::new();
        for_each_event(&hub.logs.path(LogName::Agent(agent)), |record| {
            if let Event::AgentUpdated(summary) = record.event {
                quiet.push(summary.quiet_since);
            }
        })
        .unwrap();
        assert_eq!(quiet.last(), Some(&Some(started)));
        assert_eq!(quiet.iter().filter(|since| since.is_some()).count(), 1);
    }

    #[tokio::test]
    async fn a_held_details_change_goes_out_when_it_is_due() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("state");
        let agent = state_with_agent(&folder);
        let (mut hub, mut inputs) = Hub::for_tests_with_inputs(&folder);
        let mut frames = client(&mut hub);

        let now = Instant::now();

        hub.space_details_at(agent, with_task("one"), now);
        // A hub slower than the spacing between two changes, as on a busy machine.
        std::thread::sleep(DETAILS_SPACING + Duration::from_millis(50));
        hub.space_details_at(agent, with_task("two"), now);
        hub.space_details_at(agent, with_task("three"), now);
        let sent_at_once = received(&mut frames).len();
        let due = inputs.recv().await.unwrap();
        hub.handle(due);

        let events = received_events(&mut frames);
        assert_eq!(sent_at_once, 1, "the second and third changes wait");
        assert_eq!(
            events,
            [Event::DetailsUpdated {
                agent,
                changes: vec![DetailsChange::Tasks {
                    tasks: with_task("three").tasks,
                }],
            }]
        );
        assert_eq!(replayed_details(&mut hub, 0), [(2, with_task("three"))]);
    }

    /// The answer holds the details a client has from the events up to its `last_seq`, so that
    /// each later update applies to them. A change held for the spacing goes out first, so the
    /// answer is current.
    #[tokio::test]
    async fn the_details_answer_holds_what_the_events_sent() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("state");
        let agent = state_with_agent(&folder);
        let mut hub = Hub::for_tests(&folder);
        let mut frames = client(&mut hub);
        let now = Instant::now();
        hub.space_details_at(agent, with_task("one"), now);
        hub.space_details_at(agent, with_task("two"), now);
        let held = received(&mut frames).len();
        let (reply, answer) = oneshot::channel();

        hub.request(Request::AgentDetails(AgentParams { agent }), reply);

        let seqs: Vec<u64> = received(&mut frames)
            .into_iter()
            .map(|received| received.seq)
            .collect();
        assert_eq!(held, 1, "the second change waits");
        assert_eq!(seqs, [2], "the held change goes out before the answer");
        assert_eq!(
            answer.await.unwrap(),
            ResponseResult::Ok(ResponseBody::Details {
                details: Box::new(with_task("two")),
                last_seq: Some(Seq::new(2)),
            })
        );
    }

    fn waiting(text: &str) -> AgentDetails {
        AgentDetails {
            waiting_prompts: vec![WaitingPrompt {
                id: PromptId::new(1),
                text: text.to_owned(),
                image_count: 0,
                state: WaitingState::Sent,
                sent_at: None,
            }],
            ..AgentDetails::default()
        }
    }

    fn update(changes: Vec<DetailsChange>) -> Spaced {
        Spaced::Send(vec![Event::DetailsUpdated {
            agent: AgentId::new(1),
            changes,
        }])
    }

    #[test]
    fn changes_close_together_wait_and_the_last_one_goes_out() {
        let agent = AgentId::new(1);
        let start = Instant::now();
        let mut out = DetailsOut::default();

        let first = out.space(agent, with_task("one"), start);
        let second = out.space(agent, with_task("two"), start + Duration::from_millis(50));
        let third = out.space(agent, with_task("three"), start + Duration::from_millis(80));
        let held = out.take_held(agent, start + DETAILS_SPACING);
        let later = out.space(
            agent,
            with_task("four"),
            start + DETAILS_SPACING + DETAILS_SPACING,
        );

        assert_eq!(
            first,
            Spaced::Send(vec![Event::DetailsChanged {
                agent,
                details: with_task("one"),
            }])
        );
        assert_eq!(
            second,
            Spaced::Held {
                wake_in: Some(Duration::from_millis(150))
            }
        );
        assert_eq!(third, Spaced::Held { wake_in: None });
        assert_eq!(
            held,
            update(vec![DetailsChange::Tasks {
                tasks: with_task("three").tasks,
            }])
        );
        assert_eq!(
            later,
            update(vec![DetailsChange::Tasks {
                tasks: with_task("four").tasks,
            }])
        );
    }

    #[test]
    fn details_that_change_back_while_held_send_nothing() {
        let agent = AgentId::new(1);
        let start = Instant::now();
        let mut out = DetailsOut::default();

        out.space(agent, with_task("one"), start);
        out.space(agent, with_task("two"), start + Duration::from_millis(50));
        out.space(agent, with_task("one"), start + Duration::from_millis(80));
        let held = out.take_held(agent, start + DETAILS_SPACING);

        assert_eq!(held, Spaced::Unchanged);
    }

    #[test]
    fn a_change_of_the_waiting_prompts_goes_out_at_once() {
        let agent = AgentId::new(1);
        let start = Instant::now();
        let mut out = DetailsOut::default();

        out.space(agent, AgentDetails::default(), start);
        let changed = out.space(
            agent,
            waiting("Then run the tests"),
            start + Duration::from_millis(10),
        );

        assert_eq!(
            changed,
            update(vec![DetailsChange::WaitingPrompts {
                waiting_prompts: waiting("Then run the tests").waiting_prompts,
            }])
        );
    }

    /// An app that predates scheduled prompts cannot read their change, and skips its event alone.
    #[test]
    fn a_change_of_the_scheduled_prompts_goes_in_an_event_of_its_own_after_the_others() {
        let agent = AgentId::new(1);
        let start = Instant::now();
        let mut out = DetailsOut::default();
        let scheduled = ScheduledPrompt {
            id: ScheduledPromptId::new(1),
            text: "continue".to_owned(),
            image_count: 0,
            at: Timestamp::from_unix_millis(5_000),
            trigger: SendTrigger::LimitReset,
            created_at: Timestamp::from_unix_millis(1_000),
            failed: None,
            task: None,
        };
        let both = AgentDetails {
            scheduled_prompts: vec![scheduled.clone()],
            ..with_task("two")
        };

        out.space(agent, with_task("one"), start);
        let changed = out.space(agent, both, start + Duration::from_millis(10));

        assert_eq!(
            changed,
            Spaced::Send(vec![
                Event::DetailsUpdated {
                    agent,
                    changes: vec![DetailsChange::Tasks {
                        tasks: with_task("two").tasks,
                    }],
                },
                Event::DetailsUpdated {
                    agent,
                    changes: vec![DetailsChange::ScheduledPrompts {
                        scheduled_prompts: vec![scheduled],
                    }],
                },
            ])
        );
    }

    #[test]
    fn a_change_of_the_waiting_prompts_takes_the_held_change_with_it() {
        let agent = AgentId::new(1);
        let start = Instant::now();
        let mut out = DetailsOut::default();
        let both = AgentDetails {
            tasks: with_task("two").tasks,
            ..waiting("Then run the tests")
        };

        out.space(agent, with_task("one"), start);
        let held = out.space(agent, with_task("two"), start + Duration::from_millis(10));
        let changed = out.space(agent, both.clone(), start + Duration::from_millis(20));
        let due = out.take_held(agent, start + DETAILS_SPACING);

        assert_eq!(
            held,
            Spaced::Held {
                wake_in: Some(Duration::from_millis(190))
            }
        );
        assert_eq!(
            changed,
            update(vec![
                DetailsChange::Tasks { tasks: both.tasks },
                DetailsChange::WaitingPrompts {
                    waiting_prompts: both.waiting_prompts,
                },
            ])
        );
        assert_eq!(due, Spaced::Unchanged);
    }

    /// Before its first details event since the start, the answer holds the details the daemon
    /// read back, and that event goes out whole.
    #[tokio::test]
    async fn the_details_answer_after_a_restart_holds_the_details_read_back() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("state");
        let agent = state_with_agent(&folder);
        let mut hub = Hub::for_tests(&folder);
        hub.space_details(agent, with_task("one"));
        let mut restarted = Hub::for_tests(&folder);
        let (reply, answer) = oneshot::channel();

        restarted.request(Request::AgentDetails(AgentParams { agent }), reply);

        assert_eq!(
            answer.await.unwrap(),
            ResponseResult::Ok(ResponseBody::Details {
                details: Box::new(with_task("one")),
                last_seq: Some(Seq::new(1)),
            })
        );
    }

    /// The welcome gives the home folder the hub knows, from which the app expands a typed `~`.
    #[test]
    fn a_registration_gives_the_home_folder() {
        let temp = tempfile::tempdir().unwrap();
        let mut hub = Hub::for_tests(&temp.path().join("state"));
        hub.home = Some(PathBuf::from("/home/dev"));

        let with_home = hub.register(None, OutputOf::EveryTerminal).home;
        hub.home = None;
        let without = hub.register(None, OutputOf::EveryTerminal).home;

        assert_eq!(with_home, Some(PathBuf::from("/home/dev")));
        assert_eq!(without, None);
    }
}
