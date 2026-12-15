//! The search in the text of an account's past sessions, for `sessions.search`.
//!
//! It reads every session file of the account's folder, newest first, line by line, and finds
//! the first message of each session that holds the query, whatever its case. Session files can
//! be tens of megabytes: a line is parsed only once its text shows that it may count, so most
//! of Claude's lines are never parsed when the search reads only the user's prompts.

use std::io::BufReader;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use cockpit_protocol::{
    MAX_LINE_BYTES, MatchedLine, SearchOutcome, SearchScope, SessionMatch, SessionSearchEnd,
    SessionSearchId, SessionSearchProgress, Speaker,
};
use serde_json::Value;

use crate::read_file;
use crate::sessions::{
    self, AccountFolder, CONTENT_KEY, Heading, MESSAGE_KEY, SIDECHAIN_KEY, SessionFile,
    SessionLine, TEXT_KEY, TEXT_TYPE, TYPE_KEY,
};

const ASSISTANT_TYPE: &str = "assistant";
/// How an answer line names its type, as Claude Code writes its JSON, without spaces.
const ASSISTANT_LINE_MARK: &str = "\"type\":\"assistant\"";
/// The characters a matched line shows before the match, at most.
const CONTEXT_BEFORE_CHARS: usize = 40;
/// The characters a matched line holds, at most, the "…" marks included, unless the match and its
/// marks are longer.
const MAX_MATCHED_LINE_CHARS: usize = 160;
/// How far back a cut before the match looks for a word's start.
const WORD_START_CHARS: usize = 12;
const ELLIPSIS: char = '…';

/// When a search stops, and how often it reports.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SearchLimits {
    pub(crate) time: Duration,
    /// The most sessions found.
    pub(crate) matches: usize,
    /// The least time between two progress messages.
    pub(crate) progress_every: Duration,
}

/// A whole search of a few hundred sessions takes seconds once the files are in the system's
/// cache. The time limit covers a slow disk. The match limit is what the list can show.
pub(crate) const SEARCH_LIMITS: SearchLimits = SearchLimits {
    time: Duration::from_secs(20),
    matches: 100,
    progress_every: Duration::from_millis(150),
};

/// The query as a search takes it: trimmed, its whitespace collapsed.
pub(crate) fn query_words(query: &str) -> String {
    query.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// What a search looks for, and where.
pub(crate) struct Search<'run> {
    pub(crate) id: SessionSearchId,
    pub(crate) account: &'run AccountFolder,
    /// As [`query_words`] gives it.
    pub(crate) query: &'run str,
    pub(crate) scope: SearchScope,
    pub(crate) limits: SearchLimits,
    pub(crate) cancel: &'run AtomicBool,
}

/// Runs the search, and gives `report` its progress. It ends early, cancelled, when `report`
/// returns `false`, as when the client is gone.
pub(crate) fn run(
    search: &Search<'_>,
    report: &mut dyn FnMut(SessionSearchProgress) -> bool,
) -> SessionSearchEnd {
    let started = Instant::now();
    let files = sessions::session_files(search.account);
    let total = count(files.len());
    let query = Query::new(search.query);
    let mut found: Vec<SessionMatch> = Vec::new();
    let mut unreported = 0;
    let mut searched: u32 = 0;
    let mut last_report = started;
    let mut outcome = SearchOutcome::Complete;
    for file in &files {
        if found.len() >= search.limits.matches {
            outcome = SearchOutcome::MatchLimit {
                matches: count(found.len()),
            };
            break;
        }
        let stop = |at: Instant| stopped(search, started, at);
        match scan(file, &query, search.scope, &stop) {
            Scanned::Stopped(why) => {
                outcome = why;
                break;
            }
            Scanned::Read(Some(found_here)) => found.push(found_here),
            Scanned::Read(None) => {}
        }
        searched = searched.saturating_add(1);
        let now = Instant::now();
        if now.duration_since(last_report) >= search.limits.progress_every {
            let progress = SessionSearchProgress {
                search: search.id,
                searched,
                total,
                found: found.get(unreported..).unwrap_or_default().to_vec(),
            };
            if !report(progress) {
                outcome = SearchOutcome::Cancelled;
                break;
            }
            unreported = found.len();
            last_report = now;
        }
    }
    if outcome != SearchOutcome::Cancelled {
        let progress = SessionSearchProgress {
            search: search.id,
            searched,
            total,
            found: found.get(unreported..).unwrap_or_default().to_vec(),
        };
        if !report(progress) {
            outcome = SearchOutcome::Cancelled;
        }
    }
    SessionSearchEnd {
        search: search.id,
        searched,
        total,
        found,
        outcome,
    }
}

