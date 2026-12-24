//! Past Claude sessions on this machine, for `sessions.list` and `sessions.resume`.
//!
//! Claude Code writes each session to `<claude folder>/projects/<project>/<session id>.jsonl`.
//! A session's title, folder and first prompt come from the head and the tail of its file, as
//! the Python Agent SDK reads them; the number of prompts needs the whole file.
//!
//! A session's transcript comes from the same lines as on `claude`'s stdout, through
//! [`PastTranscript`]. The file holds other lines too (titles, file history snapshots, API
//! requests): they read as lines of an unknown type, which show nothing.

use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::fs::File;
use std::io;
use std::io::{BufRead, BufReader, Read, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Duration;

use claude_protocol::{
    MessageOrigin, OutputLine, PermissionMode as ClaudePermissionMode, TypedCommand,
};
use cockpit_protocol::{
    CostUsd, MAX_FIRST_PROMPT_CHARS, MAX_LINE_BYTES, MAX_TITLE_CHARS, PastSession, PermissionMode,
    ProfileId, SessionCount, SessionCursor, SessionId, Timestamp, TranscriptItem,
};
use serde::Deserialize;
use serde_json::Value;
use strum::{IntoStaticStr, VariantArray};

use crate::harness::claude::{PastTranscript, words};
use crate::read_file;
use crate::store::PastFile;

pub(crate) const PROJECTS_FOLDER: &str = "projects";
const SESSION_EXTENSION: &str = "jsonl";
/// What Claude Code writes in a project's name for each character of its path that is not an
/// ASCII letter or digit.
const PROJECT_NAME_FILL: char = '-';
/// The longest project folder name Claude Code writes as it is.
const MAX_PROJECT_NAME_CHARS: usize = 200;
/// The bytes read from each end of a file for its title and folder.
const CHUNK_BYTES: u64 = 64 * 1024;
/// The most sessions a list holds: `sessions.list` of all profiles, or a page of `sessions.older`.
pub(crate) const MAX_SESSIONS: usize = 100;
/// How long listing or finding the sessions may take: each reads the start of many transcripts.
pub(crate) const READ_TIME: Duration = Duration::from_secs(30);

/// The keys of Claude Code's session lines that matter here.
pub(crate) const TYPE_KEY: &str = "type";
const USER_TYPE: &str = "user";
/// How a user line names its type, as Claude Code writes its JSON, without spaces.
pub(crate) const USER_LINE_MARK: &str = "\"type\":\"user\"";
pub(crate) const MESSAGE_KEY: &str = "message";
pub(crate) const CONTENT_KEY: &str = "content";
pub(crate) const TEXT_KEY: &str = "text";
pub(crate) const TEXT_TYPE: &str = "text";
const CWD_KEY: &str = "cwd";
pub(crate) const SIDECHAIN_KEY: &str = "isSidechain";
const META_KEY: &str = "isMeta";
const COMPACT_SUMMARY_KEY: &str = "isCompactSummary";
const ORIGIN_KEY: &str = "origin";
const COST_STATE_TYPE: &str = "cost-state";
const TOTAL_COST_KEY: &str = "totalCostUSD";
const PERMISSION_MODE_KEY: &str = "permissionMode";
const TIMESTAMP_KEY: &str = "timestamp";
pub(crate) const TOOL_RESULT_MARK: &str = "\"tool_result\"";
const NEWLINE: u8 = b'\n';

/// The keys of the titles, in the order they win: one the user set, then one Claude wrote, then
/// the last prompt and the summary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "camelCase")]
enum TitleKey {
    CustomTitle,
    AiTitle,
    LastPrompt,
    Summary,
}

/// A profile's Claude Code folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProfileFolder {
    pub(crate) profile: ProfileId,
    pub(crate) folder: PathBuf,
}

/// A session file found in a profile's folder.
pub(crate) struct SessionFile {
    pub(crate) modified: Timestamp,
    pub(crate) id: SessionId,
    pub(crate) path: PathBuf,
    pub(crate) profile: ProfileId,
}

impl SessionFile {
    /// The order of every list: newest first, then by id from last to first, as [`SessionCursor`]
    /// says.
    fn order(&self) -> Reverse<(Timestamp, &SessionId)> {
        Reverse((self.modified, &self.id))
    }

    fn is_after(&self, cursor: &SessionCursor) -> bool {
        (self.modified, &self.id) < (cursor.last_activity, &cursor.id)
    }
}

/// What `sessions.list` answers.
pub(crate) struct Listing {
    /// The newest sessions of all the profiles, newest first.
    pub(crate) sessions: Vec<PastSession>,
    /// Each profile's count of sessions, in the order of the profiles given.
    pub(crate) totals: Vec<SessionCount>,
}

/// The newest sessions of all the profiles, newest first, and each profile's count.
pub(crate) fn list(profiles: &[ProfileFolder]) -> Listing {
    let mut files: Vec<SessionFile> = Vec::new();
    let mut totals = Vec::with_capacity(profiles.len());
    for profile in profiles {
        let own = session_files(profile);
        totals.push(SessionCount {
            profile: profile.profile,
            sessions: count(own.len()),
        });
        files.extend(own);
    }
    files.sort_by(|left, right| left.order().cmp(&right.order()));
    Listing {
        sessions: read_sessions(files),
        totals,
    }
}

/// What `sessions.older` answers.
pub(crate) struct Page {
    /// The profile's sessions after the cursor, newest first.
    pub(crate) sessions: Vec<PastSession>,
    /// The profile's count of sessions.
    pub(crate) total: u32,
}

/// The profile's sessions after `cursor`, or from its newest without one, newest first, and its
/// count of sessions.
pub(crate) fn older(profile: &ProfileFolder, cursor: Option<&SessionCursor>) -> Page {
    let files = session_files(profile);
    let total = count(files.len());
    let after = files
        .into_iter()
        .filter(|file| cursor.is_none_or(|cursor| file.is_after(cursor)));
    Page {
        sessions: read_sessions(after),
        total,
    }
}

/// The session `id` of each profile that has it. An id that is not a UUID names no file.
pub(crate) fn lookup(profiles: &[ProfileFolder], id: &SessionId) -> Vec<PastSession> {
    // Claude Code names its files in lower case.
    let id = SessionId::new(id.as_str().to_ascii_lowercase());
    profiles
        .iter()
        .filter_map(|profile| {
            let path = find_file(&profile.folder, &id)?;
            read_session(&path, profile.profile)
        })
        .collect()
}

/// The first [`MAX_SESSIONS`] of `files` that read as sessions.
fn read_sessions(files: impl IntoIterator<Item = SessionFile>) -> Vec<PastSession> {
    files
        .into_iter()
        .filter_map(|file| read_session(&file.path, file.profile))
        .take(MAX_SESSIONS)
        .collect()
}

