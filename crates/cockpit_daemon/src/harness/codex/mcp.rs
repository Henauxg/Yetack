//! What Codex says of an agent's MCP servers, for the agent's page.

use std::collections::HashMap;

use cockpit_protocol::{McpServer, McpServerStatus, McpTool, McpToolId, McpTransport};
use codex_protocol::{
    McpAuthStatus, McpRuntimeStatus, McpServerList, McpServerStatus as CodexMcpServer, OpenWord,
};
use serde_json::Value;

use crate::transcript::AgentView;
use crate::transcript::details::call_count;
use crate::transcript::tools::truncate;

/// How much of an error shows: a server can answer with a whole web page.
const MAX_ERROR_BYTES: usize = 500;

/// Reads the answer to [`HarnessRequest::McpStatus`](crate::harness::HarnessRequest::McpStatus),
/// which holds Codex's pages, into the view.
pub(crate) fn read_mcp_status(
    view: &mut AgentView,
    body: &Value,
) -> Result<Vec<McpServer>, String> {
    let pages = body.as_array().ok_or("not the pages of the MCP servers")?;
    let mut servers = Vec::new();
    for page in pages {
        let page = McpServerList::try_from(page.clone()).map_err(|error| error.to_string())?;
        let calls = view.mcp_calls();
        servers.extend(
            page.servers
                .into_iter()
                .map(|server| mcp_server(server, calls)),
        );
    }
    view.set_mcp_servers(servers.clone());
    Ok(servers)
}

fn mcp_server(server: CodexMcpServer, calls: &HashMap<McpToolId, u32>) -> McpServer {
    let status = status(&server);
    let tools = server
        .tools
        .into_iter()
        .map(|(name, tool)| McpTool {
            calls: call_count(calls, &server.name, &name),
            name,
            description: tool.description,
            read_only: tool.annotations.read_only_hint.unwrap_or(false),
            destructive: tool.annotations.destructive_hint.unwrap_or(false),
            open_world: tool.annotations.open_world_hint.unwrap_or(false),
        })
        .collect();
    McpServer {
        name: server.name,
        status,
        error: server
            .tools_error
            .map(|error| truncate(error, MAX_ERROR_BYTES)),
        version: server
            .server_info
            .map(|info| info.version)
            .filter(|version| !version.is_empty()),
        // Codex does not say which program runs a server of the machine.
        transport: server
            .http_url
            .or(server.http_origin)
            .map(|url| McpTransport::Http { url }),
        scope: None,
        tools,
    }
}

fn status(server: &CodexMcpServer) -> McpServerStatus {
    let Some(OpenWord::Known(status)) = &server.runtime_status else {
        return signed_out_or(server, McpServerStatus::Pending);
    };
    match status {
        McpRuntimeStatus::Connected => McpServerStatus::Connected,
        McpRuntimeStatus::Disabled => McpServerStatus::Disabled,
        McpRuntimeStatus::AuthenticationRequired => McpServerStatus::NeedsAuth,
        McpRuntimeStatus::Failed | McpRuntimeStatus::Cancelled => {
            signed_out_or(server, McpServerStatus::Failed)
        }
        McpRuntimeStatus::NotStarted | McpRuntimeStatus::Starting => {
            signed_out_or(server, McpServerStatus::Pending)
        }
    }
}

