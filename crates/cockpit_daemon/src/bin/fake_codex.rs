//! A fake `codex` for the integration tests: `fake-codex app-server` speaks Codex's app-server
//! protocol on stdin and stdout, and the first word of each prompt picks a script.
//!
//! - `approve`: a command that asks for approval, then says what the answer was.
//! - `change <file>`: a new file, which it does not write, that asks for approval, then says what
//!   the answer was.
//! - `question`: asks which database to use, then repeats the answer.
//! - `secret`: asks for a password, then repeats the answer.
//! - `tool`: calls the tool `list_issues` of the MCP server `tracker`, which asks for approval,
//!   then says what the answer was.
//! - `subagent <task>`: starts a subagent, which answers its task in a thread of its own, then
//!   answers "Subagent done.".
//! - `delegate`: starts a subagent that asks for approval, then answers "Started." at once. The
//!   subagent says what the answer was in a turn of its own.
//! - `leave`: starts a subagent that works until it is stopped, then answers "Started." at once.
//! - `slow`: starts a turn and waits for an interrupt. A steered prompt joins the turn.
//! - `plan`: writes a task list of two steps, then answers.
//! - `servers`: starts the MCP servers that failed again, by itself, then answers.
//! - `skills`: says that the skills changed, then answers.
//! - `garbage`: writes a line that is not JSON and a notification no one knows, then answers.
//! - `unknown`: asks something no client serves, then says whether it was refused.
//! - `nologin`: fails as Codex does without a login, unless `account.json` was there as it started.
//! - anything else: answers "Echo: `<prompt>`".
//!
//! It refuses any request before the handshake, as Codex does. With `CODEX_HOME` set, a thread is
//! there from its first prompt on, in two files: `<thread>.json`, which stands for Codex's database
//! and has its name, and its rollout in `sessions/`, one line for its start, then one for each turn
//! and each resume with a folder, which has the folders the thread may write in: those the resume
//! names, else those of the file. The rollout of a fork has the turns from the fork on alone, and
//! names its parent: they come without the earlier ones unless the database has every ancestor,
//! which a resume puts there. A test may write `<thread>.json` alone, with the `turns` in it.
//!
//! A resume takes no other thread, no archived one, nor any once the folder holds a file
//! `lost.json`. Another Codex has the threads that `open.json` names open, which refuses a resume.
//! It refuses a resume in a folder that holds a file `refuse`, gives no answer to one in a folder that
//! holds a file `hang`, and deletes a folder that holds a file `vanish` once a thread is forked into
//! it. No thread starts while there is a file `full.json`. While there is a file `opening.json`, one
//! that starts waits, and `"exit"` in that file ends the program. A thread's model is the one asked for,
//! else `fake-model`.
//!
//! Its account is what `account.json` of `CODEX_HOME` holds, else none, and its plan's limits are
//! what `rate_limits.json` holds, else an error. A sign-in by device code waits until
//! `account.json` exists, or fails once `refused.json` does. Its settings are what `config.json`
//! holds, and its models are the pages in `models.json`, else one model. It lists none while
//! `busy.json` is there.
//!
//! Its MCP servers are the pages in `mcp_servers.json`, else none. A reload of them starts those
//! that failed, which it then writes to that file as connected. Its skills, the same in every
//! folder, are what `skills.json` holds, else none.
//!
//! With `FAKE_CODEX_ARGS_FILE` set, it appends its arguments to that file, one JSON array per
//! line. With `FAKE_CODEX_ENV_FILE` set, it appends the variables that carry a login, or the
//! folder that holds one, as a JSON object per line, `null` for a variable it does not have. It
//! exits when its stdin closes.

use std::fs::OpenOptions;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use serde_json::{Map, Value, json};

const SERVER_ARG: &str = "app-server";
const ARGS_FILE_ENV: &str = "FAKE_CODEX_ARGS_FILE";
const ENV_FILE_ENV: &str = "FAKE_CODEX_ENV_FILE";
const HOME_ENV: &str = "CODEX_HOME";
/// The variables `FAKE_CODEX_ENV_FILE` records.
const RECORDED_ENV: [&str; 4] = [
    HOME_ENV,
    "OPENAI_API_KEY",
    "CODEX_API_KEY",
    "ANTHROPIC_API_KEY",
];
const ACCOUNT_FILE: &str = "account.json";
const RATE_LIMITS_FILE: &str = "rate_limits.json";
const LOST_FILE: &str = "lost.json";
/// The files of a working folder.
const REFUSE_FILE: &str = "refuse";
const VANISH_FILE: &str = "vanish";
const HANG_FILE: &str = "hang";
const REFUSED_FILE: &str = "refused.json";
/// The ids of the threads another Codex has open.
const OPEN_FILE: &str = "open.json";
const THREAD_PREFIX: &str = "thread-";
/// The length of the ids it gives, which are UUIDs as Codex's are.
const THREAD_ID_LENGTH: usize = 36;
const SESSIONS: &str = "sessions";
const DAY: &str = "2026/01/02";
const ARCHIVED: &str = "archived_sessions";
/// Threads began on another system, whose folders this one cannot name.
const FOREIGN_FILE: &str = "foreign.json";
const FULL_FILE: &str = "full.json";
const OPENING_FILE: &str = "opening.json";
const CONFIG_FILE: &str = "config.json";
const MODELS_FILE: &str = "models.json";
const BUSY_FILE: &str = "busy.json";
const SKILLS_FILE: &str = "skills.json";
const MCP_SERVERS_FILE: &str = "mcp_servers.json";
const DEFAULT_MODEL: &str = "fake-model";
const LOGIN_ID: &str = "login-1";
/// How often it looks for a file it waits on.
const POLL: Duration = Duration::from_millis(20);
/// A time for the messages that carry one.
const NOW_MS: u64 = 1_700_000_000_000;
/// Codex's code for a request it refuses.
const REFUSED: i64 = -32600;
/// The folders a thread may write in, as a resume and a rollout name them.
const ROOTS_PARAM: &str = "runtimeWorkspaceRoots";
const ROOTS: &str = "runtime_workspace_roots";

/// What the turn waits for.
enum Waiting {
    /// The answer to the request it sent, about the item `item`.
    Answer {
        request: i64,
        item: Value,
    },
    Interrupt,
}

