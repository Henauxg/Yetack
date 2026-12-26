//! The model servers' requests, the messages that wait for a server, and the time without use after
//! which it stops. The module `model_server` runs the commands.
//!
//! A turn of an agent whose profile picks a server starts once the server's address said that it
//! is ready: the message waits in the agent's queue meanwhile. The address is asked before each
//! turn, since a server can die, and a tunnel ends when the computer sleeps.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use cockpit_protocol::{
    AgentId, ErrorBody, HarnessKind, ModelFailure, ModelServer, ModelServerChangeParams,
    ModelServerId, ModelServerSettings, ModelServerState, ModelServerStatus, ModelWait, ProfileId,
    ResponseBody, ServerMessage, StartedBy,
};
use tokio::sync::mpsc;

use crate::harness::claude::InterruptedTurn;
use crate::hub::errors;
use crate::hub::input::HubInput;
use crate::hub::start::AfterStart;
use crate::hub::state::{self, Agent, Hub};
use crate::model_server::{self, Answer, ModelServerList, Output, StartedServers};
use crate::store::DaemonSettings;

const SECONDS_PER_MINUTE: u64 = 60;

/// What a task says of the server it brings up or stops.
#[derive(Debug)]
pub(crate) enum ModelServerNews {
    /// Its address said nothing: its start command runs.
    Starting,
    Ready,
    Failed(ModelFailure),
    /// With why it still runs, when it does.
    Stopped(Option<String>),
}

/// Whether an agent's next turn may start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum ModelGate {
    /// The server is asked first.
    #[default]
    Ask,
    /// The messages wait for the server.
    Waiting,
    /// The agent's process waits for it too: it goes on with a turn by itself.
    HoldsStart,
    /// The server did not start: the messages wait for the user.
    Failed,
    /// The server is ready: the next turn starts.
    Open,
}

/// What a server does, and what the daemon does with it.
#[derive(Debug, Default)]
struct Run {
    state: ModelServerState,
    work: Work,
    /// Since when no agent uses it.
    idle: Option<Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Work {
    #[default]
    None,
    /// A task asks its address, and starts it when nothing answers.
    BringingUp,
    Stopping,
}

/// The model servers, beside their settings in `settings.json`.
#[derive(Debug)]
pub(crate) struct ModelServers {
    runs: BTreeMap<ModelServerId, Run>,
    started: StartedServers,
}

impl ModelServers {
    pub(crate) fn new(started: StartedServers) -> Self {
        Self {
            runs: BTreeMap::new(),
            started,
        }
    }

    fn run_mut(&mut self, id: ModelServerId) -> &mut Run {
        self.runs.entry(id).or_default()
    }

    /// Whether the daemon starts or stops the server, or runs it. One that the user started is
    /// theirs to stop, and may be gone already.
    fn is_busy(&self, id: ModelServerId) -> bool {
        self.works_on(id) || self.started.contains(id)
    }

    fn works_on(&self, id: ModelServerId) -> bool {
        self.runs.get(&id).is_some_and(|run| run.work != Work::None)
    }

    /// Whether the server still answers after its stop. The user then gives it another stop
    /// command.
    fn stop_failed(&self, id: ModelServerId) -> bool {
        let failed = self.runs.get(&id).is_some_and(|run| {
            matches!(
                run.state,
                ModelServerState::Failed(_)
                    | ModelServerState::Running {
                        stop_failed: Some(_),
                        ..
                    }
            )
        });
        failed && !self.works_on(id) && self.started.contains(id)
    }
}

impl Hub {
    pub(super) fn list_model_servers(&self) -> ResponseBody {
        ResponseBody::ModelServers {
            servers: self.model_server_statuses(),
        }
    }

    fn model_server_statuses(&self) -> Vec<ModelServerStatus> {
        let servers = self.settings.model_servers.servers().iter();
        servers.map(|server| self.status_of(server)).collect()
    }

    fn status_of(&self, server: &ModelServer) -> ModelServerStatus {
        let run = self.model_servers.runs.get(&server.id);
        ModelServerStatus {
            server: server.clone(),
            state: run.map(|run| run.state.clone()).unwrap_or_default(),
        }
    }

    pub(super) fn add_model_server(
        &mut self,
        settings: ModelServerSettings,
    ) -> Result<ResponseBody, ErrorBody> {
        let mut servers = self.settings.model_servers.clone();
        let added = servers.add(settings)?;
        self.save_model_servers(servers)?;
        Ok(ResponseBody::ModelServer(Box::new(self.status_of(&added))))
    }