fn count(files: usize) -> u32 {
    u32::try_from(files).unwrap_or(u32::MAX)
}

/// The session files of the profile's folder, newest first. A session copied to another folder's
/// project, by a fork or a move, counts once: its newest file.
pub(crate) fn session_files(profile: &ProfileFolder) -> Vec<SessionFile> {
    let mut files = Vec::new();
    let projects = profile.folder.join(PROJECTS_FOLDER);
    let Ok(project_folders) = std::fs::read_dir(&projects) else {
        return files;
    };
    for project in project_folders.flatten() {
        let Ok(entries) = std::fs::read_dir(project.path()) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(id) = session_id(&path) else {
                continue;
            };
            let modified = entry
                .metadata()
                .and_then(|metadata| metadata.modified())
                .ok()
                .and_then(Timestamp::from_system_time);
            if let Some(modified) = modified {
                files.push(SessionFile {
                    modified,
                    id: SessionId::new(id),
                    path,
                    profile: profile.profile,
                });
            }
        }
    }
    files.sort_by(|left, right| left.order().cmp(&right.order()));
    let mut seen: BTreeSet<SessionId> = BTreeSet::new();
    files.retain(|file| seen.insert(file.id.clone()));
    files
}

/// A session `sessions.resume` takes over, and its transcript so far.
pub(crate) struct FoundSession {
    pub(crate) session: PastSession,
    pub(crate) past: SessionPast,
}

/// The transcript of a session file's first `file.bytes`, or none for a session its program keeps.
pub(crate) struct SessionPast {
    pub(crate) items: Vec<TranscriptItem>,
    /// `None` when the program keeps the session: it repeats the transcript to the agent.
    pub(crate) file: Option<PastFile>,
    /// The permission mode of the last user line that records one: the mode of the last prompt.
    pub(crate) mode: Option<PermissionMode>,
    /// When that line was written.
    pub(crate) last_prompt_at: Option<Timestamp>,
}

impl SessionPast {
    pub(crate) fn kept_by_program() -> Self {
        Self {
            items: Vec::new(),
            file: None,
            mode: None,
            last_prompt_at: None,
        }
    }
}

/// The session with this id, in any project of the profile's folder, and the transcript of its
/// whole lines.
pub(crate) fn find(profile: &ProfileFolder, id: &SessionId) -> Option<FoundSession> {
    let path = find_file(&profile.folder, id)?;
    let session = read_session(&path, profile.profile)?;
    let past = read_past(&path, &session.folder, id, None);
    Some(FoundSession { session, past })
}

/// The transcript of the part of a session file an agent shows, read again by a restarted
/// daemon. It has no items when the file is gone.
pub(crate) fn past_items(
    claude_folder: &Path,
    folder: &Path,
    file: &PastFile,
) -> Vec<TranscriptItem> {
    let Some(path) = find_file(claude_folder, &file.session) else {
        return Vec::new();
    };
    read_past(&path, folder, &file.session, Some(file.bytes)).items
}

/// The transcript of the session `id` in the file `path`, which an agent in `folder` takes over.
pub(crate) fn past_of(path: &Path, folder: &Path, id: &SessionId) -> SessionPast {
    read_past(path, folder, id, None)
}

/// The transcript of the file's whole lines, within its first `limit` bytes when given. It has no
/// items when the file cannot be opened.
fn read_past(path: &Path, folder: &Path, id: &SessionId, limit: Option<u64>) -> SessionPast {
    match read_file::open_to_read(path) {
        Ok(file) => past_within(file, limit, folder, id),
        Err(_) => past_within(io::empty(), limit, folder, id),
    }
}

/// The transcript of `file`'s whole lines, within its first `limit` bytes when given. A line that
/// does not read, or is longer than [`MAX_LINE_BYTES`], is skipped, and a read error ends the
/// transcript there.
fn past_within(file: impl Read, limit: Option<u64>, folder: &Path, id: &SessionId) -> SessionPast {
    // The agent's own lines follow the limit: they are never read.
    let mut reader = BufReader::new(file.take(limit.unwrap_or(u64::MAX)));
    let mut transcript = PastTranscript::new(folder.to_owned());
    let mut bytes: u64 = 0;
    let mut mode: Option<PermissionMode> = None;
    let mut last_prompt_at: Option<Timestamp> = None;
    let mut line = Vec::new();
    loop {
        match next_line(&mut reader, &mut line, MAX_LINE_BYTES) {
            Ok(Some(SessionLine::Whole { bytes: read })) => {
                bytes = bytes.saturating_add(read);
                let Ok(value) = serde_json::from_slice::<Value>(&line) else {
                    continue;
                };
                // A subagent's lines are not the session's: they neither show nor set its mode.
                if value.get(SIDECHAIN_KEY) == Some(&Value::Bool(true)) {
                    continue;
                }
                if let Some(word) = user_line_mode(&value) {
                    mode = Some(mode_named(word));
                    last_prompt_at = written_at(&value);
                }
                if let Some(shown) = past_line(value) {
                    transcript.add(shown);
                }
            }
            Ok(Some(SessionLine::TooLong { bytes: read })) => bytes = bytes.saturating_add(read),
            // A line without its newline is still being written.
            Ok(Some(SessionLine::Unfinished) | None) | Err(_) => break,
        }
    }
    SessionPast {
        items: transcript.into_items(),
        file: Some(PastFile {
            session: id.clone(),
            bytes,
        }),
        mode,
        last_prompt_at,
    }
}

/// The permission mode a user line records: the one in force when the user sent it. Claude Code
/// also writes a `permission-mode` line, which a `claude -p` run copies again at its exit without
/// updating it, so only user lines count.
fn user_line_mode(line: &Value) -> Option<&Value> {
    if line.get(TYPE_KEY).and_then(Value::as_str) != Some(USER_TYPE) {
        return None;
    }
    line.get(PERMISSION_MODE_KEY)
}

/// The mode `word` names. A name this version does not know gives the default mode: an earlier
/// line's mode, or the settings' default mode, may let more through.
fn mode_named(word: &Value) -> PermissionMode {
    word.as_str()
        .and_then(|word| word.parse::<ClaudePermissionMode>().ok())
        .map_or(PermissionMode::Default, words::mode_to_cockpit)
}

/// When Claude Code wrote the line, from its `timestamp`.
fn written_at(line: &Value) -> Option<Timestamp> {
    let text = line.get(TIMESTAMP_KEY)?.as_str()?;
    claude_protocol::line_time_millis(text).map(Timestamp::from_unix_millis)
}