struct Turn {
    id: String,
    waiting: Waiting,
    /// Those that ended.
    items: Vec<Value>,
}

impl Turn {
    fn new(id: String) -> Self {
        Self {
            id,
            waiting: Waiting::Interrupt,
            items: Vec::new(),
        }
    }
}

struct Fake {
    initialized: bool,
    /// Whether the client may use what Codex calls experimental.
    experimental: bool,
    /// Whether it had an account as it started.
    signed_in: bool,
    thread: String,
    name: Option<String>,
    folder: String,
    model: String,
    turn: Option<Turn>,
    /// The thread of the subagent that waits for an answer, and its turn.
    subagent: Option<(String, Turn)>,
    last_id: u32,
}

type Output = Arc<Mutex<io::Stdout>>;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("fake-codex: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(path) = std::env::var_os(ARGS_FILE_ENV) {
        append(path.into(), &json!(args))?;
    }
    if let Some(path) = std::env::var_os(ENV_FILE_ENV) {
        let recorded: Map<String, Value> = RECORDED_ENV
            .iter()
            .map(|&name| (name.to_owned(), json!(std::env::var(name).ok())))
            .collect();
        append(path.into(), &Value::Object(recorded))?;
    }
    if !args.iter().any(|arg| arg == SERVER_ARG) {
        return Err(io::Error::other(format!("expected `{SERVER_ARG}`")));
    }

    let out: Output = Arc::new(Mutex::new(io::stdout()));
    let mut fake = Fake {
        initialized: false,
        experimental: false,
        signed_in: matches!(home_file(ACCOUNT_FILE), Ok(Some(_))),
        thread: String::new(),
        name: None,
        folder: String::new(),
        model: DEFAULT_MODEL.to_owned(),
        turn: None,
        subagent: None,
        last_id: 0,
    };
    for line in io::stdin().lock().lines() {
        let message: Value = serde_json::from_str(&line?)?;
        fake.receive(&out, &message)?;
    }
    Ok(())
}

/// Adds a line in one write: a kill midway would leave a part of it, which no later start can read.
fn append(path: PathBuf, value: &Value) -> io::Result<()> {
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    file.write_all(format!("{value}\n").as_bytes())
}

fn write(out: &Output, message: &Value) -> io::Result<()> {
    write_line(out, &message.to_string())
}

fn write_line(out: &Output, line: &str) -> io::Result<()> {
    let mut out: MutexGuard<'_, io::Stdout> = out
        .lock()
        .map_err(|_| io::Error::other("the output is poisoned"))?;
    writeln!(out, "{line}")?;
    out.flush()
}

fn notify(out: &Output, method: &str, params: &Value) -> io::Result<()> {
    write(out, &json!({"method": method, "params": params}))
}