    pub(super) fn change_model_server(
        &mut self,
        params: ModelServerChangeParams,
    ) -> Result<ResponseBody, ErrorBody> {
        let mut servers = self.settings.model_servers.clone();
        let before = servers.get(params.server)?.settings.clone();
        let changed = servers.change(params.server, params.settings)?;
        let same_stop = before.stop == changed.settings.stop;
        let same_place = before.start == changed.settings.start
            && before.ready_address == changed.settings.ready_address;
        let allowed = same_place && (same_stop || self.model_servers.stop_failed(params.server));
        if !allowed && self.model_servers.is_busy(params.server) {
            return Err(errors::invalid(format!(
                "{} runs: stop it before you change its commands or its address",
                before.name
            )));
        }
        self.save_model_servers(servers)?;
        if !same_stop {
            let stop = changed.settings.stop.as_ref();
            self.model_servers.started.set_stop(changed.id, stop);
        }
        if !same_place
            && let Some(run) = self.model_servers.runs.get_mut(&changed.id)
            && matches!(run.state, ModelServerState::Running { .. })
        {
            // What ran was the server of the old settings.
            run.state = ModelServerState::Stopped;
            self.tell_model_servers();
        }
        Ok(ResponseBody::ModelServer(Box::new(
            self.status_of(&changed),
        )))
    }

    pub(super) fn remove_model_server(
        &mut self,
        id: ModelServerId,
    ) -> Result<ResponseBody, ErrorBody> {
        let mut servers = self.settings.model_servers.clone();
        let name = servers.get(id)?.settings.name.clone();
        let profiles = self.profiles().into_iter();
        let users: Vec<String> = profiles
            .filter(|profile| profile.model_server == Some(id))
            .map(|profile| profile.name)
            .collect();
        if !users.is_empty() {
            return Err(errors::invalid(format!(
                "{name} is the model server of {}: pick another one there first",
                users.join(", ")
            )));
        }
        if self.model_servers.is_busy(id) {
            return Err(errors::invalid(format!("{name} runs: stop it first")));
        }
        servers.remove(id)?;
        self.model_servers.runs.remove(&id);
        self.save_model_servers(servers)?;
        Ok(ResponseBody::Done)
    }

    fn save_model_servers(&mut self, model_servers: ModelServerList) -> Result<(), ErrorBody> {
        let updated = DaemonSettings {
            model_servers,
            ..self.settings.clone()
        };
        updated
            .save(&self.state.settings_file())
            .map_err(|error| errors::internal(errors::chain(&error)))?;
        self.settings = updated;
        self.tell_model_servers();
        Ok(())
    }

    /// Tells every client what the servers do. A client that misses it hears the next one.
    fn tell_model_servers(&mut self) {
        let servers = self.model_server_statuses();
        self.clients
            .send_unnumbered(&ServerMessage::ModelServersChanged { servers }, 0);
    }

    /// `model_servers.start`: also for the messages whose server did not start before.
    pub(super) fn start_model_server(
        &mut self,
        id: ModelServerId,
    ) -> Result<ResponseBody, ErrorBody> {
        let name = self.settings.model_servers.get(id)?.settings.name.clone();
        if self.model_servers.run_mut(id).work == Work::Stopping {
            return Err(errors::invalid(format!("{name} stops: wait for it")));
        }
        for agent in self.agents_of_server(id) {
            if let Some(agent) = self.agents.get_mut(&agent)
                && agent.model_gate == ModelGate::Failed
            {
                agent.model_gate = ModelGate::Waiting;
            }
        }
        self.bring_up(id);
        Ok(ResponseBody::Done)
    }

    /// `model_servers.stop`: whoever uses it.
    pub(super) fn stop_model_server(
        &mut self,
        id: ModelServerId,
    ) -> Result<ResponseBody, ErrorBody> {
        let name = self.settings.model_servers.get(id)?.settings.name.clone();
        let run = self.model_servers.run_mut(id);
        if run.work != Work::None {
            return Err(errors::invalid(format!(
                "{name} starts or stops: wait for it"
            )));
        }
        if !self.model_servers.started.contains(id) {
            return Err(errors::invalid(format!(
                "Yetack did not start {name}: stop it as you started it"
            )));
        }
        self.end_server(id);
        Ok(ResponseBody::Done)
    }

    /// The server of the agent's profile.
    fn server_of(&self, agent: AgentId) -> Option<ModelServerId> {
        let profile = self.agents.get(&agent)?.record.profile;
        let server = self.profile(profile).ok()?.model_server?;
        // One that is gone holds nothing back.
        self.settings.model_servers.get(server).ok()?;
        Some(server)
    }

    fn agents_of_server(&self, id: ModelServerId) -> Vec<AgentId> {
        let agents = self.agents.keys().copied();
        agents
            .filter(|&agent| self.server_of(agent) == Some(id))
            .collect()
    }