/// A server without a sign-in fails or never starts, and Codex says apart that it needs one.
fn signed_out_or(server: &CodexMcpServer, status: McpServerStatus) -> McpServerStatus {
    if server.auth_status == Some(OpenWord::Known(McpAuthStatus::NotLoggedIn)) {
        McpServerStatus::NeedsAuth
    } else {
        status
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn read(pages: &Value) -> Result<Vec<McpServer>, String> {
        let mut view = AgentView::new_for_session_file("/srv/shop".into());
        let servers = read_mcp_status(&mut view, pages)?;
        assert_eq!(view.details().mcp_servers, servers);
        Ok(servers)
    }

    #[test]
    fn a_server_shows_its_version_address_and_tools() {
        let servers = read(&json!([{"data": [{
            "name": "tracker",
            "runtimeStatus": "connected",
            "authStatus": "bearerToken",
            "httpUrl": "https://tracker.example.com/mcp",
            "httpOrigin": "https://tracker.example.com",
            "serverInfo": {"name": "tracker", "version": "1.2.0"},
            "tools": {
                "close_issue": {"name": "close_issue", "inputSchema": {},
                    "annotations": {"destructiveHint": true, "openWorldHint": true}},
                "list_issues": {"name": "list_issues", "description": "Lists the open issues",
                    "inputSchema": {}, "annotations": {"readOnlyHint": true}},
            },
        }], "nextCursor": null}]))
        .unwrap();

        let tool = |name: &str, description: Option<&str>, read_only: bool| McpTool {
            name: name.to_owned(),
            description: description.map(str::to_owned),
            read_only,
            destructive: !read_only,
            open_world: !read_only,
            calls: 0,
        };
        assert_eq!(
            servers,
            [McpServer {
                name: "tracker".to_owned(),
                status: McpServerStatus::Connected,
                error: None,
                version: Some("1.2.0".to_owned()),
                transport: Some(McpTransport::Http {
                    url: "https://tracker.example.com/mcp".to_owned()
                }),
                scope: None,
                tools: vec![
                    tool("close_issue", None, false),
                    tool("list_issues", Some("Lists the open issues"), true),
                ],
            }]
        );
    }

    #[test]
    fn each_word_of_codex_has_a_status() {
        let status = |runtime: Value, auth: &str| {
            let servers = read(
                &json!([{"data": [{"name": "tracker", "runtimeStatus": runtime,
                "authStatus": auth, "tools": {}}]}]),
            );
            servers.unwrap().remove(0).status
        };

        for (word, expected) in [
            (json!("connected"), McpServerStatus::Connected),
            (json!("disabled"), McpServerStatus::Disabled),
            (json!("authenticationRequired"), McpServerStatus::NeedsAuth),
            (json!("failed"), McpServerStatus::Failed),
            (json!("cancelled"), McpServerStatus::Failed),
            (json!("starting"), McpServerStatus::Pending),
            (json!("notStarted"), McpServerStatus::Pending),
            (json!("resting"), McpServerStatus::Pending),
            (Value::Null, McpServerStatus::Pending),
        ] {
            assert_eq!(status(word.clone(), "unsupported"), expected, "{word}");
        }
        assert_eq!(
            status(json!("failed"), "notLoggedIn"),
            McpServerStatus::NeedsAuth
        );
        // Codex reached it without a sign-in.
        assert_eq!(
            status(json!("connected"), "notLoggedIn"),
            McpServerStatus::Connected
        );
        assert_eq!(
            status(json!("disabled"), "notLoggedIn"),
            McpServerStatus::Disabled
        );
    }

    #[test]
    fn the_servers_of_every_page_show_and_a_long_error_is_cut() {
        let page = |name: &str, error: Value| {
            json!({"data": [{"name": name, "runtimeStatus": "failed", "tools": null,
                "toolsError": error, "httpOrigin": "https://tracker.example.com"}]})
        };

        let servers = read(&json!([
            page("tracker", json!("<p>".repeat(1000))),
            page("wiki", Value::Null)
        ]))
        .unwrap();

        let names: Vec<&str> = servers.iter().map(|server| server.name.as_str()).collect();
        assert_eq!(names, ["tracker", "wiki"]);
        let error = servers[0].error.as_ref().unwrap();
        assert!(error.starts_with("<p>") && error.len() <= MAX_ERROR_BYTES);
        assert_eq!(servers[1].error, None);
        assert_eq!(
            servers[1].transport,
            Some(McpTransport::Http {
                url: "https://tracker.example.com".to_owned()
            })
        );
        assert!(read(&json!({"data": []})).is_err());
    }
}