/// A session file's line, as the transcript shows it. A subagent's lines never reach it: the file
/// does not tie them to the call that started the subagent.
///
/// A user line marked as meta, or as the summary after a compaction, is what `claude`'s stdout
/// marks synthetic: context Claude Code adds. The transcript shows it only where a skill's
/// instructions or a summary is due, or when another source than the user wrote it.
fn past_line(value: Value) -> Option<OutputLine> {
    let flag = |key| value.get(key) == Some(&Value::Bool(true));
    let synthetic = flag(META_KEY) || flag(COMPACT_SUMMARY_KEY);
    let mut line = OutputLine::try_from(value).ok()?;
    if synthetic && let OutputLine::User(message) = &mut line {
        message.is_synthetic = true;
    }
    Some(line)
}

/// The total cost Claude Code restores when it resumes the session: the one its last `cost-state`
/// line records, or 0 without one. `None` when the file cannot be found or read.
///
/// Claude Code writes a `cost-state` line when its process exits. A process killed before that
/// writes none, so the next `--resume` restores the last line's cost.
pub(crate) fn restored_cost(claude_folder: &Path, id: &SessionId) -> Option<CostUsd> {
    let file = read_file::open_to_read(&find_file(claude_folder, id)?).ok()?;
    let mut reader = BufReader::new(file);
    let mut cost = 0.0;
    let mut line = Vec::new();
    loop {
        match next_line(&mut reader, &mut line, MAX_LINE_BYTES) {
            Ok(Some(SessionLine::Whole { .. } | SessionLine::Unfinished)) => {}
            Ok(Some(SessionLine::TooLong { .. })) => continue,
            Ok(None) => return Some(CostUsd::new(cost)),
            Err(_) => return None,
        }
        let text = String::from_utf8_lossy(&line);
        if !text.contains(COST_STATE_TYPE) {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        if value.get(TYPE_KEY).and_then(Value::as_str) == Some(COST_STATE_TYPE)
            && let Some(total) = value.get(TOTAL_COST_KEY).and_then(Value::as_f64)
        {
            cost = total;
        }
    }
}

/// How [`next_line`] found a line of a session file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SessionLine {
    /// A line, with its newline, is in the buffer.
    Whole { bytes: u64 },
    /// The file ends before the line's newline, as when Claude Code is still writing it. The line
    /// is in the buffer when it is not too long.
    Unfinished,
    /// A line longer than the maximum was skipped, as `claude`'s output skips one: the buffer is
    /// empty.
    TooLong { bytes: u64 },
}

/// Reads the next line of a session file into `line`, keeping at most `max_bytes` of it, its
/// newline included. `None` at the end of the file.
pub(crate) fn next_line(
    reader: &mut impl BufRead,
    line: &mut Vec<u8>,
    max_bytes: usize,
) -> io::Result<Option<SessionLine>> {
    line.clear();
    let mut bytes: usize = 0;
    loop {
        let available = match reader.fill_buf() {
            Ok(available) => available,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        if available.is_empty() {
            let end = (bytes > 0).then_some(SessionLine::Unfinished);
            return Ok(end);
        }
        let newline = available.iter().position(|&byte| byte == NEWLINE);
        let length = newline.map_or(available.len(), |end| end + 1);
        bytes = bytes.saturating_add(length);
        if bytes <= max_bytes {
            line.extend_from_slice(available.get(..length).unwrap_or_default());
        } else {
            line.clear();
        }
        reader.consume(length);
        if newline.is_some() {
            let read = u64::try_from(bytes).unwrap_or(u64::MAX);
            let found = if bytes <= max_bytes {
                SessionLine::Whole { bytes: read }
            } else {
                SessionLine::TooLong { bytes: read }
            };
            return Ok(Some(found));
        }
    }
}

/// The session's file in any project, the newest when a fork or a move copied it to several.
pub(crate) fn find_file(claude_folder: &Path, id: &SessionId) -> Option<PathBuf> {
    if !is_session_id(id.as_str()) {
        return None;
    }
    let file_name = session_file_name(id);
    let projects = std::fs::read_dir(claude_folder.join(PROJECTS_FOLDER)).ok()?;
    projects
        .flatten()
        .map(|project| project.path().join(&file_name))
        .filter_map(|path| {
            let modified = std::fs::metadata(&path).ok()?.modified().ok()?;
            path.is_file().then_some((modified, path))
        })
        .max_by_key(|(modified, _)| *modified)
        .map(|(_, path)| path)
}

pub(crate) fn session_file_name(id: &SessionId) -> String {
    format!("{}.{SESSION_EXTENSION}", id.as_str())
}

/// The name of the project folder Claude Code keeps a working folder's sessions in: the working
/// folder's path, each character other than an ASCII letter or digit written `-`. `None` past
/// `MAX_PROJECT_NAME_CHARS`, where Claude Code shortens the name in a way the daemon does not
/// follow.
pub(crate) fn project_name(folder: &Path) -> Option<String> {
    let name: String = folder
        .to_string_lossy()
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character
            } else {
                PROJECT_NAME_FILL
            }
        })
        .collect();
    (name.chars().count() <= MAX_PROJECT_NAME_CHARS).then_some(name)
}

fn read_session(path: &Path, profile: ProfileId) -> Option<PastSession> {
    let Heading { mut session, file } = read_heading(path, profile)?;
    session.turns = count_prompts(file);
    Some(session)
}

/// What the head and the tail of a session file give.
pub(crate) struct Heading {
    /// The session, with its turns at 0.
    pub(crate) session: PastSession,
    /// The file, open, for a caller that reads on.
    pub(crate) file: File,
}