/// A file of `CODEX_HOME`, or `None` when it is missing.
fn home_file(name: &str) -> io::Result<Option<Value>> {
    let Some(home) = std::env::var_os(HOME_ENV) else {
        return Ok(None);
    };
    match std::fs::read_to_string(PathBuf::from(home).join(name)) {
        Ok(text) => Ok(Some(serde_json::from_str(&text)?)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Whether Codex could resume `thread`.
fn keeps(thread: &str) -> io::Result<bool> {
    if std::env::var_os(HOME_ENV).is_none() {
        return Ok(true);
    }
    if home_file(LOST_FILE)?.is_some() {
        return Ok(false);
    }
    if thread.len() == THREAD_ID_LENGTH {
        return Ok(rollout(SESSIONS, thread)?.is_some());
    }
    Ok(home_file(&thread_file(thread))?.is_some())
}

/// The rollout of `thread` in `folder` of `CODEX_HOME`.
fn rollout(folder: &str, thread: &str) -> io::Result<Option<PathBuf>> {
    let Some(home) = std::env::var_os(HOME_ENV) else {
        return Ok(None);
    };
    let mut folders = vec![PathBuf::from(home).join(folder)];
    while let Some(folder) = folders.pop() {
        if !folder.is_dir() {
            continue;
        }
        for entry in std::fs::read_dir(folder)? {
            let path = entry?.path();
            if path.is_dir() {
                folders.push(path);
            } else if path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name == rollout_name(thread))
            {
                return Ok(Some(path));
            }
        }
    }
    Ok(None)
}

/// When every thread began.
const BEGAN: &str = "2026-01-02T03:04:05.000Z";

fn rollout_name(thread: &str) -> String {
    format!("rollout-2026-01-02T03-04-05-{thread}.jsonl")
}

/// Starts the rollout of a thread, which goes on from `base` for a fork.
fn start_rollout(thread: &str, folder: &str, base: Option<&Path>, parent: &str) -> io::Result<()> {
    let Some(home) = std::env::var_os(HOME_ENV) else {
        return Ok(());
    };
    let day = PathBuf::from(home).join(SESSIONS).join(DAY);
    std::fs::create_dir_all(&day)?;
    let mut start = json!({"id": thread, "timestamp": BEGAN, "cwd": folder});
    if let (Some(base), Value::Object(start)) = (base, &mut start) {
        let bytes = base.metadata()?.len();
        let base = json!({"thread_id": parent, "end_ordinal_exclusive": 0,
            "end_byte_offset": bytes});
        start.insert("forked_from_id".to_owned(), json!(parent));
        start.insert("history_base".to_owned(), base);
    }
    let start = json!({"type": "session_meta", "ordinal": 0, "payload": start});
    append(day.join(rollout_name(thread)), &start)
}

/// The turns of a thread's rollout within its first `end` bytes, after those of its ancestors.
/// None at all when the database lacks one of them.
fn rollout_turns(thread: &str, end: Option<u64>) -> io::Result<Option<Vec<Value>>> {
    let kept = match rollout(SESSIONS, thread)? {
        Some(file) => Some(file),
        None => rollout(ARCHIVED, thread)?,
    };
    let (Some(file), Some(_)) = (kept, home_file(&thread_file(thread))?) else {
        return Ok(None);
    };
    let mut text = std::fs::read_to_string(file)?;
    if let Some(end) = end.and_then(|end| usize::try_from(end).ok()) {
        text.truncate(end);
    }
    let mut turns = Vec::new();
    for line in text.lines() {
        let line: Value = serde_json::from_str(line)?;
        let payload = line.get("payload").cloned().unwrap_or_default();
        match text_of(&line, "/type") {
            Some("session_meta") => {
                if let Some(parent) = text_of(&payload, "/history_base/thread_id") {
                    let end = payload.pointer("/history_base/end_byte_offset");
                    match rollout_turns(parent, end.and_then(Value::as_u64))? {
                        Some(earlier) => turns = earlier,
                        None => return Ok(None),
                    }
                }
            }
            Some("turn") => turns.push(payload),
            _ => {}
        }
    }
    Ok(Some(turns))
}

/// The turns of a thread, the first one first.
fn all_turns(thread: &str) -> io::Result<Vec<Value>> {
    let kept = home_file(&thread_file(thread))?;
    let written = kept.as_ref().and_then(|kept| kept.get("turns")?.as_array());
    match written {
        Some(turns) => Ok(turns.clone()),
        None => Ok(rollout_turns(thread, None)?.unwrap_or_default()),
    }
}

/// Moves the rollout of `thread` out of the lists or back.
fn move_rollout(thread: &str, from: &str, to: &str) -> io::Result<Result<Value, String>> {
    let (Some(file), Some(home)) = (rollout(from, thread)?, std::env::var_os(HOME_ENV)) else {
        return Ok(Err(format!("no rollout found for thread id {thread}")));
    };
    let folder = PathBuf::from(home).join(to);
    std::fs::create_dir_all(&folder)?;
    std::fs::rename(file, folder.join(rollout_name(thread)))?;
    Ok(Ok(json!({})))
}

/// Whether another Codex has `thread` open.
fn is_open_elsewhere(thread: Option<&str>) -> io::Result<bool> {
    let open = home_file(OPEN_FILE)?;
    let mut open = open.iter().filter_map(Value::as_array).flatten();
    Ok(open.any(|open| open.as_str() == thread))
}

fn thread_file(thread: &str) -> String {
    format!("{thread}.json")
}

/// Changes what `CODEX_HOME` keeps of `thread`.
fn change_kept(thread: &str, change: impl FnOnce(&mut Map<String, Value>)) -> io::Result<()> {
    let mut fields = match home_file(&thread_file(thread))? {
        Some(Value::Object(fields)) => fields,
        _ => Map::new(),
    };
    change(&mut fields);
    write_home_file(&thread_file(thread), &Value::Object(fields))
}

/// The page of the threads of `CODEX_HOME` that `params` asks for, the last changed first.
fn threads(params: &Value) -> io::Result<Value> {
    let mut threads = Vec::new();
    if let Some(home) = std::env::var_os(HOME_ENV) {
        for entry in std::fs::read_dir(home)? {
            let name = entry?.file_name().to_string_lossy().into_owned();
            let Some(id) = name.strip_suffix(".json") else {
                continue;
            };
            let listed = id.starts_with(THREAD_PREFIX)
                || id.len() == THREAD_ID_LENGTH && rollout(SESSIONS, id)?.is_some();
            if listed && let Some(kept) = home_file(&name)? {
                let updated = kept.get("updatedAt").and_then(Value::as_u64).unwrap_or(0);
                let thread = json!({
                    "id": id,
                    "name": kept.get("name"),
                    "preview": kept.get("preview").unwrap_or(&json!("")),
                    "cwd": kept.get("cwd").unwrap_or(&json!("")),
                    "updatedAt": updated,
                    "source": "vscode",
                    "turns": [],
                });
                threads.push((updated, id.to_owned(), thread));
            }
        }
    }
    threads.sort_by(|(left, left_id, _), (right, right_id, _)| {
        (right, right_id).cmp(&(left, left_id))
    });
    let threads: Vec<Value> = threads.into_iter().map(|(.., thread)| thread).collect();
    Ok(part(&threads, params))
}

/// The page of the turns of a thread that `params` asks for, the last one first.
fn turns(thread: &str, params: &Value) -> io::Result<Value> {
    let turns: Vec<Value> = all_turns(thread)?.into_iter().rev().collect();
    let mut page = part(&turns, params);
    let turns = page.get_mut("data").and_then(Value::as_array_mut);
    for item in turns
        .into_iter()
        .flatten()
        .filter_map(|turn| turn.get_mut("items")?.as_array_mut())
        .flatten()
    {
        // The file gives the length of a text too long to write in it.
        if let Some(bytes) = item.get("textBytes").and_then(Value::as_u64)
            && let Value::Object(item) = item
        {
            let text = "x".repeat(usize::try_from(bytes).unwrap_or(0));
            item.insert("text".to_owned(), Value::String(text));
        }
    }
    Ok(page)
}

/// The part of `all` from the cursor on, as long as the limit.
fn part(all: &[Value], params: &Value) -> Value {
    let cursor = text_of(params, "/cursor").and_then(|cursor| cursor.parse().ok());
    let start: usize = cursor.unwrap_or(0);
    let limit = params.get("limit").and_then(Value::as_u64).unwrap_or(25);
    let end = start.saturating_add(usize::try_from(limit).unwrap_or(usize::MAX));
    let shown: Vec<&Value> = all.iter().skip(start).take(end - start).collect();
    let next = (end < all.len()).then(|| end.to_string());
    json!({"data": shown, "nextCursor": next})
}

/// Replaces a file of `CODEX_HOME` at once, so that a kill or another reader never finds it empty.
fn write_home_file(name: &str, content: &Value) -> io::Result<()> {
    let Some(home) = std::env::var_os(HOME_ENV) else {
        return Ok(());
    };
    let home = PathBuf::from(home);
    let written = home.join(format!("{name}.{}", std::process::id()));
    std::fs::write(&written, content.to_string())?;
    std::fs::rename(written, home.join(name))
}

/// The page of the models at `cursor`, and the cursor of the next one.
fn models(cursor: Option<&str>) -> io::Result<Value> {
    while home_file(BUSY_FILE)?.is_some() {
        thread::sleep(POLL);
    }
    let pages = home_file(MODELS_FILE)?.unwrap_or_else(|| {
        json!([[{
            "id": DEFAULT_MODEL,
            "model": DEFAULT_MODEL,
            "displayName": "Fake Model",
            "description": "Answers with an echo",
            "hidden": false,
            "isDefault": true,
            "defaultReasoningEffort": "medium",
            "supportedReasoningEfforts": [
                {"reasoningEffort": "low", "description": "Faster"},
                {"reasoningEffort": "medium", "description": "Balanced"},
                {"reasoningEffort": "ultra", "description": "Deepest"},
            ],
        }]])
    });
    Ok(page(&pages, cursor))
}

/// The one of the pages at `cursor`, with the cursor of the next one.
fn page(pages: &Value, cursor: Option<&str>) -> Value {
    let index: usize = cursor.and_then(|cursor| cursor.parse().ok()).unwrap_or(0);
    let next = index + 1;
    let next = pages.get(next).map(|_| next.to_string());
    json!({"data": pages.get(index), "nextCursor": next})
}

fn text_of<'value>(value: &'value Value, pointer: &str) -> Option<&'value str> {
    value.pointer(pointer)?.as_str()
}

