//! The daemon's requests to an agent's harness, and their answers.

use cockpit_protocol::{
    AgentId, AgentOptionValue, BackgroundTaskId, ErrorBody, ErrorCode, ResponseBody, SetModeParams,
    SetModelParams, SetOptionParams,
};
use serde_json::Value;

use crate::harness::{ChosenOption, HarnessKind, HarnessRequest, PluginsReloaded, SkillsReloaded};
use crate::hub::input::{ControlPurpose, Reply};
use crate::hub::state::Hub;
use crate::hub::{agents, errors, state};
use crate::process::ControlFailure;
use crate::store::{AgentRecord, TakenUp};
use crate::transcript::AgentView;

impl ControlPurpose {
    /// Answers the client waiting for this request, if any, with `error`.
    pub(super) fn fail(self, error: ErrorBody) {
        match self {
            Self::Interrupt(reply)
            | Self::StopTask {
                reply: Some(reply), ..
            }
            | Self::SetModel { reply, .. }
            | Self::SetOption { reply, .. }
            | Self::ContextUsage(reply)
            | Self::McpChanged(reply)
            | Self::McpSignIn(reply)
            | Self::McpSignInFinished { reply, .. }
            | Self::McpSignInReconnect(reply)
            | Self::ReloadSkills { reply, .. }
            | Self::ReloadPlugins { reply, .. }
            | Self::SetMode {
                reply: Some(reply), ..
            }
            | Self::McpStatus(Some(reply)) => agents::respond(reply, Err(error)),
            Self::Initialize
            | Self::ContextRefresh
            | Self::DefaultEffort
            | Self::StopTask { reply: None, .. }
            | Self::Closing
            | Self::SetMode { reply: None, .. }
            | Self::McpStatus(None) => {}
        }
    }
}

impl Hub {
    /// Sends a request to an agent's harness. The answer comes back to
    /// [`Hub::control_answered`].
    pub(super) fn control(
        &mut self,
        id: AgentId,
        request: HarnessRequest,
        purpose: ControlPurpose,
    ) {
        let Some(agent) = self.agents.get(&id) else {
            purpose.fail(errors::agent_not_found(id));
            return;
        };
        let Some(process) = &agent.process else {
            purpose.fail(errors::agent_exited(id));
            return;
        };
        if let Err(purpose) = process.control(request, purpose) {
            purpose.fail(errors::agent_exited(id));
        }
    }

    /// Stops the agent's turn. Between two turns, the subagents that wait for the user stop too.
    pub(super) fn interrupt(&mut self, id: AgentId, reply: Reply) {
        let agent = self.agents.get(&id);
        let waiting = agent
            .map(|agent| agent.view.waiting_subagents())
            .unwrap_or_default();
        self.control(
            id,
            HarnessRequest::Interrupt,
            ControlPurpose::Interrupt(reply),
        );
        for task in waiting {
            self.stop_task(id, task, None);
        }
    }

    pub(super) fn stop_task(&mut self, id: AgentId, task: BackgroundTaskId, reply: Option<Reply>) {
        let request = HarnessRequest::StopTask(task.clone());
        self.control(id, request, ControlPurpose::StopTask { task, reply });
    }

