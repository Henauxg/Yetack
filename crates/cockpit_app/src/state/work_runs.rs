//! Runs of the agent's work between its messages: thinking and tool calls in a row fold into one
//! line that says what they did, such as "Ran 4 commands, read 1 file, thought 2 times". The
//! notice of a background task that finished folds in too, between two pieces of work: a run
//! starts and ends on work. The agent's text, a card, a subagent, any other notice and a call that
//! waits for approval end a run, and so does the "New" divider. A run holds the work of one
//! agent: the items of a subagent whose call sits in older messages start a run of their own.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::PathBuf;

use cockpit_protocol::{ItemBody, ItemId, NoticeKind, ToolCall, ToolKind, TranscriptItem};

use super::call_stage::CallStage;
use super::chat_rows::Row;
use super::tool_shape::{self, ToolAction};
use super::transcript::PageStarts;
use super::{AgentEntry, AppState, actions};
use crate::format;

/// A run shorter than this shows its rows as they are.
const MIN_RUN: usize = 2;

/// A part of the main conversation, as indexes into its rows: one row, or a run that folds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unit {
    Row(usize),
    Run(Range<usize>),
}

impl Unit {
    /// The index of its first row.
    pub fn first(&self) -> usize {
        match self {
            Self::Row(index) => *index,
            Self::Run(range) => range.start,
        }
    }

    /// Its rows, among the `rows` it indexes.
    pub fn rows<'rows, 'items>(&self, rows: &'rows [Row<'items>]) -> &'rows [Row<'items>] {
        let held = match self {
            Self::Row(index) => rows.get(*index..=*index),
            Self::Run(range) => rows.get(range.clone()),
        };
        held.unwrap_or_default()
    }
}