fn first_prompt(turns: &[Value]) -> Option<&str> {
    let items = turns
        .iter()
        .filter_map(|turn| turn.get("items")?.as_array())
        .flatten();
    let mut said = items.filter_map(|item| text_of(item, "/content/0/text"));
    said.next()
}

impl Fake {
    fn next_id(&mut self, kind: &str) -> String {
        self.last_id += 1;
        format!("{kind}-{}", self.last_id)
    }

    /// The id of a new thread, which no thread of any `CODEX_HOME` has.
    fn next_thread(&mut self) -> io::Result<String> {
        let mut home = DefaultHasher::new();
        std::env::var_os(HOME_ENV).hash(&mut home);
        let home = home.finish() >> 32;
        loop {
            self.last_id += 1;
            let id = format!("{home:08x}-0000-7000-8000-{:012}", self.last_id);
            if home_file(&thread_file(&id))?.is_none() {
                return Ok(id);
            }
        }
    }

    /// Keeps the thread in `CODEX_HOME`, from its first prompt on.
    fn keep(&self, prompt: Option<&str>) -> io::Result<()> {
        if prompt.is_some() && home_file(&thread_file(&self.thread))?.is_none() {
            start_rollout(&self.thread, &self.folder, None, "")?;
        }
        change_kept(&self.thread, |kept| {
            kept.insert("name".to_owned(), json!(self.name));
            kept.insert("updatedAt".to_owned(), json!(NOW_MS / 1000));
            // Codex tells the folder a thread began in, whatever the later ones.
            kept.entry("cwd").or_insert_with(|| json!(self.folder));
            if let Some(prompt) = prompt {
                kept.entry("preview").or_insert_with(|| json!(prompt));
            }
        })
    }

    /// Keeps the new thread as a fork of `parent`, which `CODEX_HOME` has at once. One that is
    /// ephemeral only puts its parent in the database.
    fn keep_fork(&self, parent: &str, params: &Value) -> io::Result<()> {
        if home_file(&thread_file(parent))?.is_none() {
            write_home_file(&thread_file(parent), &json!({}))?;
        }
        if params.get("ephemeral") == Some(&json!(true)) {
            return Ok(());
        }
        let turns = all_turns(parent)?;
        let base = rollout(SESSIONS, parent)?;
        start_rollout(&self.thread, &self.folder, base.as_deref(), parent)?;
        if Path::new(&self.folder).join(VANISH_FILE).exists() {
            std::fs::remove_dir_all(&self.folder)?;
        }
        write_home_file(&thread_file(&self.thread), &json!({}))?;
        self.keep(first_prompt(&turns))?;
        if base.is_none() {
            change_kept(&self.thread, |kept| {
                kept.insert("turns".to_owned(), Value::Array(turns));
            })?;
        }
        Ok(())
    }

    /// Writes the resume in the thread's rollout when it names a folder, and has the thread in the
    /// database from now on.
    fn keep_resumed(&self, params: &Value) -> io::Result<()> {
        let Some(rollout) = rollout(SESSIONS, &self.thread)? else {
            return Ok(());
        };
        let (mut began_in, mut roots) = (None, None);
        for line in std::fs::read_to_string(&rollout)?.lines() {
            let line: Value = serde_json::from_str(line)?;
            let of_line = |name: &str| line.get("payload")?.get(name).cloned();
            began_in = began_in.or_else(|| of_line("cwd"));
            roots = of_line(ROOTS).or(roots);
        }
        if let Some(folder) = params.get("cwd") {
            let roots = params.get(ROOTS_PARAM).cloned().or(roots);
            let roots = roots.unwrap_or_else(|| json!([folder]));
            append(
                rollout,
                &json!({"type": "turn_context", "payload": {"cwd": folder, ROOTS: roots}}),
            )?;
        }
        if home_file(&thread_file(&self.thread))?.is_none() {
            write_home_file(&thread_file(&self.thread), &json!({"cwd": began_in}))?;
            let turns = all_turns(&self.thread)?;
            self.keep(first_prompt(&turns))?;
        }
        Ok(())
    }

    fn receive(&mut self, out: &Output, message: &Value) -> io::Result<()> {
        let Some(method) = text_of(message, "/method") else {
            return self.answered(out, message);
        };
        let Some(id) = message.get("id") else {
            return Ok(());
        };
        let params = message.get("params").unwrap_or(&Value::Null);
        if method == "thread/start" {
            while let Some(opening) = home_file(OPENING_FILE)? {
                if opening == "exit" {
                    std::process::exit(1);
                }
                thread::sleep(POLL);
            }
        }
        let answer = if method != "initialize" && !self.initialized {
            Err("Not initialized".to_owned())
        } else {
            self.answer(out, method, params)?
        };
        if method == "thread/resume" && Path::new(&self.folder).join(HANG_FILE).exists() {
            return Ok(());
        }
        let line = match answer {
            Ok(result) => json!({"id": id, "result": result}),
            Err(message) => json!({"id": id, "error": {"code": REFUSED, "message": message}}),
        };
        write(out, &line)?;
        if line.get("result").is_some() {
            self.after(out, method, params)?;
        }
        Ok(())
    }

