//! A fake `claude` for the integration tests: it speaks Claude Code's JSON mode on stdin and
//! stdout, and the first word of each prompt picks a script.
//!
//! - `approve`: a `Bash` call that asks for approval, then says what the answer was.
//! - `question`: an `AskUserQuestion` call, then repeats the answers.
//! - `plan`: an `ExitPlanMode` call, then says whether the plan was approved.
//! - `slow`: starts a turn and waits for an interrupt.
//! - `garbage`: writes lines that do not parse, then answers.
//! - `linger`: starts a child process that ignores stdin, answers "Started child `<pid>`", and
//!   from then on keeps running after its stdin closes, as a `claude` that hangs.
//! - `/rename <title>`: names the session, as Claude Code does. With `FAKE_CLAUDE_SESSION_NAMES`
//!   set to a folder, it keeps the name there, and a resumed fake restates it before it answers
//!   `initialize`.
//! - `/model <model>`: uses that model from the next turn on, as Claude Code does.
//! - `edit <file> <old> <new>`: an `Edit` call on `<file>` in its working folder, which it does
//!   not run, then answers "Edited.".
//! - `usage <utilization>`: reports that utilization of the five-hour window, then answers.
//! - `nologin`: fails as Claude Code does when its folder holds no login.
//! - `peer <socket> <agent>`: connects to the daemon's socket, as its MCP servers do, and answers
//!   "Peer: " and what the daemon answered, an error code or "ok", to three requests: the shared
//!   terminals of `<agent>`, then those of the next agent, then a stop of `<agent>`.
//! - anything else: answers "Echo: `<prompt>`".
//!
//! Its `get_settings` answer applies the `--effort` it was given, or else a default that depends
//! on the model, as Claude Code's does: `medium` for its own default model, `low` for any other.
//!
//! Its `get_usage` answer is what `usage.json` of its config folder holds, else that of an API
//! key's login, which has no plan usage.
//!
//! It has the command `review` and the skill `tidy`. A `reload_skills` finds the skill
//! `ship-check` too, from then on: the first one sends a `commands_changed` line before its
//! answer, as Claude Code does. A `reload_plugins` adds the plugin `notes`, with its command
//! `notes:search`, to its answer alone, and counts one error.
//!
//! With `FAKE_CLAUDE_ARGS_FILE` set, it appends its command line to that file, one JSON array per
//! line: `CLAUDE_CODE_RESUME_INTERRUPTED_TURN=<value>` first when that variable is set, as a shell
//! writes it, then its arguments. With `FAKE_CLAUDE_ENV_FILE` set, it appends the variables that
//! carry a login, or the folder that holds one, as a JSON object per line, `null` for a variable
//! it does not have. It exits when its stdin closes.
//!
//! `auth status --json` answers as Claude Code does, and records nothing: signed in to a
//! subscription when the credentials file of `CLAUDE_CONFIG_DIR`, else of `$HOME/.claude`, holds
//! a JSON object with a field, else to a Console account when `.claude.json` beside it holds
//! `primaryApiKey`.

use std::collections::VecDeque;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};
use std::time::Duration;
use std::{io, iter};

use serde_json::{Map, Value, json};