    pub(super) fn control_answered(
        &mut self,
        id: AgentId,
        purpose: ControlPurpose,
        result: Result<Value, ControlFailure>,
    ) {
        let Some(agent) = self.agents.get_mut(&id) else {
            purpose.fail(errors::agent_not_found(id));
            return;
        };
        let kind = agent.harness.kind();
        let harness = &mut agent.harness;
        let view = &mut agent.view;
        let mut record_changed = false;
        let mut past_shown = false;
        let mut refresh_mcp = false;
        let mut refresh_context = false;
        let mut rename_session = false;
        let mut refresh_effort = false;
        let mut send_queued = false;
        let mut rests = false;
        let mut reconnect_after_sign_in = None;
        let mut arrival = None;
        match purpose {
            ControlPurpose::Initialize => {
                arrival = match &result {
                    Ok(_) => Some(Ok(())),
                    // The exit that follows takes a moving agent back.
                    Err(ControlFailure::Exited) => None,
                    Err(failure) => Some(Err(errors::control_failed(id, kind, failure.clone()))),
                };
                view.set_started();
                rename_session = harness.opened(view);
                refresh_effort = agent.record.effort.is_none();
                // The process's exit tells its own notice.
                let exited = matches!(result, Err(ControlFailure::Exited));
                let late = matches!(result, Err(ControlFailure::TimedOut));
                let read = parse(result, |body| harness.read_opened(view, body));
                past_shown = read.is_ok() && agent.record.taken_up == Some(TakenUp::ToShow);
                if past_shown {
                    agent.record.taken_up = Some(TakenUp::Shown);
                }
                if let Err(error) = read {
                    tracing::warn!(agent = id.get(), error, "initialize failed");
                    if harness.must_open() && !exited {
                        view.add_notice(if late {
                            format!("{} did not answer in time", harness.kind().name())
                        } else {
                            error
                        });
                        if let Some(process) = &agent.process {
                            process.stop();
                        }
                    }
                }
                record_changed = agents::record_session(agent) || past_shown;
                // Claude Code answers both before the first prompt.
                refresh_mcp = true;
                refresh_context = true;
            }
            ControlPurpose::ContextRefresh => {
                if let Err(error) = parse(result, |body| harness.read_context(view, body)) {
                    tracing::debug!(agent = id.get(), error, "no context usage");
                }
            }
            // An effort given to the agent meanwhile stays.
            ControlPurpose::DefaultEffort if agent.record.effort.is_some() => {}
            ControlPurpose::DefaultEffort => {
                match parse(result, |body| harness.kind().read_applied_settings(body)) {
                    Ok(applied) => view.set_default_effort(applied.effort),
                    Err(error) => {
                        tracing::debug!(agent = id.get(), error, "no settings");
                        view.set_default_effort(None);
                    }
                }
            }
            ControlPurpose::Interrupt(reply) => {
                // When Claude Code holds no prompt, no turn reads a sent prompt the daemon missed
                // in an echo. Releasing it lets the agent go idle.
                let holds_none = result
                    .as_ref()
                    .is_ok_and(|body| harness.read_holds_no_prompt(body));
                send_queued = holds_none && view.release_unheld_prompts();
                rests = result
                    .as_ref()
                    .is_ok_and(|body| harness.read_interrupted(view, body, state::now()));
                let result = result
                    .map(|_| ResponseBody::Done)
                    .map_err(|failure| errors::control_failed(id, kind, failure));
                agents::respond(reply, result);
            }
            ControlPurpose::StopTask { task, reply } => {
                // The process's exit tells its own notice.
                let exited = matches!(result, Err(ControlFailure::Exited));
                let result = match result {
                    Ok(_) => {
                        rests = harness.task_stopped(view, &task);
                        Ok(ResponseBody::Done)
                    }
                    // It ended while the stop was on its way.
                    Err(_) if view.has_task_ended(&task) => Ok(ResponseBody::Done),
                    Err(failure) => Err(errors::control_failed(id, kind, failure)),
                };
                match (reply, result) {
                    (Some(reply), result) => agents::respond(reply, result),
                    (None, Err(error)) if !exited && view.waits_in_task(&task) => {
                        let error = error.message;
                        view.add_notice(format!("A subagent did not stop: {error}"));
                    }
                    (None, _) => {}
                }
            }
            ControlPurpose::SetModel { model, reply } => match result {
                Ok(body) => {
                    view.set_model(model.clone());
                    harness.read_options(view, body);
                    agent.record.model = Some(model);
                    drop_undone_choices(&mut agent.record, view);
                    record_changed = true;
                    // The model has its own default effort.
                    refresh_effort = agent.record.effort.is_none();
                    agents::respond(reply, Ok(ResponseBody::Done));
                }
                Err(failure) => {
                    agents::respond(reply, Err(errors::control_failed(id, kind, failure)))
                }
            },
            ControlPurpose::SetOption { choice, reply } => {
                let result = match result {
                    Ok(body) => {
                        view.set_option(&choice);
                        record_choice(&mut agent.record, choice);
                        harness.read_options(view, body);
                        drop_undone_choices(&mut agent.record, view);
                        record_changed = true;
                        Ok(ResponseBody::Done)
                    }
                    Err(failure) => Err(errors::control_failed(id, kind, failure)),
                };
                agents::respond(reply, result);
            }
            ControlPurpose::SetMode { mode, reply } => {
                let result = match result {
                    Ok(_) => {
                        view.set_mode(mode);
                        agent.record.mode = Some(mode);
                        record_changed = true;
                        Ok(ResponseBody::Done)
                    }
                    Err(failure) => Err(errors::control_failed(id, kind, failure)),
                };
                match reply {
                    Some(reply) => agents::respond(reply, result),
                    None => {
                        if let Err(error) = result {
                            tracing::warn!(agent = id.get(), error.message, "mode change failed");
                        }
                    }
                }
            }
            ControlPurpose::ContextUsage(reply) => {
                let result =
                    parse_for_client(id, kind, result, |body| harness.read_context(view, body))
                        .map(ResponseBody::ContextUsage);
                agents::respond(reply, result);
            }
            ControlPurpose::McpStatus(reply) => {
                let result =
                    parse_for_client(id, kind, result, |body| harness.read_mcp_status(view, body))
                        .map(|servers| ResponseBody::McpServers { servers });
                match reply {
                    Some(reply) => agents::respond(reply, result),
                    None => {
                        if let Err(error) = result {
                            tracing::debug!(agent = id.get(), error.message, "no MCP status");
                        }
                    }
                }
            }
            ControlPurpose::McpChanged(reply) => {
                refresh_mcp = result.is_ok();
                let result = result
                    .map(|_| ResponseBody::Done)
                    .map_err(|failure| errors::control_failed(id, kind, failure));
                agents::respond(reply, result);
            }
            ControlPurpose::McpSignIn(reply) => {
                let result =
                    parse_for_client(id, kind, result, |body| harness.read_mcp_sign_in(body))
                        .map(ResponseBody::McpSignIn);
                agents::respond(reply, result);
            }
            ControlPurpose::McpSignInFinished { server, reply } => match result {
                Ok(_) => reconnect_after_sign_in = Some((server, reply)),
                Err(failure) => {
                    agents::respond(reply, Err(errors::control_failed(id, kind, failure)))
                }
            },
            ControlPurpose::McpSignInReconnect(reply) => {
                if let Err(failure) = result {
                    tracing::debug!(agent = id.get(), ?failure, "no reconnect after a sign-in");
                }
                refresh_mcp = true;
                agents::respond(reply, Ok(ResponseBody::Done));
            }
            ControlPurpose::ReloadSkills { reply, before } => {
                let result = parse_for_client(id, kind, result, |body| {
                    harness.read_skills_reload(view, body, &before)
                })
                .map(|SkillsReloaded { skills, changes }| {
                    ResponseBody::SkillsReloaded { skills, changes }
                });
                agents::respond(reply, result);
            }
            ControlPurpose::ReloadPlugins { reply, before } => {
                let result = parse_for_client(id, kind, result, |body| {
                    harness.read_plugins_reload(view, body, &before)
                })
                .map(|reloaded: PluginsReloaded| ResponseBody::PluginsReloaded {
                    plugins: reloaded.plugins,
                    errors: reloaded.errors,
                    changes: reloaded.changes,
                });
                agents::respond(reply, result);
            }
            // A closed agent leaves the hub at once: its answers go to `fail`.
            ControlPurpose::Closing => {}
        }
        match arrival {
            Some(Ok(())) if self.is_arriving(id) => self.move_arrived(id),
            Some(Err(error)) => self.arrival_failed(id, error),
            Some(Ok(())) | None => {}
        }
        if let Some((server, reply)) = reconnect_after_sign_in {
            self.control(
                id,
                HarnessRequest::McpReconnect { server },
                ControlPurpose::McpSignInReconnect(reply),
            );
        }
        if send_queued {
            self.send_next_queued(id);
        }
        if rests {
            self.send_queued_to_idle(id);
        }
        if past_shown {
            // Its log has the past before the record says so: a daemon that dies between the two
            // asks for it again.
            self.publish(id);
        }
        if record_changed {
            self.save_agents();
        }
        if rename_session {
            self.rename_session(id);
        }
        if refresh_effort {
            self.control(
                id,
                HarnessRequest::AppliedSettings,
                ControlPurpose::DefaultEffort,
            );
        }
        if refresh_mcp {
            self.control(
                id,
                HarnessRequest::McpStatus,
                ControlPurpose::McpStatus(None),
            );
        }
        if refresh_context {
            self.control(
                id,
                HarnessRequest::ContextUsage,
                ControlPurpose::ContextRefresh,
            );
        }
        self.publish(id);
    }

