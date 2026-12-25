//! A fake coding agent for the integration tests: `fake-acp acp` speaks the Agent Client Protocol
//! on stdin and stdout, and the first word of each prompt picks a script.
//!
//! - `approve`: a command that asks for permission, then says which option was picked.
//! - `always`: the same, with no option that allows it once.
//! - `later`: asks for permission for work it leaves running, and ends its turn meanwhile.
//! - `question`: asks two questions in a form, a choice with a field for another answer and a
//!   number, then says what it got. A client that shows no form gets none.
//! - `withdraw`: asks for permission, takes the question back, then answers.
//! - `change <file>`: a change of that file and of `other.md`, which it does not write.
//! - `pieces`: a thought and two messages, in pieces, around a call.
//! - `plan`: a task list of two steps, then answers.
//! - `subagent <task>`: starts a subagent and ends its turn, then the subagent runs a command and
//!   answers its task, as opencode tells it. A client that did not ask to hear of it hears nothing.
//! - `delegate <task>`: the same, but the subagent asks for permission to run its command, and works
//!   until its session is closed.
//! - `tokens`: says how full its context is and what the session cost, then answers.
//! - `slow`: starts a command and waits until it is stopped. `stubborn` then fails instead of
//!   saying that it was stopped.
//! - `limit`: ends at the model's token limit.
//! - `garbage`: writes a line that is not JSON and an update no one knows, then answers.
//! - `unknown`: asks to read a file through the client, then says whether it was refused.
//! - `nologin`: fails as an agent does without a login. `broken` fails with a detail.
//! - `env <name>`: says what the variable holds.
//! - `mode <id>`: goes into that mode by itself, then answers.
//! - `options`: says what its options are set to.
//! - `servers`: names the MCP servers it was given, with their variables.
//! - anything else: answers "Echo: `<prompt>`", with the number of images when it got some.
//!
//! It refuses a second prompt while one runs. With `FAKE_ACP_HOME` set, a session has a file there
//! from its first prompt on, and a resume takes no other one. While that folder holds a file
//! `signed_out`, no session starts. While it holds a file `held`, a session it repeats waits, and
//! `exit` in that file ends the program.
//!
//! Its options start at the same values in each new session. Another model puts the tone back.
//!
//! After `acp`, `--old` makes it an agent of older versions: it takes a session up again only by
//! repeating the conversation, names its modes and models without options, and takes no images.
//! `--bare` makes it one that can take up no session. `--past` makes the current one repeat a
//! conversation too, and list the sessions in `FAKE_ACP_HOME`, one per page. `--same-page` after it
//! answers each page with all of them. `--fork` makes it copy a session, in the session's own folder
//! alone, and `--same-fork` give the copy the id of its source.

use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use serde_json::{Value, json};

const ACP_ARG: &str = "acp";
const OLD_ARG: &str = "--old";
const BARE_ARG: &str = "--bare";
const PAST_ARG: &str = "--past";
const SAME_PAGE_ARG: &str = "--same-page";
const FORK_ARG: &str = "--fork";
const SAME_FORK_ARG: &str = "--same-fork";
/// What the name of each session's file starts with.
const SESSION_PREFIX: &str = "session-";
const HOME_ENV: &str = "FAKE_ACP_HOME";
const SIGNED_OUT_FILE: &str = "signed_out";
const HELD_FILE: &str = "held";
const DEFAULT_MODEL: &str = "fake-model";
const OTHER_MODEL: &str = "other-model";
const DEFAULT_MODE: &str = "ask";
const PLAN_MODE: &str = "plan";
const DEFAULT_TONE: &str = "plain";
const DRY_TONE: &str = "dry";
const AUTH_REQUIRED: i64 = -32000;
const NO_METHOD: i64 = -32601;
const INVALID: i64 = -32602;
const NO_SESSION: i64 = -32002;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Age {
    Current,
    Old,
    Bare,
}

/// The id a copy of a session gets.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ForkId {
    Own,
    Source,
}

/// What the turn waits for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Waiting {
    /// The answer to the request it sent.
    Answer(i64),
    Stop,
    /// A stop, which it answers with a failure.
    StopToFail,
}

