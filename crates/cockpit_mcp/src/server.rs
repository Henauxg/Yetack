//! The JSON-RPC side: the methods, the two tools, and their words for the model.

use std::collections::VecDeque;
use std::io;

use cockpit_client::Transport;
use cockpit_daemon::{LIST_TERMINALS_TOOL, READ_TERMINAL_TOOL};
use cockpit_protocol::{
    AgentId, MAX_TEXT_LINES, MAX_WAIT_MS, MCP_SERVER_NAME, SHARE_LABEL, TERMINAL_WORD,
    TerminalCursor, TerminalExit, TerminalId, TerminalInfo, TextRead,
};
use serde_json::{Value, json};
use strum::{EnumString, IntoStaticStr, VariantArray};
use tokio::io::{AsyncBufRead, AsyncWrite, BufReader};

use crate::daemon::{Daemon, TerminalText, Terminals, TextRequest};

/// The lines `read_terminal` answers when the agent names no number.
const DEFAULT_LINES: u32 = 200;
/// The longest `read_terminal` waits, in seconds.
const MAX_WAIT_SECONDS: u32 = MAX_WAIT_MS / 1000;
/// The notification by which the client gives up a request it sent.
const CANCELLED_METHOD: &str = "notifications/cancelled";
/// The version answered to a client that names one the server does not speak.
const LATEST_MCP_VERSION: &str = "2025-11-25";
/// The MCP versions the server speaks. Its tools work the same in each.
const MCP_VERSIONS: [&str; 4] = ["2024-11-05", "2025-03-26", "2025-06-18", LATEST_MCP_VERSION];
const JSON_RPC: &str = "2.0";
/// The keys of a JSON-RPC message, and of MCP's.
const JSON_RPC_KEY: &str = "jsonrpc";
const ID_KEY: &str = "id";
const METHOD_KEY: &str = "method";
const PARAMS_KEY: &str = "params";
const RESULT_KEY: &str = "result";
const ERROR_KEY: &str = "error";
const NAME_KEY: &str = "name";
const PROTOCOL_VERSION_KEY: &str = "protocolVersion";
/// The arguments of `read_terminal`.
const TERMINAL_ARGUMENT: &str = "terminal";
const LINES_ARGUMENT: &str = "lines";
const SINCE_ARGUMENT: &str = "since";
const WAIT_ARGUMENT: &str = "wait";
/// What a cursor's text puts between the terminal's instance and the offset, as in "5eed-4096".
const CURSOR_SEPARATOR: char = '-';

/// The methods the server answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, EnumString, IntoStaticStr, VariantArray)]
enum Method {
    #[strum(serialize = "initialize")]
    Initialize,
    #[strum(serialize = "ping")]
    Ping,
    #[strum(serialize = "tools/list")]
    ToolsList,
    #[strum(serialize = "tools/call")]
    ToolsCall,
}

/// JSON-RPC's error codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ErrorCode {
    Parse,
    InvalidRequest,
    MethodNotFound,
    InvalidParams,
}

impl ErrorCode {
    fn code(self) -> i32 {
        match self {
            Self::Parse => -32700,
            Self::InvalidRequest => -32600,
            Self::MethodNotFound => -32601,
            Self::InvalidParams => -32602,
        }
    }
}

/// A JSON-RPC error answer.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Failure {
    code: ErrorCode,
    message: String,
}

/// What the server tells `claude` the tools are for.
fn instructions() -> String {
    format!(
        "Reads the terminals the user opened beside you in Yetack, once the user shares them with you. Use it when the user mentions a terminal, a command they ran, or its output. To follow a command that runs, read with `{SINCE_ARGUMENT}` and `{WAIT_ARGUMENT}` rather than sleeping between reads."
    )
}

/// The text a refusal of an unshared terminal adds, which says how the user shares one.
fn how_to_share() -> String {
    format!("The user shares a terminal from its tab's menu in Yetack, with \"{SHARE_LABEL}\".")
}

/// Serves `agent` on stdin and stdout, reading the terminals from the daemon behind `transport`,
/// until stdin ends.
pub async fn serve(transport: Transport, agent: AgentId) -> io::Result<()> {
    let server = Server {
        terminals: Daemon::new(transport, agent),
    };
    let stdin = BufReader::new(tokio::io::stdin());
    serve_lines(server, stdin, tokio::io::stdout()).await
}

/// Answers the lines of `input` on `output`, one at a time, until `input` ends. A line that comes
/// while a request runs, as a read that waits, waits for it, unless it cancels that request or
/// one that waits: the request then ends, or never runs, without an answer, as MCP asks.
async fn serve_lines<T: Terminals>(
    mut server: Server<T>,
    input: impl AsyncBufRead + Unpin,
    mut output: impl AsyncWrite + Unpin,
) -> io::Result<()> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

    let mut lines = input.lines();
    let mut waiting: VecDeque<String> = VecDeque::new();
    loop {
        let line = match waiting.pop_front() {
            Some(line) => line,
            None => match lines.next_line().await? {
                Some(line) => line,
                None => return Ok(()),
            },
        };
        let id = request_id(&line);
        let handling = server.handle(&line);
        tokio::pin!(handling);
        let answer = loop {
            tokio::select! {
                answer = &mut handling => break answer,
                next = lines.next_line() => match next? {
                    Some(next) => match cancelled(&next) {
                        Some(cancelled) if id.as_ref() == Some(&cancelled) => break None,
                        Some(cancelled) => waiting
                            .retain(|queued| request_id(queued).as_ref() != Some(&cancelled)),
                        None => waiting.push_back(next),
                    },
                    None => return Ok(()),
                },
            }
        };
        if let Some(answer) = answer {
            output.write_all(answer.as_bytes()).await?;
            output.write_all(b"\n").await?;
            output.flush().await?;
        }
    }
}