const ARGS_FILE_ENV: &str = "FAKE_CLAUDE_ARGS_FILE";
const ENV_FILE_ENV: &str = "FAKE_CLAUDE_ENV_FILE";
/// The variables `FAKE_CLAUDE_ENV_FILE` records.
const RECORDED_ENV: [&str; 4] = [
    "CLAUDE_CONFIG_DIR",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
];
/// A folder that holds each session's name, in a file named after it.
const SESSION_NAMES_ENV: &str = "FAKE_CLAUDE_SESSION_NAMES";
/// The file of the config folder that holds the `get_usage` answer.
const USAGE_FILE: &str = "usage.json";
const RESUME_INTERRUPTED_TURN_ENV: &str = "CLAUDE_CODE_RESUME_INTERRUPTED_TURN";
/// The child of `linger`, which outlives any test.
const LINGERING_CHILD: [&str; 2] = ["sleep", "600"];
const RESUME_FLAG: &str = "--resume=";
const MODE_FLAG: &str = "--permission-mode=";
const MODEL_FLAG: &str = "--model=";
const EFFORT_FLAG: &str = "--effort=";
const DEFAULT_MODEL: &str = "fake-model";
const INTERRUPTED_NOTICE: &str = "[Request interrupted by user]";
/// The command line of `claude auth status`, as the daemon runs it.
const AUTH_STATUS_ARGS: [&str; 3] = ["auth", "status", "--json"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Script {
    Approve,
    Question,
    Plan,
}

#[derive(Debug)]
enum Turn {
    Waiting {
        request_id: String,
        tool_use_id: String,
        script: Script,
    },
    Slow,
}

struct Fake<W> {
    out: W,
    session: String,
    /// Started with `--resume`: Claude Code restates the session's name as it starts.
    resumed: bool,
    model: String,
    /// The `--effort` it was given.
    effort: Option<String>,
    mode: String,
    total_cost: f64,
    next_id: u32,
    turn: Option<Turn>,
    queued: VecDeque<String>,
    /// Set by `linger`: the fake no longer exits when its stdin closes.
    lingers: bool,
    /// Set by `reload_skills`: the skill `ship-check` shows.
    skills_reloaded: bool,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("fake-claude: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> io::Result<()> {
    use std::io::BufRead;

    let args: Vec<String> = std::env::args().skip(1).collect();
    if args == AUTH_STATUS_ARGS {
        return auth_status();
    }
    if let Some(path) = std::env::var_os(ARGS_FILE_ENV) {
        let resume_turn = std::env::var_os(RESUME_INTERRUPTED_TURN_ENV)
            .map(|value| format!("{RESUME_INTERRUPTED_TURN_ENV}={}", value.to_string_lossy()));
        let command_line: Vec<&str> = resume_turn
            .iter()
            .chain(&args)
            .map(String::as_str)
            .collect();
        let mut file = OpenOptions::new().create(true).append(true).open(path)?;
        writeln!(file, "{}", json!(command_line))?;
    }
    if let Some(path) = std::env::var_os(ENV_FILE_ENV) {
        let mut recorded = Map::new();
        for name in RECORDED_ENV {
            let value = std::env::var(name).ok();
            recorded.insert(name.to_owned(), json!(value));
        }
        let mut file = OpenOptions::new().create(true).append(true).open(path)?;
        writeln!(file, "{}", Value::Object(recorded))?;
    }
    let flag = |prefix: &str| {
        args.iter()
            .find_map(|arg| arg.strip_prefix(prefix).map(str::to_owned))
    };
    let mut fake = Fake {
        out: io::stdout().lock(),
        session: flag(RESUME_FLAG)
            .unwrap_or_else(|| format!("fake-session-{}", std::process::id())),
        resumed: flag(RESUME_FLAG).is_some(),
        model: flag(MODEL_FLAG).unwrap_or_else(|| DEFAULT_MODEL.to_owned()),
        effort: flag(EFFORT_FLAG),
        mode: flag(MODE_FLAG).unwrap_or_else(|| "default".to_owned()),
        total_cost: 0.0,
        next_id: 1,
        turn: None,
        queued: VecDeque::new(),
        lingers: false,
        skills_reloaded: false,
    };
    for line in io::stdin().lock().lines() {
        let line = line?;
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        fake.read(&line, &message)?;
    }
    if fake.lingers {
        // Only a kill ends it.
        loop {
            std::thread::sleep(Duration::from_secs(60));
        }
    }
    Ok(())
}

impl<W: Write> Fake<W> {
    fn read(&mut self, line: &str, message: &Value) -> io::Result<()> {
        match text(message, &["type"]) {
            "control_request" => self.control_request(message),
            "control_response" => {
                // Claude Code echoes the answers it gets.
                writeln!(self.out, "{line}")?;
                self.out.flush()?;
                self.answered(message)
            }
            "user" => {
                let prompt = prompt_text(message);
                if self.turn.is_some() {
                    self.queued.push_back(prompt);
                    Ok(())
                } else {
                    self.start_turn(&prompt)
                }
            }
            _ => Ok(()),
        }
    }

    fn control_request(&mut self, message: &Value) -> io::Result<()> {
        let request_id = text(message, &["request_id"]).to_owned();
        let body = match text(message, &["request", "subtype"]) {
            "initialize" => {
                self.restate_session_name()?;
                json!({"commands": self.commands()})
            }
            "reload_skills" => {
                if !self.skills_reloaded {
                    self.skills_reloaded = true;
                    self.emit(&json!({
                        "type": "system", "subtype": "commands_changed",
                        "commands": self.commands(), "session_id": self.session
                    }))?;
                }
                json!({"skills": self.skills()})
            }
            "reload_plugins" => {
                let mut commands = self.commands();
                commands.push(json!({"name": "notes:search", "description": "Search the notes"}));
                json!({
                    "commands": commands, "agents": [], "mcpServers": [], "error_count": 1,
                    "plugins": [{"name": "notes", "path": "/plugins/notes", "source": "notes@tools"}]
                })
            }
            "get_context_usage" => json!({
                "categories": [
                    {"name": "System prompt", "tokens": 3000},
                    {"name": "Messages", "tokens": 1000}
                ],
                "totalTokens": 4000, "maxTokens": 200000, "rawMaxTokens": 200000, "percentage": 2
            }),
            "mcp_status" => json!({"mcpServers": [{
                "name": "notes", "status": "connected", "scope": "project",
                "config": {"type": "stdio", "command": "notes-server", "args": []},
                "serverInfo": {"name": "notes", "version": "1.0.0"},
                "tools": [{"name": "search", "annotations": {"readOnly": true}}]
            }]}),
            "set_permission_mode" => {
                self.mode = text(message, &["request", "mode"]).to_owned();
                json!({})
            }
            "set_model" => {
                self.model = text(message, &["request", "model"]).to_owned();
                json!({})
            }
            "get_settings" => {
                let default = if self.model == DEFAULT_MODEL {
                    "medium"
                } else {
                    "low"
                };
                let effort = self.effort.as_deref().unwrap_or(default);
                json!({"effective": {}, "sources": [],
                       "applied": {"model": self.model, "effort": effort}})
            }
            "get_usage" => usage_answer(),
            "mcp_authenticate" => json!({
                "authUrl": "https://notes.example/authorize?state=s1",
                "requiresUserAction": true, "callbackExpected": true,
                "redirectScheme": "localhost", "state": "s1", "callbackPort": 50123
            }),
            "mcp_oauth_callback_url"
                if !text(message, &["request", "callbackUrl"]).contains("code=") =>
            {
                return self.emit(&json!({"type": "control_response", "response": {
                    "subtype": "error", "request_id": request_id,
                    "error": "Invalid callback URL: missing authorization code."
                }}));
            }
            "mcp_oauth_callback_url" => json!({}),
            "mcp_reconnect" if text(message, &["request", "serverName"]) == "offline" => {
                return self.emit(&json!({"type": "control_response", "response": {
                    "subtype": "error", "request_id": request_id,
                    "error": "Server status: needs-auth"
                }}));
            }
            "mcp_reconnect" | "mcp_toggle" | "stop_task" => json!({}),
            "interrupt" => {
                self.emit(&json!({"type": "control_response", "response": {
                    "subtype": "success", "request_id": request_id, "response": {"still_queued": []}
                }}))?;
                return self.interrupt();
            }
            other => {
                return self.emit(&json!({"type": "control_response", "response": {
                    "subtype": "error", "request_id": request_id,
                    "error": format!("unknown request {other}")
                }}));
            }
        };
        self.emit(&json!({"type": "control_response", "response": {
            "subtype": "success", "request_id": request_id, "response": body
        }}))
    }

    /// The skills, as `reload_skills` and `initialize` describe them.
    fn skills(&self) -> Vec<Value> {
        let mut skills =
            vec![json!({"name": "tidy", "description": "Tidy the code", "argumentHint": "[path]"})];
        if self.skills_reloaded {
            skills.push(json!({"name": "ship-check", "description": "Check the branch"}));
        }
        skills
    }

    fn commands(&self) -> Vec<Value> {
        let review = json!({"name": "review", "description": "Review the changes"});
        iter::once(review).chain(self.skills()).collect()
    }

    fn start_turn(&mut self, prompt: &str) -> io::Result<()> {
        let names = |commands: Vec<Value>| -> Vec<String> {
            commands
                .iter()
                .map(|command| text(command, &["name"]).to_owned())
                .collect()
        };
        self.emit(&json!({
            "type": "system", "subtype": "init", "session_id": self.session,
            "model": self.model, "permissionMode": self.mode, "cwd": ".",
            "tools": ["Bash", "AskUserQuestion", "ExitPlanMode"],
            "slash_commands": names(self.commands()), "skills": names(self.skills()),
            "mcp_servers": [{"name": "notes", "status": "connected"}],
            "claude_code_version": "9.9.9"
        }))?;
        self.emit(&json!({"type": "rate_limit_event", "rate_limit_info": {
            "status": "allowed", "rateLimitType": "five_hour", "resetsAt": 1_900_000_000,
            "unifiedWindows": {"five_hour": {
                "utilization": 0.25, "resetsAt": 1_900_000_000, "status": "allowed"
            }}
        }}))?;
        self.emit(&json!({
            "type": "user", "isReplay": true, "session_id": self.session,
            "message": {"role": "user", "content": prompt}
        }))?;
        let first_word = prompt.split_whitespace().next().unwrap_or_default();
        match first_word {
            "approve" => self.ask(
                Script::Approve,
                "Bash",
                json!({"command": "touch made-by-fake"}),
            ),
            "question" => self.ask(
                Script::Question,
                "AskUserQuestion",
                json!({"questions": [{
                    "question": "Which color?", "header": "Color", "multiSelect": false,
                    "options": [
                        {"label": "Red", "description": "Warm"},
                        {"label": "Blue", "description": "Cold"}
                    ]
                }]}),
            ),
            "plan" => self.ask(
                Script::Plan,
                "ExitPlanMode",
                json!({"plan": "1. Look\n2. Change"}),
            ),
            "slow" => {
                self.say("Working on it.")?;
                self.turn = Some(Turn::Slow);
                Ok(())
            }
            "linger" => {
                let [program, seconds] = LINGERING_CHILD;
                let child = Command::new(program)
                    .arg(seconds)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()?;
                self.lingers = true;
                self.say(&format!("Started child {}", child.id()))?;
                self.end_turn()
            }
            "peer" => {
                let words: Vec<&str> = prompt.split_whitespace().skip(1).collect();
                self.say(&format!("Peer: {}", peer(&words)?))?;
                self.end_turn()
            }
            "garbage" => {
                writeln!(self.out, "this is not json")?;
                self.emit(&json!({"type": "brand_new_type", "value": 1}))?;
                self.emit(&json!({"type": "control_request", "request_id": "bad-1",
                                  "request": {"subtype": "can_use_tool"}}))?;
                self.say("Still here.")?;
                self.end_turn()
            }
            "/rename" => {
                let title = prompt.trim_start_matches(first_word).trim();
                self.emit(
                    &json!({"type": "system", "subtype": "session_title_changed",
                                  "title": title, "session_id": self.session}),
                )?;
                if let Some(path) = session_name_file(&self.session) {
                    if let Some(folder) = path.parent() {
                        std::fs::create_dir_all(folder)?;
                    }
                    std::fs::write(path, title)?;
                }
                self.emit(&json!({"type": "assistant", "session_id": self.session, "message": {
                    "model": "<synthetic>",
                    "content": [{"type": "text", "text": format!("Session renamed to: {title}")}]
                }}))?;
                self.turn = None;
                self.emit(&json!({
                    "type": "result", "subtype": "success", "is_error": false, "num_turns": 0,
                    "total_cost_usd": self.total_cost, "session_id": self.session
                }))?;
                self.next_queued()
            }
            "/model" => {
                prompt
                    .trim_start_matches(first_word)
                    .trim()
                    .clone_into(&mut self.model);
                self.emit(
                    &json!({"type": "user", "session_id": self.session, "message": {
                        "role": "user",
                        "content": "<local-command-stdout>Model set</local-command-stdout>"
                    }}),
                )?;
                self.end_turn()
            }
            "/effort" => {
                self.emit(
                    &json!({"type": "user", "session_id": self.session, "message": {
                        "role": "user",
                        "content": "<local-command-stdout>Effort set</local-command-stdout>"
                    }}),
                )?;
                self.end_turn()
            }
            "edit" => {
                let mut words = prompt.split_whitespace().skip(1);
                let (Some(name), Some(old), Some(new)) = (words.next(), words.next(), words.next())
                else {
                    self.say("Usage: edit <file> <old> <new>")?;
                    return self.end_turn();
                };
                let file_path = std::env::current_dir()?.join(name);
                let tool_use_id = format!("toolu-{}", self.next_id);
                self.next_id += 1;
                let input = json!({"file_path": file_path, "old_string": old, "new_string": new});
                self.emit(&json!({"type": "assistant", "session_id": self.session, "message": {
                    "model": self.model,
                    "content": [{"type": "tool_use", "id": tool_use_id, "name": "Edit", "input": input}]
                }}))?;
                self.tool_result(&tool_use_id, "The file has been updated.", false)?;
                self.say("Edited.")?;
                self.end_turn()
            }
            "usage" => {
                let utilization: f64 = prompt
                    .trim_start_matches(first_word)
                    .trim()
                    .parse()
                    .unwrap_or_default();
                self.emit(&json!({"type": "rate_limit_event", "rate_limit_info": {
                    "status": "allowed", "rateLimitType": "five_hour", "resetsAt": 1_900_000_000,
                    "utilization": utilization
                }}))?;
                self.say("Usage reported.")?;
                self.end_turn()
            }
            "nologin" => {
                self.emit(&json!({
                    "type": "assistant", "session_id": self.session,
                    "error": "authentication_failed",
                    "message": {"model": "<synthetic>", "content": [
                        {"type": "text", "text": "Not logged in · Please run /login"}
                    ]}
                }))?;
                self.turn = None;
                self.emit(&json!({
                    "type": "result", "subtype": "success", "is_error": true, "num_turns": 1,
                    "result": "Not logged in · Please run /login", "total_cost_usd": self.total_cost,
                    "session_id": self.session
                }))?;
                self.next_queued()
            }
            _ => {
                self.say(&format!("Echo: {prompt}"))?;
                self.end_turn()
            }
        }
    }

    /// A tool call that waits for the daemon's answer.
    fn ask(&mut self, script: Script, tool: &str, input: Value) -> io::Result<()> {
        let tool_use_id = format!("toolu-{}", self.next_id);
        let request_id = format!("perm-{}", self.next_id);
        self.next_id += 1;
        self.emit(
            &json!({"type": "assistant", "session_id": self.session, "message": {
                "model": self.model,
                "content": [{"type": "tool_use", "id": tool_use_id, "name": tool, "input": input}]
            }}),
        )?;
        self.emit(
            &json!({"type": "control_request", "request_id": request_id, "request": {
                "subtype": "can_use_tool", "tool_name": tool, "tool_use_id": tool_use_id,
                "input": input
            }}),
        )?;
        self.turn = Some(Turn::Waiting {
            request_id,
            tool_use_id,
            script,
        });
        Ok(())
    }

    /// The daemon answered a `can_use_tool` request.
    fn answered(&mut self, message: &Value) -> io::Result<()> {
        let Some(Turn::Waiting {
            request_id,
            tool_use_id,
            script,
        }) = &self.turn
        else {
            return Ok(());
        };
        if text(message, &["response", "request_id"]) != request_id {
            return Ok(());
        }
        let (tool_use_id, script) = (tool_use_id.clone(), *script);
        let decision = message
            .pointer("/response/response")
            .cloned()
            .unwrap_or(Value::Null);
        let allowed = text(&decision, &["behavior"]) == "allow";
        let denial = text(&decision, &["message"]).to_owned();
        let result = if allowed { "done" } else { denial.as_str() };
        self.tool_result(&tool_use_id, result, !allowed)?;
        let reply = match (script, allowed) {
            (Script::Approve, true) => "Allowed.".to_owned(),
            (Script::Approve, false) => format!("Denied: {denial}"),
            (Script::Question, true) => format!(
                "Answers: {}",
                decision
                    .pointer("/updatedInput/answers")
                    .cloned()
                    .unwrap_or(Value::Null)
            ),
            (Script::Question, false) => "No answer.".to_owned(),
            (Script::Plan, true) => "Plan approved.".to_owned(),
            (Script::Plan, false) => format!("Keep planning: {denial}"),
        };
        self.say(&reply)?;
        self.end_turn()
    }

    fn interrupt(&mut self) -> io::Result<()> {
        let Some(turn) = self.turn.take() else {
            return Ok(());
        };
        if let Turn::Waiting { request_id, .. } = turn {
            self.emit(&json!({"type": "control_cancel_request", "request_id": request_id}))?;
        }
        self.emit(
            &json!({"type": "user", "session_id": self.session, "message": {
                "role": "user", "content": [{"type": "text", "text": INTERRUPTED_NOTICE}]
            }}),
        )?;
        self.emit(&json!({
            "type": "result", "subtype": "error_during_execution", "is_error": true,
            "terminal_reason": "aborted_streaming", "errors": ["aborted"],
            "duration_ms": 300, "num_turns": 1, "total_cost_usd": self.total_cost,
            "session_id": self.session
        }))?;
        self.next_queued()
    }

    fn end_turn(&mut self) -> io::Result<()> {
        self.turn = None;
        self.total_cost += 0.01;
        self.emit(&json!({
            "type": "result", "subtype": "success", "is_error": false, "duration_ms": 1200,
            "num_turns": 1, "total_cost_usd": self.total_cost, "session_id": self.session,
            "usage": {"input_tokens": 10, "output_tokens": 20,
                      "cache_creation_input_tokens": 30, "cache_read_input_tokens": 40}
        }))?;
        self.next_queued()
    }

    fn next_queued(&mut self) -> io::Result<()> {
        match self.queued.pop_front() {
            Some(prompt) => self.start_turn(&prompt),
            None => Ok(()),
        }
    }

    fn say(&mut self, text: &str) -> io::Result<()> {
        self.emit(
            &json!({"type": "assistant", "session_id": self.session, "message": {
                "model": self.model, "content": [{"type": "text", "text": text}]
            }}),
        )
    }

    fn tool_result(&mut self, tool_use_id: &str, content: &str, is_error: bool) -> io::Result<()> {
        self.emit(
            &json!({"type": "user", "session_id": self.session, "message": {
                "role": "user",
                "content": [{
                    "type": "tool_result", "tool_use_id": tool_use_id, "content": content,
                    "is_error": is_error
                }]
            }}),
        )
    }

    /// The name a `/rename` gave the resumed session, as Claude Code restates it at start.
    fn restate_session_name(&mut self) -> io::Result<()> {
        if !self.resumed {
            return Ok(());
        }
        let Some(title) =
            session_name_file(&self.session).and_then(|path| std::fs::read_to_string(path).ok())
        else {
            return Ok(());
        };
        self.emit(
            &json!({"type": "system", "subtype": "session_title_changed",
                          "title": title, "session_id": self.session}),
        )
    }

    fn emit(&mut self, message: &Value) -> io::Result<()> {
        writeln!(self.out, "{message}")?;
        self.out.flush()
    }
}

/// The script `peer`: the daemon's answers, joined by ", ".
#[cfg(unix)]
fn peer(words: &[&str]) -> io::Result<String> {
    use std::io::{BufRead, BufReader};
    use std::os::unix::net::UnixStream;

    use cockpit_protocol::{
        AgentId, AgentParams, ClientMessage, Frame, PROTOCOL_VERSION, Request, RequestId,
        ResponseResult, ServerMessage,
    };

    let [socket, agent] = words else {
        return Err(io::Error::other("usage: peer <socket> <agent>"));
    };
    let agent: u32 = agent.parse().map_err(io::Error::other)?;
    let mut writer = UnixStream::connect(socket)?;
    let mut reader = BufReader::new(writer.try_clone()?);
    let mut exchange = |message: &ClientMessage| -> io::Result<ServerMessage> {
        let frame = Frame::encode(message).map_err(io::Error::other)?;
        writer.write_all(frame.as_bytes())?;
        let mut line = String::new();
        reader.read_line(&mut line)?;
        serde_json::from_str(&line).map_err(io::Error::other)
    };
    let hello = ClientMessage::Hello {
        protocol_version: PROTOCOL_VERSION,
        last_seq: None,
        heartbeat: false,
        attached_output_only: false,
    };
    if let ServerMessage::Refused { reason, .. } = exchange(&hello)? {
        return Ok(format!("refused: {reason}"));
    }
    let requests = [
        Request::TerminalListShared(AgentParams {
            agent: AgentId::new(agent),
        }),
        Request::TerminalListShared(AgentParams {
            agent: AgentId::new(agent + 1),
        }),
        Request::AgentStop(AgentParams {
            agent: AgentId::new(agent),
        }),
    ];
    let mut answers = Vec::new();
    for (id, request) in (1..).zip(requests) {
        let request = ClientMessage::Request {
            id: RequestId::new(id),
            request: Box::new(request),
        };
        answers.push(match exchange(&request)? {
            ServerMessage::Response {
                result: ResponseResult::Ok(_),
                ..
            } => "ok".to_owned(),
            ServerMessage::Response {
                result: ResponseResult::Error(error),
                ..
            } => format!("{:?}", error.code),
            other => format!("{other:?}"),
        });
    }
    Ok(answers.join(", "))
}

#[cfg(not(unix))]
fn peer(_words: &[&str]) -> io::Result<String> {
    Ok("no socket on this platform".to_owned())
}

/// Where the name `/rename` gave a session is kept, when `FAKE_CLAUDE_SESSION_NAMES` is set.
fn session_name_file(session: &str) -> Option<PathBuf> {
    let folder = std::env::var_os(SESSION_NAMES_ENV)?;
    Some(PathBuf::from(folder).join(session))
}

/// The string at `path` in `value`, or "".
fn text<'value>(value: &'value Value, path: &[&str]) -> &'value str {
    let mut current = value;
    for key in path {
        match current.get(key) {
            Some(next) => current = next,
            None => return "",
        }
    }
    current.as_str().unwrap_or_default()
}