struct Turn {
    /// The id of its prompt.
    prompt: Value,
    waiting: Waiting,
}

struct Fake {
    age: Age,
    /// Whether it lists its sessions, and repeats their conversations.
    past: bool,
    /// Whether it ignores which page of its sessions the client asks for.
    same_page: bool,
    /// `None` when it copies no session.
    forks: Option<ForkId>,
    initialized: bool,
    /// How many it opened.
    sessions: u32,
    session: String,
    folder: String,
    servers: Value,
    model: String,
    mode: String,
    tone: String,
    /// Whether it searches the web, for a client that reads options that are on or off.
    web: Option<bool>,
    /// Whether the client shows forms.
    forms: bool,
    /// Whether it reads what opencode tells of subagents.
    subagents: bool,
    /// The task of the subagent that works until its session is closed.
    delegated: String,
    turn: Option<Turn>,
    last_request: i64,
    last_call: u32,
}

struct Failure {
    code: i64,
    message: &'static str,
    detail: Value,
}

impl Failure {
    fn new(code: i64, message: &'static str) -> Self {
        Self {
            code,
            message,
            detail: Value::Null,
        }
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("fake-acp: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |wanted: &str| args.iter().any(|arg| arg == wanted);
    if !has(ACP_ARG) {
        return Err(io::Error::other(format!("expected `{ACP_ARG}`")));
    }
    let age = match (has(OLD_ARG), has(BARE_ARG)) {
        (true, _) => Age::Old,
        (_, true) => Age::Bare,
        _ => Age::Current,
    };
    let mut fake = Fake {
        age,
        past: has(PAST_ARG),
        same_page: has(SAME_PAGE_ARG),
        forks: match (has(SAME_FORK_ARG), has(FORK_ARG)) {
            (true, _) => Some(ForkId::Source),
            (_, true) => Some(ForkId::Own),
            _ => None,
        },
        initialized: false,
        sessions: 0,
        session: String::new(),
        folder: String::new(),
        servers: Value::Null,
        model: DEFAULT_MODEL.to_owned(),
        mode: DEFAULT_MODE.to_owned(),
        tone: DEFAULT_TONE.to_owned(),
        web: None,
        forms: false,
        subagents: false,
        delegated: String::new(),
        turn: None,
        last_request: 0,
        last_call: 0,
    };
    for line in io::stdin().lock().lines() {
        let message: Value = serde_json::from_str(&line?)?;
        fake.receive(&message)?;
    }
    Ok(())
}

fn write_line(line: &str) -> io::Result<()> {
    let mut out = io::stdout().lock();
    writeln!(out, "{line}")?;
    out.flush()
}

fn write(mut message: Value) -> io::Result<()> {
    if let Value::Object(fields) = &mut message {
        fields.insert("jsonrpc".to_owned(), json!("2.0"));
    }
    write_line(&message.to_string())
}

fn text_of<'value>(value: &'value Value, pointer: &str) -> &'value str {
    value
        .pointer(pointer)
        .and_then(Value::as_str)
        .unwrap_or_default()
}

fn home_file(name: &str) -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os(HOME_ENV)?).join(name))
}

/// One session per page, by the names of their files, or all of them on each. The last page has a
/// cursor too.
fn list_sessions(cursor: &str, same_page: bool) -> Result<Value, Failure> {
    let home = home_file("").and_then(|home| std::fs::read_dir(home).ok());
    let files = home
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path());
    let mut sessions: Vec<(String, String)> = files
        .filter_map(|file| {
            let name = file.file_name()?.to_str()?.to_owned();
            let folder = std::fs::read_to_string(&file).ok()?;
            name.starts_with(SESSION_PREFIX).then_some((name, folder))
        })
        .collect();
    sessions.sort();
    let index: usize = match cursor {
        "" => 0,
        cursor => cursor
            .parse()
            .map_err(|_| Failure::new(INVALID, "No such page"))?,
    };
    let sessions = sessions.iter().enumerate();
    let page = sessions.filter(|(place, _)| same_page || *place == index);
    let page = page.map(|(place, (session, folder))| {
        json!({"sessionId": session, "cwd": folder, "title": format!("Session {place}"),
            "updatedAt": format!("2026-03-04T10:00:0{place}Z")})
    });
    Ok(json!({"sessions": Vec::from_iter(page), "nextCursor": (index + 1).to_string()}))
}