pub(crate) fn read_heading(path: &Path, profile: ProfileId) -> Option<Heading> {
    let id = session_id(path)?;
    let mut file = read_file::open_to_read(path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() {
        return None;
    }
    let head = read_chunk(&mut file, 0)?;
    let tail_start = metadata.len().saturating_sub(CHUNK_BYTES);
    let tail = if tail_start == 0 {
        head.clone()
    } else {
        read_chunk(&mut file, tail_start)?
    };
    let head_lines = json_lines(&head);
    let tail_lines = json_lines(&tail);
    if head_lines
        .first()
        .is_some_and(|line| line.get(SIDECHAIN_KEY) == Some(&Value::Bool(true)))
    {
        return None;
    }
    let folder = session_folder(path, &head_lines, &tail_lines)?;
    let title = title(&head_lines, &tail_lines)?;
    let last_activity = metadata
        .modified()
        .ok()
        .and_then(Timestamp::from_system_time)?;
    let first_prompt = head_lines
        .iter()
        .find_map(first_prompt)
        .map(|text| cut(&text, MAX_FIRST_PROMPT_CHARS));
    let session = PastSession {
        id: SessionId::new(id),
        title,
        folder,
        last_activity,
        turns: 0,
        first_prompt,
        profile,
    };
    Some(Heading { session, file })
}

/// The last folder the lines name whose project holds the file, since a moved conversation's first
/// lines name the folder it left. Else the first folder they name.
fn session_folder(path: &Path, head: &[Value], tail: &[Value]) -> Option<PathBuf> {
    let cwd = |line: &Value| line.get(CWD_KEY)?.as_str().map(PathBuf::from);
    let project = path.parent()?.file_name()?.to_str()?;
    let in_project = tail
        .iter()
        .rev()
        .chain(head.iter().rev())
        .filter_map(cwd)
        .find(|folder| project_name(folder).as_deref() == Some(project));
    in_project.or_else(|| head.iter().find_map(cwd))
}

fn title(head: &[Value], tail: &[Value]) -> Option<String> {
    let last_string = |lines: &[Value], key: &str| {
        lines
            .iter()
            .rev()
            .find_map(|line| line.get(key)?.as_str().map(str::to_owned))
    };
    let named = TitleKey::VARIANTS.iter().find_map(|&key| {
        let key: &str = key.into();
        last_string(tail, key).or_else(|| last_string(head, key))
    });
    let title = named.or_else(|| head.iter().find_map(first_prompt))?;
    Some(shorten(&title))
}

/// The text of a prompt that makes a title: not a slash command.
fn first_prompt(line: &Value) -> Option<String> {
    prompt_text(line).filter(|text| TypedCommand::parse(text).is_none())
}

/// The text of a user's prompt line; not a tool result or a meta line.
pub(crate) fn prompt_text(line: &Value) -> Option<String> {
    if !is_prompt(line) {
        return None;
    }
    let content = line.get(MESSAGE_KEY)?.get(CONTENT_KEY)?;
    let text = match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|block| block.get(TYPE_KEY).and_then(Value::as_str) == Some(TEXT_TYPE))
            .find_map(|block| block.get(TEXT_KEY)?.as_str().map(str::to_owned))?,
        _ => return None,
    };
    let text = one_line(&text);
    (!text.is_empty()).then_some(text)
}

/// The text on one line: trimmed, its whitespace collapsed to single spaces.
pub(crate) fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(crate) fn is_prompt(line: &Value) -> bool {
    let flag = |key| line.get(key) == Some(&Value::Bool(true));
    line.get(TYPE_KEY).and_then(Value::as_str) == Some(USER_TYPE)
        && !flag(META_KEY)
        && !flag(SIDECHAIN_KEY)
        && !flag(COMPACT_SUMMARY_KEY)
        && !written_by_claude_code(line)
}

/// A message Claude Code writes itself, such as at the end of a background task, has an origin
/// other than `human`.
fn written_by_claude_code(line: &Value) -> bool {
    line.get(ORIGIN_KEY)
        .and_then(|origin| MessageOrigin::deserialize(origin).ok())
        .is_some_and(|origin| !origin.is_human())
}

/// The user's prompts in the whole file, slash commands included. Only user lines are parsed.
/// A tool result is also a user line, so a line naming one is skipped before parsing. So is a line
/// longer than [`MAX_LINE_BYTES`].
fn count_prompts(mut file: File) -> u32 {
    use std::io::Seek;

    if file.seek(SeekFrom::Start(0)).is_err() {
        return 0;
    }
    let mut count: u32 = 0;
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    loop {
        match next_line(&mut reader, &mut line, MAX_LINE_BYTES) {
            Ok(Some(SessionLine::Whole { .. } | SessionLine::Unfinished)) => {}
            Ok(Some(SessionLine::TooLong { .. })) => continue,
            Ok(None) | Err(_) => return count,
        }
        if counts_as_prompt(&String::from_utf8_lossy(&line)) {
            count = count.saturating_add(1);
        }
    }
}

/// Whether a session file's line is a user's prompt, as the count of turns takes one.
pub(crate) fn counts_as_prompt(line: &str) -> bool {
    is_user_line(line)
        && serde_json::from_str::<Value>(line).is_ok_and(|value| prompt_text(&value).is_some())
}

/// Whether a line may be a prompt, from its text alone: a user line that names no tool result.
pub(crate) fn is_user_line(line: &str) -> bool {
    line.contains(USER_LINE_MARK) && !line.contains(TOOL_RESULT_MARK)
}