    /// The answer to a request, or why it is refused.
    fn answer(
        &mut self,
        out: &Output,
        method: &str,
        params: &Value,
    ) -> io::Result<Result<Value, String>> {
        let asked_thread = text_of(params, "/threadId");
        let result = match method {
            "initialize" => {
                if self.initialized {
                    return Ok(Err("Already initialized".to_owned()));
                }
                self.initialized = true;
                self.experimental =
                    params.pointer("/capabilities/experimentalApi") == Some(&json!(true));
                json!({
                    "userAgent": "fake/9.9.9 (test)",
                    "codexHome": std::env::var(HOME_ENV).unwrap_or_default(),
                    "platformFamily": std::env::consts::FAMILY,
                    "platformOs": std::env::consts::OS,
                })
            }
            "thread/resume" | "thread/fork"
                if rollout(ARCHIVED, asked_thread.unwrap_or_default())?.is_some() =>
            {
                let thread = asked_thread.unwrap_or_default();
                return Ok(Err(format!("session {thread} is archived")));
            }
            "thread/resume"
                if text_of(params, "/cwd")
                    .is_some_and(|folder| Path::new(folder).join(REFUSE_FILE).exists()) =>
            {
                return Ok(Err("the folder is refused".to_owned()));
            }
            "thread/resume"
                if params.get("cwd").is_none() && home_file(FOREIGN_FILE)?.is_some() =>
            {
                return Ok(Err("cannot restore workspace root on this host".to_owned()));
            }
            "thread/resume" if params.get(ROOTS_PARAM).is_some() && !self.experimental => {
                return Ok(Err(format!(
                    "{method}.{ROOTS_PARAM} requires experimentalApi capability"
                )));
            }
            "thread/resume" | "thread/fork" if !keeps(asked_thread.unwrap_or_default())? => {
                return Ok(Err("no rollout found for the thread".to_owned()));
            }
            "thread/resume" if is_open_elsewhere(asked_thread)? => {
                let thread = asked_thread.unwrap_or_default();
                return Ok(Err(format!("thread {thread} already has an active writer")));
            }
            "thread/start" if home_file(FULL_FILE)?.is_some() => {
                return Ok(Err("no room for a thread".to_owned()));
            }
            "thread/start" | "thread/resume" | "thread/fork" => {
                self.name = match asked_thread {
                    Some(thread) => home_file(&thread_file(thread))?
                        .and_then(|kept| text_of(&kept, "/name").map(str::to_owned)),
                    None => None,
                };
                self.thread = match asked_thread {
                    Some(thread) if method == "thread/resume" => thread.to_owned(),
                    _ => self.next_thread()?,
                };
                if let Some(folder) = text_of(params, "/cwd") {
                    folder.clone_into(&mut self.folder);
                }
                if let Some(model) = text_of(params, "/model") {
                    model.clone_into(&mut self.model);
                }
                match asked_thread {
                    Some(parent) if method == "thread/fork" => self.keep_fork(parent, params)?,
                    Some(_) => self.keep_resumed(params)?,
                    None => {}
                }
                json!({
                    "thread": self.thread_json(),
                    "model": self.model,
                    "modelProvider": "openai",
                    "reasoningEffort": "medium",
                    "approvalPolicy": "on-request",
                    "approvalsReviewer": "user",
                    "cwd": self.folder,
                    "sandbox": {"type": "workspaceWrite"},
                })
            }
            "turn/start" => {
                if self.turn.is_some() {
                    return Ok(Err("a turn already runs".to_owned()));
                }
                if let Some(model) = text_of(params, "/model") {
                    model.clone_into(&mut self.model);
                }
                let id = self.next_id("turn");
                self.turn = Some(Turn::new(id.clone()));
                json!({"turn": {"id": id, "items": [], "status": "inProgress"}})
            }
            "turn/steer" => match &self.turn {
                None => return Ok(Err("no active turn to steer".to_owned())),
                Some(turn) if text_of(params, "/expectedTurnId") != Some(&turn.id) => {
                    return Ok(Err("another turn runs".to_owned()));
                }
                Some(turn) => json!({"turnId": turn.id}),
            },
            "turn/interrupt" => {
                if self.turn.is_none() && !self.is_subagents(asked_thread) {
                    return Ok(Err("no active turn to interrupt".to_owned()));
                }
                json!({})
            }
            "thread/archive" => {
                return move_rollout(asked_thread.unwrap_or_default(), SESSIONS, ARCHIVED);
            }
            "thread/unarchive" => {
                let day = format!("{SESSIONS}/{DAY}");
                return move_rollout(asked_thread.unwrap_or_default(), ARCHIVED, &day);
            }
            "thread/name/set" | "thread/compact/start" => json!({}),
            "thread/unsubscribe" => json!({"status": "unsubscribed"}),
            "thread/list" => threads(params)?,
            "thread/turns/list" => turns(asked_thread.unwrap_or_default(), params)?,
            "model/list" => models(text_of(params, "/cursor"))?,
            "mcpServerStatus/list" => {
                let pages = home_file(MCP_SERVERS_FILE)?.unwrap_or_else(|| json!([[]]));
                page(&pages, text_of(params, "/cursor"))
            }
            "config/mcpServer/reload" => json!({}),
            "skills/list" => {
                let skills = home_file(SKILLS_FILE)?.unwrap_or_else(|| json!([]));
                let folder = params.pointer("/cwds/0");
                json!({"data": [{"cwd": folder, "skills": skills, "errors": []}]})
            }
            "config/read" => {
                let config = home_file(CONFIG_FILE)?.unwrap_or_else(|| json!({}));
                json!({"config": config, "origins": {}})
            }
            "account/read" => {
                json!({"account": home_file(ACCOUNT_FILE)?, "requiresOpenaiAuth": true})
            }
            "account/rateLimits/read" => match home_file(RATE_LIMITS_FILE)? {
                Some(limits) => json!({"rateLimits": limits}),
                None => return Ok(Err("authentication required to read rate limits".to_owned())),
            },
            "account/login/start" => {
                wait_for_login(Arc::clone(out));
                json!({
                    "type": "chatgptDeviceCode",
                    "loginId": LOGIN_ID,
                    "verificationUrl": "https://example.com/device",
                    "userCode": "ABCD-1234",
                })
            }
            _ => return Ok(Err(format!("unknown method {method}"))),
        };
        Ok(Ok(result))
    }