/// A prompt's text: a string, or its text blocks joined.
fn prompt_text(message: &Value) -> String {
    match message.pointer("/message/content") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|block| block.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// `CLAUDE_CONFIG_DIR`, else `$HOME/.claude`.
fn config_folder() -> PathBuf {
    match std::env::var_os("CLAUDE_CONFIG_DIR") {
        Some(folder) => PathBuf::from(folder),
        None => PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".claude"),
    }
}

/// The `get_usage` answer that `usage.json` of the config folder holds, else an API key's.
fn usage_answer() -> Value {
    let held = std::fs::read_to_string(config_folder().join(USAGE_FILE))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok());
    held.unwrap_or_else(
        || json!({"subscription_type": null, "rate_limits_available": false, "rate_limits": null}),
    )
}

/// Says whether the config folder holds a login, as `claude auth status --json` does. Exits with 1
/// when it holds none, as Claude Code does.
fn auth_status() -> io::Result<()> {
    let folder = config_folder();
    let config = if std::env::var_os("CLAUDE_CONFIG_DIR").is_some() {
        folder.join(".claude.json")
    } else {
        PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".claude.json")
    };
    let read = |path: PathBuf| -> Option<Map<String, Value>> {
        let text = std::fs::read_to_string(path).ok()?;
        match serde_json::from_str(&text).ok()? {
            Value::Object(object) => Some(object),
            _ => None,
        }
    };
    let subscription =
        read(folder.join(".credentials.json")).is_some_and(|login| !login.is_empty());
    let key = read(config).is_some_and(|config| config.contains_key("primaryApiKey"));
    let answer = match (subscription, key) {
        (true, _) => json!({"loggedIn": true, "authMethod": "claude.ai"}),
        (false, true) => json!({"loggedIn": true, "authMethod": "api_key"}),
        (false, false) => json!({"loggedIn": false, "authMethod": "none"}),
    };
    println!("{answer}");
    if subscription || key {
        Ok(())
    } else {
        std::process::exit(1)
    }
}
