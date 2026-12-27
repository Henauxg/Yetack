//! Prompts the daemon keeps until a set time, then sends as queued prompts, even with no client
//! connected. They live apart from the queue and the waiting prompts, which end with `claude`, and
//! each agent's file keeps them across restarts.

use cockpit_protocol::{
    AgentId, ErrorBody, ErrorCode, MAX_LINE_BYTES, MAX_SCHEDULE_AHEAD, MAX_SCHEDULED_PROMPTS,
    Prompt, PromptDelivery, ResponseBody, ScheduleParams, ScheduledPromptId, ScheduledPromptParams,
    Timestamp,
};

use crate::harness::HarnessKind;
use crate::harness::claude::InterruptedTurn;
use crate::hub::start::AfterStart;
use crate::hub::state::{Agent, Hub};
use crate::hub::{errors, state};
use crate::store::StoredPrompt;

/// The longest text of a scheduled prompt, written as JSON. Every details event carries the texts
/// of all of them, which must stay well under a frame.
const MAX_TEXT_BYTES: usize = MAX_LINE_BYTES / 64;

impl Hub {
    /// Keeps a prompt until `at`. A time already past sends it at once.
    pub(super) fn schedule_prompt(
        &mut self,
        params: ScheduleParams,
    ) -> Result<ResponseBody, ErrorBody> {
        self.schedule_prompt_at(params, state::now())
    }

    pub(super) fn schedule_prompt_at(
        &mut self,
        params: ScheduleParams,
        now: Timestamp,
    ) -> Result<ResponseBody, ErrorBody> {
        let ScheduleParams {
            agent: id,
            prompt,
            at,
            trigger,
        } = params;
        // An agent that does not exist gets its error further on.
        let harness = self
            .agents
            .get(&id)
            .map_or(HarnessKind::default(), |agent| agent.harness.kind());
        check_prompt(harness, &prompt)?;
        let ahead = u64::try_from(MAX_SCHEDULE_AHEAD.as_millis()).unwrap_or(u64::MAX);
        let latest = now.unix_millis().saturating_add(ahead);
        if at.unix_millis() > latest {
            return Err(errors::invalid(format!(
                "a message can wait at most {} days",
                MAX_SCHEDULE_AHEAD.as_secs() / (24 * 60 * 60)
            )));
        }
        let agent = self
            .agents
            .get_mut(&id)
            .ok_or(errors::agent_not_found(id))?;
        if agent.scheduled.prompts.len() >= MAX_SCHEDULED_PROMPTS {
            return Err(errors::invalid(format!(
                "agent {} already has {MAX_SCHEDULED_PROMPTS} scheduled messages",
                id.get()
            )));
        }
        agent
            .scheduled
            .add(prompt, at, trigger, now, None)
            .ok_or_else(|| errors::internal("no scheduled prompt id is left".to_owned()))?;
        self.scheduled_changed(id);
        self.send_due_of(id, now);
        Ok(ResponseBody::Done)
    }

    /// Takes a scheduled prompt out, and answers it whole.
    pub(super) fn cancel_scheduled(
        &mut self,
        params: ScheduledPromptParams,
    ) -> Result<ResponseBody, ErrorBody> {
        let id = params.agent;
        let agent = self
            .agents
            .get_mut(&id)
            .ok_or(errors::agent_not_found(id))?;
        let stored = agent
            .scheduled
            .take(params.prompt)
            .ok_or(scheduled_not_found(id, params.prompt))?;
        self.scheduled_changed(id);
        Ok(ResponseBody::CancelledPrompt {
            prompt: stored.prompt,
        })
    }

    /// Sends a scheduled prompt now, as when its time comes. A prompt that failed goes again.
    pub(super) fn send_scheduled(
        &mut self,
        params: ScheduledPromptParams,
    ) -> Result<ResponseBody, ErrorBody> {
        let id = params.agent;
        let agent = self.agent(id)?;
        if !agent
            .scheduled
            .prompts
            .iter()
            .any(|stored| stored.id == params.prompt)
        {
            return Err(scheduled_not_found(id, params.prompt));
        }
        if let Some(error) = must_wait(agent) {
            return Err(error);
        }
        if let Some(agent) = self.agents.get_mut(&id) {
            agent.scheduled.set_failed(params.prompt, None);
        }
        self.send_scheduled_prompts(id, vec![params.prompt]);
        Ok(ResponseBody::Done)
    }