    /// Asks the running harness, or records the model for the next start. While its process starts,
    /// the request fails as other requests do: the start has the model it had.
    pub(super) fn set_model(&mut self, params: SetModelParams, reply: Reply) {
        if let Err(error) = agents::check_model(&params.model) {
            agents::respond(reply, Err(error));
            return;
        }
        let id = params.agent;
        let Some(agent) = self.agents.get_mut(&id) else {
            agents::respond(reply, Err(errors::agent_not_found(id)));
            return;
        };
        if agent.process.is_some() || agent.starting {
            let request = HarnessRequest::SetModel(params.model.clone());
            let purpose = ControlPurpose::SetModel {
                model: params.model,
                reply,
            };
            self.control(id, request, purpose);
            return;
        }
        agent.view.set_model(params.model.clone());
        agent.record.model = Some(params.model);
        if agent.record.effort.is_none() {
            // The new model's default is known once the agent starts.
            agent.view.set_default_effort(None);
        }
        self.save_agents();
        self.publish(id);
        agents::respond(reply, Ok(ResponseBody::Done));
    }

    /// Asks the running harness, or records the mode for the next start. While its process starts,
    /// the request fails as other requests do.
    pub(super) fn set_mode(&mut self, params: SetModeParams, reply: Reply) {
        let id = params.agent;
        let Some(agent) = self.agents.get_mut(&id) else {
            agents::respond(reply, Err(errors::agent_not_found(id)));
            return;
        };
        if agent.process.is_some() || agent.starting {
            let request = HarnessRequest::SetMode(params.mode);
            let purpose = ControlPurpose::SetMode {
                mode: params.mode,
                reply: Some(reply),
            };
            self.control(id, request, purpose);
            return;
        }
        let harness = agent.harness.kind();
        if !harness.has_mode(params.mode) {
            return agents::respond(reply, Err(errors::no_mode(harness, params.mode)));
        }
        agent.view.set_mode(params.mode);
        agent.record.mode = Some(params.mode);
        self.save_agents();
        self.publish(id);
        agents::respond(reply, Ok(ResponseBody::Done));
    }