/// The rows grouped into runs, in order. A run holds the work of one agent: its rows have the same
/// parent. A run ends before the row that holds `divider`, so that the "New" divider stays above
/// new rows only.
pub fn units(rows: &[Row<'_>], awaiting: &BTreeSet<ItemId>, divider: Option<ItemId>) -> Vec<Unit> {
    let mut units = Vec::new();
    let mut start = 0;
    while let Some(head) = rows.get(start) {
        let parent = head.first().parent;
        let mut end = start;
        while let Some(row) = rows.get(end) {
            let starts_new = end > start
                && (row.first().parent != parent || divider.is_some_and(|id| holds(row, id)));
            if !folds(row, awaiting) || starts_new || (end == start && is_task_notice(row)) {
                break;
            }
            end += 1;
        }
        // The step line runs along work only: a notice at the run's end stays a row of its own.
        while end > start && rows.get(end - 1).is_some_and(is_task_notice) {
            end -= 1;
        }
        if end - start >= MIN_RUN {
            units.push(Unit::Run(start..end));
            start = end;
        } else {
            units.push(Unit::Row(start));
            start += 1;
        }
    }
    units
}

/// Whether a row is work that folds: thinking, a call, a run of reads, a skill, or the notice of
/// a background task that finished.
fn folds(row: &Row<'_>, awaiting: &BTreeSet<ItemId>) -> bool {
    let first = row.first();
    if awaiting.contains(&first.id) {
        return false;
    }
    match row {
        Row::Explored { .. } | Row::Skill { .. } => true,
        Row::Item(item) => {
            matches!(item.body, ItemBody::Thinking { .. } | ItemBody::ToolCall(_))
                || is_task_notice(row)
        }
    }
}

/// Whether a row is the notice of a background task that finished. A stop or a failure is not:
/// it stays on its own line.
fn is_task_notice(row: &Row<'_>) -> bool {
    matches!(
        row,
        Row::Item(TranscriptItem {
            body: ItemBody::Notice {
                kind: NoticeKind::TaskDone,
                ..
            },
            ..
        })
    )
}

fn holds(row: &Row<'_>, item: ItemId) -> bool {
    row.items().iter().any(|held| held.id == item)
}

/// The item that names the run of `rows`. The run keeps it when an older page extends it. The notice
/// of a finished task and a skill's instructions name no run: a page can start with one, and the run
/// then starts at the work after it.
pub fn run_name(rows: &[Row<'_>], page_starts: &PageStarts) -> Option<ItemId> {
    let work: Vec<&TranscriptItem> = rows
        .iter()
        .filter(|row| !is_task_notice(row))
        .flat_map(|row| match row {
            Row::Skill { call, .. } => vec![*call],
            Row::Item(_) | Row::Explored { .. } => row.items(),
        })
        .collect();
    page_starts.name(&work)
}

/// Whether an older page added rows to the group that `name` names, a run of work or of reads:
/// it then starts with another item, `first`.
pub fn is_extended(name: ItemId, first: ItemId) -> bool {
    name != first
}

/// Whether each group the chat drew shows its rows until a click decides. A group does if an older
/// page made it of a single row that the user had opened. The first draw of a group decides, so a
/// group that was there before the page keeps its fold. `Fold` names a fold of the app.
#[derive(Debug)]
pub struct OpenedGroups<Fold>(BTreeMap<Fold, bool>);

/// The folds that can have the name of a group and be in it.
#[derive(Debug, Clone, Copy)]
pub struct NamedFolds<Fold> {
    /// The run of reads, in a run of work.
    pub reads: Fold,
    /// The item itself.
    pub row: Fold,
}

impl<Fold> Default for OpenedGroups<Fold> {
    fn default() -> Self {
        Self(BTreeMap::new())
    }
}

impl<Fold: Copy + Ord> OpenedGroups<Fold> {
    /// Whether `group` shows its rows until a click decides. `named` holds the folds with its name,
    /// and `decided` gives the user's decision for a fold. `extended`: see [`is_extended`].
    pub fn opens(
        &mut self,
        group: Fold,
        extended: bool,
        named: NamedFolds<Fold>,
        decided: impl Fn(Fold) -> Option<bool>,
    ) -> bool {
        let Self(known) = self;
        if let Some(opens) = known.get(&group) {
            return *opens;
        }
        // A run of work can take in the reads that an earlier page or new work made of the row.
        let shown = decided(named.reads)
            .or_else(|| known.get(&named.reads).copied())
            .or_else(|| decided(named.row));
        let opens = extended && shown == Some(true);
        known.insert(group, opens);
        opens
    }

    /// Forgets the answers for `groups`, whose row is on its own: the messages around it left the
    /// app, and an older page can make the group again.
    pub fn forget(&mut self, groups: impl IntoIterator<Item = Fold>) {
        let Self(known) = self;
        for group in groups {
            known.remove(&group);
        }
    }
}

/// The index of the unit that ends the conversation's work: the last one, past the notices of
/// finished tasks after it. A run open while its turn works stays open when such a notice comes:
/// the next work joins the run again.
pub fn last_work_unit(rows: &[Row<'_>], units: &[Unit]) -> usize {
    units
        .iter()
        .rposition(|unit| match unit {
            Unit::Row(index) => !rows.get(*index).is_some_and(is_task_notice),
            Unit::Run(_) => true,
        })
        .unwrap_or_else(|| units.len().saturating_sub(1))
}

/// How many units hold new items, from `first_new` on: the count the chat's jump button shows. A
/// run counts once, as it shows.
pub fn new_units(rows: &[Row<'_>], units: &[Unit], first_new: Option<ItemId>) -> usize {
    let Some(first_new) = first_new else {
        return 0;
    };
    units
        .iter()
        .filter(|unit| {
            unit.rows(rows).iter().any(|row| {
                let first = row.first();
                first.id >= first_new && actions::is_counted(first)
            })
        })
        .count()
}

/// The count the chat's jump button shows: the units that hold the entries that came while the
/// chat was scrolled up. A run counts once, as it shows.
pub fn waiting_units(
    state: &AppState,
    entry: &AgentEntry,
    rows: &[Row<'_>],
    units: &[Unit],
) -> usize {
    let scrolled_up = state.ui.chat_scrolled_up.get(&entry.id());
    scrolled_up.map_or(0, |&last_seen| {
        new_units(rows, units, actions::first_new_entry(entry, last_seen))
    })
}

/// Whether a run of `items` shows its rows until a click decides: while a call of it runs, while
/// it `ends_working_turn`, and while a quote being written holds a passage of it, which the quote
/// finds on the page only.
pub fn opens_by_default(
    summary: &WorkSummary,
    items: &[&TranscriptItem],
    ends_working_turn: bool,
    quoted: impl Fn(ItemId) -> bool,
) -> bool {
    summary.running || ends_working_turn || items.iter().any(|item| quoted(item.id))
}

/// What a run did, for its line.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WorkSummary {
    commands: usize,
    /// The files read, each once.
    files_read: BTreeSet<PathBuf>,
    searches: usize,
    /// The files edited, each once.
    files_edited: BTreeSet<PathBuf>,
    /// Calls of any other tool: a skill, a web fetch, an MCP tool.
    other_calls: usize,
    thoughts: usize,
    /// Background tasks that finished, whose notices the run holds.
    tasks_finished: usize,
    pub failed: usize,
    /// A call of the run still runs, or waits for approval.
    pub running: bool,
    /// The kinds of the calls that still run, whose verb the line says as under way.
    running_kinds: BTreeSet<CallKind>,
}

/// A kind of call, as the run's line counts it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum CallKind {
    Command,
    Read,
    Search,
    Edit,
    Other,
}

/// The file a call changes. Some programs tell the file without its lines.
fn edited_file(call: &ToolCall) -> Option<&PathBuf> {
    match (&call.edit, &call.kind) {
        (Some(edit), _) => Some(&edit.path),
        (None, Some(ToolKind::FileEdit { path })) => Some(path),
        (None, _) => None,
    }
}

impl CallKind {
    fn of(call: &ToolCall) -> Self {
        if edited_file(call).is_some() {
            return Self::Edit;
        }
        match ToolAction::of(call) {
            ToolAction::Command => Self::Command,
            ToolAction::Read => Self::Read,
            ToolAction::Search => Self::Search,
            ToolAction::Skill | ToolAction::Other => Self::Other,
        }
    }

    fn verbs(self) -> Verbs {
        match self {
            Self::Command => Verbs {
                ended: "ran",
                under_way: "running",
            },
            Self::Read => Verbs {
                ended: "read",
                under_way: "reading",
            },
            Self::Search => Verbs {
                ended: "searched",
                under_way: "searching",
            },
            Self::Edit => Verbs {
                ended: "edited",
                under_way: "editing",
            },
            Self::Other => Verbs {
                ended: "used",
                under_way: "using",
            },
        }
    }
}

/// The verb of a kind of call once its calls ended, and while one runs.
struct Verbs {
    ended: &'static str,
    under_way: &'static str,
}

impl WorkSummary {
    pub fn of(rows: &[Row<'_>]) -> Self {
        let mut summary = Self::default();
        for item in rows.iter().flat_map(Row::items) {
            summary.add(item);
        }
        summary
    }

    fn add(&mut self, item: &TranscriptItem) {
        let call = match &item.body {
            ItemBody::Thinking { .. } => {
                self.thoughts += 1;
                return;
            }
            ItemBody::ToolCall(call) => call,
            ItemBody::Notice { kind, .. } => {
                if *kind == NoticeKind::TaskDone {
                    self.tasks_finished += 1;
                }
                return;
            }
            _ => return,
        };
        let kind = CallKind::of(call);
        match CallStage::new(call, false) {
            CallStage::Failed => self.failed += 1,
            CallStage::Running | CallStage::AwaitsApproval => {
                self.running = true;
                self.running_kinds.insert(kind);
            }
            CallStage::Done => {}
        }
        match kind {
            CallKind::Edit => {
                self.files_edited.extend(edited_file(call).cloned());
            }
            CallKind::Command => self.commands += 1,
            CallKind::Read => {
                self.files_read.insert(tool_shape::read_file(call));
            }
            CallKind::Search => self.searches += 1,
            CallKind::Other => self.other_calls += 1,
        }
    }

    /// The verb of `kind`: "ran" once its calls ended, "running" while one runs.
    fn verb(&self, kind: CallKind) -> &'static str {
        let verbs = kind.verbs();
        if self.running_kinds.contains(&kind) {
            verbs.under_way
        } else {
            verbs.ended
        }
    }

    /// "Ran 4 commands, read 1 file, thought 2 times", and "Running 2 commands, read 1 file" while
    /// a command runs.
    pub fn words(&self) -> String {
        let mut parts = Vec::new();
        if self.commands > 0 {
            let verb = self.verb(CallKind::Command);
            parts.push(counted(verb, self.commands, "command", "commands"));
        }
        if !self.files_read.is_empty() {
            let verb = self.verb(CallKind::Read);
            parts.push(counted(verb, self.files_read.len(), "file", "files"));
        }
        if self.searches > 0 {
            parts.push(times(self.verb(CallKind::Search), self.searches));
        }
        if !self.files_edited.is_empty() {
            let verb = self.verb(CallKind::Edit);
            parts.push(counted(verb, self.files_edited.len(), "file", "files"));
        }
        if self.other_calls > 0 {
            let verb = self.verb(CallKind::Other);
            parts.push(counted(verb, self.other_calls, "tool", "tools"));
        }
        if self.thoughts > 0 {
            parts.push(times("thought", self.thoughts));
        }
        if self.tasks_finished > 0 {
            let tasks = format::count(self.tasks_finished, "background task", "background tasks");
            parts.push(format!("{tasks} finished"));
        }
        capitalized(&parts.join(", "))
    }
}

/// "ran 1 command", "ran 4 commands".
fn counted(verb: &str, number: usize, singular: &str, plural: &str) -> String {
    format!("{verb} {}", format::count(number, singular, plural))
}

/// "thought once", "thought 2 times".
fn times(verb: &str, number: usize) -> String {
    if number == 1 {
        format!("{verb} once")
    } else {
        format!("{verb} {number} times")
    }
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::{EditTexts, FileEdit, HistoryPage, OlderItems, ToolCallStatus};
    use serde_json::json;

    use crate::state::chat_rows;
    use crate::state::transcript::Transcript;

    use super::*;

    fn item(id: u32, body: ItemBody) -> TranscriptItem {
        TranscriptItem {
            id: ItemId::new(id),
            parent: None,
            body,
        }
    }

    fn call(id: u32, tool: &str, summary: &str, status: ToolCallStatus) -> TranscriptItem {
        item(
            id,
            ItemBody::ToolCall(ToolCall {
                tool: tool.to_owned(),
                summary: summary.to_owned(),
                kind: None,
                input: json!({}),
                status,
                output: None,
                exit_code: None,
                edit: None,
            }),
        )
    }

    fn bash(id: u32) -> TranscriptItem {
        call(id, "Bash", "cargo test", ToolCallStatus::Done)
    }

    fn thinking(id: u32) -> TranscriptItem {
        item(
            id,
            ItemBody::Thinking {
                text: "The lexer counts from 0.".to_owned(),
            },
        )
    }

    fn text(id: u32) -> TranscriptItem {
        item(
            id,
            ItemBody::AssistantText {
                markdown: "Fixed.".to_owned(),
                sent_at: None,
            },
        )
    }

    #[test]
    fn work_between_messages_folds_and_a_lone_call_stays() {
        let items = [
            thinking(1),
            bash(2),
            bash(3),
            text(4),
            bash(5),
            text(6),
            thinking(7),
            bash(8),
        ];
        let rows: Vec<Row<'_>> = items.iter().map(Row::Item).collect();

        assert_eq!(
            units(&rows, &BTreeSet::new(), None),
            [
                Unit::Run(0..3),
                Unit::Row(3),
                Unit::Row(4),
                Unit::Row(5),
                Unit::Run(6..8),
            ]
        );
    }

    fn task(id: u32, kind: NoticeKind, text: &str) -> TranscriptItem {
        item(
            id,
            ItemBody::Notice {
                text: text.to_owned(),
                detail: None,
                kind,
            },
        )
    }

    /// The first page starts with a finished task's notice, which starts no run: the run there is
    /// named by the work after it.
    #[test]
    fn a_page_that_starts_with_a_notice_names_the_run_by_its_work() {
        let mut transcript = Transcript::default();
        let done = task(10, NoticeKind::TaskDone, "Agent \"Bench\" finished");
        let mut names = Vec::new();
        for page in [vec![done, bash(11), bash(12)], vec![bash(8), bash(9)]] {
            transcript.merge_page(HistoryPage {
                items: page,
                older_items: OlderItems::Exist,
                ancestors: Vec::new(),
            });
            let rows: Vec<Row<'_>> = transcript.items().map(Row::Item).collect();
            let units = units(&rows, &BTreeSet::new(), None);
            let run = units.iter().find(|unit| matches!(unit, Unit::Run(_)));
            names.push(run.and_then(|run| run_name(run.rows(&rows), transcript.page_starts())));
        }

        assert_eq!(names, [Some(ItemId::new(11)); 2]);
    }

    #[test]
    fn only_an_older_page_extends_a_run() {
        let mut transcript = Transcript::default();
        let mut extended = Vec::new();
        let mut note = |transcript: &Transcript| {
            let rows: Vec<Row<'_>> = transcript.items().map(Row::Item).collect();
            let name = run_name(&rows, transcript.page_starts()).unwrap();
            extended.push(is_extended(name, rows[0].first().id));
        };
        transcript.merge_page(HistoryPage {
            items: vec![bash(11)],
            older_items: OlderItems::Exist,
            ancestors: Vec::new(),
        });
        note(&transcript);
        transcript.append(bash(12));
        note(&transcript);
        transcript.merge_page(HistoryPage {
            items: vec![bash(10)],
            older_items: OlderItems::Exist,
            ancestors: Vec::new(),
        });
        note(&transcript);

        assert_eq!(extended, [false, false, true]);
    }

    const ROW: &str = "row";
    const READS: &str = "reads";
    const RUN: &str = "run";
    const NAMED: NamedFolds<&str> = NamedFolds {
        reads: READS,
        row: ROW,
    };

    /// Whether each of `groups` opens, drawn one after the other, with the folds the user `opened`
    /// and `closed`.
    fn opens(groups: &[(&'static str, bool)], opened: &[&str], closed: &[&str]) -> Vec<bool> {
        let mut known = OpenedGroups::default();
        let decided = |fold: &str| {
            let open = opened.contains(&fold).then_some(true);
            open.or(closed.contains(&fold).then_some(false))
        };
        groups
            .iter()
            .map(|(group, extended)| known.opens(*group, *extended, NAMED, decided))
            .collect()
    }

    #[test]
    fn a_group_an_older_page_makes_of_an_opened_row_opens() {
        assert_eq!(opens(&[(RUN, true)], &[ROW], &[]), [true]);
        assert_eq!(opens(&[(RUN, true)], &[], &[]), [false]);
        assert_eq!(opens(&[(RUN, true)], &[READS], &[]), [true]);
        assert_eq!(
            opens(&[(READS, true), (RUN, true)], &[ROW], &[]),
            [true, true],
            "the next page makes a run of work of the reads"
        );
    }

    #[test]
    fn a_group_that_was_there_keeps_its_fold_when_a_page_extends_it() {
        assert_eq!(
            opens(&[(RUN, false), (RUN, true)], &[ROW], &[]),
            [false, false]
        );
        assert_eq!(
            opens(&[(READS, false), (RUN, true)], &[ROW], &[]),
            [false, false],
            "the reads that new work made of the row were closed"
        );
        assert_eq!(opens(&[(RUN, true)], &[ROW], &[READS]), [false]);
    }

    #[test]
    fn a_group_stays_open_once_the_user_closes_its_row() {
        let mut known = OpenedGroups::default();
        let first = known.opens(RUN, true, NAMED, |fold| (fold == ROW).then_some(true));
        let later = known.opens(RUN, true, NAMED, |fold| (fold == ROW).then_some(false));

        assert_eq!([first, later], [true, true]);
    }

    #[test]
    fn a_group_made_again_of_a_row_opened_since_opens() {
        let mut known = OpenedGroups::default();
        let first = known.opens(RUN, true, NAMED, |_| None);
        known.forget([READS, RUN]);
        let again = known.opens(RUN, true, NAMED, |fold| (fold == ROW).then_some(true));

        assert_eq!([first, again], [false, true]);
    }

    /// The first page starts with a skill's instructions, whose call the older page brings.
    #[test]
    fn a_page_that_starts_with_a_skills_instructions_names_the_run_by_its_work() {
        let mut transcript = Transcript::default();
        let mut skill = call(9, "Skill", "review", ToolCallStatus::Done);
        if let ItemBody::ToolCall(call) = &mut skill.body {
            call.input = json!({"skill": "review"});
        }
        let instructions = item(
            10,
            ItemBody::Notice {
                text: cockpit_protocol::skill_instructions_title("review"),
                detail: Some("Look for bugs.".to_owned()),
                kind: NoticeKind::Plain,
            },
        );
        let mut runs = Vec::new();
        for page in [vec![instructions, bash(11), bash(12)], vec![bash(8), skill]] {
            transcript.merge_page(HistoryPage {
                items: page,
                older_items: OlderItems::Exist,
                ancestors: Vec::new(),
            });
            let items: Vec<&TranscriptItem> = transcript.items().collect();
            let rows = chat_rows::rows(&items, &BTreeSet::new(), None);
            let units = units(&rows, &BTreeSet::new(), None);
            let run = units.iter().find(|unit| matches!(unit, Unit::Run(_)));
            let held = run.map(|run| run.rows(&rows)).unwrap_or_default();
            runs.push((run_name(held, transcript.page_starts()), held.len()));
        }

        let eleven = Some(ItemId::new(11));
        assert_eq!(runs, [(eleven, 2), (eleven, 4)]);
    }

    /// While the turn works, the run before a finished task's notice still ends its work: it stays
    /// open, and the work after the notice joins it.
    #[test]
    fn a_finished_tasks_notice_after_the_last_run_leaves_it_last() {
        let done = |id| task(id, NoticeKind::TaskDone, "Agent \"Bench\" finished");
        let ending = [bash(1), bash(2), done(3), done(4)];
        let replied = [bash(1), bash(2), done(3), text(4)];
        let last = |items: &[TranscriptItem]| {
            let rows: Vec<Row<'_>> = items.iter().map(Row::Item).collect();
            let units = units(&rows, &BTreeSet::new(), None);
            last_work_unit(&rows, &units)
        };

        assert_eq!((last(&ending), last(&replied)), (0, 2));
    }

    /// A skill's instructions come as a notice too, which is no background task.
    #[test]
    fn a_skills_instructions_count_as_no_background_task() {
        let mut skill = call(2, "Skill", "review", ToolCallStatus::Done);
        if let ItemBody::ToolCall(call) = &mut skill.body {
            call.input = json!({"skill": "review"});
        }
        let instructions = item(
            3,
            ItemBody::Notice {
                text: cockpit_protocol::skill_instructions_title("review"),
                detail: Some("Check each column.".to_owned()),
                kind: NoticeKind::Plain,
            },
        );
        let items = [bash(1), skill, instructions];
        let refs: Vec<&TranscriptItem> = items.iter().collect();
        let rows = chat_rows::rows(&refs, &BTreeSet::new(), None);

        assert_eq!(WorkSummary::of(&rows).words(), "Ran 1 command, used 1 tool");
    }

    #[test]
    fn a_run_starts_and_ends_on_work_so_a_notice_at_its_edge_stays_a_row() {
        let done = |id| task(id, NoticeKind::TaskDone, "Agent \"Bench\" finished");
        let items = [
            text(1),
            done(2),
            bash(3),
            done(4),
            bash(5),
            done(6),
            done(7),
            text(8),
            bash(9),
            done(10),
        ];
        let rows: Vec<Row<'_>> = items.iter().map(Row::Item).collect();

        assert_eq!(
            units(&rows, &BTreeSet::new(), None),
            [
                Unit::Row(0),
                Unit::Row(1),
                Unit::Run(2..5),
                Unit::Row(5),
                Unit::Row(6),
                Unit::Row(7),
                Unit::Row(8),
                Unit::Row(9),
            ]
        );
    }

    /// The texts are Claude Code's own. A command that ended as it should "completed", whatever
    /// its exit code: a real failure has the status "failed".
    #[test]
    fn a_finished_background_task_folds_into_the_run_and_a_stop_or_a_failure_ends_it() {
        let items = [
            bash(1),
            task(
                2,
                NoticeKind::TaskDone,
                "Background command \"make\" completed (exit code 0)",
            ),
            bash(3),
            task(4, NoticeKind::TaskDone, "Monitor \"tail\" stream ended"),
            bash(5),
            task(
                6,
                NoticeKind::TaskDone,
                "Background command \"rg TODO\" completed (exit code 1: No matches found)",
            ),
            bash(7),
            task(
                8,
                NoticeKind::TaskStopped,
                "Background command \"make\" was stopped after reaching its background time limit",
            ),
            bash(9),
            task(
                10,
                NoticeKind::TaskFailed,
                "Background command \"make\" failed with exit code 2",
            ),
            bash(11),
            task(12, NoticeKind::Message, "The subagent's report"),
            bash(13),
        ];
        let rows: Vec<Row<'_>> = items.iter().map(Row::Item).collect();

        let units = units(&rows, &BTreeSet::new(), None);
        let first_run = rows.get(0..7).map(WorkSummary::of).map(|run| run.words());

        assert_eq!(
            units,
            [
                Unit::Run(0..7),
                Unit::Row(7),
                Unit::Row(8),
                Unit::Row(9),
                Unit::Row(10),
                Unit::Row(11),
                Unit::Row(12),
            ]
        );
        assert_eq!(
            first_run.as_deref(),
            Some("Ran 4 commands, 3 background tasks finished")
        );
    }

    #[test]
    fn a_call_waiting_for_approval_and_the_new_divider_end_a_run() {
        let items = [bash(1), bash(2), bash(3), bash(4), bash(5)];
        let rows: Vec<Row<'_>> = items.iter().map(Row::Item).collect();
        let awaiting = BTreeSet::from([ItemId::new(3)]);

        assert_eq!(
            units(&rows, &awaiting, Some(ItemId::new(5))),
            [Unit::Run(0..2), Unit::Row(2), Unit::Row(3), Unit::Row(4),]
        );
    }

    #[test]
    fn work_under_another_parent_starts_another_run() {
        let mut orphans = [bash(3), bash(4)];
        for orphan in &mut orphans {
            orphan.parent = Some(ItemId::new(99));
        }
        let [orphan_3, orphan_4] = orphans;
        let items = [bash(1), bash(2), orphan_3, orphan_4];
        let rows: Vec<Row<'_>> = items.iter().map(Row::Item).collect();

        assert_eq!(
            units(&rows, &BTreeSet::new(), None),
            [Unit::Run(0..2), Unit::Run(2..4)]
        );
    }

    #[test]
    fn a_new_run_counts_once_for_the_jump_to_the_latest() {
        let items = [text(1), bash(2), thinking(3), bash(4), text(5)];
        let rows: Vec<Row<'_>> = items.iter().map(Row::Item).collect();
        let first_new = Some(ItemId::new(2));
        let units = units(&rows, &BTreeSet::new(), first_new);

        assert_eq!(new_units(&rows, &units, first_new), 2);
        assert_eq!(new_units(&rows, &units, None), 0);
    }

    #[test]
    fn a_new_run_of_reads_counts_once_for_the_jump_to_the_latest() {
        let read = |id: u32| call(id, "Read", "src/lexer.rs", ToolCallStatus::Done);
        let items = [read(1), text(2), read(3), read(4), read(5)];
        let refs: Vec<&TranscriptItem> = items.iter().collect();
        let first_new = Some(ItemId::new(2));
        let rows = chat_rows::rows(&refs, &BTreeSet::new(), first_new);
        let units = units(&rows, &BTreeSet::new(), first_new);

        assert_eq!(new_units(&rows, &units, first_new), 2);
    }

    #[test]
    fn an_edit_without_its_lines_counts_as_an_edited_file() {
        let path = PathBuf::from("/home/dev/calc/notes.md");
        let mut write = call(1, "Edit", "notes.md", ToolCallStatus::Done);
        if let ItemBody::ToolCall(call) = &mut write.body {
            call.kind = Some(ToolKind::FileEdit { path });
        }

        let summary = WorkSummary::of(&[Row::Item(&write)]);

        assert_eq!(summary.words(), "Edited 1 file");
    }

    #[test]
    fn a_run_says_what_it_did() {
        let mut edit = call(5, "Edit", "src/lexer.rs", ToolCallStatus::Done);
        if let ItemBody::ToolCall(call) = &mut edit.body {
            call.edit = Some(FileEdit {
                path: PathBuf::from("/home/dev/calc/src/lexer.rs"),
                old_text: "0".to_owned(),
                new_text: "1".to_owned(),
                texts: EditTexts::Kept,
            });
        }
        let items = [
            thinking(1),
            bash(2),
            call(3, "Read", "src/lexer.rs", ToolCallStatus::Done),
            call(4, "Read", "src/lexer.rs", ToolCallStatus::Done),
            edit,
            call(6, "Grep", "column", ToolCallStatus::Failed),
            thinking(7),
            bash(8),
        ];
        let rows: Vec<Row<'_>> = items.iter().map(Row::Item).collect();

        let summary = WorkSummary::of(&rows);

        assert_eq!(
            summary.words(),
            "Ran 2 commands, read 1 file, searched once, edited 1 file, thought 2 times"
        );
        assert_eq!(summary.failed, 1);
        assert!(!summary.running);
    }

    #[test]
    fn a_run_counts_shell_commands_by_what_they_do() {
        let shell = |id: u32, command: &str, kind: ToolKind| {
            let mut item = call(id, "Shell", command, ToolCallStatus::Done);
            if let ItemBody::ToolCall(call) = &mut item.body {
                call.kind = Some(kind);
            }
            item
        };
        let read = || ToolKind::FileRead {
            path: PathBuf::from("/work/app/a.rs"),
        };
        let items = [
            shell(1, "cargo test", ToolKind::Command),
            shell(2, "cat a.rs", read()),
            shell(3, "sed -n 1,20p a.rs", read()),
            shell(4, "rg total", ToolKind::Search),
        ];
        let rows: Vec<Row<'_>> = items.iter().map(Row::Item).collect();

        assert_eq!(
            WorkSummary::of(&rows).words(),
            "Ran 1 command, read 1 file, searched once"
        );
    }

    #[test]
    fn a_run_says_the_kind_of_its_running_call_as_under_way() {
        let items = [
            call(1, "Read", "CHANGELOG.md", ToolCallStatus::Done),
            bash(2),
            call(3, "Bash", "cargo test parser", ToolCallStatus::Running),
            thinking(4),
        ];
        let rows: Vec<Row<'_>> = items.iter().map(Row::Item).collect();

        let summary = WorkSummary::of(&rows);

        assert_eq!(
            summary.words(),
            "Running 2 commands, read 1 file, thought once"
        );
        assert!(summary.running);
    }

    #[test]
    fn a_run_says_every_kind_of_running_call_as_under_way() {
        let mut edit = call(4, "Edit", "src/lexer.rs", ToolCallStatus::Running);
        if let ItemBody::ToolCall(call) = &mut edit.body {
            call.edit = Some(FileEdit {
                path: PathBuf::from("/home/dev/calc/src/lexer.rs"),
                old_text: "0".to_owned(),
                new_text: "1".to_owned(),
                texts: EditTexts::Kept,
            });
        }
        let items = [
            call(1, "Bash", "cargo test", ToolCallStatus::Running),
            call(2, "Read", "src/lexer.rs", ToolCallStatus::Running),
            call(3, "Grep", "column", ToolCallStatus::Running),
            edit,
            call(5, "WebFetch", "docs.rs", ToolCallStatus::Running),
            thinking(6),
        ];
        let rows: Vec<Row<'_>> = items.iter().map(Row::Item).collect();

        assert_eq!(
            WorkSummary::of(&rows).words(),
            "Running 1 command, reading 1 file, searching once, editing 1 file, using 1 tool, thought once"
        );
    }

    #[test]
    fn a_run_opens_while_it_runs_ends_a_working_turn_or_holds_a_quote() {
        let bash = |id, status| call(id, "Bash", "cargo test", status);
        let (done, other) = (bash(1, ToolCallStatus::Done), bash(2, ToolCallStatus::Done));
        let running = bash(3, ToolCallStatus::Running);
        let items = [&done, &other];
        let opens = |items: &[&TranscriptItem], ends_turn, quoted: Option<u32>| {
            let rows: Vec<Row<'_>> = items.iter().copied().map(Row::Item).collect();
            opens_by_default(&WorkSummary::of(&rows), items, ends_turn, |item| {
                quoted.is_some_and(|quoted| item.get() == quoted)
            })
        };

        assert!(!opens(&items, false, None));
        assert!(opens(&items, true, None));
        assert!(opens(&items, false, Some(2)));
        assert!(opens(&[&done, &running], false, None));
    }
}