fn read_chunk(file: &mut File, start: u64) -> Option<String> {
    use std::io::Seek;

    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    file.take(CHUNK_BYTES).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// The lines of a chunk that parse. A chunk cut in a line loses that line.
fn json_lines(chunk: &str) -> Vec<Value> {
    chunk
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

fn session_id(path: &Path) -> Option<String> {
    if path.extension()?.to_str()? != SESSION_EXTENSION {
        return None;
    }
    let stem = path.file_stem()?.to_str()?;
    is_session_id(stem).then(|| stem.to_owned())
}

/// A UUID, as Claude Code names sessions. It also keeps a client's id from naming another path.
pub(crate) fn is_session_id(text: &str) -> bool {
    const GROUPS: [usize; 5] = [8, 4, 4, 4, 12];
    let groups: Vec<&str> = text.split('-').collect();
    groups.len() == GROUPS.len()
        && groups.iter().zip(GROUPS).all(|(group, length)| {
            group.len() == length && group.chars().all(|c| c.is_ascii_hexdigit())
        })
}

/// The text, cut at [`MAX_TITLE_CHARS`].
pub(crate) fn shorten(text: &str) -> String {
    cut(text, MAX_TITLE_CHARS)
}

/// The text trimmed, and cut to `max` characters with "…" as the last one.
pub(crate) fn cut(text: &str, max: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut short: String = text.chars().take(max.saturating_sub(1)).collect();
    short.push('…');
    short
}

#[cfg(test)]
mod tests {
    use std::fs::OpenOptions;
    use std::time::{Duration, SystemTime};

    use cockpit_protocol::{ItemBody, NoticeKind};
    #[cfg(unix)]
    use rustix::fs::Mode;
    use serde_json::json;

    use super::*;

    const FIRST: &str = "11111111-2222-3333-4444-555555555555";
    const SECOND: &str = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";

    fn default_profile(folder: &Path) -> ProfileFolder {
        ProfileFolder {
            profile: ProfileId::DEFAULT,
            folder: folder.to_owned(),
        }
    }

    fn write_session(claude: &Path, project: &str, id: &str, lines: &[Value]) {
        let folder = claude.join(PROJECTS_FOLDER).join(project);
        std::fs::create_dir_all(&folder).unwrap();
        let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
        std::fs::write(folder.join(format!("{id}.{SESSION_EXTENSION}")), text).unwrap();
    }

    fn prompt(text: &str) -> Value {
        json!({
            "type": "user", "cwd": "/srv/work/shop",
            "message": {"role": "user", "content": text}
        })
    }

    #[test]
    fn lists_sessions_with_their_title_folder_and_prompts() {
        let temp = tempfile::tempdir().unwrap();
        write_session(
            temp.path(),
            "-srv-work-shop",
            FIRST,
            &[
                json!({"type": "permission-mode"}),
                prompt("<command-name>/init</command-name>"),
                prompt("Fix the cart total\nplease"),
                json!({"type": "user", "message": {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "t1", "content": "ok"}
                ]}}),
                prompt("Now add a test"),
            ],
        );
        write_session(
            temp.path(),
            "-srv-work-blog",
            SECOND,
            &[
                prompt("Draft a post"),
                json!({"type": "custom-title", "customTitle": "Blog post"}),
            ],
        );
        write_session(
            temp.path(),
            "-srv-work-blog",
            "not-a-session",
            &[prompt("x")],
        );

        let mut sessions = list(&[default_profile(temp.path())]).sessions;
        sessions.sort_by(|left, right| left.title.cmp(&right.title));

        let summary: Vec<(&str, &str, u32)> = sessions
            .iter()
            .map(|session| (session.id.as_str(), session.title.as_str(), session.turns))
            .collect();
        assert_eq!(
            summary,
            [
                (SECOND, "Blog post", 1),
                (FIRST, "Fix the cart total please", 3)
            ]
        );
        assert_eq!(sessions[1].folder, PathBuf::from("/srv/work/shop"));
    }

    /// Two profiles' folders list together, newest first, each session with its profile.
    #[test]
    fn each_profiles_sessions_list_with_their_profile() {
        let temp = tempfile::tempdir().unwrap();
        let personal = temp.path().join("claude");
        let work = temp.path().join("claude-work");
        write_session(
            &personal,
            "-srv-work-blog",
            FIRST,
            &[prompt("Draft a post")],
        );
        write_session(&work, "-srv-work-shop", SECOND, &[prompt("Fix the cart")]);
        let work_profile = ProfileFolder {
            profile: ProfileId::new(2),
            folder: work,
        };
        let older = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let first_file = personal.join(format!(
            "projects/-srv-work-blog/{FIRST}.{SESSION_EXTENSION}"
        ));
        OpenOptions::new()
            .write(true)
            .open(first_file)
            .unwrap()
            .set_modified(older)
            .unwrap();

        let sessions = list(&[default_profile(&personal), work_profile.clone()]).sessions;
        let found = find(&work_profile, &session(SECOND)).unwrap();
        let elsewhere = find(&default_profile(&personal), &session(SECOND));

        let listed: Vec<(&str, ProfileId, &str)> = sessions
            .iter()
            .map(|session| (session.id.as_str(), session.profile, session.title.as_str()))
            .collect();
        assert_eq!(
            listed,
            [
                (SECOND, ProfileId::new(2), "Fix the cart"),
                (FIRST, ProfileId::DEFAULT, "Draft a post"),
            ]
        );
        assert_eq!(found.session.profile, ProfileId::new(2));
        assert!(elsewhere.is_none());
    }

    #[test]
    fn a_message_claude_code_wrote_is_not_a_prompt() {
        let temp = tempfile::tempdir().unwrap();
        let mut typed = prompt("Fix the cart total");
        typed["origin"] = json!({"kind": "human"});
        let mut notification = prompt(
            "<task-notification>\n<status>completed</status>\n\
             <summary>Background command \"make\" completed</summary>\n</task-notification>",
        );
        notification["origin"] = json!({"kind": "task-notification"});
        write_session(temp.path(), "p", FIRST, &[notification, typed]);

        let sessions = list(&[default_profile(temp.path())]).sessions;

        let summary: Vec<(&str, u32)> = sessions
            .iter()
            .map(|session| (session.title.as_str(), session.turns))
            .collect();
        assert_eq!(summary, [("Fix the cart total", 1)]);
    }

    fn session(id: &str) -> SessionId {
        SessionId::new(id.to_owned())
    }

    fn texts(items: &[TranscriptItem]) -> Vec<String> {
        items
            .iter()
            .map(|item| match &item.body {
                ItemBody::UserMessage(message) => format!("user: {}", message.text),
                ItemBody::AssistantText { markdown, .. } => format!("text: {markdown}"),
                ItemBody::Notice { text, .. } => format!("notice: {text}"),
                other => format!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn the_past_of_a_session_file_comes_out_in_order_without_what_it_does_not_show() {
        use std::io::Write;

        let temp = tempfile::tempdir().unwrap();
        write_session(
            temp.path(),
            "p",
            FIRST,
            &[
                json!({"type": "file-history-snapshot", "snapshot": {"files": []}}),
                prompt("Fix the cart total"),
                json!({"type": "user", "isMeta": true, "message": {
                    "role": "user", "content": "<system-reminder>Some context</system-reminder>"
                }}),
                json!({"type": "assistant", "message": {"content": [
                    {"type": "text", "text": "The total is fixed."}
                ]}}),
                json!({"type": "assistant", "isSidechain": true, "message": {"content": [
                    {"type": "text", "text": "A subagent's answer"}
                ]}}),
                json!({"type": "system", "subtype": "compact_boundary", "isMeta": false,
                       "compactMetadata": {"trigger": "auto"}}),
                json!({"type": "user", "isCompactSummary": true, "message": {
                    "role": "user", "content": "This session is being continued"
                }}),
                json!({"type": "user", "isMeta": true, "origin": {"kind": "peer"}, "message": {
                    "role": "user", "content": "Another session asks for the logs"
                }}),
                json!({"type": "ai-title", "aiTitle": "Cart total"}),
            ],
        );
        let path = temp
            .path()
            .join(PROJECTS_FOLDER)
            .join("p")
            .join(format!("{FIRST}.jsonl"));
        let whole = std::fs::metadata(&path).unwrap().len();
        let mut file = OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(br#"{"type":"user","message":"#).unwrap();

        let found = find(&default_profile(temp.path()), &session(FIRST)).unwrap();

        assert_eq!(
            texts(&found.past.items),
            [
                "user: Fix the cart total",
                "text: The total is fixed.",
                "notice: Conversation compacted",
                "notice: Conversation summary",
                "notice: Another session asks for the logs",
            ]
        );
        let ItemBody::Notice { detail, .. } = &found.past.items[3].body else {
            panic!("expected the summary");
        };
        assert_eq!(detail.as_deref(), Some("This session is being continued"));
        let ids: Vec<u32> = found.past.items.iter().map(|item| item.id.get()).collect();
        assert_eq!(ids, [1997, 1998, 1999, 2000, 2001]);
        assert_eq!(
            found.past.file.as_ref().unwrap().bytes,
            whole,
            "the line being written is left out"
        );
        assert_eq!(found.past.file.as_ref().unwrap().session, session(FIRST));
    }

    #[test]
    fn a_past_skills_instructions_show_folded_and_other_meta_lines_stay_hidden() {
        let temp = tempfile::tempdir().unwrap();
        let instructions =
            "Base directory for this skill: /srv/skills/greet\n\n# Greet\n\nSay hello.";
        let meta = |text: &str| {
            json!({"type": "user", "isMeta": true, "message": {
                "role": "user", "content": [{"type": "text", "text": text}]
            }})
        };
        write_session(
            temp.path(),
            "p",
            FIRST,
            &[
                prompt("/greet world"),
                json!({"type": "assistant", "message": {"content": [
                    {"type": "tool_use", "id": "t1", "name": "Skill", "input": {"skill": "greet"}}
                ]}}),
                json!({"type": "user", "message": {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "t1", "content": "Launching skill: greet"}
                ]}, "toolUseResult": {"commandName": "greet", "success": true}}),
                meta(instructions),
                meta("<system-reminder>Some context</system-reminder>"),
            ],
        );

        let found = find(&default_profile(temp.path()), &session(FIRST)).unwrap();

        let shown: Vec<&ItemBody> = found.past.items.iter().map(|item| &item.body).collect();
        assert_eq!(shown.len(), 3, "{shown:?}");
        assert_eq!(
            shown[2],
            &ItemBody::Notice {
                text: "Skill instructions: /greet".to_owned(),
                detail: Some(instructions.to_owned()),
                kind: NoticeKind::Plain,
            }
        );
    }

    #[test]
    fn a_restarted_daemon_reads_the_same_past_however_the_file_grew() {
        let temp = tempfile::tempdir().unwrap();
        write_session(
            temp.path(),
            "p",
            FIRST,
            &[prompt("Before"), prompt("Also before")],
        );
        let found = find(&default_profile(temp.path()), &session(FIRST)).unwrap();
        write_session(
            temp.path(),
            "p",
            FIRST,
            &[
                prompt("Before"),
                prompt("Also before"),
                prompt("The agent's own"),
            ],
        );

        let file = found.past.file.as_ref().unwrap();
        let again = past_items(temp.path(), Path::new("/srv/work/shop"), file);
        let gone = past_items(
            temp.path(),
            Path::new("/srv/work/shop"),
            &PastFile {
                session: session(SECOND),
                bytes: 10,
            },
        );

        assert_eq!(again, found.past.items);
        assert!(gone.is_empty());
    }

    #[test]
    fn a_long_session_file_shows_its_newest_items_under_a_notice() {
        let temp = tempfile::tempdir().unwrap();
        let prompts: Vec<Value> = (0..2_005)
            .map(|index| prompt(&format!("Prompt {index}")))
            .collect();
        write_session(temp.path(), "p", FIRST, &prompts);

        let found = find(&default_profile(temp.path()), &session(FIRST)).unwrap();

        let items = &found.past.items;
        assert_eq!(items.len(), 2_001);
        assert!(
            matches!(items[0].body, ItemBody::Notice { .. }),
            "{:?}",
            items[0]
        );
        assert_eq!(texts(&items[1..2]), ["user: Prompt 5"]);
        assert_eq!(texts(&items[2_000..]), ["user: Prompt 2004"]);
    }

    #[test]
    fn a_line_reads_whole_or_is_skipped_when_too_long_or_unfinished() {
        let mut reader = BufReader::with_capacity(2, &b"ab\ncdefgh\nij"[..]);
        let mut line = Vec::new();
        let mut found = Vec::new();

        while let Some(read) = next_line(&mut reader, &mut line, 4).unwrap() {
            found.push((read, String::from_utf8_lossy(&line).into_owned()));
        }

        assert_eq!(
            found,
            [
                (SessionLine::Whole { bytes: 3 }, "ab\n".to_owned()),
                (SessionLine::TooLong { bytes: 7 }, String::new()),
                (SessionLine::Unfinished, "ij".to_owned()),
            ]
        );
    }

    #[test]
    fn a_line_longer_than_the_maximum_is_skipped() {
        let temp = tempfile::tempdir().unwrap();
        let long = prompt(&"x".repeat(MAX_LINE_BYTES));
        write_session(
            temp.path(),
            "p",
            FIRST,
            &[prompt("Before"), long, prompt("After")],
        );
        let path = temp
            .path()
            .join(PROJECTS_FOLDER)
            .join("p")
            .join(format!("{FIRST}.jsonl"));
        let whole = std::fs::metadata(&path).unwrap().len();

        let found = find(&default_profile(temp.path()), &session(FIRST)).unwrap();

        assert_eq!(texts(&found.past.items), ["user: Before", "user: After"]);
        assert_eq!(found.past.file.unwrap().bytes, whole);
        assert_eq!(found.session.turns, 2, "the long prompt is not counted");
    }

    /// Fails a test that reads it.
    struct Unreadable;

    impl Read for Unreadable {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            panic!("the past was read beyond its limit");
        }
    }

    #[test]
    fn a_restarted_daemon_reads_nothing_beyond_the_past() {
        let past = format!("{}\n", prompt("Before"));
        let limit = u64::try_from(past.len()).unwrap();
        let file = io::Cursor::new(past.into_bytes()).chain(Unreadable);

        let read = past_within(
            file,
            Some(limit),
            Path::new("/srv/work/shop"),
            &session(FIRST),
        );

        assert_eq!(texts(&read.items), ["user: Before"]);
        assert_eq!(read.file.unwrap().bytes, limit);
    }

    /// A prompt line with the mode Claude Code records on it.
    fn prompt_in(text: &str, mode: &str) -> Value {
        let mut line = prompt(text);
        line["permissionMode"] = json!(mode);
        line
    }

    /// The session file made of `lines`, read whole.
    fn read_lines(lines: &[Value]) -> SessionPast {
        let file: String = lines.iter().map(|line| format!("{line}\n")).collect();
        past_within(
            io::Cursor::new(file.into_bytes()),
            None,
            Path::new("/srv/work/shop"),
            &session(FIRST),
        )
    }

    #[test]
    fn the_past_keeps_the_mode_the_sessions_last_user_line_records() {
        let mut subagents = prompt_in("A subagent's step", "plan");
        subagents["isSidechain"] = json!(true);
        // A `claude -p` run writes this line again at its exit, with the mode it read at its start.
        let copied =
            json!({"type": "permission-mode", "permissionMode": "plan", "sessionId": FIRST});

        let read = read_lines(&[
            prompt_in("Start", "default"),
            prompt_in("Go on", "auto"),
            subagents,
            copied,
            prompt("No mode"),
        ]);

        assert_eq!(read.mode, Some(PermissionMode::Auto));
        assert_eq!(
            texts(&read.items),
            ["user: Start", "user: Go on", "user: No mode"]
        );
    }

    #[test]
    fn a_mode_this_version_does_not_know_gives_the_default_mode() {
        let read = read_lines(&[
            prompt_in("Go on", "auto"),
            prompt_in("From a newer Claude Code", "someNewMode"),
        ]);

        assert_eq!(read.mode, Some(PermissionMode::Default));
    }

    #[test]
    fn the_past_keeps_when_the_last_prompt_was_written() {
        let mut first = prompt_in("Start", "default");
        first["timestamp"] = json!("2026-11-20T13:49:20.000Z");
        let mut last = prompt_in("Go on", "auto");
        last["timestamp"] = json!("2026-11-20T13:49:29.059Z");
        let mut copied = json!({"type": "permission-mode", "permissionMode": "plan"});
        copied["timestamp"] = json!("2026-11-21T08:00:00.000Z");

        let read = read_lines(&[first, last, copied]);

        assert_eq!(
            read.last_prompt_at,
            Some(Timestamp::from_unix_millis(1_795_182_569_059))
        );
    }

    #[test]
    fn the_restored_cost_is_the_last_cost_states() {
        let temp = tempfile::tempdir().unwrap();
        let cost_state = |total: f64| json!({"type": "cost-state", "sessionId": FIRST, "totalCostUSD": total, "modelUsage": {}});
        write_session(
            temp.path(),
            "p",
            FIRST,
            &[
                prompt("Hello"),
                cost_state(0.25),
                prompt("Again"),
                cost_state(0.75),
                prompt("A turn of a process that was killed"),
            ],
        );
        write_session(temp.path(), "p", SECOND, &[prompt("Hello")]);

        assert_eq!(
            restored_cost(temp.path(), &session(FIRST)),
            Some(CostUsd::new(0.75))
        );
        assert_eq!(
            restored_cost(temp.path(), &session(SECOND)),
            Some(CostUsd::new(0.0))
        );
        assert_eq!(
            restored_cost(
                temp.path(),
                &session("00000000-0000-4000-8000-000000000009")
            ),
            None
        );
    }

    #[test]
    fn title_keys_are_pinned() {
        let keys: Vec<&str> = TitleKey::VARIANTS.iter().map(|&key| key.into()).collect();

        assert_eq!(keys, ["customTitle", "aiTitle", "lastPrompt", "summary"]);
    }

    #[test]
    fn finds_a_session_by_id_and_refuses_an_id_that_is_a_path() {
        let temp = tempfile::tempdir().unwrap();
        write_session(temp.path(), "-srv-work-shop", FIRST, &[prompt("Hello")]);

        let found = find(
            &default_profile(temp.path()),
            &SessionId::new(FIRST.to_owned()),
        );
        let missing = find(
            &default_profile(temp.path()),
            &SessionId::new(SECOND.to_owned()),
        );
        let path = find(
            &default_profile(temp.path()),
            &SessionId::new("../../etc/passwd".to_owned()),
        );

        assert_eq!(
            found.map(|found| found.session.title),
            Some("Hello".to_owned())
        );
        assert!(missing.is_none());
        assert!(path.is_none());
    }

    #[test]
    fn a_sidechain_or_a_session_without_a_folder_is_left_out() {
        let temp = tempfile::tempdir().unwrap();
        write_session(
            temp.path(),
            "p",
            FIRST,
            &[json!({
                "type": "user", "isSidechain": true, "cwd": "/srv",
                "message": {"content": "x"}
            })],
        );
        write_session(
            temp.path(),
            "p",
            SECOND,
            &[json!({"type": "user", "message": {"content": "no folder"}})],
        );

        assert!(list(&[default_profile(temp.path())]).sessions.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_named_as_a_session_is_skipped_at_once() {
        let temp = tempfile::tempdir().unwrap();
        write_session(temp.path(), "p", FIRST, &[prompt("Hello")]);
        let fifo = temp
            .path()
            .join(PROJECTS_FOLDER)
            .join("p")
            .join(format!("{SECOND}.{SESSION_EXTENSION}"));
        rustix::fs::mkfifoat(rustix::fs::CWD, &fifo, Mode::RUSR).unwrap();
        let claude = temp.path().to_owned();
        let (sender, receiver) = std::sync::mpsc::channel();

        // Opening a FIFO waits for a writer: the listing runs in a thread the test can leave
        // behind.
        std::thread::spawn(move || {
            let _ = sender.send(list(&[default_profile(&claude)]).sessions);
        });

        let sessions = receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("a list without a writer on the FIFO");
        let ids: Vec<&str> = sessions.iter().map(|session| session.id.as_str()).collect();
        assert_eq!(ids, [FIRST]);
    }

    #[test]
    fn a_project_is_named_after_its_path_with_dashes() {
        assert_eq!(
            project_name(Path::new("/home/dev/calc-parser_GH42Q.v2")).as_deref(),
            Some("-home-dev-calc-parser-GH42Q-v2")
        );
        assert_eq!(
            project_name(Path::new(r"C:\work\app")).as_deref(),
            Some("C--work-app")
        );
        let deep = format!("/{}", "a".repeat(MAX_PROJECT_NAME_CHARS));
        assert_eq!(project_name(Path::new(&deep)), None);
    }

    /// Its first lines name the folder it was moved from.
    #[test]
    fn a_moved_session_is_in_the_folder_of_its_project() {
        let temp = tempfile::tempdir().unwrap();
        let mut later = prompt("Then the checkout");
        later["cwd"] = json!("/srv/work/shop-fix");
        let mut elsewhere = prompt("And the docs");
        elsewhere["cwd"] = json!("/srv/work/docs");
        write_session(
            temp.path(),
            "-srv-work-shop-fix",
            FIRST,
            &[prompt("Fix the cart"), later, elsewhere],
        );

        let listed = list(&[default_profile(temp.path())]).sessions;

        assert_eq!(listed[0].folder, PathBuf::from("/srv/work/shop-fix"));
    }

    #[test]
    fn a_copied_session_lists_once_and_resumes_from_its_newest_file() {
        let temp = tempfile::tempdir().unwrap();
        let claude = temp.path();
        write_session(claude, "-srv-work-shop", FIRST, &[prompt("Old copy")]);
        let old = claude
            .join(PROJECTS_FOLDER)
            .join("-srv-work-shop")
            .join(format!("{FIRST}.jsonl"));
        let earlier = SystemTime::now() - Duration::from_secs(60);
        OpenOptions::new()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(earlier)
            .unwrap();
        write_session(claude, "-srv-work-shop-fix", FIRST, &[prompt("New copy")]);

        let listed = list(&[default_profile(claude)]).sessions;
        let found = find_file(claude, &SessionId::new(FIRST.to_owned())).unwrap();

        assert_eq!(listed.len(), 1);
        assert!(found.starts_with(claude.join(PROJECTS_FOLDER).join("-srv-work-shop-fix")));
    }

    /// Sets the session's file to `millis` after the epoch.
    fn modified_at(claude: &Path, project: &str, id: &str, millis: u64) {
        let path = claude
            .join(PROJECTS_FOLDER)
            .join(project)
            .join(format!("{id}.{SESSION_EXTENSION}"));
        OpenOptions::new()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_millis(millis))
            .unwrap();
    }

    #[test]
    fn a_session_lists_its_first_prompt_that_is_no_command_on_one_line_and_cut() {
        let temp = tempfile::tempdir().unwrap();
        write_session(
            temp.path(),
            "p",
            FIRST,
            &[
                prompt("<command-name>/init</command-name>"),
                prompt("Fix the cart\n\n  total"),
                prompt("Then the tests"),
                json!({"type": "custom-title", "customTitle": "Cart"}),
            ],
        );
        let long = "x".repeat(MAX_FIRST_PROMPT_CHARS + 10);
        write_session(temp.path(), "p", SECOND, &[prompt(&long)]);

        let mut sessions = list(&[default_profile(temp.path())]).sessions;
        sessions.sort_by(|left, right| left.id.cmp(&right.id));

        assert_eq!(
            sessions[0].first_prompt.as_deref(),
            Some("Fix the cart total")
        );
        let cut = sessions[1].first_prompt.as_deref().unwrap();
        assert_eq!(cut.chars().count(), MAX_FIRST_PROMPT_CHARS);
        assert!(cut.ends_with('…'));
    }

    #[test]
    fn the_list_counts_each_profiles_sessions_once() {
        let temp = tempfile::tempdir().unwrap();
        let personal = temp.path().join("claude");
        let work = temp.path().join("claude-work");
        let empty = temp.path().join("claude-lab");
        write_session(&personal, "-srv-a", FIRST, &[prompt("One")]);
        write_session(&personal, "-srv-b", FIRST, &[prompt("Its copy")]);
        write_session(&personal, "-srv-a", SECOND, &[prompt("Two")]);
        write_session(&work, "-srv-a", FIRST, &[prompt("Work")]);
        let profile = |id: u32, folder: &Path| ProfileFolder {
            profile: ProfileId::new(id),
            folder: folder.to_owned(),
        };

        let listing = list(&[
            default_profile(&personal),
            profile(2, &work),
            profile(3, &empty),
        ]);

        let totals: Vec<(u32, u32)> = listing
            .totals
            .iter()
            .map(|count| (count.profile.get(), count.sessions))
            .collect();
        assert_eq!(totals, [(0, 2), (2, 1), (3, 0)]);
        assert_eq!(listing.sessions.len(), 3);
    }

    #[test]
    fn older_sessions_follow_the_cursor_newest_first_then_by_id() {
        let temp = tempfile::tempdir().unwrap();
        let ids = [
            "00000000-0000-4000-8000-000000000001",
            "00000000-0000-4000-8000-000000000002",
            "00000000-0000-4000-8000-000000000003",
            "00000000-0000-4000-8000-000000000004",
        ];
        for id in ids {
            write_session(temp.path(), "p", id, &[prompt(id)]);
        }
        // Two pairs of sessions, each pair written in the same millisecond.
        modified_at(temp.path(), "p", ids[0], 1_000);
        modified_at(temp.path(), "p", ids[1], 1_000);
        modified_at(temp.path(), "p", ids[2], 2_000);
        modified_at(temp.path(), "p", ids[3], 2_000);
        let profile = default_profile(temp.path());
        let in_order: Vec<String> = list(std::slice::from_ref(&profile))
            .sessions
            .iter()
            .map(|session| session.id.as_str().to_owned())
            .collect();
        let after = |index: usize| SessionCursor {
            last_activity: Timestamp::from_unix_millis(if index < 2 { 1_000 } else { 2_000 }),
            id: SessionId::new(ids[index].to_owned()),
        };

        let Page {
            sessions: after_newest,
            total,
        } = older(&profile, Some(&after(3)));
        let after_tie = older(&profile, Some(&after(1))).sessions;
        let after_oldest = older(&profile, Some(&after(0))).sessions;
        let from_newest = older(&profile, None).sessions;

        assert_eq!(in_order, [ids[3], ids[2], ids[1], ids[0]]);
        let ids_of = |sessions: &[PastSession]| -> Vec<String> {
            sessions
                .iter()
                .map(|session| session.id.as_str().to_owned())
                .collect()
        };
        assert_eq!(ids_of(&from_newest), in_order);
        assert_eq!(ids_of(&after_newest), [ids[2], ids[1], ids[0]]);
        assert_eq!(ids_of(&after_tie), [ids[0]]);
        assert!(after_oldest.is_empty());
        assert_eq!(total, 4);
    }

    #[test]
    fn a_page_holds_at_most_a_hundred_sessions() {
        let temp = tempfile::tempdir().unwrap();
        for index in 0..105_u64 {
            let id = format!("00000000-0000-4000-8000-{index:012}");
            write_session(temp.path(), "p", &id, &[prompt("Hello")]);
            modified_at(temp.path(), "p", &id, 10_000 + index);
        }
        let profile = default_profile(temp.path());
        let newest = list(std::slice::from_ref(&profile)).sessions;
        let last = newest.last().unwrap();
        let cursor = SessionCursor {
            last_activity: last.last_activity,
            id: last.id.clone(),
        };

        let Page {
            sessions: next,
            total,
        } = older(&profile, Some(&cursor));

        assert_eq!((newest.len(), next.len(), total), (100, 5, 105));
        assert_eq!(next[0].last_activity, Timestamp::from_unix_millis(10_004));
    }

    #[test]
    fn a_lookup_finds_the_session_in_each_profile_that_has_it() {
        let temp = tempfile::tempdir().unwrap();
        let personal = temp.path().join("claude");
        let work = temp.path().join("claude-work");
        write_session(&personal, "-srv-a", FIRST, &[prompt("Mine")]);
        write_session(&work, "-srv-a", SECOND, &[prompt("Work")]);
        let profiles = [
            default_profile(&personal),
            ProfileFolder {
                profile: ProfileId::new(2),
                folder: work,
            },
        ];
        let found = |id: &str| -> Vec<(u32, String)> {
            lookup(&profiles, &session(id))
                .iter()
                .map(|session| (session.profile.get(), session.title.clone()))
                .collect()
        };

        assert_eq!(found(FIRST), [(0, "Mine".to_owned())]);
        assert_eq!(found(SECOND), [(2, "Work".to_owned())]);
        assert!(found("00000000-0000-4000-8000-000000000009").is_empty());
        assert!(found("../claude-work/projects/-srv-a/aaaaaaaa").is_empty());
    }

    /// Claude Code names its files in lower case, and a pasted id may be in capitals.
    #[test]
    fn a_lookup_finds_an_id_written_in_capitals() {
        let temp = tempfile::tempdir().unwrap();
        write_session(temp.path(), "-srv-a", SECOND, &[prompt("Work")]);

        let found = lookup(
            &[default_profile(temp.path())],
            &session(&SECOND.to_ascii_uppercase()),
        );

        let ids: Vec<&str> = found.iter().map(|session| session.id.as_str()).collect();
        assert_eq!(ids, [SECOND]);
    }
}