    /// Asks the running program, or records the choice for the next start. The option that chooses
    /// the model is [`Hub::set_model`], so that an agent has one model. While its process
    /// starts, the request fails as other requests do.
    pub(super) fn set_option(&mut self, params: SetOptionParams, reply: Reply) {
        let id = params.agent;
        let Some(agent) = self.agents.get_mut(&id) else {
            agents::respond(reply, Err(errors::agent_not_found(id)));
            return;
        };
        let mut options = agent.view.details().options.iter();
        let Some(option) = options.find(|option| option.id == params.option) else {
            let error = format!(
                "agent {} has no option {:?}",
                id.get(),
                params.option.as_str()
            );
            return agents::respond(reply, Err(errors::invalid(error)));
        };
        if !option.takes(&params.value) {
            let error = format!("the option {} does not take this value", option.name);
            return agents::respond(reply, Err(errors::invalid(error)));
        }
        if let AgentOptionValue::Choice(model) = &params.value
            && agent.view.is_model_option(&params.option)
        {
            let model = model.clone();
            return self.set_model(SetModelParams { agent: id, model }, reply);
        }
        let choice = ChosenOption {
            option: params.option,
            value: params.value,
        };
        if agent.process.is_some() || agent.starting {
            let request = HarnessRequest::SetOption(choice.clone());
            self.control(id, request, ControlPurpose::SetOption { choice, reply });
            return;
        }
        agent.view.set_option(&choice);
        record_choice(&mut agent.record, choice);
        self.save_agents();
        self.publish(id);
        agents::respond(reply, Ok(ResponseBody::Done));
    }
}

/// Keeps `choice` for the next starts.
fn record_choice(record: &mut AgentRecord, choice: ChosenOption) {
    record
        .options
        .retain(|earlier| earlier.option != choice.option);
    record.options.push(choice);
}

/// Forgets what the program put back with a later change, as another model can: the next start
/// then has the options the user last saw.
fn drop_undone_choices(record: &mut AgentRecord, view: &AgentView) {
    let shown = &view.details().options;
    record.options.retain(|kept| {
        shown
            .iter()
            .any(|option| option.id == kept.option && option.current == kept.value)
    });
}

/// Reads an answer's body, or says why there is none.
fn parse<T>(
    result: Result<Value, ControlFailure>,
    read: impl FnOnce(&Value) -> Result<T, String>,
) -> Result<T, String> {
    let body = result.map_err(|failure| match failure {
        ControlFailure::Refused(error) => error,
        ControlFailure::TimedOut | ControlFailure::Exited => format!("{failure:?}"),
    })?;
    read(&body)
}

fn parse_for_client<T>(
    id: AgentId,
    kind: HarnessKind,
    result: Result<Value, ControlFailure>,
    read: impl FnOnce(&Value) -> Result<T, String>,
) -> Result<T, ErrorBody> {
    let body = result.map_err(|failure| errors::control_failed(id, kind, failure))?;
    read(&body).map_err(|error| ErrorBody::new(ErrorCode::HarnessFailed, error))
}