/// The id of the request `line` holds, or `None` for a notification or another line.
fn request_id(line: &str) -> Option<Value> {
    let message: Value = serde_json::from_str(line).ok()?;
    message.get(METHOD_KEY)?;
    message.get(ID_KEY).cloned()
}

/// The id of the request that `line` says the client gave up, when it is that notification.
fn cancelled(line: &str) -> Option<Value> {
    let message: Value = serde_json::from_str(line).ok()?;
    if message.get(METHOD_KEY).and_then(Value::as_str) != Some(CANCELLED_METHOD) {
        return None;
    }
    message.get(PARAMS_KEY)?.get("requestId").cloned()
}

pub(crate) struct Server<T> {
    pub(crate) terminals: T,
}

impl<T: Terminals> Server<T> {
    /// The answer to one line, or `None` for a notification or a blank line.
    pub(crate) async fn handle(&mut self, line: &str) -> Option<String> {
        if line.trim().is_empty() {
            return None;
        }
        let message: Value = match serde_json::from_str(line) {
            Ok(message) => message,
            Err(error) => {
                let failure = Failure {
                    code: ErrorCode::Parse,
                    message: error.to_string(),
                };
                return Some(failure_answer(&Value::Null, failure));
            }
        };
        let Some(method) = message.get(METHOD_KEY).and_then(Value::as_str) else {
            // An answer to a request of ours has a result or an error, but the server sends none.
            if message.get(ID_KEY).is_some()
                && message.get(RESULT_KEY).is_none()
                && message.get(ERROR_KEY).is_none()
            {
                let id = message.get(ID_KEY).cloned().unwrap_or_default();
                let failure = Failure {
                    code: ErrorCode::InvalidRequest,
                    message: "a request needs a method".to_owned(),
                };
                return Some(failure_answer(&id, failure));
            }
            return None;
        };
        // A notification, which needs no answer.
        let id = message.get(ID_KEY)?.clone();
        let params = message.get(PARAMS_KEY).cloned().unwrap_or_default();
        let answer = match method.parse::<Method>() {
            Ok(Method::Initialize) => Ok(initialize(&params)),
            Ok(Method::Ping) => Ok(json!({})),
            Ok(Method::ToolsList) => Ok(json!({ "tools": tools() })),
            Ok(Method::ToolsCall) => self.call(&params).await,
            Err(_) => Err(Failure {
                code: ErrorCode::MethodNotFound,
                message: format!("no method {method}"),
            }),
        };
        Some(match answer {
            Ok(result) => {
                json!({ JSON_RPC_KEY: JSON_RPC, ID_KEY: id, RESULT_KEY: result }).to_string()
            }
            Err(failure) => failure_answer(&id, failure),
        })
    }

    async fn call(&mut self, params: &Value) -> Result<Value, Failure> {
        let name = params
            .get(NAME_KEY)
            .and_then(Value::as_str)
            .unwrap_or_default();
        let arguments = params.get("arguments").cloned().unwrap_or_default();
        let outcome = match name {
            LIST_TERMINALS_TOOL => self.list().await,
            READ_TERMINAL_TOOL => self.read(&arguments).await,
            other => {
                return Err(Failure {
                    code: ErrorCode::InvalidParams,
                    message: format!("no tool {other}"),
                });
            }
        };
        let (text, is_error) = match outcome {
            Ok(text) => (text, false),
            Err(text) => (text, true),
        };
        Ok(json!({
            "content": [{ "type": "text", "text": text }],
            "isError": is_error,
        }))
    }

    async fn list(&mut self) -> Result<String, String> {
        let terminals = self.terminals.list().await?;
        if terminals.is_empty() {
            return Ok(format!(
                "The user shares no terminal with you. {}",
                how_to_share()
            ));
        }
        let lines: Vec<String> = terminals.iter().map(describe).collect();
        Ok(lines.join("\n"))
    }