    /// Whether the agent's next turn has to wait for its model server, which is then asked.
    pub(super) fn holds_turn(&mut self, id: AgentId) -> bool {
        let Some(server) = self.server_of(id) else {
            self.open_gate(id);
            return false;
        };
        let Some(agent) = self.agents.get_mut(&id) else {
            return false;
        };
        match agent.model_gate {
            ModelGate::Open => {
                agent.model_gate = ModelGate::Ask;
                false
            }
            ModelGate::Ask => {
                agent.model_gate = ModelGate::Waiting;
                self.bring_up(server);
                true
            }
            ModelGate::Waiting | ModelGate::HoldsStart | ModelGate::Failed => true,
        }
    }

    /// Whether the agent's messages wait in the hub for a model before each turn.
    pub(super) fn waits_for_model(&self, id: AgentId) -> bool {
        self.server_of(id).is_some()
    }

    /// A message of the user's is in the queue of an agent without a turn: it goes once the model
    /// is ready. A server that did not start is tried again.
    pub(super) fn send_when_ready(&mut self, id: AgentId) {
        let Some(agent) = self.agents.get_mut(&id) else {
            return;
        };
        if agent.model_gate == ModelGate::Failed {
            agent.model_gate = ModelGate::Ask;
        }
        if agent.process.is_some() {
            // The turn's end sends it.
            if !in_turn(agent) {
                self.send_next_queued(id);
            }
        } else if agent.model_gate == ModelGate::Ask {
            // The model and the agent's program start side by side.
            self.holds_turn(id);
        }
    }

    /// A message left the agent's queue: without another one, nothing waits for a model.
    pub(super) fn forget_model_wait(&mut self, id: AgentId) {
        let Some(agent) = self.agents.get_mut(&id) else {
            return;
        };
        let has_message = agent.queue.iter().any(|queued| queued.id.is_some());
        if has_message || agent.model_gate == ModelGate::HoldsStart {
            return;
        }
        end_model_wait(agent);
        if !in_turn(agent) {
            self.send_next_queued(id);
        }
    }

    fn open_gate(&mut self, id: AgentId) {
        if let Some(agent) = self.agents.get_mut(&id) {
            end_model_wait(agent);
        }
    }

    /// The profile picked another server, or none: the messages that wait go by the new choice.
    pub(super) fn recheck_model_waits(&mut self, profile: ProfileId) {
        let agents = self.agents.iter();
        let waiting: Vec<(AgentId, ModelGate)> = agents
            .filter(|(_, agent)| agent.record.profile == profile)
            .map(|(&id, agent)| (id, agent.model_gate))
            .collect();
        for (id, gate) in waiting {
            self.open_gate(id);
            match gate {
                ModelGate::Waiting | ModelGate::Failed => self.send_when_ready(id),
                ModelGate::HoldsStart => {
                    if !self.holds_restored_start(id) {
                        self.start_process(id, InterruptedTurn::Resume, AfterStart::Restored);
                    }
                }
                ModelGate::Ask | ModelGate::Open => {}
            }
            self.publish(id);
        }
    }

    /// Starts the process of an agent that goes on with a turn the last daemon cut off, once its
    /// model is there. Returns whether it waits.
    pub(super) fn holds_restored_start(&mut self, id: AgentId) -> bool {
        let Some(server) = self.server_of(id).filter(|_| self.goes_on(id)) else {
            return false;
        };
        let Some(agent) = self.agents.get_mut(&id) else {
            return false;
        };
        agent.starting = true;
        agent.model_gate = ModelGate::HoldsStart;
        agent.view.hold_cut_off_turn();
        self.bring_up(server);
        true
    }

    /// Whether the agent's program would go on with a turn that the last daemon cut off.
    fn goes_on(&self, id: AgentId) -> bool {
        self.agents.get(&id).is_some_and(|agent| {
            agent.record.harness == HarnessKind::ClaudeCode
                && agent.record.session.is_some()
                && agent.view.was_cut_off()
        })
    }

    /// What the program of an agent that starts with the daemon does with a turn that was cut off.
    /// With a model server, one that is left stays so: no model runs for it.
    pub(super) fn interrupted_turn(&self, id: AgentId) -> InterruptedTurn {
        if self.waits_for_model(id) && !self.goes_on(id) {
            InterruptedTurn::Leave
        } else {
            InterruptedTurn::Resume
        }
    }

    /// Asks the server's address, and starts it when nothing answers. One task does so for every
    /// agent that waits.
    fn bring_up(&mut self, id: ModelServerId) {
        let Ok(server) = self.settings.model_servers.get(id).cloned() else {
            return;
        };
        let used = self.any_agent(id, works);
        let run = self.model_servers.run_mut(id);
        // After a stop, the messages that wait bring it up again.
        if run.work != Work::None {
            return self.show_model_waits(id);
        }
        run.work = Work::BringingUp;
        run.idle = None;
        let task = BringUp {
            server,
            used,
            started: self.model_servers.started.clone(),
            home: self.home.clone(),
            inputs: self.inputs.clone(),
        };
        tokio::spawn(task.run());
    }

