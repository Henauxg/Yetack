//! What Claude Code says that the floating blocks show: its task list, its background tasks'
//! kinds, its context usage, its MCP servers and its commands.

use std::collections::{BTreeSet, HashMap};

use claude_protocol::{
    ContextUsage as ClaudeContextUsage, InitMcpServer, McpServerStatus as ClaudeMcpServer,
    McpTransport as ClaudeMcpTransport, OpenWord, SlashCommand as ClaudeSlashCommand, Todo,
};
use cockpit_protocol::{
    BackgroundTaskKind, ContextCategory, ContextUsage, McpServer, McpServerStatus, McpTool,
    McpTransport, SlashCommand, TaskListItem,
};
use strum::EnumString;

use crate::harness::claude::words;
use crate::transcript::details::{call_count, command_kind};
use crate::transcript::tools::McpToolId;

/// The task types of `task_started` that run a subagent. Any other runs a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, EnumString)]
#[strum(serialize_all = "snake_case")]
enum AgentTaskType {
    LocalAgent,
    RemoteAgent,
}

pub(crate) fn task_list(todos: &[Todo]) -> Vec<TaskListItem> {
    todos
        .iter()
        .map(|todo| TaskListItem {
            content: todo.content.clone(),
            status: words::todo_status(&todo.status),
            active_form: todo
                .active_form
                .clone()
                .unwrap_or_else(|| todo.content.clone()),
        })
        .collect()
}

pub(crate) fn background_kind(task_type: Option<&str>) -> BackgroundTaskKind {
    match task_type.map(str::parse::<AgentTaskType>) {
        Some(Ok(_)) => BackgroundTaskKind::Agent,
        Some(Err(_)) | None => BackgroundTaskKind::Command,
    }
}

/// Deferred tools are not in the context, so they are left out.
pub(crate) fn context_usage(usage: &ClaudeContextUsage) -> ContextUsage {
    let categories: Vec<ContextCategory> = usage
        .categories
        .iter()
        .filter(|category| !category.is_deferred)
        .map(|category| ContextCategory {
            name: category.name.clone(),
            tokens: category.tokens,
        })
        .collect();
    ContextUsage {
        tokens: usage.total_tokens,
        max_tokens: usage.max_tokens,
        percent: context_percent(usage),
        categories,
    }
}

fn context_percent(usage: &ClaudeContextUsage) -> u8 {
    let percent = match usage.percentage {
        Some(percent) => percent,
        None if usage.max_tokens > 0 => {
            f64::from(usage.total_tokens) * 100.0 / f64::from(usage.max_tokens)
        }
        None => 0.0,
    };
    // Clamped to 0..=100 first, so the cast keeps the value.
    percent.round().clamp(0.0, 100.0) as u8
}

pub(crate) fn mcp_server(server: &ClaudeMcpServer, calls: &HashMap<McpToolId, u32>) -> McpServer {
    let transport = server.config.as_ref().and_then(|config| {
        let command = config.command.as_ref().map(|command| {
            let mut line = command.clone();
            for arg in &config.args {
                line.push(' ');
                line.push_str(arg);
            }
            line
        });
        match (config.transport.as_ref(), command, config.url.clone()) {
            (None | Some(OpenWord::Known(ClaudeMcpTransport::Stdio)), Some(command), _) => {
                Some(McpTransport::Stdio { command })
            }
            (Some(OpenWord::Known(ClaudeMcpTransport::Sse)), _, Some(url)) => {
                Some(McpTransport::Sse { url })
            }
            (_, _, Some(url)) => Some(McpTransport::Http { url }),
            (_, Some(command), None) => Some(McpTransport::Stdio { command }),
            (_, None, None) => None,
        }
    });
    let tools: Vec<McpTool> = server
        .tools
        .iter()
        .map(|tool| McpTool {
            name: tool.name.clone(),
            description: tool.description.clone(),
            read_only: tool.annotations.read_only.unwrap_or(false),
            destructive: tool.annotations.destructive.unwrap_or(false),
            open_world: tool.annotations.open_world.unwrap_or(false),
            calls: call_count(calls, &server.name, &tool.name),
        })
        .collect();
    McpServer {
        name: server.name.clone(),
        status: words::mcp_status(&server.status),
        error: server.error.clone(),
        version: server
            .server_info
            .as_ref()
            .map(|info| info.version.clone())
            .filter(|version| !version.is_empty()),
        transport,
        scope: server.scope.as_ref().and_then(words::mcp_scope),
        tools,
    }
}