    async fn read(&mut self, arguments: &Value) -> Result<String, String> {
        let lines = match arguments.get(LINES_ARGUMENT) {
            None | Some(Value::Null) => DEFAULT_LINES,
            Some(value) => value
                .as_u64()
                .filter(|&lines| lines > 0)
                .map(|lines| u32::try_from(lines).unwrap_or(u32::MAX).min(MAX_TEXT_LINES))
                .ok_or_else(|| format!("`{LINES_ARGUMENT}` is a number of lines, at least 1."))?,
        };
        let since = match arguments.get(SINCE_ARGUMENT) {
            None | Some(Value::Null) => None,
            Some(value) => Some(value.as_str().and_then(parse_cursor).ok_or_else(|| {
                format!(
                    "`{SINCE_ARGUMENT}` is a cursor that {READ_TERMINAL_TOOL} answered, such as \"5eed-4096\"."
                )
            })?),
        };
        let wait = match arguments.get(WAIT_ARGUMENT) {
            None | Some(Value::Null) => None,
            Some(value) => Some(
                value
                    .as_u64()
                    .and_then(|seconds| u32::try_from(seconds).ok())
                    .filter(|seconds| (1..=MAX_WAIT_SECONDS).contains(seconds))
                    .ok_or_else(|| {
                        format!(
                            "`{WAIT_ARGUMENT}` is a number of seconds, from 1 to {MAX_WAIT_SECONDS}."
                        )
                    })?,
            ),
        };
        let shared = self.terminals.list().await?;
        let terminal = pick(&shared, arguments.get(TERMINAL_ARGUMENT))?;
        // The daemon refuses a terminal that is not shared, or another agent's, in words for the
        // model.
        let request = TextRequest {
            terminal,
            lines,
            since,
            wait_ms: wait.map(|seconds| seconds * 1000),
        };
        let text = self.terminals.read(request).await?;
        let named = shared
            .iter()
            .find(|info| info.terminal == terminal)
            .map_or_else(|| format!("Terminal {}", terminal.get()), name);
        let header = header(&named, &text, since, wait);
        if text.lines.is_empty() {
            return Ok(header);
        }
        Ok(format!("{header}\n\n{}", text.lines.join("\n")))
    }
}

/// The line above a read's text: which lines follow, whether the shell ended, and the cursor for
/// the next read. `since` and `wait` are what the agent asked.
fn header(
    named: &str,
    text: &TerminalText,
    since: Option<TerminalCursor>,
    wait: Option<u32>,
) -> String {
    let count = text.lines.len();
    let total = text.total_lines;
    let lines = if u32::try_from(count) == Ok(total) {
        if count == 1 {
            "1 line".to_owned()
        } else {
            format!("{count} lines")
        }
    } else {
        format!("the last {count} of {total} lines")
    };
    let what = match text.read {
        TextRead::Last if count == 0 => "it shows no text yet.".to_owned(),
        TextRead::Last => format!("the last {count} of {total} lines."),
        TextRead::SinceLost => format!(
            "the cursor is not one of this terminal's, or its output is no longer kept, so here are {lines}."
        ),
        TextRead::Since {
            since: from,
            changed,
        } => {
            let after = match since {
                Some(_) => format!("since cursor {}", cursor_text(from)),
                None => "since the call".to_owned(),
            };
            let waited = wait.map_or_else(String::new, |seconds| format!(" in {seconds} s"));
            if !changed && from.offset == text.cursor.offset {
                format!("no output{waited} {after}.")
            } else if !changed {
                format!("its text is the same {after}: the output changed nothing.")
            } else if count == 0 {
                format!("it shows no text any more {after}.")
            } else {
                format!("{lines} from the first that changed {after}.")
            }
        }
    };
    let ended = match text.exited {
        None => String::new(),
        Some(TerminalExit { code: Some(code) }) => format!(" Its shell ended with code {code}."),
        Some(TerminalExit { code: None }) => " Its shell ended.".to_owned(),
    };
    format!(
        "{named}: {what}{ended} Cursor: {}.",
        cursor_text(text.cursor)
    )
}

/// A cursor as the agent reads and gives it: the terminal's instance in hex, then the offset, as
/// "5eed-4096".
fn cursor_text(cursor: TerminalCursor) -> String {
    format!("{:x}{CURSOR_SEPARATOR}{}", cursor.instance, cursor.offset)
}

fn parse_cursor(text: &str) -> Option<TerminalCursor> {
    let (instance, offset) = text.trim().split_once(CURSOR_SEPARATOR)?;
    Some(TerminalCursor {
        instance: u32::from_str_radix(instance, 16).ok()?,
        offset: offset.parse().ok()?,
    })
}

/// The terminal that `read_terminal`'s `terminal` names: an id, as `3` or the menu's `terminal 3`,
/// or the name the user gave a shared terminal's tab, whatever its case.
fn pick(shared: &[TerminalInfo], wanted: Option<&Value>) -> Result<TerminalId, String> {
    let id = |raw: u64| u32::try_from(raw).ok().map(TerminalId::new);
    let missing = || {
        format!(
            "{READ_TERMINAL_TOOL} needs `{TERMINAL_ARGUMENT}`: a terminal's id or name, from {LIST_TERMINALS_TOOL}."
        )
    };
    let text = match wanted {
        Some(Value::Number(number)) => return number.as_u64().and_then(id).ok_or_else(missing),
        Some(Value::String(text)) => text.trim(),
        _ => return Err(missing()),
    };
    let matching: Vec<&TerminalInfo> = shared
        .iter()
        .filter(|info| {
            info.name
                .as_deref()
                .is_some_and(|name| name.to_lowercase() == text.to_lowercase())
        })
        .collect();
    match matching.as_slice() {
        [one] => Ok(one.terminal),
        [] => id_in(text).and_then(id).ok_or_else(|| {
            format!(
                "No terminal shared with you is named \"{text}\". {LIST_TERMINALS_TOOL} lists the ones you can read. {}",
                how_to_share()
            )
        }),
        several => {
            let ids: Vec<String> = several
                .iter()
                .map(|info| info.terminal.get().to_string())
                .collect();
            Err(format!(
                "{} terminals shared with you are named \"{text}\": {}. Name one by its id.",
                several.len(),
                ids.join(", ")
            ))
        }
    }
}