    /// What follows an answer that is no refusal.
    fn after(&mut self, out: &Output, method: &str, params: &Value) -> io::Result<()> {
        match method {
            "thread/start" | "thread/fork" => notify(
                out,
                "thread/started",
                &json!({"thread": self.thread_json()}),
            ),
            "thread/name/set" => {
                self.name = text_of(params, "/name").map(str::to_owned);
                if keeps(&self.thread)? {
                    self.keep(None)?;
                }
                let named = json!({"threadId": self.thread, "threadName": self.name});
                notify(out, "thread/name/updated", &named)
            }
            "config/mcpServer/reload" => self.start_servers(out),
            "thread/compact/start" => {
                let id = self.next_id("turn");
                self.turn = Some(Turn::new(id));
                self.turn_event(out, "turn/started", "inProgress", &Value::Null)?;
                let item = json!({"type": "contextCompaction", "id": self.next_id("item")});
                self.whole_item(out, &item)?;
                self.end_turn(out, "completed", &Value::Null)
            }
            "turn/start" => {
                self.keep(text_of(params, "/input/0/text"))?;
                self.turn_event(out, "turn/started", "inProgress", &Value::Null)?;
                let prompt = self.prompt(out, params)?;
                self.run_script(out, &prompt)
            }
            "turn/steer" => self.prompt(out, params).map(drop),
            "turn/interrupt" if self.is_subagents(text_of(params, "/threadId")) => {
                self.as_subagent(|fake| fake.end_turn(out, "interrupted", &Value::Null))
            }
            "turn/interrupt" => self.end_turn(out, "interrupted", &Value::Null),
            _ => Ok(()),
        }
    }

    /// Starts the MCP servers that failed, which then connect.
    fn start_servers(&self, out: &Output) -> io::Result<()> {
        let Some(mut pages) = home_file(MCP_SERVERS_FILE)? else {
            return Ok(());
        };
        let mut started = Vec::new();
        let servers = pages.as_array_mut().into_iter().flatten();
        for server in servers.filter_map(Value::as_array_mut).flatten() {
            if text_of(server, "/runtimeStatus") == Some("failed")
                && let Value::Object(fields) = server
            {
                fields.insert("runtimeStatus".to_owned(), json!("connected"));
                fields.remove("toolsError");
                started.extend(fields.get("name").cloned());
            }
        }
        let tell = |name: &Value, status: &str| {
            let params = json!({"threadId": self.thread, "name": name, "status": status});
            notify(out, "mcpServer/startupStatus/updated", &params)
        };
        for name in &started {
            tell(name, "starting")?;
        }
        write_home_file(MCP_SERVERS_FILE, &pages)?;
        for name in &started {
            tell(name, "ready")?;
        }
        Ok(())
    }

    /// Repeats the prompt as an item, and returns its text.
    fn prompt(&mut self, out: &Output, params: &Value) -> io::Result<String> {
        let content = params.get("input").cloned().unwrap_or(json!([]));
        let text = text_of(&content, "/0/text").unwrap_or_default().to_owned();
        let item = json!({
            "type": "userMessage",
            "id": self.next_id("item"),
            "clientId": params.get("clientUserMessageId"),
            "content": content,
        });
        self.whole_item(out, &item)?;
        Ok(text)
    }

    fn run_script(&mut self, out: &Output, prompt: &str) -> io::Result<()> {
        let (word, rest) = prompt.split_once(' ').unwrap_or((prompt, ""));
        match word {
            "approve" => {
                let item = json!({
                    "type": "commandExecution",
                    "id": self.next_id("item"),
                    "command": "rm -rf target",
                    "commandActions": [{"type": "unknown", "command": "rm -rf target"}],
                    "cwd": self.folder,
                    "status": "inProgress",
                });
                self.item_event(out, "item/started", &item)?;
                let asked = json!({
                    "command": "rm -rf target",
                    "cwd": self.folder,
                    "reason": "It deletes files",
                });
                self.ask(out, "item/commandExecution/requestApproval", item, asked)
            }
            "change" => {
                let path = PathBuf::from(&self.folder).join(rest);
                let item = json!({
                    "type": "fileChange",
                    "id": self.next_id("item"),
                    "changes": [{"path": path, "kind": {"type": "add"}, "diff": "Done\n"}],
                    "status": "inProgress",
                });
                self.item_event(out, "item/started", &item)?;
                self.ask(out, "item/fileChange/requestApproval", item, json!({}))
            }
            "question" => {
                let item = json!({"id": self.next_id("item")});
                let asked = json!({
                    "isBlocking": true,
                    "questions": [{
                        "id": "database",
                        "header": "Database",
                        "question": "Which database?",
                        "options": [
                            {"label": "SQLite", "description": "In memory"},
                            {"label": "Postgres", "description": "Like production"},
                        ],
                    }],
                });
                self.ask(out, "item/tool/requestUserInput", item, asked)
            }
            "secret" => {
                let item = json!({"id": self.next_id("item")});
                let asked = json!({
                    "isBlocking": true,
                    "questions": [{
                        "id": "database",
                        "header": "Password",
                        "question": "The password of the database?",
                        "isSecret": true,
                    }],
                });
                self.ask(out, "item/tool/requestUserInput", item, asked)
            }
            "tool" => {
                let item = json!({
                    "type": "mcpToolCall",
                    "id": self.next_id("item"),
                    "server": "tracker",
                    "tool": "list_issues",
                    "arguments": {"open": true},
                    "status": "inProgress",
                });
                self.item_event(out, "item/started", &item)?;
                let asked = json!({
                    "serverName": "tracker",
                    "mode": "form",
                    "message": "Allow the tracker MCP server to run tool \"list_issues\"?",
                    "requestedSchema": {"type": "object", "properties": {}},
                    "_meta": {
                        "codex_approval_kind": "mcp_tool_call",
                        "tool_name": "list_issues",
                        "tool_params": {"open": true},
                    },
                });
                self.ask(out, "mcpServer/elicitation/request", item, asked)
            }
            "subagent" => {
                self.run_subagent(out, rest)?;
                self.say(out, "Subagent done.")
            }
            "delegate" | "leave" => {
                let child = self.next_id("thread");
                let call = |status: &str, receivers: &[&str]| {
                    json!({"type": "collabAgentToolCall", "id": "spawn", "tool": "spawnAgent",
                        "status": status, "senderThreadId": self.thread,
                        "receiverThreadIds": receivers, "agentsStates": {}, "prompt": rest})
                };
                let [started, spawned] = [call("inProgress", &[]), call("completed", &[&child])];
                self.item_event(out, "item/started", &started)?;
                self.item_event(out, "item/completed", &spawned)?;
                let turn = Turn::new(self.next_id("turn"));
                self.subagent = Some((child, turn));
                self.as_subagent(|fake| {
                    fake.turn_event(out, "turn/started", "inProgress", &Value::Null)?;
                    let script = if word == "delegate" {
                        "approve"
                    } else {
                        "slow"
                    };
                    fake.run_script(out, script)
                })?;
                self.say(out, "Started.")
            }
            "unknown" => {
                let item = json!({"id": self.next_id("item")});
                let asked = json!({"callId": "call-1", "tool": "open_page", "arguments": {}});
                self.ask(out, "item/tool/call", item, asked)
            }
            "slow" => Ok(()),
            "nologin" if !self.signed_in => {
                let error = json!({
                    "message": "You are not signed in",
                    "codexErrorInfo": "unauthorized",
                });
                self.end_turn(out, "failed", &error)
            }
            "plan" => {
                let plan = json!([
                    {"step": "Read the code", "status": "completed"},
                    {"step": "Fix it", "status": "inProgress"},
                ]);
                let params =
                    json!({"threadId": self.thread, "turnId": self.turn_id(), "plan": plan});
                notify(out, "turn/plan/updated", &params)?;
                self.say(out, "Planned.")
            }
            "servers" => {
                self.start_servers(out)?;
                self.say(out, "Started them.")
            }
            "skills" => {
                notify(out, "skills/changed", &json!({}))?;
                self.say(out, "Changed them.")
            }
            "garbage" => {
                write_line(out, "codex: this is no JSON")?;
                notify(out, "fake/unheardOf", &json!({}))?;
                self.say(out, "After the garbage.")
            }
            _ => self.say(out, &format!("Echo: {prompt}")),
        }
    }