    /// Sends every scheduled prompt whose time came by `now`. An agent that moves, or whose
    /// `claude` starts or stops, keeps its prompts for a later check.
    pub(super) fn send_due_scheduled(&mut self, now: Timestamp) {
        let due: Vec<AgentId> = self
            .agents
            .iter()
            .filter(|(_, agent)| !agent.scheduled.due(now).is_empty())
            .map(|(id, _)| *id)
            .collect();
        for id in due {
            self.send_due_of(id, now);
        }
    }

    pub(super) fn send_due_of(&mut self, id: AgentId, now: Timestamp) {
        let Some(agent) = self.agents.get(&id) else {
            return;
        };
        if must_wait(agent).is_some() {
            return;
        }
        let due = agent.scheduled.due(now);
        if !due.is_empty() {
            self.send_scheduled_prompts(id, due);
        }
    }

    /// Delivers the prompts, or resumes an exited agent first: they then stay in the schedule
    /// until `claude` runs.
    fn send_scheduled_prompts(&mut self, id: AgentId, prompts: Vec<ScheduledPromptId>) {
        let exited = self
            .agents
            .get(&id)
            .is_some_and(|agent| agent.process.is_none() && !agent.starting);
        if exited {
            self.scheduled_changed(id);
            self.start_process(
                id,
                InterruptedTurn::Leave,
                AfterStart::Scheduled { prompts },
            );
        } else {
            self.deliver_scheduled(id, &prompts);
        }
    }

    /// Takes each prompt out of the schedule and gives it to `claude` as a queued prompt. One that
    /// cannot go stays, marked failed with the reason.
    pub(super) fn deliver_scheduled(&mut self, id: AgentId, prompts: &[ScheduledPromptId]) {
        for &prompt in prompts {
            let Some(stored) = self
                .agents
                .get_mut(&id)
                .and_then(|agent| agent.scheduled.take(prompt))
            else {
                continue;
            };
            let sent = self.prompt_from(
                id,
                stored.prompt.clone(),
                PromptDelivery::Queue,
                Some(stored.origin()),
            );
            if let Err(error) = sent {
                tracing::warn!(
                    agent = id.get(),
                    error = %error.message,
                    "a scheduled prompt was not sent"
                );
                if let Some(agent) = self.agents.get_mut(&id) {
                    agent.scheduled.put_back(StoredPrompt {
                        failed: Some(error.message),
                        ..stored
                    });
                }
            }
        }
        self.scheduled_changed(id);
    }

    /// The prompts could not go: they stay, marked failed with `reason`.
    pub(super) fn scheduled_failed(
        &mut self,
        id: AgentId,
        prompts: &[ScheduledPromptId],
        reason: &str,
    ) {
        if prompts.is_empty() {
            return;
        }
        let Some(agent) = self.agents.get_mut(&id) else {
            return;
        };
        for &prompt in prompts {
            agent.scheduled.set_failed(prompt, Some(reason.to_owned()));
        }
        self.scheduled_changed(id);
    }

    /// Saves the agent's scheduled prompts, and tells the clients.
    pub(super) fn scheduled_changed(&mut self, id: AgentId) {
        let path = self.state.scheduled_file(id);
        let Some(agent) = self.agents.get_mut(&id) else {
            return;
        };
        if let Err(error) = agent.scheduled.save(&path) {
            tracing::error!(
                error = %errors::chain(&error),
                "cannot save an agent's scheduled prompts"
            );
        }
        agent
            .view
            .set_scheduled_prompts(agent.scheduled.summaries());
        self.publish(id);
    }
}

/// Why the agent's scheduled prompts wait for a later check: it moves or restarts, or its
/// `claude` starts or stops.
fn must_wait(agent: &Agent) -> Option<ErrorBody> {
    let id = agent.record.id;
    if agent.moving.is_some() {
        return Some(errors::agent_moving(id));
    }
    if agent.restarting.is_some() {
        return Some(errors::agent_restarting(id));
    }
    if agent.starting {
        return Some(ErrorBody::new(
            ErrorCode::AgentRunning,
            format!("agent {} is starting: wait for claude to run", id.get()),
        ));
    }
    let stopping = agent.process.is_some() && !agent.record.running;
    stopping.then(|| {
        ErrorBody::new(
            ErrorCode::AgentRunning,
            format!("agent {} is stopping: wait for it to stop", id.get()),
        )
    })
}