    fn end_server(&mut self, id: ModelServerId) {
        let run = self.model_servers.run_mut(id);
        run.work = Work::Stopping;
        run.state = ModelServerState::Stopping;
        let started = self.model_servers.started.clone();
        let (home, inputs) = (self.home.clone(), self.inputs.clone());
        tokio::spawn(async move {
            // The daemon's end stops the server itself.
            let Some(_task) = started.task().await else {
                return;
            };
            let still = match started.take(id) {
                Some(server) => started.stop(server, home.as_deref(), Output::Kept).await,
                None => None,
            };
            let news = ModelServerNews::Stopped(still);
            // The hub is gone once the daemon stops.
            let _ = inputs
                .send(HubInput::ModelServer { server: id, news })
                .await;
        });
        self.tell_model_servers();
    }

    pub(super) fn model_server_news(&mut self, id: ModelServerId, news: ModelServerNews) {
        let started_by = if self.model_servers.started.contains(id) {
            StartedBy::Yetack
        } else {
            StartedBy::User
        };
        let run = self.model_servers.run_mut(id);
        match news {
            ModelServerNews::Starting => {
                run.state = ModelServerState::Starting {
                    since: state::now(),
                };
                self.show_model_waits(id);
            }
            ModelServerNews::Ready => {
                run.work = Work::None;
                run.idle = None;
                run.state = ModelServerState::Running {
                    started_by,
                    idle_since: None,
                    stop_failed: None,
                };
                self.model_is_ready(id);
            }
            ModelServerNews::Failed(failure) => {
                run.work = Work::None;
                run.state = ModelServerState::Failed(failure.clone());
                self.model_failed(id, &failure);
            }
            ModelServerNews::Stopped(stopped) => {
                run.work = Work::None;
                run.idle = None;
                run.state = match stopped {
                    None => ModelServerState::Stopped,
                    Some(reason) => ModelServerState::Running {
                        started_by,
                        idle_since: None,
                        stop_failed: Some(reason),
                    },
                };
                self.bring_up_for_waits(id);
            }
        }
        self.tell_model_servers();
    }

    /// Messages came while the server stopped.
    fn bring_up_for_waits(&mut self, id: ModelServerId) {
        let waits = |agent: &AgentId| {
            self.agents.get(agent).is_some_and(|agent| {
                matches!(agent.model_gate, ModelGate::Waiting | ModelGate::HoldsStart)
            })
        };
        if self.agents_of_server(id).iter().any(waits) {
            self.bring_up(id);
        }
    }

    /// The messages that wait for the server say so.
    fn show_model_waits(&mut self, id: ModelServerId) {
        let run = self.model_servers.runs.get(&id);
        let Some(&ModelServerState::Starting { since }) = run.map(|run| &run.state) else {
            return;
        };
        for id in self.agents_of_server(id) {
            if let Some(agent) = self.agents.get_mut(&id)
                && matches!(agent.model_gate, ModelGate::Waiting | ModelGate::HoldsStart)
            {
                agent
                    .view
                    .set_model_wait(Some(ModelWait::Starting { since }));
                self.publish(id);
            }
        }
    }

    fn model_is_ready(&mut self, id: ModelServerId) {
        for id in self.agents_of_server(id) {
            let Some(agent) = self.agents.get_mut(&id) else {
                continue;
            };
            let gate = agent.model_gate;
            agent.view.set_model_wait(None);
            match gate {
                ModelGate::Waiting | ModelGate::Failed => {
                    agent.model_gate = ModelGate::Open;
                    if !in_turn(agent) {
                        self.send_next_queued(id);
                    }
                    // The answer counts for now alone, but for messages that wait for a process
                    // that starts.
                    if let Some(agent) = self.agents.get_mut(&id)
                        && !(agent.starting && awaits_model(agent))
                    {
                        agent.model_gate = ModelGate::Ask;
                    }
                }
                ModelGate::HoldsStart => {
                    agent.model_gate = ModelGate::Ask;
                    self.start_process(id, InterruptedTurn::Resume, AfterStart::Restored);
                }
                ModelGate::Ask | ModelGate::Open => {}
            }
            self.publish(id);
        }
    }

