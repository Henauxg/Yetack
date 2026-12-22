//! The daemon's control requests to Claude Code, and the reading of their answers.

use claude_protocol::{
    ContextUsage as ClaudeContextUsage, ControlRequest, InitializeResponse, McpSignInStart,
    McpStatus, ParseError, ReloadPluginsResponse, ReloadSkillsResponse, SettingsAnswer, TaskId,
    UsageAnswer,
};
use cockpit_protocol::{ContextUsage, McpServer, McpSignIn, SlashCommand};
use serde_json::Value;

use crate::harness::claude::{Reader, words};
use crate::harness::{
    AppliedSettings, HarnessRequest, PlanUsageRead, PluginsReloaded, SkillsReloaded,
};
use crate::transcript::AgentView;

/// The prompts an interrupted `claude` still holds, in its answer to `interrupt`.
const STILL_QUEUED_KEY: &str = "still_queued";

/// `None` for what Claude Code has no request for.
pub(crate) fn control_request(request: HarnessRequest) -> Option<ControlRequest> {
    Some(match request {
        HarnessRequest::Open => ControlRequest::Initialize,
        HarnessRequest::Interrupt => ControlRequest::Interrupt,
        HarnessRequest::SetMode(mode) => ControlRequest::SetPermissionMode {
            mode: words::mode_to_claude(mode),
        },
        HarnessRequest::SetModel(model) => ControlRequest::SetModel { model: Some(model) },
        HarnessRequest::ContextUsage => ControlRequest::GetContextUsage,
        HarnessRequest::AppliedSettings => ControlRequest::GetSettings,
        HarnessRequest::PlanUsage => ControlRequest::GetUsage {
            skip_behaviors: true,
        },
        HarnessRequest::McpStatus => ControlRequest::McpStatus,
        HarnessRequest::McpReconnect { server } => ControlRequest::McpReconnect {
            server_name: server,
        },
        HarnessRequest::McpToggle { server, enabled } => ControlRequest::McpToggle {
            server_name: server,
            enabled,
        },
        HarnessRequest::McpSignIn { server } => ControlRequest::McpAuthenticate {
            server_name: server,
        },
        HarnessRequest::McpSignInCallback { server, url } => ControlRequest::McpOauthCallbackUrl {
            server_name: server,
            callback_url: url,
        },
        HarnessRequest::StopTask(task) => ControlRequest::StopTask {
            task_id: TaskId::new(task.as_str().to_owned()),
        },
        HarnessRequest::ReloadSkills => ControlRequest::ReloadSkills,
        HarnessRequest::ReloadPlugins => ControlRequest::ReloadPlugins,
        HarnessRequest::SetOption(_) => return None,
    })
}

pub(crate) fn read_opened(
    reader: &Reader,
    view: &mut AgentView,
    body: &Value,
) -> Result<(), String> {
    let response = parse::<InitializeResponse>(body)?;
    reader.set_commands(view, &response);
    Ok(())
}

/// When Claude Code holds no prompt, no turn reads a sent prompt the daemon missed in an echo.
pub(crate) fn read_holds_no_prompt(body: &Value) -> bool {
    body.get(STILL_QUEUED_KEY)
        .and_then(Value::as_array)
        .is_some_and(Vec::is_empty)
}

pub(crate) fn read_context(view: &mut AgentView, body: &Value) -> Result<ContextUsage, String> {
    let usage = parse::<ClaudeContextUsage>(body)?;
    Ok(Reader::set_context(view, &usage))
}

pub(crate) fn read_applied_settings(body: &Value) -> Result<AppliedSettings, String> {
    let answer = parse::<SettingsAnswer>(body)?;
    let effort = answer
        .applied
        .effort
        .as_deref()
        .and_then(words::effort_from_word);
    Ok(AppliedSettings {
        model: answer.applied.model,
        effort,
    })
}

/// The windows of a `get_usage` answer, `None` for a login without plan usage, such as an API
/// key's, or an answer that gives no window.
pub(crate) fn read_plan_usage(body: &Value) -> Result<Option<PlanUsageRead>, String> {
    let answer = parse::<UsageAnswer>(body)?;
    Ok(answer
        .rate_limits
        .filter(|limits| answer.rate_limits_available && limits.has_window())
        .map(PlanUsageRead::Claude))
}

pub(crate) fn read_mcp_status(
    view: &mut AgentView,
    body: &Value,
) -> Result<Vec<McpServer>, String> {
    let status = parse::<McpStatus>(body)?;
    Ok(Reader::set_mcp_status(view, &status))
}

pub(crate) fn read_mcp_sign_in(body: &Value) -> Result<McpSignIn, String> {
    Ok(match parse::<McpSignInStart>(body)? {
        McpSignInStart::NotNeeded => McpSignIn::NotNeeded,
        McpSignInStart::InBrowser { url } => McpSignIn::InBrowser { url },
        McpSignInStart::Callback { url, port } => McpSignIn::Callback { url, port },
    })
}

pub(crate) fn read_skills_reload(
    reader: &mut Reader,
    view: &mut AgentView,
    body: &Value,
    before: &[SlashCommand],
) -> Result<SkillsReloaded, String> {
    let answer = parse::<ReloadSkillsResponse>(body)?;
    let changes = reader.reload_skills(view, &answer, before);
    Ok(SkillsReloaded {
        skills: count(reader.skill_count()),
        changes,
    })
}

pub(crate) fn read_plugins_reload(
    reader: &Reader,
    view: &mut AgentView,
    body: &Value,
    before: &[SlashCommand],
) -> Result<PluginsReloaded, String> {
    let answer = parse::<ReloadPluginsResponse>(body)?;
    Ok(PluginsReloaded {
        plugins: count(answer.plugins.len()),
        errors: answer.error_count,
        changes: reader.reload_plugins(view, &answer, before),
    })
}

fn parse<T>(body: &Value) -> Result<T, String>
where
    T: for<'body> TryFrom<&'body Value, Error = ParseError>,
{
    T::try_from(body).map_err(|error| error.to_string())
}

fn count(len: usize) -> u32 {
    u32::try_from(len).unwrap_or(u32::MAX)
}