/// `system/init` lists every server with its status: the list follows it, and keeps what an
/// earlier `mcp_status` said of each server.
pub(crate) fn merge_init_servers(servers: &mut Vec<McpServer>, init: &[InitMcpServer]) {
    let mut merged = Vec::with_capacity(init.len());
    for listed in init {
        let status = listed
            .status
            .as_ref()
            .map_or(McpServerStatus::Pending, words::mcp_status);
        let server = match servers.iter().position(|server| server.name == listed.name) {
            Some(index) => {
                let mut server = servers.swap_remove(index);
                server.status = status;
                server
            }
            None => McpServer {
                name: listed.name.clone(),
                status,
                error: None,
                version: None,
                transport: None,
                scope: None,
                tools: Vec::new(),
            },
        };
        merged.push(server);
    }
    *servers = merged;
}

/// From an answer that describes the commands: `initialize`, `reload_skills` or
/// `reload_plugins`.
pub(crate) fn commands(
    commands: &[ClaudeSlashCommand],
    skills: &BTreeSet<String>,
) -> Vec<SlashCommand> {
    commands
        .iter()
        .map(|command| SlashCommand {
            name: command.name.clone(),
            description: command.description.clone(),
            kind: command_kind(&command.name, skills),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use claude_protocol::McpStatus;
    use cockpit_protocol::McpScope;
    use serde_json::json;

    use super::*;

    #[test]
    fn agent_task_types_are_pinned() {
        assert_eq!(
            background_kind(Some("local_agent")),
            BackgroundTaskKind::Agent
        );
        assert_eq!(
            background_kind(Some("remote_agent")),
            BackgroundTaskKind::Agent
        );
        assert_eq!(
            background_kind(Some("local_bash")),
            BackgroundTaskKind::Command
        );
    }
    #[test]
    fn mcp_status_becomes_a_server_with_its_call_counts() {
        let status: McpStatus = (&json!({
            "mcpServers": [{
                "name": "notes",
                "status": "connected",
                "scope": "project",
                "config": {"type": "stdio", "command": "notes-server", "args": ["--fast"]},
                "serverInfo": {"name": "notes", "version": "1.2.0"},
                "tools": [{"name": "search", "annotations": {"readOnly": true}}]
            }, {
                "name": "remote",
                "status": "something-new",
                "config": {"type": "http", "url": "https://mcp.example.test"}
            }]
        }))
            .try_into()
            .unwrap();
        let id = McpToolId {
            server: "notes".to_owned(),
            tool: "search".to_owned(),
        };
        let calls = HashMap::from([(id, 3)]);

        let servers: Vec<McpServer> = status
            .mcp_servers
            .iter()
            .map(|server| mcp_server(server, &calls))
            .collect();

        assert_eq!(
            servers[0],
            McpServer {
                name: "notes".to_owned(),
                status: McpServerStatus::Connected,
                error: None,
                version: Some("1.2.0".to_owned()),
                transport: Some(McpTransport::Stdio {
                    command: "notes-server --fast".to_owned()
                }),
                scope: Some(McpScope::Project),
                tools: vec![McpTool {
                    name: "search".to_owned(),
                    description: None,
                    read_only: true,
                    destructive: false,
                    open_world: false,
                    calls: 3,
                }],
            }
        );
        assert_eq!(servers[1].status, McpServerStatus::Pending);
        assert_eq!(
            servers[1].transport,
            Some(McpTransport::Http {
                url: "https://mcp.example.test".to_owned()
            })
        );
    }

    #[test]
    fn context_usage_leaves_out_deferred_tools() {
        let usage: ClaudeContextUsage = (&json!({
            "categories": [
                {"name": "System prompt", "tokens": 3000},
                {"name": "System tools (deferred)", "tokens": 9000, "isDeferred": true},
                {"name": "Messages", "tokens": 7000}
            ],
            "totalTokens": 10000,
            "maxTokens": 200000
        }))
            .try_into()
            .unwrap();

        let usage = context_usage(&usage);

        assert_eq!(usage.percent, 5);
        let names: Vec<&str> = usage
            .categories
            .iter()
            .map(|category| category.name.as_str())
            .collect();
        assert_eq!(names, ["System prompt", "Messages"]);
    }
}