/// Why the search must stop now, if it must.
fn stopped(search: &Search<'_>, started: Instant, now: Instant) -> Option<SearchOutcome> {
    if search.cancel.load(Ordering::Relaxed) {
        return Some(SearchOutcome::Cancelled);
    }
    (now.duration_since(started) >= search.limits.time).then(|| SearchOutcome::TimeLimit {
        seconds: u32::try_from(search.limits.time.as_secs()).unwrap_or(u32::MAX),
    })
}

fn count(items: usize) -> u32 {
    u32::try_from(items).unwrap_or(u32::MAX)
}

/// What reading one session file gave.
enum Scanned {
    /// The file was read, or could not be: its match, if any.
    Read(Option<SessionMatch>),
    Stopped(SearchOutcome),
}

/// Reads the file to its end: its first match, and its count of prompts for its row.
fn scan(
    file: &SessionFile,
    query: &Query,
    scope: SearchScope,
    stop: &dyn Fn(Instant) -> Option<SearchOutcome>,
) -> Scanned {
    let Ok(opened) = read_file::open_to_read(&file.path) else {
        return Scanned::Read(None);
    };
    // A device such as /dev/zero has no end of line, and the stop checks run between lines.
    if !opened.metadata().is_ok_and(|metadata| metadata.is_file()) {
        return Scanned::Read(None);
    }
    let mut reader = BufReader::new(opened);
    let mut line = Vec::new();
    let mut turns: u32 = 0;
    let mut matched: Option<MatchedLine> = None;
    loop {
        if let Some(why) = stop(Instant::now()) {
            return Scanned::Stopped(why);
        }
        match sessions::next_line(&mut reader, &mut line, MAX_LINE_BYTES) {
            Ok(Some(SessionLine::Whole { .. } | SessionLine::Unfinished)) => {}
            Ok(Some(SessionLine::TooLong { .. })) => continue,
            Ok(None) | Err(_) => break,
        }
        let text = String::from_utf8_lossy(&line);
        let user = sessions::is_user_line(&text);
        let answer = matched.is_none()
            && scope == SearchScope::PromptsAndAnswers
            && text.contains(ASSISTANT_LINE_MARK)
            && query.may_be_in(&text);
        if !user && !answer {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        if sessions::is_prompt(&value) {
            if sessions::prompt_text(&value).is_some() {
                turns = turns.saturating_add(1);
            }
            if matched.is_none() && query.may_be_in(&text) {
                matched = user_text(&value).and_then(|said| query.cut(&said, Speaker::User));
            }
        } else if answer {
            matched = answer_text(&value).and_then(|said| query.cut(&said, Speaker::Claude));
        }
    }
    let Some(line) = matched else {
        return Scanned::Read(None);
    };
    let Some(Heading { mut session, .. }) = sessions::read_heading(&file.path, file.account) else {
        return Scanned::Read(None);
    };
    session.turns = turns;
    Scanned::Read(Some(SessionMatch { session, line }))
}

/// Every text block of a prompt, joined.
fn user_text(line: &Value) -> Option<String> {
    let content = line.get(MESSAGE_KEY)?.get(CONTENT_KEY)?;
    match content {
        Value::String(text) => Some(text.clone()),
        Value::Array(blocks) => joined_texts(blocks),
        _ => None,
    }
}

/// The text parts of an answer of Claude's own, not a subagent's.
fn answer_text(line: &Value) -> Option<String> {
    if line.get(TYPE_KEY).and_then(Value::as_str) != Some(ASSISTANT_TYPE)
        || line.get(SIDECHAIN_KEY) == Some(&Value::Bool(true))
    {
        return None;
    }
    let blocks = line.get(MESSAGE_KEY)?.get(CONTENT_KEY)?.as_array()?;
    joined_texts(blocks)
}

fn joined_texts(blocks: &[Value]) -> Option<String> {
    let texts: Vec<&str> = blocks
        .iter()
        .filter(|block| block.get(TYPE_KEY).and_then(Value::as_str) == Some(TEXT_TYPE))
        .filter_map(|block| block.get(TEXT_KEY)?.as_str())
        .collect();
    (!texts.is_empty()).then(|| texts.join(" "))
}

/// Lowercase, one character at a time, so that a character folds the same in a line and in the
/// query, wherever it stands.
fn fold(text: &str) -> String {
    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    text.chars().flat_map(char::to_lowercase).collect()
}

/// The query, folded.
struct Query {
    folded: Vec<char>,
    /// The query's words, when JSON writes each as it is: a line without one of them cannot hold
    /// the query. `None` when a word holds a character JSON escapes.
    raw_words: Option<Vec<String>>,
}

impl Query {
    fn new(query: &str) -> Self {
        let folded_text = fold(query);
        let escaped = |character: char| matches!(character, '"' | '\\') || character.is_control();
        let raw_words = (!folded_text.chars().any(escaped))
            .then(|| folded_text.split_whitespace().map(str::to_owned).collect());
        Self {
            folded: folded_text.chars().collect(),
            raw_words,
        }
    }

    /// Whether a line's raw text may hold the query. A message's line breaks are `\n` in the
    /// JSON, so each word of the query is looked for apart.
    fn may_be_in(&self, line: &str) -> bool {
        let Some(words) = &self.raw_words else {
            return true;
        };
        let folded = fold(line);
        words.iter().all(|word| folded.contains(word.as_str()))
    }

    /// The part of `said` around its first match, on one line, or `None` without a match.
    fn cut(&self, said: &str, speaker: Speaker) -> Option<MatchedLine> {
        let text: Vec<char> = sessions::one_line(said).chars().collect();
        let Range { start, end } = self.find(&text)?;
        // A long match leaves less room before it: the two "…" marks take one character each.
        let context =
            CONTEXT_BEFORE_CHARS.min(MAX_MATCHED_LINE_CHARS.saturating_sub(end - start + 2));
        let mut from = start.saturating_sub(context);
        if from > 0 {
            // Start at a word, when one starts near the cut.
            let near = text.get(from..start).unwrap_or_default();
            if let Some(space) = near.iter().take(WORD_START_CHARS).position(|c| *c == ' ') {
                from += space + 1;
            }
        }
        let mut before: String = text.get(from..start).unwrap_or_default().iter().collect();
        if from > 0 {
            before.insert(0, ELLIPSIS);
        }
        let matched: String = text.get(start..end).unwrap_or_default().iter().collect();
        let used = before.chars().count() + (end - start);
        let room = MAX_MATCHED_LINE_CHARS.saturating_sub(used);
        let rest = text.get(end..).unwrap_or_default();
        let after = if rest.len() <= room {
            rest.iter().collect()
        } else {
            let mut kept: String = rest.iter().take(room.saturating_sub(1)).collect();
            kept.push(ELLIPSIS);
            kept
        };
        Some(MatchedLine {
            speaker,
            before,
            matched,
            after,
        })
    }

    /// The characters of `text` that match, by their indexes: from the first to past the last.
    fn find(&self, text: &[char]) -> Option<Range<usize>> {
        // Each folded character, with the index of the character of `text` it comes from.
        let folded: Vec<(char, usize)> = text
            .iter()
            .enumerate()
            .flat_map(|(index, character)| character.to_lowercase().map(move |low| (low, index)))
            .collect();
        let length = self.folded.len();
        if length == 0 || folded.len() < length {
            return None;
        }
        let at = (0..=folded.len() - length).find(|&start| {
            folded.get(start..start + length).is_some_and(|window| {
                window
                    .iter()
                    .map(|(low, _)| *low)
                    .eq(self.folded.iter().copied())
            })
        })?;
        let first = folded.get(at)?.1;
        let last = folded.get(at + length - 1)?.1;
        Some(first..last + 1)
    }
}

#[cfg(test)]
mod tests {
    use std::fs::OpenOptions;
    use std::path::Path;
    use std::time::SystemTime;

    use cockpit_protocol::AccountId;
    use serde_json::json;

    use super::*;
    use crate::sessions::PROJECTS_FOLDER;

    const FIRST: &str = "11111111-2222-3333-4444-555555555555";
    const SECOND: &str = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
    const THIRD: &str = "00000000-0000-4000-8000-000000000003";

    fn account(folder: &Path) -> AccountFolder {
        AccountFolder {
            account: AccountId::DEFAULT,
            folder: folder.to_owned(),
        }
    }

    fn write_session(claude: &Path, id: &str, lines: &[Value]) {
        let folder = claude.join(PROJECTS_FOLDER).join("-srv-work-shop");
        std::fs::create_dir_all(&folder).unwrap();
        let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
        std::fs::write(folder.join(format!("{id}.jsonl")), text).unwrap();
    }

    /// Makes the session `id` older than the ones written after it.
    fn age(claude: &Path, id: &str, seconds: u64) {
        let path = claude
            .join(PROJECTS_FOLDER)
            .join("-srv-work-shop")
            .join(format!("{id}.jsonl"));
        let when = SystemTime::now() - Duration::from_secs(seconds);
        OpenOptions::new()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(when)
            .unwrap();
    }

    fn prompt(text: &str) -> Value {
        json!({
            "type": "user", "cwd": "/srv/work/shop",
            "message": {"role": "user", "content": text}
        })
    }

    fn answer(text: &str) -> Value {
        json!({"type": "assistant", "message": {"role": "assistant", "content": [
            {"type": "thinking", "thinking": "The cart total hides in a thought"},
            {"type": "text", "text": text}
        ]}})
    }

    const NO_LIMITS: SearchLimits = SearchLimits {
        time: Duration::from_secs(60),
        matches: 100,
        progress_every: Duration::ZERO,
    };

    struct Ran {
        end: SessionSearchEnd,
        progress: Vec<SessionSearchProgress>,
    }

    fn search_with(
        claude: &Path,
        query: &str,
        scope: SearchScope,
        limits: SearchLimits,
        cancel: &AtomicBool,
    ) -> Ran {
        let folder = account(claude);
        let mut progress = Vec::new();
        let end = run(
            &Search {
                id: SessionSearchId::new(7),
                account: &folder,
                query,
                scope,
                limits,
                cancel,
            },
            &mut |sent| {
                progress.push(sent);
                true
            },
        );
        Ran { end, progress }
    }

    fn search(claude: &Path, query: &str, scope: SearchScope) -> Ran {
        search_with(claude, query, scope, NO_LIMITS, &AtomicBool::new(false))
    }

    /// Each match as its session's id, who said it, and its line.
    fn summary(end: &SessionSearchEnd) -> Vec<(String, Speaker, String)> {
        end.found
            .iter()
            .map(|found| {
                let line = &found.line;
                (
                    found.session.id.as_str().to_owned(),
                    line.speaker,
                    format!("{}[{}]{}", line.before, line.matched, line.after),
                )
            })
            .collect()
    }

    #[test]
    fn the_prompts_alone_are_searched_unless_the_answers_are_asked_for() {
        let temp = tempfile::tempdir().unwrap();
        write_session(
            temp.path(),
            FIRST,
            &[
                prompt("Fix the checkout"),
                answer("The cart total was wrong."),
            ],
        );
        write_session(temp.path(), SECOND, &[prompt("Why is the Cart Total off?")]);
        age(temp.path(), FIRST, 60);

        let prompts = search(temp.path(), "cart total", SearchScope::Prompts);
        let answers = search(temp.path(), "cart total", SearchScope::PromptsAndAnswers);

        assert_eq!(
            summary(&prompts.end),
            [(
                SECOND.to_owned(),
                Speaker::User,
                "Why is the [Cart Total] off?".to_owned()
            )]
        );
        assert_eq!(
            summary(&answers.end),
            [
                (
                    SECOND.to_owned(),
                    Speaker::User,
                    "Why is the [Cart Total] off?".to_owned()
                ),
                (
                    FIRST.to_owned(),
                    Speaker::Claude,
                    "The [cart total] was wrong.".to_owned()
                ),
            ]
        );
        assert_eq!(answers.end.outcome, SearchOutcome::Complete);
        assert_eq!((answers.end.searched, answers.end.total), (2, 2));
    }

    #[test]
    fn a_match_comes_with_its_sessions_row() {
        let temp = tempfile::tempdir().unwrap();
        write_session(
            temp.path(),
            FIRST,
            &[
                prompt("<command-name>/init</command-name>"),
                prompt("Fix the checkout\n  page"),
                prompt("Then the cart"),
                json!({"type": "ai-title", "aiTitle": "Checkout fixes"}),
            ],
        );

        let ran = search(temp.path(), "the cart", SearchScope::Prompts);

        let session = &ran.end.found[0].session;
        assert_eq!(session.title, "Checkout fixes");
        assert_eq!(
            session.first_prompt.as_deref(),
            Some("Fix the checkout page")
        );
        assert_eq!(session.turns, 3);
    }

    #[test]
    fn lines_that_are_no_prompt_or_no_answer_of_claudes_are_skipped() {
        let temp = tempfile::tempdir().unwrap();
        let mut meta = prompt("meta cart total");
        meta["isMeta"] = json!(true);
        let mut sidechain = prompt("sidechain cart total");
        sidechain["isSidechain"] = json!(true);
        let mut summary_line = prompt("summary cart total");
        summary_line["isCompactSummary"] = json!(true);
        let mut notification = prompt("task cart total");
        notification["origin"] = json!({"kind": "task-notification"});
        let tool_result = json!({"type": "user", "message": {"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": "t1", "content": "cart total: 3"}
        ]}});
        let mut subagent = answer("subagent cart total");
        subagent["isSidechain"] = json!(true);
        let tool_call = json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "grep 'cart total'"}}
        ]}});
        write_session(
            temp.path(),
            FIRST,
            &[
                prompt("Hello"),
                meta,
                sidechain,
                summary_line,
                notification,
                tool_result,
                subagent,
                tool_call,
            ],
        );

        let ran = search(temp.path(), "cart total", SearchScope::PromptsAndAnswers);

        assert!(ran.end.found.is_empty(), "{:?}", summary(&ran.end));
        assert_eq!(ran.end.searched, 1);
    }

    #[test]
    fn a_long_line_is_cut_around_the_match_and_keeps_its_case() {
        let temp = tempfile::tempdir().unwrap();
        let words: Vec<String> = (0..2_000).map(|index| format!("word{index}")).collect();
        let long = format!(
            "{} the Cart\n\nTOTAL is wrong {}",
            words[..1_000].join(" "),
            words[1_000..].join(" ")
        );
        write_session(temp.path(), FIRST, &[prompt(&long)]);

        let ran = search(temp.path(), "cart total", SearchScope::Prompts);

        let line = &ran.end.found[0].line;
        assert_eq!(line.matched, "Cart TOTAL");
        assert!(line.before.starts_with('…'), "{}", line.before);
        assert!(line.before.ends_with(" the "), "{}", line.before);
        assert!(line.before.chars().count() <= CONTEXT_BEFORE_CHARS + 1);
        assert!(
            line.after.starts_with(" is wrong word1000 "),
            "{}",
            line.after
        );
        assert!(line.after.ends_with('…'));
        let whole =
            line.before.chars().count() + line.matched.chars().count() + line.after.chars().count();
        assert!(whole <= MAX_MATCHED_LINE_CHARS, "{whole}");
    }

    #[test]
    fn a_long_match_takes_less_of_the_text_before_it() {
        let query = "cart ".repeat(30);
        let query = query.trim_end();
        let text = format!("{} {query} {}", "before ".repeat(20), "after ".repeat(20));
        let line = Query::new(query).cut(&text, Speaker::User).unwrap();

        let whole =
            line.before.chars().count() + line.matched.chars().count() + line.after.chars().count();
        assert_eq!(line.matched, query);
        assert!(line.before.starts_with('…'), "{}", line.before);
        assert!(line.after.ends_with('…'), "{}", line.after);
        assert!(whole <= MAX_MATCHED_LINE_CHARS, "{whole}");
    }

    #[test]
    fn a_query_with_a_quote_is_found_in_the_escaped_json() {
        let temp = tempfile::tempdir().unwrap();
        write_session(temp.path(), FIRST, &[prompt(r#"Rename "cart" to basket"#)]);

        let ran = search(temp.path(), r#""cart" to"#, SearchScope::Prompts);

        assert_eq!(ran.end.found.len(), 1);
        assert_eq!(ran.end.found[0].line.matched, r#""cart" to"#);
    }

    #[test]
    fn a_character_whose_lowercase_is_longer_still_matches_in_place() {
        let temp = tempfile::tempdir().unwrap();
        write_session(temp.path(), FIRST, &[prompt("İstanbul cart total")]);

        let ran = search(temp.path(), "cart", SearchScope::Prompts);

        let line = &ran.end.found[0].line;
        assert_eq!(
            (
                line.before.as_str(),
                line.matched.as_str(),
                line.after.as_str()
            ),
            ("İstanbul ", "cart", " total")
        );
    }

    #[test]
    fn a_session_shows_its_first_match_once_and_the_search_stops_at_its_most_matches() {
        let temp = tempfile::tempdir().unwrap();
        for (index, id) in [FIRST, SECOND, THIRD].into_iter().enumerate() {
            write_session(
                temp.path(),
                id,
                &[prompt("First cart"), prompt("Second cart")],
            );
            age(temp.path(), id, 60 * u64::try_from(index).unwrap());
        }
        let limits = SearchLimits {
            matches: 2,
            ..NO_LIMITS
        };

        let ran = search_with(
            temp.path(),
            "cart",
            SearchScope::Prompts,
            limits,
            &AtomicBool::new(false),
        );

        let lines: Vec<String> = summary(&ran.end)
            .into_iter()
            .map(|(id, _, line)| format!("{id} {line}"))
            .collect();
        assert_eq!(
            lines,
            [
                format!("{FIRST} First [cart]"),
                format!("{SECOND} First [cart]")
            ]
        );
        assert_eq!(ran.end.outcome, SearchOutcome::MatchLimit { matches: 2 });
        assert_eq!(ran.end.searched, 2);
    }

    #[test]
    fn the_search_stops_at_its_time_limit_and_says_how_far_it_got() {
        let temp = tempfile::tempdir().unwrap();
        write_session(temp.path(), FIRST, &[prompt("cart")]);
        let limits = SearchLimits {
            time: Duration::ZERO,
            ..NO_LIMITS
        };

        let ran = search_with(
            temp.path(),
            "cart",
            SearchScope::Prompts,
            limits,
            &AtomicBool::new(false),
        );

        assert_eq!(ran.end.outcome, SearchOutcome::TimeLimit { seconds: 0 });
        assert_eq!((ran.end.searched, ran.end.total), (0, 1));
        assert!(ran.end.found.is_empty());
    }

    #[test]
    fn a_cancelled_search_stops_and_sends_no_more_progress() {
        let temp = tempfile::tempdir().unwrap();
        write_session(temp.path(), FIRST, &[prompt("cart")]);
        let cancel = AtomicBool::new(true);

        let ran = search_with(
            temp.path(),
            "cart",
            SearchScope::Prompts,
            NO_LIMITS,
            &cancel,
        );

        assert_eq!(ran.end.outcome, SearchOutcome::Cancelled);
        assert!(ran.progress.is_empty());
    }

    #[test]
    fn a_search_whose_client_is_gone_stops_at_its_first_progress() {
        let temp = tempfile::tempdir().unwrap();
        write_session(temp.path(), FIRST, &[prompt("cart")]);
        write_session(temp.path(), SECOND, &[prompt("cart")]);
        let folder = account(temp.path());
        let cancel = AtomicBool::new(false);
        let mut reports = 0;

        let end = run(
            &Search {
                id: SessionSearchId::new(7),
                account: &folder,
                query: "cart",
                scope: SearchScope::Prompts,
                limits: NO_LIMITS,
                cancel: &cancel,
            },
            &mut |_| {
                reports += 1;
                false
            },
        );

        assert_eq!(end.outcome, SearchOutcome::Cancelled);
        assert_eq!((reports, end.searched), (1, 1));
    }

    #[test]
    fn the_progress_comes_newest_first_and_ends_with_the_last_count() {
        let temp = tempfile::tempdir().unwrap();
        write_session(temp.path(), FIRST, &[prompt("cart one")]);
        write_session(temp.path(), SECOND, &[prompt("nothing")]);
        write_session(temp.path(), THIRD, &[prompt("cart three")]);
        age(temp.path(), FIRST, 120);
        age(temp.path(), SECOND, 60);

        let ran = search(temp.path(), "cart", SearchScope::Prompts);

        let steps: Vec<(u32, u32, Vec<&str>)> = ran
            .progress
            .iter()
            .map(|progress| {
                let ids = progress
                    .found
                    .iter()
                    .map(|found| found.session.id.as_str())
                    .collect();
                (progress.searched, progress.total, ids)
            })
            .collect();
        assert_eq!(
            steps,
            [
                (1, 3, vec![THIRD]),
                (2, 3, vec![]),
                (3, 3, vec![FIRST]),
                (3, 3, vec![]),
            ]
        );
        assert!(
            ran.progress
                .iter()
                .all(|progress| progress.search == SessionSearchId::new(7))
        );
    }

    #[test]
    fn a_query_is_taken_trimmed_with_its_whitespace_collapsed() {
        assert_eq!(query_words("  cart \n\t total "), "cart total");
    }

    #[test]
    fn a_text_folds_the_same_whether_it_is_ascii_or_not() {
        let by_character =
            |text: &str| -> String { text.chars().flat_map(char::to_lowercase).collect() };

        for text in [
            r#"{"Cart":"TOTAL"}"#,
            "İstanbul ΣΑΣ Cart",
            "KELVIN \u{212A}",
        ] {
            assert_eq!(fold(text), by_character(text), "{text}");
        }
    }

    #[test]
    fn an_answer_whose_tool_input_holds_a_user_object_is_still_searched() {
        let temp = tempfile::tempdir().unwrap();
        let line = json!({"type": "assistant", "message": {"content": [
            {"type": "text", "text": "The cart total is fixed."},
            {"type": "tool_use", "id": "t1", "name": "Write",
             "input": {"message": {"type": "user", "content": "a fixture"}}}
        ]}});
        write_session(temp.path(), FIRST, &[prompt("Hello"), line]);

        let ran = search(temp.path(), "cart total", SearchScope::PromptsAndAnswers);

        assert_eq!(
            summary(&ran.end),
            [(
                FIRST.to_owned(),
                Speaker::Claude,
                "The [cart total] is fixed.".to_owned()
            )]
        );
        assert_eq!(ran.end.found[0].session.turns, 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_session_name_linked_to_a_device_is_skipped_at_once() {
        let temp = tempfile::tempdir().unwrap();
        write_session(temp.path(), FIRST, &[prompt("cart")]);
        let link = temp
            .path()
            .join(PROJECTS_FOLDER)
            .join("-srv-work-shop")
            .join(format!("{SECOND}.jsonl"));
        std::os::unix::fs::symlink("/dev/zero", link).unwrap();
        let claude = temp.path().to_owned();
        let (sender, receiver) = std::sync::mpsc::channel();

        // A device never ends: the search runs in a thread the test can leave behind.
        std::thread::spawn(move || {
            let _ = sender.send(search(&claude, "cart", SearchScope::Prompts).end);
        });

        let end = receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("a search that skips the device");
        assert_eq!(end.outcome, SearchOutcome::Complete);
        assert_eq!((end.searched, end.total), (2, 2));
        assert_eq!(
            summary(&end),
            [(FIRST.to_owned(), Speaker::User, "[cart]".to_owned())]
        );
    }
}