    fn model_failed(&mut self, id: ModelServerId, failure: &ModelFailure) {
        for id in self.agents_of_server(id) {
            let Some(agent) = self.agents.get_mut(&id) else {
                continue;
            };
            let gate = agent.model_gate;
            if !matches!(gate, ModelGate::Waiting | ModelGate::HoldsStart) {
                continue;
            }
            agent.model_gate = ModelGate::Failed;
            agent
                .view
                .set_model_wait(Some(ModelWait::Failed(failure.clone())));
            if gate == ModelGate::HoldsStart {
                // The turn stays cut off, as after a stop of the user's.
                self.start_process(id, InterruptedTurn::Leave, AfterStart::Restored);
            }
            self.publish(id);
        }
    }

    fn any_agent(&self, id: ModelServerId, is: impl Fn(&Agent) -> bool) -> bool {
        let agents = self.agents_of_server(id);
        agents
            .iter()
            .any(|agent| self.agents.get(agent).is_some_and(&is))
    }

    /// Stops each server that no agent used for its time. Called every second.
    pub(super) fn stop_idle_model_servers(&mut self, now: Instant) {
        if self.model_servers.runs.is_empty() {
            return;
        }
        let ids: Vec<ModelServerId> = self.model_servers.runs.keys().copied().collect();
        let mut changed = false;
        for id in ids {
            let used = self.any_agent(id, |agent| works(agent) || awaits_model(agent));
            let started_here = self.model_servers.started.contains(id);
            let minutes = self
                .settings
                .model_servers
                .get(id)
                .ok()
                .and_then(|server| server.settings.idle_minutes);
            let run = self.model_servers.run_mut(id);
            let ModelServerState::Running { idle_since, .. } = &mut run.state else {
                continue;
            };
            if run.work != Work::None {
                continue;
            }
            if used || !started_here {
                changed |= idle_since.take().is_some();
                run.idle = None;
                continue;
            }
            let idle = *run.idle.get_or_insert(now);
            if idle_since.is_none() {
                *idle_since = Some(state::now());
                changed = true;
            }
            let is_over = minutes.is_some_and(|minutes| {
                let limit = Duration::from_secs(u64::from(minutes) * SECONDS_PER_MINUTE);
                now.saturating_duration_since(idle) >= limit
            });
            if is_over {
                self.end_server(id);
            }
        }
        if changed {
            self.tell_model_servers();
        }
    }

    /// Takes over the servers an earlier daemon left, those that still answer.
    pub(super) fn take_over_model_servers(&mut self) {
        let started = self.model_servers.started.clone();
        for server in started.take_over() {
            self.model_servers.run_mut(server.id).work = Work::BringingUp;
            let started = started.clone();
            let (home, inputs) = (self.home.clone(), self.inputs.clone());
            tokio::spawn(async move {
                let Some(_task) = started.task().await else {
                    return;
                };
                let id = server.id;
                let address = &server.settings.ready_address;
                let tell = |news| inputs.send(HubInput::ModelServer { server: id, news });
                let ready = match model_server::check(address).await {
                    Answer::Ready => true,
                    Answer::Nothing => false,
                    // The dead daemon waited for it to load.
                    Answer::NotReady | Answer::Silent => {
                        let _ = tell(ModelServerNews::Starting).await;
                        let loads = model_server::wait_until_ready(address);
                        match started.unless_ending(loads).await {
                            Some(loaded) => loaded.unwrap_or(false),
                            None => return,
                        }
                    }
                };
                let news = if ready {
                    ModelServerNews::Ready
                } else {
                    // Its start command may not listen yet.
                    ModelServerNews::Stopped(match started.take(id) {
                        Some(left) => started.stop(left, home.as_deref(), Output::Kept).await,
                        None => None,
                    })
                };
                let _ = tell(news).await;
            });
        }
    }
}

fn end_model_wait(agent: &mut Agent) {
    agent.model_gate = ModelGate::Ask;
    agent.view.set_model_wait(None);
}

/// Whether the agent has work that asks the model. A turn that waits for the user counts: it goes
/// on with the answer. So does what runs after a turn.
fn works(agent: &Agent) -> bool {
    agent.process.is_some()
        && (agent.view.is_busy()
            || agent.view.summary().background_running > 0
            || agent.view.has_running_subagents())
}

/// Whether a turn runs, which the agent's program may have started by itself. The queued messages
/// go once it ends. What only waits for the user holds a message back in an agent of another
/// harness than Claude Code.
fn in_turn(agent: &Agent) -> bool {
    agent.view.is_working()
        || (agent.record.harness != HarnessKind::ClaudeCode && agent.view.is_busy())
}

/// Whether the agent holds what a stop of its process would lose: a message that waits for the
/// model, for one that did not start too, or for a restart.
pub(super) fn holds_messages(agent: &Agent) -> bool {
    awaits_model(agent) || !agent.queue.is_empty()
}

/// Whether a message or a start of the agent waits for the model.
pub(super) fn awaits_model(agent: &Agent) -> bool {
    match agent.model_gate {
        ModelGate::HoldsStart => true,
        ModelGate::Waiting | ModelGate::Open => {
            agent.queue.iter().any(|queued| queued.id.is_some())
        }
        ModelGate::Ask | ModelGate::Failed => false,
    }
}

/// Brings a server up, in a task.
struct BringUp {
    server: ModelServer,
    /// Another agent works with it now.
    used: bool,
    started: StartedServers,
    home: Option<PathBuf>,
    inputs: mpsc::Sender<HubInput>,
}

impl BringUp {
    async fn run(self) {
        // Nobody hears the news of a daemon that ends.
        let Some(_task) = self.started.task().await else {
            return;
        };
        if let Some(news) = self.bring_up().await {
            self.tell(news).await;
        }
    }