    /// Starts a subagent and waits for it. Its thread is told by the call that starts it alone:
    /// Codex sends no `thread/started` for it.
    fn run_subagent(&mut self, out: &Output, task: &str) -> io::Result<()> {
        let child = self.next_id("thread");
        let call = |id: String, tool: &str, status: &str, receivers: &[&str]| {
            json!({
                "type": "collabAgentToolCall",
                "id": id,
                "tool": tool,
                "status": status,
                "senderThreadId": self.thread,
                "receiverThreadIds": receivers,
                "agentsStates": {},
                "prompt": (tool == "spawnAgent").then_some(task),
            })
        };
        let [spawn_id, wait_id] = ["spawn", "wait"].map(|kind| format!("{kind}-{child}"));
        let spawn = call(spawn_id.clone(), "spawnAgent", "inProgress", &[]);
        let spawned = call(spawn_id, "spawnAgent", "completed", &[&child]);
        let wait = call(wait_id.clone(), "wait", "inProgress", &[&child]);
        let waited = call(wait_id, "wait", "completed", &[&child]);

        self.item_event(out, "item/started", &spawn)?;
        self.item_event(out, "item/completed", &spawned)?;
        self.item_event(out, "item/started", &wait)?;
        let own = (std::mem::replace(&mut self.thread, child), self.turn.take());
        self.turn = Some(Turn::new(self.next_id("turn")));
        self.turn_event(out, "turn/started", "inProgress", &Value::Null)?;
        self.prompt(out, &json!({"input": [{"type": "text", "text": task}]}))?;
        self.say(out, &format!("Did: {task}"))?;
        (self.thread, self.turn) = own;
        self.item_event(out, "item/completed", &waited)
    }

    /// Whether `thread` is the one of the subagent that waits.
    fn is_subagents(&self, thread: Option<&str>) -> bool {
        let subagents = self.subagent.as_ref().map(|(thread, _)| thread.as_str());
        subagents.is_some() && subagents == thread
    }

    /// Runs `act` in the thread and the turn of the subagent that waits, if any.
    fn as_subagent(&mut self, act: impl FnOnce(&mut Self) -> io::Result<()>) -> io::Result<()> {
        let Some((thread, turn)) = self.subagent.take() else {
            return Ok(());
        };
        let own = (
            std::mem::replace(&mut self.thread, thread),
            self.turn.replace(turn),
        );
        act(self)?;
        let thread = std::mem::replace(&mut self.thread, own.0);
        let turn = std::mem::replace(&mut self.turn, own.1);
        self.subagent = turn.map(|turn| (thread, turn));
        Ok(())
    }

    /// Sends a request about `item`, whose answer the turn waits for.
    fn ask(
        &mut self,
        out: &Output,
        method: &str,
        item: Value,
        mut params: Value,
    ) -> io::Result<()> {
        self.last_id += 1;
        let request = i64::from(self.last_id);
        if let Value::Object(fields) = &mut params {
            fields.insert("threadId".to_owned(), json!(self.thread));
            fields.insert("turnId".to_owned(), json!(self.turn_id()));
            if method != "item/tool/call" && method != "mcpServer/elicitation/request" {
                fields.insert("itemId".to_owned(), json!(item.get("id")));
            }
            if method.ends_with("requestApproval") {
                fields.insert("startedAtMs".to_owned(), json!(NOW_MS));
            }
        }
        if let Some(turn) = &mut self.turn {
            turn.waiting = Waiting::Answer { request, item };
        }
        write(
            out,
            &json!({"id": request, "method": method, "params": params}),
        )
    }