/// The number in "3" or "terminal 3", whatever the word's case.
fn id_in(text: &str) -> Option<u64> {
    let number = match text.get(..TERMINAL_WORD.len()) {
        Some(word) if word.eq_ignore_ascii_case(TERMINAL_WORD) => text
            .get(TERMINAL_WORD.len()..)
            .unwrap_or_default()
            .trim_start(),
        _ => text,
    };
    number.parse().ok()
}

/// "Terminal 2 \"tests\" (zsh)", or "Terminal 2 (zsh)" for a tab the user did not name.
fn name(info: &TerminalInfo) -> String {
    match &info.name {
        Some(name) => format!(
            "Terminal {} \"{name}\" ({})",
            info.terminal.get(),
            info.title
        ),
        None => format!("Terminal {} ({})", info.terminal.get(), info.title),
    }
}

fn describe(info: &TerminalInfo) -> String {
    let state = match info.exited {
        None => "its shell runs".to_owned(),
        Some(exit) => match exit.code {
            Some(code) => format!("its shell ended with code {code}"),
            None => "its shell ended".to_owned(),
        },
    };
    format!("{}: {state}", name(info))
}

fn initialize(params: &Value) -> Value {
    let version = params
        .get(PROTOCOL_VERSION_KEY)
        .and_then(Value::as_str)
        .filter(|version| MCP_VERSIONS.contains(version))
        .unwrap_or(LATEST_MCP_VERSION);
    json!({
        PROTOCOL_VERSION_KEY: version,
        "capabilities": { "tools": {} },
        "serverInfo": { NAME_KEY: MCP_SERVER_NAME, "version": cockpit_protocol::RELEASE_VERSION },
        "instructions": instructions(),
    })
}

fn tools() -> Value {
    // They read the terminals, and reach nothing outside the daemon.
    let read_only = json!({ "readOnlyHint": true, "openWorldHint": false });
    json!([
        {
            NAME_KEY: LIST_TERMINALS_TOOL,
            "description": "Lists the terminals the user shares with you in Yetack: each one's id, which the tab's tooltip and menu show, the name the user gave the tab, its shell, and whether the shell still runs. A terminal the user did not share is not listed.",
            "inputSchema": { "type": "object", "properties": {} },
            "annotations": read_only.clone(),
        },
        {
            NAME_KEY: READ_TERMINAL_TOOL,
            "description": format!(
                "Reads a terminal the user shares with you: the last lines of its history and screen, as plain text. While a full-screen program such as less or vim runs, it reads that program's screen. The first line of each answer ends with a cursor. To follow a command, pass the last cursor as `{SINCE_ARGUMENT}` with a `{WAIT_ARGUMENT}`: the call returns once the terminal prints, with only the lines from the first one that changed, so no sleep is needed between reads."
            ),
            "inputSchema": {
                "type": "object",
                "properties": {
                    TERMINAL_ARGUMENT: {
                        "type": ["integer", "string"],
                        "description": format!(
                            "The terminal's id, as 3 or \"terminal 3\", or the name the user gave its tab, from {LIST_TERMINALS_TOOL}. A name matches whatever its case."
                        ),
                    },
                    LINES_ARGUMENT: {
                        "type": "integer",
                        "description": format!(
                            "How many of the last lines to read: {DEFAULT_LINES} when not given, at most {MAX_TEXT_LINES}."
                        ),
                        "minimum": 1,
                        "maximum": MAX_TEXT_LINES,
                    },
                    SINCE_ARGUMENT: {
                        "type": "string",
                        "description": format!(
                            "A cursor an earlier read answered. Reads only the lines from the first one that changed after it to the last one, at most `{LINES_ARGUMENT}` of them."
                        ),
                    },
                    WAIT_ARGUMENT: {
                        "type": "integer",
                        "description": format!(
                            "Waits up to this many seconds for the terminal to print after `{SINCE_ARGUMENT}`, or after the call without it, then reads the changes. Once output comes, it gathers one more second of it. At most {MAX_WAIT_SECONDS}."
                        ),
                        "minimum": 1,
                        "maximum": MAX_WAIT_SECONDS,
                    },
                },
                "required": [TERMINAL_ARGUMENT],
            },
            "annotations": read_only,
        },
    ])
}