    /// `None` when the daemon ends first.
    async fn bring_up(&self) -> Option<ModelServerNews> {
        let (id, settings) = (self.server.id, &self.server.settings);
        let answer = model_server::check(&settings.ready_address).await;
        // One that computes for another agent can be slow to answer.
        if answer == Answer::Ready || (answer == Answer::Silent && self.used) {
            return Some(ModelServerNews::Ready);
        }
        self.tell(ModelServerNews::Starting).await;
        let ours = self.started.contains(id);
        // A stop would cut off the agent that uses it.
        if answer != Answer::Nothing && (self.used || !ours) {
            let loads = model_server::wait_until_ready(&settings.ready_address);
            match self.started.unless_ending(loads).await? {
                Ok(true) => return Some(ModelServerNews::Ready),
                Err(failure) if !ours => return Some(ModelServerNews::Failed(failure)),
                Ok(false) | Err(_) => {}
            }
        }
        if let Some(dead) = self.started.take(id) {
            let home = self.home.as_deref();
            if let Some(reason) = self.started.stop(dead, home, Output::Kept).await {
                return Some(ModelServerNews::Failed(ModelFailure {
                    reason,
                    output: String::new(),
                }));
            }
        }
        let server = self.server.clone();
        Some(
            match self.started.start(server, self.home.as_deref()).await {
                Ok(()) => ModelServerNews::Ready,
                Err(failure) => ModelServerNews::Failed(failure),
            },
        )
    }

    async fn tell(&self, news: ModelServerNews) {
        let server = self.server.id;
        // The hub is gone once the daemon stops.
        let _ = self
            .inputs
            .send(HubInput::ModelServer { server, news })
            .await;
    }
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use std::path::Path;