fn text(text: &str) -> Value {
    json!({"type": "text", "text": text})
}

fn once_or_not() -> Value {
    json!([
        {"optionId": "always", "name": "Always allow", "kind": "allow_always"},
        {"optionId": "once", "name": "Allow once", "kind": "allow_once"},
        {"optionId": "no", "name": "Reject", "kind": "reject_once"},
    ])
}

impl Fake {
    fn receive(&mut self, message: &Value) -> io::Result<()> {
        let method = text_of(message, "/method");
        if method.is_empty() {
            return self.answered(message);
        }
        let params = message.get("params").unwrap_or(&Value::Null);
        let Some(id) = message.get("id") else {
            return match method {
                "session/cancel" => self.stopped(),
                _ => Ok(()),
            };
        };
        if method == "session/prompt" {
            return self.prompted(id, params);
        }
        let answer = self.answer(method, params)?;
        let opened =
            answer.is_ok() && ["session/new", "session/resume", "session/load"].contains(&method);
        respond(id, answer)?;
        if opened {
            self.tell_commands()?;
        }
        Ok(())
    }

    fn answer(&mut self, method: &str, params: &Value) -> io::Result<Result<Value, Failure>> {
        if method == "initialize" {
            self.initialized = true;
            let boolean = "/clientCapabilities/session/configOptions/boolean";
            self.web = params.pointer(boolean).map(|_| false);
            let form = params.pointer("/clientCapabilities/elicitation/form");
            self.forms = form.is_some();
            let subagents = "/clientCapabilities/_meta/opencode~1child-session-updates";
            self.subagents = params.pointer(subagents) == Some(&Value::Bool(true));
            return Ok(Ok(self.initialize()));
        }
        if !self.initialized {
            return Ok(Err(Failure::new(-32600, "Not initialized")));
        }
        let asked = text_of(params, "/sessionId").to_owned();
        Ok(match method {
            "session/new" => {
                if home_file(SIGNED_OUT_FILE).is_some_and(|file| file.exists()) {
                    return Ok(Err(Failure::new(AUTH_REQUIRED, "Authentication required")));
                }
                let session = self.next_session();
                self.open(session, params);
                DEFAULT_MODEL.clone_into(&mut self.model);
                DEFAULT_MODE.clone_into(&mut self.mode);
                DEFAULT_TONE.clone_into(&mut self.tone);
                self.web = self.web.map(|_| false);
                let mut opened = self.state();
                if let Value::Object(fields) = &mut opened {
                    fields.insert("sessionId".to_owned(), json!(self.session));
                }
                Ok(opened)
            }
            "session/resume" if self.age == Age::Current => self.take_up(asked, params),
            "session/load" if self.past || self.age == Age::Old => {
                while let Some(held) =
                    home_file(HELD_FILE).and_then(|file| std::fs::read_to_string(file).ok())
                {
                    if held == "exit" {
                        std::process::exit(1);
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                let opened = self.take_up(asked, params);
                if opened.is_ok() {
                    self.update(&json!({"sessionUpdate": "user_message_chunk",
                        "content": text("An old prompt")}))?;
                    self.start_command("pending")?;
                    self.end_command("completed", "12 passed")?;
                    self.say("An old answer.")?;
                }
                opened
            }
            "session/fork" => self.fork(&asked, text_of(params, "/cwd")),
            "session/list" if self.past => {
                list_sessions(text_of(params, "/cursor"), self.same_page)
            }
            "session/close" if asked == self.subagent() => {
                write(json!({"method": "$/cancel_request",
                    "params": {"requestId": self.last_request}}))?;
                let task = std::mem::take(&mut self.delegated);
                self.tell_subagent(&task, &json!({"type": "status", "status": "interrupted"}))?;
                Ok(json!({}))
            }
            "session/set_title" if self.age == Age::Current => {
                Ok(json!({"title": text_of(params, "/title")}))
            }
            "session/set_config_option" if self.age == Age::Current => self.set_option(params),
            "session/set_model" if self.age == Age::Old => self
                .set_model(text_of(params, "/modelId"))
                .map(|()| json!({})),
            "session/set_mode" if self.age == Age::Old => self
                .set_mode(text_of(params, "/modeId"))
                .map(|()| json!({})),
            _ => Err(Failure::new(NO_METHOD, "Method not found")),
        })
    }

    fn initialize(&self) -> Value {
        let mut session = match self.age {
            Age::Current if self.past => json!({"resume": {}, "list": {}}),
            Age::Current => json!({"resume": {}, "close": {}, "title": {}}),
            Age::Old | Age::Bare => json!({}),
        };
        if let (Some(_), Value::Object(fields)) = (self.forks, &mut session) {
            fields.insert("fork".to_owned(), json!({}));
        }
        json!({
            "protocolVersion": 1,
            "agentInfo": {"name": "fake", "title": "Fake Agent", "version": "9.9.9"},
            "agentCapabilities": {
                "loadSession": self.past || self.age == Age::Old,
                "promptCapabilities": {"image": self.age != Age::Old},
                "sessionCapabilities": session,
            },
            "authMethods": [{"id": "fake-login", "name": "Log in with Fake"}],
        })
    }

    fn next_session(&mut self) -> String {
        self.sessions += 1;
        format!("{SESSION_PREFIX}{}-{}", std::process::id(), self.sessions)
    }

    /// Copies the session's file, which holds its folder.
    fn fork(&mut self, source: &str, folder: &str) -> Result<Value, Failure> {
        let id = match self.forks {
            None => return Err(Failure::new(NO_METHOD, "Method not found")),
            Some(ForkId::Own) => self.next_session(),
            Some(ForkId::Source) => source.to_owned(),
        };
        let kept = home_file(source).and_then(|file| std::fs::read_to_string(file).ok());
        let kept = kept.ok_or_else(|| Failure::new(NO_SESSION, "Resource not found"))?;
        if kept != folder {
            return Err(Failure::new(INVALID, "The session has another folder"));
        }
        let copied = home_file(&id).is_some_and(|file| std::fs::write(file, kept).is_ok());
        if !copied {
            return Err(Failure::new(-32603, "Internal error"));
        }
        Ok(json!({"sessionId": id}))
    }

    fn open(&mut self, session: String, params: &Value) {
        self.session = session;
        text_of(params, "/cwd").clone_into(&mut self.folder);
        self.servers = params.get("mcpServers").cloned().unwrap_or_default();
    }

    fn take_up(&mut self, session: String, params: &Value) -> Result<Value, Failure> {
        if home_file(&session).is_some_and(|file| !file.exists()) {
            return Err(Failure::new(NO_SESSION, "Resource not found"));
        }
        self.open(session, params);
        Ok(self.state())
    }

    /// The session's settings, and what they can be.
    fn state(&self) -> Value {
        match self.age {
            Age::Current => json!({"configOptions": self.options()}),
            Age::Old => json!({"models": {
                "currentModelId": self.model,
                "availableModels": [
                    {"modelId": DEFAULT_MODEL, "name": "Fake Model"},
                    {"modelId": OTHER_MODEL, "name": "Other Model"},
                ],
            }, "modes": {
                "currentModeId": self.mode,
                "availableModes": [
                    {"id": DEFAULT_MODE, "name": "Ask"},
                    {"id": PLAN_MODE, "name": "Plan", "description": "Changes no file"},
                ],
            }}),
            Age::Bare => json!({}),
        }
    }

    fn options(&self) -> Value {
        let mut options = vec![
            json!({
                "id": "how", "name": "Mode", "category": "mode", "type": "select",
                "currentValue": self.mode,
                "options": [
                    {"value": DEFAULT_MODE, "name": "Ask"},
                    {"value": PLAN_MODE, "name": "Plan", "description": "Changes no file"},
                ],
            }),
            json!({
                "id": "llm", "name": "Model", "category": "model", "type": "select",
                "currentValue": self.model,
                "options": [
                    {"group": "local", "name": "On this machine",
                        "options": [{"value": DEFAULT_MODEL, "name": "Fake Model"}]},
                    {"group": "cloud", "name": "Cloud",
                        "options": [{"value": OTHER_MODEL, "name": "Other Model"}]},
                ],
            }),
            json!({
                "id": "tone", "name": "Tone", "category": "mood", "type": "select",
                "currentValue": self.tone,
                "options": [
                    {"value": DEFAULT_TONE, "name": "Plain"},
                    {"value": DRY_TONE, "name": "Dry"},
                ],
            }),
        ];
        if let Some(web) = self.web {
            options.push(json!({
                "id": "web", "name": "Web search", "type": "boolean", "currentValue": web,
            }));
        }
        Value::Array(options)
    }

    fn set_option(&mut self, params: &Value) -> Result<Value, Failure> {
        let value = text_of(params, "/value");
        match text_of(params, "/configId") {
            "how" => self.set_mode(value)?,
            "llm" => self.set_model(value)?,
            "tone" if [DEFAULT_TONE, DRY_TONE].contains(&value) => {
                value.clone_into(&mut self.tone);
            }
            "web" if text_of(params, "/type") == "boolean" => {
                self.web = params.get("value").and_then(Value::as_bool);
            }
            _ => return Err(Failure::new(INVALID, "No such option or value")),
        }
        Ok(json!({"configOptions": self.options()}))
    }

    fn set_model(&mut self, model: &str) -> Result<(), Failure> {
        if ![DEFAULT_MODEL, OTHER_MODEL].contains(&model) {
            return Err(Failure::new(INVALID, "No such model"));
        }
        model.clone_into(&mut self.model);
        DEFAULT_TONE.clone_into(&mut self.tone);
        Ok(())
    }

    fn set_mode(&mut self, mode: &str) -> Result<(), Failure> {
        if ![DEFAULT_MODE, PLAN_MODE].contains(&mode) {
            return Err(Failure::new(INVALID, "No such mode"));
        }
        mode.clone_into(&mut self.mode);
        Ok(())
    }

    fn tell_commands(&self) -> io::Result<()> {
        self.update(
            &json!({"sessionUpdate": "available_commands_update", "availableCommands": [
                {"name": "compact", "description": "Compact the session"},
            ]}),
        )
    }

    fn update(&self, update: &Value) -> io::Result<()> {
        write(json!({"method": "session/update",
            "params": {"sessionId": self.session, "update": update}}))
    }

    fn say(&self, words: &str) -> io::Result<()> {
        self.update(&json!({"sessionUpdate": "agent_message_chunk", "content": text(words)}))
    }

    fn ask(&mut self, method: &str, params: &Value) -> io::Result<()> {
        self.last_request += 1;
        if let Some(turn) = &mut self.turn {
            turn.waiting = Waiting::Answer(self.last_request);
        }
        write(json!({"id": self.last_request, "method": method, "params": params}))
    }

    /// Starts a command, which shows as `cargo test`.
    fn start_command(&mut self, status: &str) -> io::Result<()> {
        self.last_call += 1;
        self.update(
            &json!({"sessionUpdate": "tool_call", "toolCallId": self.call(),
            "title": "cargo test", "name": "shell", "kind": "execute", "status": status,
            "rawInput": {"command": "cargo test"}}),
        )
    }

    fn call(&self) -> String {
        format!("call-{}", self.last_call)
    }

    fn end_command(&self, status: &str, output: &str) -> io::Result<()> {
        self.update(
            &json!({"sessionUpdate": "tool_call_update", "toolCallId": self.call(),
            "status": status, "content": [{"type": "content", "content": text(output)}]}),
        )
    }

    fn ask_permission(&mut self, options: &Value) -> io::Result<()> {
        self.start_command("pending")?;
        let params = json!({"sessionId": self.session, "options": options,
            "toolCall": {"toolCallId": self.call(), "title": "cargo test", "kind": "execute",
                "status": "pending", "rawInput": {"command": "cargo test"}}});
        self.ask("session/request_permission", &params)
    }

    fn prompted(&mut self, id: &Value, params: &Value) -> io::Result<()> {
        if self.turn.is_some() {
            return respond(id, Err(Failure::new(INVALID, "a prompt already runs")));
        }
        if let Some(file) = home_file(&self.session) {
            std::fs::write(file, &self.folder)?;
        }
        self.turn = Some(Turn {
            prompt: id.clone(),
            waiting: Waiting::Stop,
        });
        let parts = params.get("prompt").and_then(Value::as_array);
        let parts: Vec<Value> = parts.cloned().unwrap_or_default();
        let prompt = parts
            .iter()
            .map(|part| text_of(part, "/text"))
            .find(|text| !text.is_empty())
            .unwrap_or_default()
            .to_owned();
        let images = parts
            .iter()
            .filter(|part| text_of(part, "/type") == "image");
        let images = images.count();
        let (script, rest) = prompt.split_once(' ').unwrap_or((&prompt, ""));
        match script {
            "approve" => return self.ask_permission(&once_or_not()),
            "always" => {
                return self.ask_permission(&json!([
                    {"optionId": "always", "name": "Always allow", "kind": "allow_always"},
                    {"optionId": "never", "name": "Never allow", "kind": "reject_always"},
                ]));
            }
            "later" => self.ask_permission(&once_or_not())?,
            "question" if self.forms => {
                let form = json!({"type": "object", "properties": {
                    "q0": {"type": "string", "title": "Store", "description": "Which store?",
                        "oneOf": [{"const": "sqlite", "title": "SQLite", "description": "One file"},
                            {"const": "redis", "title": "Redis"}]},
                    "q0_custom": {"type": "string", "title": "Store (other)"},
                    "q1": {"type": "integer", "title": "Hours"},
                }});
                let params = json!({"mode": "form", "sessionId": self.session,
                    "message": "Questions", "requestedSchema": form});
                return self.ask("elicitation/create", &params);
            }
            "withdraw" => {
                self.ask_permission(&once_or_not())?;
                write(json!({"method": "$/cancel_request",
                    "params": {"requestId": self.last_request}}))?;
                return Ok(());
            }
            "change" => self.change(rest)?,
            "pieces" => self.pieces()?,
            "plan" => {
                self.update(&json!({"sessionUpdate": "plan", "entries": [
                    {"content": "Read the cart", "priority": "high", "status": "completed"},
                    {"content": "Fix the tax", "priority": "high", "status": "in_progress"},
                ]}))?;
                self.say("Planned.")?;
            }
            "subagent" => return self.run_subagent(rest),
            "delegate" => return self.delegate(rest),
            "tokens" => {
                self.update(
                    &json!({"sessionUpdate": "usage_update", "used": 5000, "size": 20000,
                    "cost": {"amount": 0.25, "currency": "USD"}}),
                )?;
                self.say("Counted.")?;
                return self.end(
                    &json!({"stopReason": "end_turn", "usage": {"totalTokens": 5000,
                    "inputTokens": 4000, "outputTokens": 1000, "cachedReadTokens": 3000}}),
                );
            }
            "slow" | "stubborn" => {
                self.start_command("in_progress")?;
                if script == "stubborn"
                    && let Some(turn) = &mut self.turn
                {
                    turn.waiting = Waiting::StopToFail;
                }
                return Ok(());
            }
            "limit" => {
                self.say("A long ans")?;
                return self.end(&json!({"stopReason": "max_tokens"}));
            }
            "garbage" => {
                write_line("A new version is available!")?;
                self.update(&json!({"sessionUpdate": "weather_update", "rain": true}))?;
                self.say("Done.")?;
            }
            "unknown" => {
                let params = json!({"sessionId": self.session, "path": "/srv/shop/notes.md"});
                return self.ask("fs/read_text_file", &params);
            }
            "nologin" => {
                return self.fail(Failure::new(AUTH_REQUIRED, "Authentication required"));
            }
            "broken" => {
                return self.fail(Failure {
                    detail: json!({"details": "the model server is down"}),
                    ..Failure::new(-32603, "Internal error")
                });
            }
            "env" => {
                let value = std::env::var(rest).unwrap_or_else(|_| "unset".to_owned());
                self.say(&format!("{rest}: {value}"))?;
            }
            "mode" => {
                if self.set_mode(rest).is_err() {
                    return self.fail(Failure::new(INVALID, "No such mode"));
                }
                self.update(&match self.age {
                    Age::Current => json!({"sessionUpdate": "config_option_update",
                        "configOptions": self.options()}),
                    Age::Old | Age::Bare => json!({"sessionUpdate": "current_mode_update",
                        "currentModeId": self.mode}),
                })?;
                self.say("Changed my mode.")?;
            }
            "options" => {
                let web = match self.web {
                    None => "not offered",
                    Some(true) => "on",
                    Some(false) => "off",
                };
                self.say(&format!(
                    "mode {}, model {}, tone {}, web {web}",
                    self.mode, self.model, self.tone
                ))?;
            }
            "servers" => {
                let servers = self.servers.to_string();
                self.say(&servers)?;
            }
            _ if images > 0 => self.say(&format!("Echo: {prompt} ({images} images)"))?,
            _ => self.say(&format!("Echo: {prompt}"))?,
        }
        self.end(&json!({"stopReason": "end_turn"}))
    }

    fn start_subagent(&mut self, task: &str) -> io::Result<()> {
        self.last_call += 1;
        self.update(
            &json!({"sessionUpdate": "tool_call", "toolCallId": self.call(), "name": "subagent",
            "title": "subagent", "kind": "think", "status": "pending", "rawInput": {}}),
        )?;
        self.update(
            &json!({"sessionUpdate": "tool_call_update", "toolCallId": self.call(),
            "status": "in_progress", "rawInput": {"agent": "explore", "description": task,
                "prompt": task}}),
        )?;
        self.tell_subagent(task, &json!({"type": "status", "status": "created"}))?;
        self.end_command("completed", "It works in the background.")?;
        self.tell_subagent(task, &json!({"type": "status", "status": "running"}))?;
        self.say("Started.")?;
        self.end(&json!({"stopReason": "end_turn"}))
    }

    fn delegate(&mut self, task: &str) -> io::Result<()> {
        task.clone_into(&mut self.delegated);
        self.start_subagent(task)?;
        let subagent = self.subagent();
        let call = format!("{subagent}:call-1");
        let meta = json!({"opencode/child-session":
            {"id": subagent, "parentID": self.session, "title": task}});
        let params = json!({"sessionId": self.session, "options": once_or_not(),
            "toolCall": {"toolCallId": call, "title": format!("{task}: cargo test"),
                "kind": "execute", "status": "pending", "rawInput": {"command": "cargo test"},
                "_meta": meta}});
        self.last_request += 1;
        write(
            json!({"id": self.last_request, "method": "session/request_permission",
            "params": params}),
        )
    }

    fn run_subagent(&mut self, task: &str) -> io::Result<()> {
        self.start_subagent(task)?;
        for update in [
            json!({"sessionUpdate": "tool_call", "toolCallId": "sub:call-1", "kind": "execute",
                "title": format!("{task}: cargo test"), "status": "completed",
                "rawInput": {"command": "cargo test"}}),
            json!({"sessionUpdate": "agent_message_chunk", "content": text("Subagent done.")}),
        ] {
            self.tell_subagent(task, &json!({"type": "update", "update": update}))?;
        }
        self.tell_subagent(task, &json!({"type": "status", "status": "completed"}))
    }

    /// The session of its one subagent.
    fn subagent(&self) -> String {
        format!("{}-sub", self.session)
    }

    fn tell_subagent(&self, task: &str, event: &Value) -> io::Result<()> {
        if !self.subagents {
            return Ok(());
        }
        let mut params = json!({"rootSessionId": self.session, "parentSessionId": self.session,
            "childSessionId": self.subagent(), "depth": 1, "title": task});
        if let (Value::Object(params), Value::Object(event)) = (&mut params, event) {
            params.extend(event.clone());
        }
        write(json!({"method": "opencode/session/child_update", "params": params}))
    }

    fn change(&mut self, file: &str) -> io::Result<()> {
        self.last_call += 1;
        let folder = std::env::current_dir()?;
        let (first, other) = (folder.join(file), folder.join("other.md"));
        self.update(
            &json!({"sessionUpdate": "tool_call", "toolCallId": self.call(),
            "title": format!("Edit {file}"), "kind": "edit", "status": "in_progress",
            "locations": [{"path": first}]}),
        )?;
        self.update(
            &json!({"sessionUpdate": "tool_call_update", "toolCallId": self.call(),
            "status": "completed", "content": [
                {"type": "diff", "path": first, "oldText": "old\n", "newText": "new\nmore\n"},
                {"type": "diff", "path": other, "newText": "Other\n"},
            ]}),
        )?;
        self.say("Changed.")
    }

    fn pieces(&mut self) -> io::Result<()> {
        for piece in ["The tax ", "comes twice."] {
            self.update(&json!({"sessionUpdate": "agent_thought_chunk", "content": text(piece)}))?;
        }
        self.say("Let me ")?;
        self.say("test.")?;
        self.start_command("in_progress")?;
        self.end_command("completed", "12 passed")?;
        for (message, piece) in [("m1", "All "), ("m1", "pass."), ("m2", "Done.")] {
            self.update(
                &json!({"sessionUpdate": "agent_message_chunk", "messageId": message,
                "content": text(piece)}),
            )?;
        }
        Ok(())
    }

    /// The answer to the request the turn waits on.
    fn answered(&mut self, message: &Value) -> io::Result<()> {
        let id = message.get("id").and_then(Value::as_i64);
        let Some(Waiting::Answer(waiting)) = self.turn.as_ref().map(|turn| turn.waiting) else {
            return Ok(());
        };
        if id != Some(waiting) {
            return Ok(());
        }
        if message.get("error").is_some() {
            self.say("Refused.")?;
            return self.end(&json!({"stopReason": "end_turn"}));
        }
        if let Some(action) = message.pointer("/result/action").and_then(Value::as_str) {
            let content = message.pointer("/result/content").unwrap_or(&Value::Null);
            self.say(&format!("Got: {action} {content}"))?;
            return self.end(&json!({"stopReason": "end_turn"}));
        }
        let picked = text_of(message, "/result/outcome/optionId");
        match picked {
            "once" | "always" => self.end_command("completed", "12 passed")?,
            _ => self.end_command("failed", "Not allowed")?,
        }
        let picked = if picked.is_empty() { "none" } else { picked };
        self.say(&format!("Picked: {picked}"))?;
        self.end(&json!({"stopReason": "end_turn"}))
    }

    fn stopped(&mut self) -> io::Result<()> {
        match self.turn.as_ref().map(|turn| turn.waiting) {
            None => Ok(()),
            Some(Waiting::StopToFail) => {
                self.fail(Failure::new(-32603, "This operation was aborted"))
            }
            Some(Waiting::Stop | Waiting::Answer(_)) => {
                self.end(&json!({"stopReason": "cancelled"}))
            }
        }
    }

    fn end(&mut self, answer: &Value) -> io::Result<()> {
        match self.turn.take() {
            Some(turn) => respond(&turn.prompt, Ok(answer.clone())),
            None => Ok(()),
        }
    }

    fn fail(&mut self, failure: Failure) -> io::Result<()> {
        match self.turn.take() {
            Some(turn) => respond(&turn.prompt, Err(failure)),
            None => Ok(()),
        }
    }
}

fn respond(id: &Value, answer: Result<Value, Failure>) -> io::Result<()> {
    write(match answer {
        Ok(result) => json!({"id": id, "result": result}),
        Err(failure) => json!({"id": id, "error": {"code": failure.code,
            "message": failure.message, "data": failure.detail}}),
    })
}