/// The checks of a prompt the daemon keeps: it goes to the agent's harness as any prompt does, and
/// its text travels in every details event.
fn check_prompt(harness: HarnessKind, prompt: &Prompt) -> Result<(), ErrorBody> {
    if prompt.text.trim().is_empty() && prompt.images.is_empty() {
        return Err(errors::invalid("the message is empty".to_owned()));
    }
    let encoded = serde_json::to_string(&prompt.text).map_or(usize::MAX, |text| text.len());
    if encoded > MAX_TEXT_BYTES {
        return Err(errors::invalid(format!(
            "a scheduled message holds at most {MAX_TEXT_BYTES} bytes of text"
        )));
    }
    harness
        .prompt_line(prompt)
        .map(|_| ())
        .ok_or_else(|| errors::internal("cannot encode the prompt".to_owned()))
}

fn scheduled_not_found(agent: AgentId, prompt: ScheduledPromptId) -> ErrorBody {
    ErrorBody::new(
        ErrorCode::NotFound,
        format!(
            "agent {} has no scheduled message {}",
            agent.get(),
            prompt.get()
        ),
    )
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    #[cfg(unix)]
    use std::time::Duration;

    use cockpit_protocol::{
        Base64, Image, ImageMediaType, Mark, Position, ProfileId, SendTrigger, SessionId,
    };
    #[cfg(unix)]
    use cockpit_protocol::{ItemBody, MessageOrigin, Request, StartParams};
    #[cfg(unix)]
    use tokio::sync::mpsc;

    #[cfg(unix)]
    use crate::harness::HarnessKind;
    #[cfg(unix)]
    use crate::hub::agents::stopped_while_starting;
    use crate::hub::folders::{MoveStage, PendingMove};
    #[cfg(unix)]
    use crate::hub::input::HubInput;
    use crate::store::{AgentRecord, AgentsFile, ResumeAs, StateDir};
    #[cfg(unix)]
    use crate::test_script;

    use super::*;

    /// A moment of the tests, so that no test waits for the clock.
    const NOON: u64 = 1_700_000_000_000;
    const HOUR: u64 = 60 * 60 * 1000;
    /// Appends each line it reads to `claude.stdin` in its folder, and keeps its output open: the
    /// daemon stops writing to a `claude` whose output ended.
    #[cfg(unix)]
    const RECORDING_CLAUDE: &str =
        "#!/bin/sh\nwhile read -r line; do printf '%s\\n' \"$line\" >> claude.stdin; done\n";

    fn at(millis: u64) -> Timestamp {
        Timestamp::from_unix_millis(millis)
    }

    fn text(text: &str) -> Prompt {
        Prompt {
            text: text.to_owned(),
            images: Vec::new(),
        }
    }

    fn with_image(text: &str) -> Prompt {
        Prompt {
            text: text.to_owned(),
            images: vec![Image {
                media_type: ImageMediaType::Png,
                data: Base64::new("iVBORw0KGgo=".to_owned()),
            }],
        }
    }

    fn schedule(agent: AgentId, prompt: Prompt, at: Timestamp) -> ScheduleParams {
        ScheduleParams {
            agent,
            prompt,
            at,
            trigger: SendTrigger::Time,
        }
    }

    /// A state folder at `state_dir` with one stopped agent, 1, in `folder`, on `profile`.
    fn state_with_agent(state_dir: &Path, folder: &Path, profile: ProfileId) -> AgentId {
        let state = StateDir::create(state_dir).unwrap();
        let agent = AgentId::new(1);
        AgentsFile {
            next_agent: AgentId::new(2),
            replay_floor: None,
            agents: vec![AgentRecord {
                id: agent,
                title: "Fix the cart".to_owned(),
                folder: folder.to_owned(),
                session: Some(SessionId::new(
                    "11111111-2222-3333-4444-555555555555".to_owned(),
                )),
                model: None,
                effort: None,
                mode: None,
                running: false,
                started_at: at(0),
                past: None,
                position: Position::default(),
                process: None,
                profile,
                harness: cockpit_protocol::HarnessKind::ClaudeCode,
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

    /// A hub whose `claude` records its stdin, and the inputs its tasks send it.
    #[cfg(unix)]
    fn recording_hub(temp: &Path) -> (Hub, mpsc::Receiver<HubInput>) {
        let (mut hub, inputs) = Hub::for_tests_with_inputs(&temp.join("state"));
        let claude = temp.join("claude");
        test_script::write_script(&claude, RECORDING_CLAUDE);
        hub.config.claude_program = claude;
        (hub, inputs)
    }

    /// Starts an agent in `folder`, handing the hub its inputs until it answers.
    #[cfg(unix)]
    async fn started(
        hub: &mut Hub,
        inputs: &mut mpsc::Receiver<HubInput>,
        folder: &Path,
    ) -> AgentId {
        let params = StartParams {
            folder: folder.to_owned(),
            title: None,
            model: None,
            effort: None,
            mode: None,
            prompt: None,
            profile: ProfileId::DEFAULT,
        };
        match hub.ask(inputs, Request::AgentStart(params)).await {
            Ok(ResponseBody::AgentStarted { agent }) => agent,
            other => panic!("the agent did not start: {other:?}"),
        }
    }

    /// Whether `claude` in `folder` read a line holding `text`, within 10 seconds.
    #[cfg(unix)]
    async fn claude_read(folder: &Path, text: &str) -> bool {
        let stdin = folder.join("claude.stdin");
        for _ in 0..1000 {
            if std::fs::read_to_string(&stdin).is_ok_and(|read| read.contains(text)) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        false
    }

    #[cfg(unix)]
    fn user_messages(hub: &Hub, agent: AgentId) -> Vec<String> {
        hub.agents[&agent]
            .view
            .items()
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::UserMessage(message) => Some(message.text.clone()),
                _ => None,
            })
            .collect()
    }

    #[cfg(unix)]
    fn origins(hub: &Hub, agent: AgentId) -> Vec<Option<MessageOrigin>> {
        hub.agents[&agent]
            .view
            .items()
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::UserMessage(message) => Some(message.origin.clone()),
                _ => None,
            })
            .collect()
    }

    fn scheduled_texts(hub: &Hub, agent: AgentId) -> Vec<String> {
        hub.agents[&agent]
            .view
            .details()
            .scheduled_prompts
            .iter()
            .map(|prompt| prompt.text.clone())
            .collect()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_prompt_waits_for_its_time_then_goes_to_the_idle_agent() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs) = recording_hub(temp.path());
        let agent = started(&mut hub, &mut inputs, temp.path()).await;

        hub.schedule_prompt_at(schedule(agent, text("continue"), at(NOON + HOUR)), at(NOON))
            .unwrap();
        hub.send_due_scheduled(at(NOON + HOUR - 1));
        let before = (scheduled_texts(&hub, agent), user_messages(&hub, agent));
        let next = hub.agents[&agent].view.summary().next_scheduled_at;
        hub.send_due_scheduled(at(NOON + HOUR));

        assert_eq!(before, (vec!["continue".to_owned()], Vec::new()));
        assert_eq!(next, Some(at(NOON + HOUR)));
        assert!(scheduled_texts(&hub, agent).is_empty());
        assert_eq!(hub.agents[&agent].view.summary().next_scheduled_at, None);
        assert_eq!(user_messages(&hub, agent), ["continue"]);
        assert!(
            claude_read(temp.path(), "continue").await,
            "claude got the prompt"
        );
    }

    /// The message says Send later sent it, when the user set it and for what, and keeps saying
    /// so after a restart: the event log holds it.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_sent_later_message_says_so_through_a_restart() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs) = recording_hub(temp.path());
        let agent = started(&mut hub, &mut inputs, temp.path()).await;
        let params = ScheduleParams {
            trigger: SendTrigger::LimitReset,
            ..schedule(agent, text("continue"), at(NOON + HOUR))
        };
        hub.schedule_prompt_at(params, at(NOON)).unwrap();

        hub.send_due_scheduled(at(NOON + HOUR));
        let live = origins(&hub, agent);
        drop(hub);
        let restarted = Hub::for_tests(&temp.path().join("state"));

        let origin = MessageOrigin::SendLater {
            set_at: at(NOON),
            trigger: SendTrigger::LimitReset,
        };
        assert_eq!(live, [Some(origin.clone())]);
        assert_eq!(origins(&restarted, agent), [Some(origin)]);
    }

    /// The file keeps the prompts, their images and the next id through a restart.
    #[test]
    fn scheduled_prompts_survive_a_restart_with_their_images() {
        let temp = tempfile::tempdir().unwrap();
        let state_dir = temp.path().join("state");
        let agent = state_with_agent(&state_dir, temp.path(), ProfileId::DEFAULT);
        let mut hub = Hub::for_tests(&state_dir);
        let now = state::now();
        let later = at(now.unix_millis() + HOUR);
        hub.schedule_prompt(schedule(agent, text("Run the tests"), later))
            .unwrap();
        hub.schedule_prompt(schedule(agent, with_image("Compare with this"), later))
            .unwrap();
        hub.cancel_scheduled(ScheduledPromptParams {
            agent,
            prompt: ScheduledPromptId::new(1),
        })
        .unwrap();

        let mut restarted = Hub::for_tests(&state_dir);
        restarted
            .schedule_prompt(schedule(agent, text("Then commit"), later))
            .unwrap();

        let kept = &restarted.agents[&agent].scheduled.prompts;
        let ids: Vec<u32> = kept.iter().map(|stored| stored.id.get()).collect();
        assert_eq!(ids, [2, 3], "an id never comes back");
        assert_eq!(kept[0].prompt, with_image("Compare with this"));
        let shown = &restarted.agents[&agent].view.details().scheduled_prompts;
        assert_eq!(shown[0].image_count, 1);
        assert_eq!(
            restarted.agents[&agent].view.summary().next_scheduled_at,
            Some(later)
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_exited_agent_resumes_then_gets_the_prompt() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("app");
        std::fs::create_dir_all(&folder).unwrap();
        let agent = state_with_agent(&temp.path().join("state"), &folder, ProfileId::DEFAULT);
        let (mut hub, mut inputs) = recording_hub(temp.path());

        // A time already past: it fires at once.
        hub.schedule_prompt_at(schedule(agent, text("continue"), at(NOON - 1)), at(NOON))
            .unwrap();
        let queued = hub.agents[&agent].queue.len();
        let starting = hub.agents[&agent].starting;
        let while_starting = scheduled_texts(&hub, agent);
        process_started(&mut hub, &mut inputs).await;

        assert_eq!((queued, starting), (0, true));
        assert_eq!(
            while_starting,
            ["continue"],
            "it stays scheduled while claude starts"
        );
        assert!(hub.agents[&agent].record.running);
        assert!(scheduled_texts(&hub, agent).is_empty());
        assert_eq!(user_messages(&hub, agent), ["continue"]);
        assert!(
            claude_read(&folder, "continue").await,
            "claude got the prompt"
        );
    }

    #[test]
    fn a_cancel_answers_the_prompt_with_its_images() {
        let temp = tempfile::tempdir().unwrap();
        let state_dir = temp.path().join("state");
        let agent = state_with_agent(&state_dir, temp.path(), ProfileId::DEFAULT);
        let mut hub = Hub::for_tests(&state_dir);
        hub.schedule_prompt_at(
            schedule(agent, with_image("Look at this"), at(NOON + HOUR)),
            at(NOON),
        )
        .unwrap();
        let cancel = ScheduledPromptParams {
            agent,
            prompt: ScheduledPromptId::new(1),
        };

        let cancelled = hub.cancel_scheduled(cancel);
        let again = hub.cancel_scheduled(cancel);

        assert_eq!(
            cancelled,
            Ok(ResponseBody::CancelledPrompt {
                prompt: with_image("Look at this"),
            })
        );
        assert_eq!(again.map_err(|error| error.code), Err(ErrorCode::NotFound));
        assert!(scheduled_texts(&hub, agent).is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn send_now_sends_before_its_time() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs) = recording_hub(temp.path());
        let agent = started(&mut hub, &mut inputs, temp.path()).await;
        hub.schedule_prompt_at(schedule(agent, text("continue"), at(NOON + HOUR)), at(NOON))
            .unwrap();

        let sent = hub.send_scheduled(ScheduledPromptParams {
            agent,
            prompt: ScheduledPromptId::new(1),
        });

        assert_eq!(sent, Ok(ResponseBody::Done));
        assert!(scheduled_texts(&hub, agent).is_empty());
        assert_eq!(user_messages(&hub, agent), ["continue"]);
        assert!(
            claude_read(temp.path(), "continue").await,
            "claude got the prompt"
        );
    }

    #[test]
    fn too_many_too_far_too_large_or_empty_prompts_are_refused() {
        let temp = tempfile::tempdir().unwrap();
        let state_dir = temp.path().join("state");
        let agent = state_with_agent(&state_dir, temp.path(), ProfileId::DEFAULT);
        let mut hub = Hub::for_tests(&state_dir);
        let in_a_day = at(NOON + 24 * HOUR);
        let code = |result: Result<ResponseBody, ErrorBody>| result.map_err(|error| error.code);

        let far = hub.schedule_prompt_at(
            schedule(agent, text("Later"), at(NOON + 31 * 24 * HOUR)),
            at(NOON),
        );
        let large = hub.schedule_prompt_at(
            schedule(agent, text(&"x".repeat(MAX_TEXT_BYTES + 1)), in_a_day),
            at(NOON),
        );
        // Each control character takes 6 bytes in a details event.
        let escaped = hub.schedule_prompt_at(
            schedule(agent, text(&"\u{1}".repeat(MAX_TEXT_BYTES / 2)), in_a_day),
            at(NOON),
        );
        let empty = hub.schedule_prompt_at(schedule(agent, text("  "), in_a_day), at(NOON));
        let thirtieth_day = hub.schedule_prompt_at(
            schedule(agent, text("Last day"), at(NOON + 30 * 24 * HOUR)),
            at(NOON),
        );
        for index in 1..MAX_SCHEDULED_PROMPTS {
            hub.schedule_prompt_at(
                schedule(agent, text(&format!("Step {index}")), in_a_day),
                at(NOON),
            )
            .unwrap();
        }
        let one_more =
            hub.schedule_prompt_at(schedule(agent, text("One more"), in_a_day), at(NOON));

        assert_eq!(code(far), Err(ErrorCode::InvalidRequest));
        assert_eq!(code(large), Err(ErrorCode::InvalidRequest));
        assert_eq!(code(escaped), Err(ErrorCode::InvalidRequest));
        assert_eq!(code(empty), Err(ErrorCode::InvalidRequest));
        assert_eq!(thirtieth_day, Ok(ResponseBody::Done));
        assert_eq!(code(one_more), Err(ErrorCode::InvalidRequest));
        assert_eq!(
            hub.agents[&agent].scheduled.prompts.len(),
            MAX_SCHEDULED_PROMPTS
        );
    }

    #[test]
    fn a_moving_agent_keeps_its_prompt_until_the_move_ends() {
        let temp = tempfile::tempdir().unwrap();
        let state_dir = temp.path().join("state");
        let agent = state_with_agent(&state_dir, temp.path(), ProfileId::DEFAULT);
        let mut hub = Hub::for_tests(&state_dir);
        hub.schedule_prompt_at(schedule(agent, text("continue"), at(NOON + HOUR)), at(NOON))
            .unwrap();
        hub.agents.get_mut(&agent).unwrap().moving = Some(PendingMove::leaving(MoveStage::Leaving));

        hub.send_due_scheduled(at(NOON + 2 * HOUR));
        let sent_now = hub.send_scheduled(ScheduledPromptParams {
            agent,
            prompt: ScheduledPromptId::new(1),
        });

        assert_eq!(scheduled_texts(&hub, agent), ["continue"]);
        assert!(!hub.agents[&agent].starting);
        assert_eq!(
            sent_now.map_err(|error| error.code),
            Err(ErrorCode::AgentRunning)
        );
    }

    /// Hands the hub its inputs until a start of `claude` came back.
    #[cfg(unix)]
    async fn process_started(hub: &mut Hub, inputs: &mut mpsc::Receiver<HubInput>) {
        loop {
            let input = tokio::time::timeout(Duration::from_secs(10), inputs.recv())
                .await
                .expect("an input came in time")
                .expect("the hub's inputs are open");
            let start = matches!(input, HubInput::ProcessStarted { .. });
            hub.handle(input);
            if start {
                return;
            }
        }
    }

    fn failures(hub: &Hub, agent: AgentId) -> Vec<Option<String>> {
        hub.agents[&agent]
            .view
            .details()
            .scheduled_prompts
            .iter()
            .map(|prompt| prompt.failed.clone())
            .collect()
    }

    /// The agent's profile is gone, so its `claude` cannot start.
    #[test]
    fn a_prompt_that_cannot_go_stays_scheduled_as_failed_and_the_tick_leaves_it() {
        let temp = tempfile::tempdir().unwrap();
        let state_dir = temp.path().join("state");
        let agent = state_with_agent(&state_dir, temp.path(), ProfileId::new(9));
        let mut hub = Hub::for_tests(&state_dir);

        hub.schedule_prompt_at(schedule(agent, text("continue"), at(NOON)), at(NOON))
            .unwrap();
        let items = hub.agents[&agent].view.items().len();
        hub.send_due_scheduled(at(NOON + HOUR));

        assert_eq!(scheduled_texts(&hub, agent), ["continue"]);
        let failed = failures(&hub, agent);
        let [Some(reason)] = failed.as_slice() else {
            panic!("expected one failed prompt, got {failed:?}");
        };
        let reason = reason.clone();
        assert!(reason.starts_with("cannot start claude"), "{reason}");
        assert_eq!(hub.agents[&agent].view.summary().next_scheduled_at, None);
        assert!(!hub.agents[&agent].starting);
        assert_eq!(
            hub.agents[&agent].view.items().len(),
            items,
            "the tick tried nothing"
        );
        let restarted = Hub::for_tests(&state_dir);
        assert_eq!(
            failures(&restarted, agent),
            [Some(reason)],
            "the file keeps it"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_retry_sends_a_failed_prompt() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("app");
        std::fs::create_dir_all(&folder).unwrap();
        let agent = state_with_agent(&temp.path().join("state"), &folder, ProfileId::new(9));
        let (mut hub, mut inputs) = recording_hub(temp.path());
        hub.schedule_prompt_at(schedule(agent, text("continue"), at(NOON)), at(NOON))
            .unwrap();
        let prompt = hub.agents[&agent].view.details().scheduled_prompts[0].id;
        hub.agents.get_mut(&agent).unwrap().record.profile = ProfileId::DEFAULT;

        let retried = hub.send_scheduled(ScheduledPromptParams { agent, prompt });
        let while_starting = failures(&hub, agent);
        process_started(&mut hub, &mut inputs).await;

        assert_eq!(retried, Ok(ResponseBody::Done));
        assert_eq!(while_starting, [None], "the retry clears the failure");
        assert!(scheduled_texts(&hub, agent).is_empty());
        assert_eq!(user_messages(&hub, agent), ["continue"]);
    }

    /// A tick between the stop and the start's return must not start the agent again.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_stop_while_claude_starts_marks_the_prompt_failed_at_once() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("app");
        std::fs::create_dir_all(&folder).unwrap();
        let agent = state_with_agent(&temp.path().join("state"), &folder, ProfileId::DEFAULT);
        let (mut hub, mut inputs) = recording_hub(temp.path());
        hub.schedule_prompt_at(schedule(agent, text("continue"), at(NOON - 1)), at(NOON))
            .unwrap();

        hub.stop(agent).unwrap();
        let after_stop = failures(&hub, agent);
        hub.send_due_scheduled(at(NOON + 1));
        let starting_again = hub.agents[&agent].starting;
        process_started(&mut hub, &mut inputs).await;

        let failed = [Some(stopped_while_starting(HarnessKind::Claude))];
        assert_eq!(after_stop, failed);
        assert!(!starting_again, "the tick left the stopped agent");
        assert_eq!(failures(&hub, agent), failed);
        let stopped = &hub.agents[&agent];
        assert!(stopped.process.is_none() && !stopped.record.running);
        assert!(user_messages(&hub, agent).is_empty());
    }

    #[test]
    fn a_discarded_agent_takes_its_file_with_it() {
        let temp = tempfile::tempdir().unwrap();
        let state_dir = temp.path().join("state");
        let agent = state_with_agent(&state_dir, temp.path(), ProfileId::DEFAULT);
        let mut hub = Hub::for_tests(&state_dir);
        hub.schedule_prompt_at(schedule(agent, text("continue"), at(NOON + HOUR)), at(NOON))
            .unwrap();
        let file = hub.state.scheduled_file(agent);
        let saved = file.exists();

        hub.discard(agent);

        assert!(saved);
        assert!(!file.exists());
    }
}