    use cockpit_protocol::{
        ClaudeCommandLine, ModelServerChoice, ProfileChangeParams, Prompt, PromptDelivery,
        ReadyAddress, RenameParams, Request, StartParams,
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::oneshot;
    use tokio::task::JoinHandle;

    use crate::test_script;

    use super::*;

    const MINUTE: Duration = Duration::from_secs(60);

    /// A server of the test's own, which says that it is ready.
    async fn ready_server() -> (ReadyAddress, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let address = ReadyAddress::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
        let serving = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut asked = [0; 512];
                let _ = stream.read(&mut asked).await;
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await;
            }
        });
        (address, serving)
    }

    /// A hub whose default profile picks a server that the daemon counts as started, and whose
    /// `claude` reads its stdin and says nothing.
    async fn hub_with_server(
        temp: &Path,
        address: ReadyAddress,
    ) -> (Hub, mpsc::Receiver<HubInput>, ModelServerId) {
        let (mut hub, inputs) = Hub::for_tests_with_inputs(&temp.join("state"));
        let claude = temp.join("claude");
        test_script::write_script(&claude, "#!/bin/sh\nexec cat >/dev/null\n");
        hub.config.claude_program = claude;
        let added = hub.add_model_server(ModelServerSettings {
            name: "Coder".to_owned(),
            start: ClaudeCommandLine::parse("true").unwrap().unwrap(),
            ready_address: address,
            stop: None,
            idle_minutes: Some(15),
        });
        let Ok(ResponseBody::ModelServer(status)) = added else {
            panic!("the server is added: {added:?}");
        };
        let id = status.server.id;
        let (reply, _answer) = oneshot::channel();
        hub.profiles_change(
            ProfileChangeParams {
                profile: ProfileId::DEFAULT,
                name: None,
                credentials: None,
                program: None,
                model_server: Some(ModelServerChoice::Server(id)),
                model_server_login: None,
            },
            reply,
        );
        hub.model_servers.started.insert_for_tests(status.server);
        (hub, inputs, id)
    }

    /// Hands the hub its inputs until `reached`.
    async fn until(
        hub: &mut Hub,
        inputs: &mut mpsc::Receiver<HubInput>,
        reached: impl Fn(&Hub) -> bool,
    ) {
        while !reached(hub) {
            let input = tokio::time::timeout(Duration::from_secs(20), inputs.recv()).await;
            hub.handle(
                input
                    .expect("an input in time")
                    .expect("the inputs are open"),
            );
        }
    }

    fn state_of(hub: &Hub, id: ModelServerId) -> ModelServerState {
        hub.model_servers.runs[&id].state.clone()
    }

    fn idle_since(hub: &Hub, id: ModelServerId) -> Option<bool> {
        match state_of(hub, id) {
            ModelServerState::Running { idle_since, .. } => Some(idle_since.is_some()),
            _ => None,
        }
    }

    /// An idle agent of the default profile.
    async fn idle_agent(
        hub: &mut Hub,
        inputs: &mut mpsc::Receiver<HubInput>,
        folder: &Path,
    ) -> AgentId {
        let (reply, answered) = oneshot::channel();
        hub.request(
            Request::AgentStart(StartParams {
                folder: folder.to_owned(),
                title: None,
                model: None,
                effort: None,
                mode: None,
                prompt: None,
                profile: ProfileId::DEFAULT,
            }),
            reply,
        );
        match hub.await_answer(inputs, answered).await {
            Ok(ResponseBody::AgentStarted { agent }) => agent,
            other => panic!("the agent starts: {other:?}"),
        }
    }

    fn say(hub: &mut Hub, agent: AgentId, text: &str) {
        let prompt = Prompt {
            text: text.to_owned(),
            images: Vec::new(),
        };
        hub.prompt(agent, prompt, PromptDelivery::Queue).unwrap();
    }

    /// Its turn that was cut off stayed so, and then the model came: no message used the answer.
    #[tokio::test]
    async fn an_answer_that_no_message_waited_for_is_not_kept_for_a_later_turn() {
        let temp = tempfile::tempdir().unwrap();
        let (address, serving) = ready_server().await;
        let (mut hub, mut inputs, id) = hub_with_server(temp.path(), address).await;
        let agent = idle_agent(&mut hub, &mut inputs, temp.path()).await;
        hub.agents.get_mut(&agent).unwrap().model_gate = ModelGate::Failed;
        hub.model_is_ready(id);

        say(&mut hub, agent, "Hello");

        let waiting = &hub.agents[&agent];
        assert_eq!(waiting.model_gate, ModelGate::Waiting);
        assert_eq!(waiting.queue.len(), 1);
        serving.abort();
    }

    /// As for any message that waits when its program ends, the text stays in the transcript.
    #[tokio::test]
    async fn a_message_whose_program_ends_while_the_model_starts_shows_as_not_sent() {
        use cockpit_protocol::ItemBody;
        use rustix::process::{Pid, Signal};

        let temp = tempfile::tempdir().unwrap();
        let (address, serving) = ready_server().await;
        let (mut hub, mut inputs, id) = hub_with_server(temp.path(), address).await;
        let agent = idle_agent(&mut hub, &mut inputs, temp.path()).await;
        let process = hub.agents[&agent].process.as_ref().unwrap().pid().unwrap();
        let since = state::now();
        hub.model_servers.run_mut(id).work = Work::BringingUp;
        hub.model_servers.run_mut(id).state = ModelServerState::Starting { since };
        say(&mut hub, agent, "Hello");

        let pid = Pid::from_raw(i32::try_from(process.get()).unwrap()).unwrap();
        rustix::process::kill_process(pid, Signal::KILL).unwrap();
        until(&mut hub, &mut inputs, |hub| {
            hub.agents[&agent].process.is_none()
        })
        .await;
        hub.model_server_news(id, ModelServerNews::Ready);

        let ended = &hub.agents[&agent];
        let last = ended.view.items().last().map(|item| item.body.clone());
        let Some(ItemBody::Notice { text, detail, .. }) = last else {
            panic!("expected a notice: {last:?}");
        };
        assert_eq!(text, "Message not sent");
        assert_eq!(detail.as_deref(), Some("Hello"));
        assert_eq!(ended.view.summary().model_wait, None);
        assert_eq!(ended.model_gate, ModelGate::Ask);
        serving.abort();
    }

    /// Claude Code starts a turn by itself once a background task ends.
    #[tokio::test]
    async fn a_message_that_waited_does_not_go_into_a_turn_that_started_meanwhile() {
        let temp = tempfile::tempdir().unwrap();
        let (address, serving) = ready_server().await;
        let (mut hub, mut inputs, id) = hub_with_server(temp.path(), address).await;
        let agent = idle_agent(&mut hub, &mut inputs, temp.path()).await;
        say(&mut hub, agent, "Hello");
        let view = &mut hub.agents.get_mut(&agent).unwrap().view;
        view.note_work(state::now());

        until(&mut hub, &mut inputs, |hub| idle_since(hub, id).is_some()).await;
        let during_the_turn = hub.agents[&agent].queue.len();
        hub.agents.get_mut(&agent).unwrap().view.go_idle();
        hub.send_queued_to_idle(agent);
        until(&mut hub, &mut inputs, |hub| {
            hub.agents[&agent].queue.is_empty()
        })
        .await;

        assert_eq!(during_the_turn, 1);
        serving.abort();
    }

    /// Claude Code runs `/rename` without the model.
    #[tokio::test]
    async fn a_name_given_while_an_agent_opens_starts_no_server() {
        let temp = tempfile::tempdir().unwrap();
        let (address, serving) = ready_server().await;
        let (mut hub, mut inputs, id) = hub_with_server(temp.path(), address).await;
        let agent = idle_agent(&mut hub, &mut inputs, temp.path()).await;
        hub.stop(agent).unwrap();
        until(&mut hub, &mut inputs, |hub| {
            hub.agents[&agent].process.is_none()
        })
        .await;
        let (reply, _answered) = oneshot::channel();
        hub.resume(agent, ResponseBody::Done, reply);
        let rename = RenameParams {
            agent,
            title: "Checkout".to_owned(),
        };
        hub.rename(rename).unwrap();
        assert_eq!(hub.agents[&agent].queue.len(), 1, "it waits for claude");

        until(&mut hub, &mut inputs, |hub| {
            hub.agents[&agent].process.is_some()
        })
        .await;

        assert!(hub.agents[&agent].queue.is_empty());
        assert!(!hub.model_servers.runs.contains_key(&id), "nobody asked it");
        serving.abort();
    }

    /// Another agent's background command counts as use, and says nothing of the model.
    #[tokio::test]
    async fn a_server_in_use_that_is_not_ready_is_waited_for() {
        let temp = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let address = ReadyAddress::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
        let serving = tokio::spawn(async move {
            for status in ["503 Loading", "503 Loading", "200 OK"] {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut asked = [0; 512];
                let _ = stream.read(&mut asked).await;
                let answer = format!("HTTP/1.1 {status}\r\n\r\n");
                stream.write_all(answer.as_bytes()).await.unwrap();
            }
        });
        let (hub, _inputs, id) = hub_with_server(temp.path(), address).await;
        let task = BringUp {
            server: hub.settings.model_servers.get(id).unwrap().clone(),
            used: true,
            started: hub.model_servers.started.clone(),
            home: None,
            inputs: hub.inputs.clone(),
        };

        let news = task.bring_up().await;

        assert!(matches!(news, Some(ModelServerNews::Ready)), "{news:?}");
        assert!(serving.is_finished(), "it said that it is ready");
        assert!(hub.model_servers.started.contains(id), "it was not stopped");
    }

    #[tokio::test]
    async fn a_start_is_refused_while_the_server_stops() {
        let temp = tempfile::tempdir().unwrap();
        let (address, serving) = ready_server().await;
        let (mut hub, _inputs, id) = hub_with_server(temp.path(), address).await;
        hub.end_server(id);

        let refused = hub.start_model_server(id).unwrap_err();

        assert!(refused.message.contains("stops"), "{refused:?}");
        serving.abort();
    }

    #[tokio::test]
    async fn a_server_stops_once_no_agent_used_it_for_its_time() {
        let temp = tempfile::tempdir().unwrap();
        let (address, serving) = ready_server().await;
        let (mut hub, mut inputs, id) = hub_with_server(temp.path(), address).await;
        let agent = idle_agent(&mut hub, &mut inputs, temp.path()).await;
        say(&mut hub, agent, "Hello");
        until(&mut hub, &mut inputs, |hub| {
            hub.agents[&agent].view.is_busy()
        })
        .await;

        let now = Instant::now();
        hub.stop_idle_model_servers(now + MINUTE * 60);
        let while_working = idle_since(&hub, id);
        hub.stop(agent).unwrap();
        until(&mut hub, &mut inputs, |hub| {
            hub.agents[&agent].process.is_none()
        })
        .await;
        hub.stop_idle_model_servers(now + MINUTE * 60);
        hub.stop_idle_model_servers(now + MINUTE * 74);
        let before_its_time = idle_since(&hub, id);
        hub.stop_idle_model_servers(now + MINUTE * 75);
        let after = state_of(&hub, id);
        serving.abort();
        until(&mut hub, &mut inputs, |hub| {
            state_of(hub, id) == ModelServerState::Stopped
        })
        .await;

        assert_eq!(while_working, Some(false));
        assert_eq!(before_its_time, Some(true));
        assert_eq!(after, ModelServerState::Stopping);
    }
}