fn failure_answer(id: &Value, failure: Failure) -> String {
    json!({
        JSON_RPC_KEY: JSON_RPC,
        ID_KEY: id,
        ERROR_KEY: { "code": failure.code.code(), "message": failure.message },
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use cockpit_protocol::TerminalExit;
    use tokio::io::{DuplexStream, Lines};

    use super::*;
    use crate::daemon::TerminalText;

    /// Agent 1's daemon: it lists `shared`, and reads terminals 2 and 3. It refuses terminal 4,
    /// unshared or another agent's, and knows no terminal 9, in the daemon's words. A read of
    /// terminal 5 never ends, as one that waits for output that does not come.
    ///
    /// Terminal 2 wrote 4,096 bytes, its last line among them, and 4,200 since: its cursors are
    /// [`AT_TEST`] and [`AT_RESULT`].
    struct FakeDaemon {
        shared: Vec<TerminalInfo>,
        reads: Vec<TextRequest>,
    }

    const AT_TEST: TerminalCursor = TerminalCursor {
        instance: 0x5eed,
        offset: 4096,
    };
    const AT_RESULT: TerminalCursor = TerminalCursor {
        instance: 0x5eed,
        offset: 4200,
    };

    fn lines(lines: &[&str]) -> Vec<String> {
        lines.iter().map(|line| (*line).to_owned()).collect()
    }

    /// Terminal 2's text, read as the request asks.
    fn terminal_2(request: TextRequest) -> TerminalText {
        let text = |lines: Vec<String>, total_lines, read| TerminalText {
            lines,
            total_lines,
            read,
            cursor: AT_RESULT,
            exited: None,
        };
        let last = lines(&["$ cargo test", "test result: ok"]);
        match request.since {
            None if request.wait_ms.is_some() => text(
                Vec::new(),
                0,
                TextRead::Since {
                    since: AT_RESULT,
                    changed: false,
                },
            ),
            None => text(last, 120, TextRead::Last),
            Some(since) if since == AT_TEST => text(
                lines(&["test result: ok"]),
                1,
                TextRead::Since {
                    since,
                    changed: true,
                },
            ),
            Some(since) if since == AT_RESULT => text(
                Vec::new(),
                0,
                TextRead::Since {
                    since,
                    changed: false,
                },
            ),
            Some(_) => text(last, 120, TextRead::SinceLost),
        }
    }

    fn info(terminal: u32, name: Option<&str>, exited: Option<TerminalExit>) -> TerminalInfo {
        TerminalInfo {
            terminal: TerminalId::new(terminal),
            title: "zsh".to_owned(),
            exited,
            shared: true,
            name: name.map(str::to_owned),
        }
    }

    impl Terminals for FakeDaemon {
        async fn list(&mut self) -> Result<Vec<TerminalInfo>, String> {
            Ok(self.shared.clone())
        }

        async fn read(&mut self, request: TextRequest) -> Result<TerminalText, String> {
            self.reads.push(request);
            match request.terminal.get() {
                2 => Ok(terminal_2(request)),
                3 => Ok(TerminalText {
                    lines: Vec::new(),
                    total_lines: 0,
                    read: TextRead::Last,
                    cursor: TerminalCursor {
                        instance: 7,
                        offset: 0,
                    },
                    exited: Some(TerminalExit { code: Some(1) }),
                }),
                5 => std::future::pending().await,
                4 => Err(
                    "Terminal 4 is not shared with you: the user can share it from its tab's \
                     menu, with \"Let the agent read it\"."
                        .to_owned(),
                ),
                other => Err(format!("There is no terminal {other}.")),
            }
        }
    }

    /// Shares 2, named "tests", and 3, whose shell ended.
    fn server() -> Server<FakeDaemon> {
        Server {
            terminals: FakeDaemon {
                shared: vec![
                    info(2, Some("tests"), None),
                    info(3, None, Some(TerminalExit { code: Some(1) })),
                ],
                reads: Vec::new(),
            },
        }
    }

    async fn ask(server: &mut Server<FakeDaemon>, message: Value) -> Value {
        let answer = server
            .handle(&message.to_string())
            .await
            .expect("an answer");
        serde_json::from_str(&answer).unwrap()
    }

    async fn call(server: &mut Server<FakeDaemon>, tool: &str, arguments: Value) -> (String, bool) {
        let answer = ask(
            server,
            json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "tools/call",
                "params": { "name": tool, "arguments": arguments },
            }),
        )
        .await;
        let result = &answer["result"];
        (
            result["content"][0]["text"].as_str().unwrap().to_owned(),
            result["isError"].as_bool().unwrap(),
        )
    }

    #[tokio::test]
    async fn initialize_answers_the_clients_version_and_the_tools_capability() {
        let mut server = server();

        let answer = ask(
            &mut server,
            json!({
                "jsonrpc": "2.0",
                "id": 0,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-11-25",
                    "capabilities": {},
                    "clientInfo": { "name": "claude-code", "version": "2.1.316" },
                },
            }),
        )
        .await;
        let initialized = server
            .handle(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
            .await;
        let ping = ask(
            &mut server,
            json!({ "jsonrpc": "2.0", "id": "p", "method": "ping" }),
        )
        .await;

        assert_eq!(answer["jsonrpc"], "2.0");
        assert_eq!(answer["id"], 0);
        assert_eq!(answer["result"]["protocolVersion"], "2025-11-25");
        assert_eq!(answer["result"]["capabilities"], json!({ "tools": {} }));
        assert_eq!(answer["result"]["serverInfo"]["name"], "yetack");
        assert_eq!(initialized, None, "a notification gets no answer");
        assert_eq!(ping, json!({ "jsonrpc": "2.0", "id": "p", "result": {} }));
    }

    /// A client of a version the server does not know gets the latest one it knows, which the client
    /// then accepts or refuses.
    #[tokio::test]
    async fn initialize_answers_a_version_it_knows() {
        let mut server = server();
        let initialize = |id: u32, version: &str| {
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "initialize",
                "params": { "protocolVersion": version, "capabilities": {} },
            })
        };

        let older = ask(&mut server, initialize(1, "2025-03-26")).await;
        let unknown = ask(&mut server, initialize(2, "2099-01-01")).await;
        let unnamed = ask(
            &mut server,
            json!({ "jsonrpc": "2.0", "id": 3, "method": "initialize", "params": {} }),
        )
        .await;

        assert_eq!(older["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(unknown["result"]["protocolVersion"], "2025-11-25");
        assert_eq!(unnamed["result"]["protocolVersion"], "2025-11-25");
    }

    #[tokio::test]
    async fn tools_list_names_the_two_tools_and_their_arguments() {
        let mut server = server();

        let answer = ask(
            &mut server,
            json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
        )
        .await;

        let tools = answer["result"]["tools"].as_array().unwrap();
        let names: Vec<&str> = tools
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        assert_eq!(names, ["list_terminals", "read_terminal"]);
        let read = &tools[1]["inputSchema"];
        assert_eq!(read["required"], json!(["terminal"]));
        assert_eq!(
            read["properties"]["terminal"]["type"],
            json!(["integer", "string"])
        );
        assert_eq!(read["properties"]["lines"]["maximum"], 2000);
        assert!(
            tools
                .iter()
                .all(|tool| tool["annotations"]["readOnlyHint"] == true)
        );
    }

    #[tokio::test]
    async fn list_terminals_lists_the_shared_ones_with_their_ids_and_names() {
        let mut server = server();
        let mut none = Server {
            terminals: FakeDaemon {
                shared: Vec::new(),
                reads: Vec::new(),
            },
        };

        let (text, is_error) = call(&mut server, "list_terminals", json!({})).await;
        let (empty, _) = call(&mut none, "list_terminals", json!({})).await;

        assert!(!is_error);
        assert_eq!(
            text,
            "Terminal 2 \"tests\" (zsh): its shell runs\n\
             Terminal 3 (zsh): its shell ended with code 1"
        );
        assert!(
            empty.starts_with("The user shares no terminal with you."),
            "{empty}"
        );
    }

    #[tokio::test]
    async fn read_terminal_takes_an_id_or_a_name_and_names_the_terminal_in_its_header() {
        let mut server = server();

        let (by_id, by_id_error) =
            call(&mut server, "read_terminal", json!({ "terminal": 2 })).await;
        let (by_name, _) = call(
            &mut server,
            "read_terminal",
            json!({ "terminal": "Tests", "lines": 1 }),
        )
        .await;
        let (by_text_id, _) = call(&mut server, "read_terminal", json!({ "terminal": "2" })).await;
        let (by_copied_id, _) = call(
            &mut server,
            "read_terminal",
            json!({ "terminal": "Terminal 2" }),
        )
        .await;
        let (empty, _) = call(
            &mut server,
            "read_terminal",
            json!({ "terminal": 3, "lines": 50_000 }),
        )
        .await;

        assert!(!by_id_error);
        assert_eq!(
            by_id,
            "Terminal 2 \"tests\" (zsh): the last 2 of 120 lines. Cursor: 5eed-4200.\n\n\
             $ cargo test\ntest result: ok"
        );
        assert!(
            by_name.starts_with("Terminal 2 \"tests\" (zsh)"),
            "{by_name}"
        );
        assert_eq!(by_text_id, by_id);
        assert_eq!(by_copied_id, by_id, "the text the tab's menu copies");
        assert_eq!(
            empty,
            "Terminal 3 (zsh): it shows no text yet. Its shell ended with code 1. Cursor: 7-0."
        );
        let reads: Vec<(TerminalId, u32)> = server
            .terminals
            .reads
            .iter()
            .map(|read| (read.terminal, read.lines))
            .collect();
        assert_eq!(
            reads,
            [
                (TerminalId::new(2), DEFAULT_LINES),
                (TerminalId::new(2), 1),
                (TerminalId::new(2), DEFAULT_LINES),
                (TerminalId::new(2), DEFAULT_LINES),
                (TerminalId::new(3), MAX_TEXT_LINES),
            ]
        );
        assert!(
            server
                .terminals
                .reads
                .iter()
                .all(|read| read.since.is_none() && read.wait_ms.is_none())
        );
    }

    #[tokio::test]
    async fn read_terminal_since_a_cursor_names_the_lines_that_follow() {
        let mut server = server();

        let (changed, changed_error) = call(
            &mut server,
            "read_terminal",
            json!({ "terminal": 2, "since": "5eed-4096", "wait": 30 }),
        )
        .await;
        let (quiet, _) = call(
            &mut server,
            "read_terminal",
            json!({ "terminal": 2, "since": "5eed-4200", "wait": 30 }),
        )
        .await;
        let (from_the_call, _) = call(
            &mut server,
            "read_terminal",
            json!({ "terminal": 2, "wait": 5 }),
        )
        .await;
        let (lost, _) = call(
            &mut server,
            "read_terminal",
            json!({ "terminal": 2, "since": "abc-1" }),
        )
        .await;

        assert!(!changed_error);
        assert_eq!(
            changed,
            "Terminal 2 \"tests\" (zsh): 1 line from the first that changed since cursor \
             5eed-4096. Cursor: 5eed-4200.\n\ntest result: ok"
        );
        assert_eq!(
            quiet,
            "Terminal 2 \"tests\" (zsh): no output in 30 s since cursor 5eed-4200. Cursor: \
             5eed-4200."
        );
        assert_eq!(
            from_the_call,
            "Terminal 2 \"tests\" (zsh): no output in 5 s since the call. Cursor: 5eed-4200."
        );
        assert!(
            lost.starts_with(
                "Terminal 2 \"tests\" (zsh): the cursor is not one of this terminal's"
            ),
            "{lost}"
        );
        let asked: Vec<(Option<TerminalCursor>, Option<u32>)> = server
            .terminals
            .reads
            .iter()
            .map(|read| (read.since, read.wait_ms))
            .collect();
        assert_eq!(
            asked,
            [
                (Some(AT_TEST), Some(30_000)),
                (Some(AT_RESULT), Some(30_000)),
                (None, Some(5000)),
                (
                    Some(TerminalCursor {
                        instance: 0xabc,
                        offset: 1
                    }),
                    None
                ),
            ]
        );
    }

    #[tokio::test]
    async fn read_terminal_refuses_a_cursor_or_a_wait_it_cannot_take() {
        let mut server = server();

        let mut refusals = Vec::new();
        for arguments in [
            json!({ "terminal": 2, "since": "4096" }),
            json!({ "terminal": 2, "since": 4096 }),
            json!({ "terminal": 2, "wait": 0 }),
            json!({ "terminal": 2, "wait": MAX_WAIT_SECONDS + 1 }),
            json!({ "terminal": 2, "wait": "10" }),
        ] {
            refusals.push(call(&mut server, "read_terminal", arguments).await);
        }

        assert!(
            refusals.iter().all(|(_, is_error)| *is_error),
            "{refusals:?}"
        );
        assert!(refusals[0].0.contains("is a cursor"), "{}", refusals[0].0);
        assert!(refusals[2].0.contains("from 1 to 600"), "{}", refusals[2].0);
        assert!(server.terminals.reads.is_empty());
    }

    #[test]
    fn a_cursor_reads_back_as_it_was_written() {
        let cursor = TerminalCursor {
            instance: u32::MAX,
            offset: u64::MAX,
        };

        assert_eq!(parse_cursor(&cursor_text(cursor)), Some(cursor));
        assert_eq!(parse_cursor(" 5eed-4096 "), Some(AT_TEST));
        assert_eq!(parse_cursor("5eed-"), None);
        assert_eq!(parse_cursor("zz-1"), None);
    }

    /// The stdin and stdout of a server whose daemon is a [`FakeDaemon`] that shares terminal 2.
    fn served() -> (DuplexStream, Lines<BufReader<DuplexStream>>) {
        use tokio::io::AsyncBufReadExt;

        let (stdin, input) = tokio::io::duplex(4096);
        let (output, stdout) = tokio::io::duplex(4096);
        let server = Server {
            terminals: FakeDaemon {
                shared: vec![info(2, Some("tests"), None)],
                reads: Vec::new(),
            },
        };
        tokio::spawn(serve_lines(server, BufReader::new(input), output));
        (stdin, BufReader::new(stdout).lines())
    }

    async fn send(stdin: &mut DuplexStream, message: Value) {
        use tokio::io::AsyncWriteExt;

        stdin
            .write_all(format!("{message}\n").as_bytes())
            .await
            .unwrap();
    }

    fn wait_on_5(id: u32) -> Value {
        json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": { "name": "read_terminal", "arguments": { "terminal": 5, "wait": 600 } },
        })
    }

    async fn next_answer(stdout: &mut Lines<BufReader<DuplexStream>>) -> Value {
        let line = tokio::time::timeout(Duration::from_secs(10), stdout.next_line())
            .await
            .expect("an answer in time")
            .unwrap()
            .expect("a line");
        serde_json::from_str(&line).unwrap()
    }

    /// The user stopped the turn while a read waited: the read ends without an answer, and the
    /// next request is answered at once.
    #[tokio::test]
    async fn a_cancelled_read_ends_without_an_answer() {
        let (mut stdin, mut stdout) = served();

        send(&mut stdin, wait_on_5(1)).await;
        send(
            &mut stdin,
            json!({
                "jsonrpc": "2.0",
                "method": "notifications/cancelled",
                "params": { "requestId": 1, "reason": "The user stopped the turn" },
            }),
        )
        .await;
        send(
            &mut stdin,
            json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }),
        )
        .await;

        assert_eq!(
            next_answer(&mut stdout).await,
            json!({ "jsonrpc": "2.0", "id": 2, "result": {} })
        );
    }

    /// A request that comes while a read waits is answered after it, and a cancel of another
    /// request leaves the read alone.
    #[tokio::test]
    async fn a_request_during_a_read_waits_for_it() {
        let (mut stdin, mut stdout) = served();

        send(&mut stdin, wait_on_5(1)).await;
        send(
            &mut stdin,
            json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }),
        )
        .await;
        send(
            &mut stdin,
            json!({
                "jsonrpc": "2.0",
                "method": "notifications/cancelled",
                "params": { "requestId": 9 },
            }),
        )
        .await;
        let early = tokio::time::timeout(Duration::from_millis(200), stdout.next_line()).await;
        send(
            &mut stdin,
            json!({
                "jsonrpc": "2.0",
                "method": "notifications/cancelled",
                "params": { "requestId": 1 },
            }),
        )
        .await;

        assert!(early.is_err(), "the ping waits for the read: {early:?}");
        assert_eq!(
            next_answer(&mut stdout).await,
            json!({ "jsonrpc": "2.0", "id": 2, "result": {} })
        );
    }

    /// A request cancelled while it waits behind another one never runs, so it holds up no
    /// request after it.
    #[tokio::test]
    async fn a_request_cancelled_while_it_waits_never_runs() {
        let (mut stdin, mut stdout) = served();
        let cancel = |id: u32| {
            json!({
                "jsonrpc": "2.0",
                "method": "notifications/cancelled",
                "params": { "requestId": id },
            })
        };

        send(&mut stdin, wait_on_5(1)).await;
        send(&mut stdin, wait_on_5(2)).await;
        send(&mut stdin, cancel(2)).await;
        send(&mut stdin, cancel(1)).await;
        send(
            &mut stdin,
            json!({ "jsonrpc": "2.0", "id": 3, "method": "ping" }),
        )
        .await;

        assert_eq!(
            next_answer(&mut stdout).await,
            json!({ "jsonrpc": "2.0", "id": 3, "result": {} })
        );
    }

    /// Terminal 4 is not shared, or another agent's, and 9 does not exist: the daemon's refusal
    /// reaches the model as a tool error. A bad argument is refused before any read.
    #[tokio::test]
    async fn read_terminal_refuses_a_terminal_it_may_not_read() {
        let mut server = server();

        let (unshared, unshared_error) =
            call(&mut server, "read_terminal", json!({ "terminal": 4 })).await;
        let (unknown, unknown_error) =
            call(&mut server, "read_terminal", json!({ "terminal": 9 })).await;
        let reads = server.terminals.reads.len();
        let (no_name, no_name_error) =
            call(&mut server, "read_terminal", json!({ "terminal": "build" })).await;
        let (no_id, no_id_error) = call(&mut server, "read_terminal", json!({})).await;
        let (no_lines, no_lines_error) = call(
            &mut server,
            "read_terminal",
            json!({ "terminal": 2, "lines": 0 }),
        )
        .await;

        assert!(unshared_error && unknown_error && no_name_error && no_id_error && no_lines_error);
        assert!(
            unshared.starts_with("Terminal 4 is not shared with you: the user can share it"),
            "{unshared}"
        );
        assert_eq!(unknown, "There is no terminal 9.");
        assert!(
            no_name.starts_with("No terminal shared with you is named \"build\""),
            "{no_name}"
        );
        assert!(no_id.contains("needs `terminal`"), "{no_id}");
        assert!(no_lines.contains("at least 1"), "{no_lines}");
        assert_eq!(
            server.terminals.reads.len(),
            reads,
            "no read past the bad arguments"
        );
    }

    #[tokio::test]
    async fn a_name_that_several_terminals_have_asks_for_an_id() {
        let mut server = Server {
            terminals: FakeDaemon {
                shared: vec![info(2, Some("tests"), None), info(5, Some("TESTS"), None)],
                reads: Vec::new(),
            },
        };

        let (text, is_error) =
            call(&mut server, "read_terminal", json!({ "terminal": "tests" })).await;

        assert!(is_error);
        assert_eq!(
            text,
            "2 terminals shared with you are named \"tests\": 2, 5. Name one by its id."
        );
        assert!(server.terminals.reads.is_empty());
    }

    #[tokio::test]
    async fn bad_lines_and_unknown_methods_get_json_rpc_errors() {
        let mut server = server();

        let garbled = server.handle("{not json").await.unwrap();
        let unknown = ask(
            &mut server,
            json!({ "jsonrpc": "2.0", "id": 4, "method": "resources/list" }),
        )
        .await;
        let no_tool = ask(
            &mut server,
            json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": { "name": "write_terminal" },
            }),
        )
        .await;

        let garbled: Value = serde_json::from_str(&garbled).unwrap();
        assert_eq!(garbled["error"]["code"], -32700);
        assert_eq!(garbled["id"], Value::Null);
        assert_eq!(unknown["error"]["code"], -32601);
        assert_eq!(no_tool["error"]["code"], -32602);
        assert_eq!(server.handle("").await, None);
    }

    #[tokio::test]
    async fn an_answer_without_a_method_is_a_bad_request_only_when_it_holds_no_result() {
        let mut server = server();

        let bare = ask(&mut server, json!({ "jsonrpc": "2.0", "id": 8 })).await;
        let result = server
            .handle(r#"{"jsonrpc":"2.0","id":9,"result":{}}"#)
            .await;

        assert_eq!(bare["error"]["code"], -32600);
        assert_eq!(bare["id"], 8);
        assert_eq!(result, None);
    }

    #[test]
    fn method_names_are_pinned() {
        let words: Vec<&str> = Method::VARIANTS
            .iter()
            .map(|&method| method.into())
            .collect();

        assert_eq!(words, ["initialize", "ping", "tools/list", "tools/call"]);
    }
}