    /// The client answered a request.
    fn answered(&mut self, out: &Output, message: &Value) -> io::Result<()> {
        let id = message.get("id").and_then(Value::as_i64);
        let is_subagents = |(_, turn): &(String, Turn)| matches!(turn.waiting, Waiting::Answer { request, .. } if Some(request) == id);
        if self.subagent.as_ref().is_some_and(is_subagents) {
            return self.as_subagent(|fake| fake.answered(out, message));
        }
        let Some(Turn {
            waiting: Waiting::Answer { request, item },
            ..
        }) = &mut self.turn
        else {
            return Ok(());
        };
        if id != Some(*request) {
            return Ok(());
        }
        let mut item = std::mem::take(item);
        self.resolved(out, id)?;

        let decision =
            text_of(message, "/result/decision").or_else(|| text_of(message, "/result/action"));
        if decision == Some("cancel") {
            return self.end_turn(out, "interrupted", &Value::Null);
        }
        let said = if let Some(decision) = decision {
            let done = decision == "accept";
            if let Value::Object(fields) = &mut item {
                let status = match (done, fields.get("type").and_then(Value::as_str)) {
                    (true, _) => "completed",
                    // An MCP call has no word for a denial.
                    (false, Some("mcpToolCall")) => "failed",
                    (false, _) => "declined",
                };
                fields.insert("status".to_owned(), json!(status));
            }
            self.item_event(out, "item/completed", &item)?;
            if done { "Allowed." } else { "Denied." }.to_owned()
        } else if let Some(answers) = message.pointer("/result/answers/database/answers") {
            format!("Answered: {answers}")
        } else if let Some(error) = text_of(message, "/error/message") {
            format!("Refused: {error}")
        } else {
            format!("Cannot read the answer {message}")
        };
        self.say(out, &said)
    }

    fn resolved(&self, out: &Output, request: Option<i64>) -> io::Result<()> {
        let params = json!({"threadId": self.thread, "requestId": request});
        notify(out, "serverRequest/resolved", &params)
    }

    /// Answers with `text` and ends the turn.
    fn say(&mut self, out: &Output, text: &str) -> io::Result<()> {
        let item = json!({"type": "agentMessage", "id": self.next_id("item"), "text": text});
        self.whole_item(out, &item)?;
        let count = json!({
            "inputTokens": 900,
            "cachedInputTokens": 600,
            "outputTokens": 100,
            "reasoningOutputTokens": 20,
            "totalTokens": 1000,
        });
        let usage = json!({"last": count, "total": count, "modelContextWindow": 10_000});
        let params =
            json!({"threadId": self.thread, "turnId": self.turn_id(), "tokenUsage": usage});
        notify(out, "thread/tokenUsage/updated", &params)?;
        self.end_turn(out, "completed", &Value::Null)
    }

    /// Ends the turn, and first withdraws the request it waits on, as Codex does.
    fn end_turn(&mut self, out: &Output, status: &str, error: &Value) -> io::Result<()> {
        if let Some(Turn {
            waiting: Waiting::Answer { request, item },
            ..
        }) = &self.turn
            && !item.is_null()
        {
            self.resolved(out, Some(*request))?;
        }
        // A client can fork the thread as soon as it hears of the end.
        self.keep_turn(status, error)?;
        self.turn_event(out, "turn/completed", status, error)?;
        self.turn = None;
        Ok(())
    }

    /// Adds the turn to the thread that `CODEX_HOME` keeps.
    fn keep_turn(&self, status: &str, error: &Value) -> io::Result<()> {
        let Some(turn) = &self.turn else {
            return Ok(());
        };
        // No list of Codex's has the thread of a subagent.
        if home_file(&thread_file(&self.thread))?.is_none() {
            return Ok(());
        }
        let turn = json!({
            "id": turn.id,
            "status": status,
            "error": error,
            "items": turn.items,
            "startedAt": NOW_MS / 1000,
            "completedAt": NOW_MS / 1000,
            "durationMs": 0,
        });
        let written_by_a_test =
            home_file(&thread_file(&self.thread))?.is_some_and(|kept| kept.get("turns").is_some());
        if !written_by_a_test && let Some(rollout) = rollout(SESSIONS, &self.thread)? {
            return append(rollout, &json!({"type": "turn", "payload": turn}));
        }
        change_kept(&self.thread, |kept| {
            if let Value::Array(turns) = kept.entry("turns").or_insert_with(|| json!([])) {
                turns.push(turn);
            }
        })
    }

    fn turn_event(
        &self,
        out: &Output,
        method: &str,
        status: &str,
        error: &Value,
    ) -> io::Result<()> {
        let turn = json!({"id": self.turn_id(), "items": [], "status": status, "error": error});
        notify(out, method, &json!({"threadId": self.thread, "turn": turn}))
    }

    /// An item that starts and ends at once.
    fn whole_item(&mut self, out: &Output, item: &Value) -> io::Result<()> {
        self.item_event(out, "item/started", item)?;
        self.item_event(out, "item/completed", item)
    }

    fn item_event(&mut self, out: &Output, method: &str, item: &Value) -> io::Result<()> {
        if method == "item/completed"
            && let (Some(turn), Value::Object(fields)) = (&mut self.turn, item)
        {
            let mut fields = fields.clone();
            fields.insert("completedAtMs".to_owned(), json!(NOW_MS));
            turn.items.push(Value::Object(fields));
        }
        let time = if method == "item/started" {
            "startedAtMs"
        } else {
            "completedAtMs"
        };
        let params = json!({
            "threadId": self.thread,
            "turnId": self.turn_id(),
            time: NOW_MS,
            "item": item,
        });
        notify(out, method, &params)
    }

    fn turn_id(&self) -> &str {
        self.turn.as_ref().map_or("", |turn| &turn.id)
    }

    fn thread_json(&self) -> Value {
        json!({
            "id": self.thread,
            "name": self.name,
            "sessionId": self.thread,
            "cliVersion": "9.9.9",
            "createdAt": NOW_MS / 1000,
            "updatedAt": NOW_MS / 1000,
            "cwd": self.folder,
            "ephemeral": false,
            "modelProvider": "openai",
            "preview": "",
            "projectId": null,
            "source": "appServer",
            "status": {"type": "idle"},
            "turns": [],
        })
    }
}

/// Tells the end of the sign-in once the account's file exists. The thread ends with the process.
fn wait_for_login(out: Output) {
    thread::spawn(move || {
        while !matches!(home_file(ACCOUNT_FILE), Ok(Some(_))) {
            if matches!(home_file(REFUSED_FILE), Ok(Some(_))) {
                let refused =
                    json!({"loginId": LOGIN_ID, "success": false, "error": "The code expired"});
                return notify(&out, "account/login/completed", &refused);
            }
            thread::sleep(POLL);
        }
        let done = json!({"loginId": LOGIN_ID, "success": true, "error": null});
        notify(&out, "account/login/completed", &done)?;
        let changed = json!({"authMode": "chatgpt", "planType": "plus"});
        notify(&out, "account/updated", &changed)
    });
}
