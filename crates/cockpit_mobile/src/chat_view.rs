//! An agent's chat as its page draws it: the top bar's lines, the steps of its turns, and the
//! line of a turn that works.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use cockpit_app::machine::MachineId;
use cockpit_app::render::{DiffRow, Language};
use cockpit_app::state::agent_activity::WorkLine;
use cockpit_app::state::call_stage::{CallStage, StepState};
use cockpit_app::state::cards::{RequestAnswer, RequestDetail};
use cockpit_app::state::chat_rows::{self, CardLeaves, Row, TopItems};
use cockpit_app::state::machines::MachineName;
use cockpit_app::state::product::Product;
use cockpit_app::state::tool_shape::{self, ToolShape};
use cockpit_app::state::work_runs::{self, Unit, WorkSummary};
use cockpit_app::state::{
    AgentEntry, AppState, HistoryState, Revision, SentAnswer, actions, awaiting_approval, cards,
    file_edits, profiles, turn_end,
};
use cockpit_app::{format, path_style, render};
use cockpit_protocol::{
    AgentId, AgentStatus, AgentSummary, AllowOnce, AlwaysChoice, Approval, EditTexts, ItemBody,
    ItemId, NoticeKind, PendingId, Question, SignInWait, ToolCall, ToolCallStatus, TranscriptItem,
    TurnOutcome,
};

/// The most lines of a call's output its open line shows.
const OUTPUT_LINES: usize = 12;
/// The most bytes of a call's output its open line shows: one line can be a whole file.
const OUTPUT_BYTES: usize = 4096;

#[derive(Debug, Clone, PartialEq)]
pub struct ChatView {
    pub title: String,
    pub status: AgentStatus,
    pub status_class: String,
    /// The machine and the folder: "kestrel · /home/dev/tide-charts".
    pub place: String,
    pub history: HistoryLine,
    pub steps: Vec<Step>,
    /// A turn runs, or the agent's program starts: the line that says so ends the chat.
    pub work_line: Option<WorkLine>,
    /// How many new entries came while the chat is scrolled up, a run counting once. `None` at
    /// its end.
    pub new: Option<usize>,
}

/// What the chat of an agent shows from: a change of it builds the chat again.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatSource {
    revision: Revision,
    summary: AgentSummary,
    history: HistoryState,
    divider: Option<ItemId>,
    /// The last entry seen before the chat scrolled up, while it is. `Some(None)`: it was empty.
    scrolled_up: Option<Option<ItemId>>,
    /// The cards whose answer is on its way, whose buttons take no second tap.
    answers_sent: BTreeMap<PendingId, SentAnswer>,
    /// Why the last answer to a question was refused.
    answers_refused: BTreeMap<PendingId, String>,
    /// Today, which the messages' times name or leave out.
    day: String,
}

/// What `agent`'s chat shows from at `now`, or `None` once it is gone.
pub fn source(state: &AppState, agent: AgentId, now: SystemTime) -> Option<ChatSource> {
    let entry = state.agents.get(&agent)?;
    Some(ChatSource {
        revision: entry.transcript.revision(),
        summary: entry.summary.clone(),
        history: entry.transcript.history().clone(),
        divider: actions::new_divider(state, agent),
        scrolled_up: state.ui.chat_scrolled_up.get(&agent).copied(),
        answers_sent: entry.answers_sent.clone(),
        answers_refused: entry.answers_refused.clone(),
        day: format::local_day(now).to_string(),
    })
}

/// What the top of the chat says of the messages before the first one it holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HistoryLine {
    /// The chat starts at the conversation's start.
    Start,
    Loading,
    /// Older messages exist: a tap loads them.
    Older,
    /// The latest messages did not load, for this reason.
    Failed(String),
    /// The page before the first message held did not load, for this reason.
    OlderFailed(String),
}

/// What a tap folds or opens: a call, reads and searches in a row, or a run of work. A run and the
/// row it starts with can have the same name, and fold apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FoldKey {
    Call(ItemId),
    Explored(ItemId),
    Run(ItemId),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    /// The item that names the step.
    pub id: ItemId,
    pub shape: StepShape,
    /// The line that links a turn's steps goes on below this one.
    pub linked_below: bool,
    /// The "New" divider goes above the step: it holds the first new entry.
    pub new_above: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StepShape {
    /// Your message, whose Markdown's paths are relative to `folder`.
    User {
        text: String,
        /// How many images the message holds, which its bubble shows from the state.
        images: usize,
        folder: PathBuf,
        time: Option<String>,
    },
    /// The agent's Markdown, whose paths are relative to `folder`.
    Says {
        markdown: String,
        folder: PathBuf,
    },
    Thought,
    Call(CallLine),
    /// Reads and searches, or a run of work, folded into one line.
    Run {
        fold: FoldKey,
        words: String,
        failed: usize,
        state: StepState,
        /// Its steps show until a tap decides.
        opens: bool,
        /// An older page added steps to it (`work_runs::is_extended`).
        extended: bool,
        steps: Vec<Step>,
    },
    Notice {
        text: String,
        kind: NoticeKind,
    },
    Approval(ApprovalStep),
    Plan(PlanView),
    /// A question, whose picks the card reads from the drafts.
    Question {
        question: Question,
        /// Its answers are on their way, or its refusal.
        sent: Option<SentAnswer>,
        /// Why the last ones were refused.
        refusal: Option<String>,
    },
    /// The line under a turn: "Turn done at 15:12, in 6 min 12 s, $0.62 at API prices".
    TurnEnd {
        text: String,
        failed: bool,
    },
    /// The end of the last turn, which found no login: the sign-in card, which reads the
    /// profile's state itself. `waits`: the agent waits for the sign-in.
    SignIn {
        waits: bool,
    },
}

/// The most rows of an edit an approval shows: what is allowed must show before it is allowed,
/// and past this a line says how many more lines there are.
const APPROVAL_ROWS: usize = 40;

/// Where a card stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CardState {
    /// `sent`: the answer is on its way, and the card takes no second tap.
    Waiting { sent: bool },
    /// What the answer was, or that the agent withdrew the card.
    Ended { outcome: String },
}

impl CardState {
    pub fn waiting(&self) -> bool {
        matches!(self, Self::Waiting { .. })
    }
}

/// An approval that waits, as its card shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalView {
    pub pending: PendingId,
    /// "Claude asks to run a command".
    pub heading: String,
    /// The command in full, or the daemon's summary. Empty for an edit.
    pub asked: String,
    /// The whole input of another tool, as indented JSON.
    pub input: Option<String>,
    pub edit: Option<EditShown>,
    /// Why the agent asks, when it says.
    pub reason: Option<String>,
    pub allow_once: AllowOnce,
    /// The answers of the agent's program that allow more than this once.
    pub always: Vec<AlwaysChoice>,
    /// The answer is on its way: the buttons take no second tap.
    pub sent: bool,
}

/// The change an edit's approval asks to make.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditShown {
    pub file: NamedFile,
    pub diff: EditDiff,
}

/// A file that shows by its name and opens on a tap, at `line` when a call names one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedFile {
    pub name: String,
    pub path: PathBuf,
    pub line: Option<u32>,
}

impl NamedFile {
    /// `folder` is the agent's.
    fn new(folder: &Path, path: &Path, line: Option<u32>) -> Self {
        Self {
            name: file_edits::call_path(folder, path).name,
            path: path.to_owned(),
            line,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditDiff {
    /// The first rows, and how many lines follow them.
    Rows { rows: Vec<DiffRow>, more: usize },
    /// The daemon did not keep the texts.
    TooLarge,
}

/// A request the agent no longer waits on: one line, which opens on what it asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestLine {
    pub tool: String,
    pub answer: RequestAnswer,
    pub detail: RequestDetail,
}

/// An approval: its card while it waits, then its line once answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalStep {
    Waiting(ApprovalView),
    /// Answered a moment ago: the card folds away as its line, if any, takes its place.
    Leaving {
        card: ApprovalView,
        then: Option<RequestLine>,
    },
    Answered(RequestLine),
}

impl ApprovalStep {
    /// The line that stands for the request once answered.
    pub fn line(&self) -> Option<&RequestLine> {
        match self {
            Self::Waiting(_) => None,
            Self::Leaving { then, .. } => then.as_ref(),
            Self::Answered(line) => Some(line),
        }
    }
}

/// A plan, as its card shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanView {
    pub pending: PendingId,
    pub markdown: String,
    pub folder: PathBuf,
    pub state: CardState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallLine {
    pub name: String,
    /// The call's description, summary or pattern.
    pub meta: Option<String>,
    /// The file the call names.
    pub file: Option<NamedFile>,
    pub changes: Option<LineChanges>,
    pub stage: CallStage,
    /// You allowed it when asked: its line says so.
    pub allowed: bool,
    pub input: Option<String>,
    pub output: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineChanges {
    pub added: usize,
    pub removed: usize,
}

/// The edits' line counts, by call, kept between builds of a chat: a diff is slow, and an edit
/// that ended does not change.
pub type CountedEdits = BTreeMap<ItemId, LineChanges>;

/// The chat of `agent`, or `None` once it is gone.
pub fn view(
    state: &AppState,
    agent: AgentId,
    now: SystemTime,
    counted: &mut CountedEdits,
) -> Option<ChatView> {
    let entry = state.agents.get(&agent)?;
    let summary = &entry.summary;
    let machine = MachineName::of(state, MachineId::of(agent)).name;
    let folder = path_style::shown(&summary.folder);
    let units = chat_rows::chat_units(state, entry);
    let working = summary.status == AgentStatus::Working;
    let mut chat = Chat {
        entry,
        program: Product::of_summary(state, summary),
        sign_in_end: profiles::sign_in_turn(state, entry).map(|turn| turn.turn_end),
        awaiting: &units.awaiting,
        allowed: &units.allowed,
        leaving: &units.leaving,
        now,
        shows_cost: turn_end::shows_cost(state, agent),
        counted,
    };
    let last = units.units.len().saturating_sub(1);
    let steps: Vec<Step> = units
        .units
        .iter()
        .enumerate()
        .filter_map(|(at, unit)| {
            let step = chat.unit_step(&units.rows, unit, working && at == last)?;
            let new_above = units
                .divider
                .is_some_and(|first_new| holds(&units.rows, unit, first_new));
            Some(Step { new_above, ..step })
        })
        .collect();
    let mut steps = linked(steps);
    let work_line = WorkLine::of(state, entry);
    // The steps' line goes down to the working line's spinner.
    if work_line.is_some()
        && let Some(step) = steps.last_mut()
    {
        step.linked_below = is_step(step);
    }
    Some(ChatView {
        title: summary.title.clone(),
        status: summary.status,
        status_class: format::agent_status_class(summary),
        place: format!("{machine} · {folder}"),
        history: history_line(entry.transcript.history()),
        steps,
        work_line,
        new: state
            .ui
            .chat_scrolled_up
            .contains_key(&agent)
            .then(|| work_runs::waiting_units(state, entry, &units.rows, &units.units)),
    })
}

/// The steps of `items`, which a subagent of `entry`'s agent did, drawn as the chat draws its own.
/// None of them folds into a run.
pub fn steps_of(
    state: &AppState,
    entry: &AgentEntry,
    items: &[&TranscriptItem],
    now: SystemTime,
    counted: &mut CountedEdits,
) -> Vec<Step> {
    let held: Vec<&TranscriptItem> = entry.transcript.items().collect();
    let nothing = BTreeSet::new();
    // No parent is said to be loaded, so that each item counts as one of the top level.
    let top = TopItems::of(items, &nothing, None, &nothing);
    let mut chat = Chat {
        entry,
        program: Product::of_summary(state, &entry.summary),
        sign_in_end: None,
        awaiting: &awaiting_approval(&held),
        allowed: &top.allowed,
        leaving: &top.leaving,
        now,
        shows_cost: false,
        counted,
    };
    let steps = top.items.iter().filter_map(|item| chat.item_step(item));
    linked(steps.collect())
}

/// Whether `item` shows in `unit`.
fn holds(rows: &[Row<'_>], unit: &Unit, item: ItemId) -> bool {
    let mut items = unit.rows(rows).iter().flat_map(Row::items);
    items.any(|held| held.id == item)
}

pub fn history_line(history: &HistoryState) -> HistoryLine {
    match history {
        HistoryState::NotLoaded | HistoryState::Loading | HistoryState::LoadingOlder => {
            HistoryLine::Loading
        }
        HistoryState::Loaded { has_older: true } => HistoryLine::Older,
        HistoryState::Loaded { has_older: false } => HistoryLine::Start,
        HistoryState::OlderFailed(reason) => HistoryLine::OlderFailed(reason.clone()),
        HistoryState::Failed(reason) => HistoryLine::Failed(reason.clone()),
    }
}

/// What each step of one chat reads.
struct Chat<'chat> {
    entry: &'chat AgentEntry,
    program: Product,
    /// The end of the turn that found no login, which the sign-in card takes the place of.
    sign_in_end: Option<ItemId>,
    awaiting: &'chat BTreeSet<ItemId>,
    allowed: &'chat BTreeSet<ItemId>,
    leaving: &'chat BTreeMap<ItemId, CardLeaves>,
    now: SystemTime,
    /// The agent's program says what a turn cost.
    shows_cost: bool,
    counted: &'chat mut CountedEdits,
}

impl Chat<'_> {
    /// `ends_working_turn`: the unit ends a turn that works, so a run of it stays open.
    fn unit_step(
        &mut self,
        rows: &[Row<'_>],
        unit: &Unit,
        ends_working_turn: bool,
    ) -> Option<Step> {
        let held = match unit {
            Unit::Row(index) => return self.row_step(rows.get(*index)?),
            Unit::Run(range) => rows.get(range.clone())?,
        };
        let summary = WorkSummary::of(held);
        let items: Vec<&TranscriptItem> = held.iter().flat_map(Row::items).collect();
        let opens = work_runs::opens_by_default(&summary, &items, ends_working_turn, |_| false);
        let steps = held.iter().filter_map(|row| self.row_step(row)).collect();
        let page_starts = self.entry.transcript.page_starts();
        let id = work_runs::run_name(held, page_starts)?;
        Some(Step {
            id,
            shape: StepShape::Run {
                fold: FoldKey::Run(id),
                words: summary.words(),
                failed: summary.failed,
                state: StepState::of_run(&items),
                opens,
                extended: work_runs::is_extended(id, held.first()?.first().id),
                steps: linked(steps),
            },
            linked_below: false,
            new_above: false,
        })
    }

    fn row_step(&mut self, row: &Row<'_>) -> Option<Step> {
        match row {
            Row::Item(item) | Row::Skill { call: item, .. } => self.item_step(item),
            Row::Explored { .. } => {
                let page_starts = self.entry.transcript.page_starts();
                let id = row.name(page_starts);
                let items = row.items();
                let summary = WorkSummary::of(std::slice::from_ref(row));
                let steps = items
                    .iter()
                    .filter_map(|item| self.item_step(item))
                    .collect();
                Some(Step {
                    id,
                    shape: StepShape::Run {
                        fold: FoldKey::Explored(id),
                        words: summary.words(),
                        failed: summary.failed,
                        state: StepState::of_run(&items),
                        opens: false,
                        extended: work_runs::is_extended(id, row.first().id),
                        steps: linked(steps),
                    },
                    linked_below: false,
                    new_above: false,
                })
            }
        }
    }

    fn item_step(&mut self, item: &TranscriptItem) -> Option<Step> {
        let today = format::local_day(self.now);
        let shape = match &item.body {
            ItemBody::UserMessage(message) => StepShape::User {
                text: message.text.clone(),
                images: message.images.len(),
                folder: self.entry.summary.folder.clone(),
                time: message
                    .sent_at
                    .and_then(|sent_at| format::message_time(sent_at, today)),
            },
            ItemBody::AssistantText { markdown, .. } => StepShape::Says {
                markdown: markdown.clone(),
                folder: self.entry.summary.folder.clone(),
            },
            ItemBody::Thinking { .. } => StepShape::Thought,
            ItemBody::ToolCall(call) | ItemBody::Subagent(call) => {
                let awaits = self.awaiting.contains(&item.id);
                StepShape::Call(self.call_line(item.id, call, awaits))
            }
            ItemBody::Notice { text, kind, .. } => StepShape::Notice {
                text: text.clone(),
                kind: *kind,
            },
            ItemBody::Approval(approval) => {
                let line = RequestAnswer::of(&approval.answer).map(|answer| RequestLine {
                    tool: approval.tool.clone(),
                    answer,
                    detail: RequestDetail::of(&self.entry.summary.folder, approval),
                });
                let step = match (self.leaving.get(&item.id), line) {
                    (Some(leaves), line) => ApprovalStep::Leaving {
                        // It keeps the look it had once its answer went.
                        card: ApprovalView {
                            sent: true,
                            ..self.approval(approval)
                        },
                        then: line.filter(|_| *leaves == CardLeaves::Line),
                    },
                    (None, Some(line)) => ApprovalStep::Answered(line),
                    (None, None) => ApprovalStep::Waiting(self.approval(approval)),
                };
                StepShape::Approval(step)
            }
            ItemBody::Plan(plan) => StepShape::Plan(PlanView {
                pending: plan.pending.clone(),
                markdown: plan.markdown.clone(),
                folder: self.entry.summary.folder.clone(),
                state: self.card_state(
                    &plan.pending,
                    cards::plan_outcome(self.program, &plan.answer),
                ),
            }),
            ItemBody::Question(question) => StepShape::Question {
                question: question.clone(),
                sent: self.entry.answers_sent.get(&question.pending).copied(),
                refusal: self.entry.answers_refused.get(&question.pending).cloned(),
            },
            ItemBody::TurnEnd(_) if self.sign_in_end == Some(item.id) => StepShape::SignIn {
                waits: self.entry.summary.sign_in_wait == SignInWait::Waiting,
            },
            ItemBody::TurnEnd(end) => {
                let ended = end
                    .ended_at
                    .and_then(|ended_at| format::moment_in_sentence(ended_at, today));
                StepShape::TurnEnd {
                    text: turn_end::text(end, ended.as_deref(), self.shows_cost),
                    failed: matches!(end.outcome, TurnOutcome::Failed | TurnOutcome::NotSignedIn),
                }
            }
        };
        Some(Step {
            id: item.id,
            shape,
            linked_below: false,
            new_above: false,
        })
    }

    fn approval(&self, approval: &Approval) -> ApprovalView {
        let folder = &self.entry.summary.folder;
        let edit = approval.edit.as_ref().map(|edit| EditShown {
            file: NamedFile::new(folder, &edit.path, None),
            diff: if edit.texts == EditTexts::Kept {
                let diff = render::diff_lines(
                    &edit.old_text,
                    &edit.new_text,
                    Language::from_path(&edit.path),
                    2,
                    1,
                    APPROVAL_ROWS,
                );
                EditDiff::Rows {
                    rows: diff.rows,
                    more: diff.more,
                }
            } else {
                EditDiff::TooLarge
            },
        });
        ApprovalView {
            pending: approval.pending.clone(),
            heading: cards::approval_heading(self.program, approval, folder),
            asked: if edit.is_some() {
                String::new()
            } else {
                cards::approval_text(approval)
            },
            input: cards::approval_input(approval),
            edit,
            reason: approval.reason.clone(),
            allow_once: approval.allow_once,
            always: approval.always.clone(),
            sent: self.entry.answers_sent.contains_key(&approval.pending),
        }
    }

    /// `outcome`: what the card's answer was, `None` while it waits.
    fn card_state(&self, pending: &PendingId, outcome: Option<String>) -> CardState {
        match outcome {
            Some(outcome) => CardState::Ended { outcome },
            None => CardState::Waiting {
                sent: self.entry.answers_sent.contains_key(pending),
            },
        }
    }

    fn call_line(&mut self, id: ItemId, call: &ToolCall, awaits_approval: bool) -> CallLine {
        let folder = &self.entry.summary.folder;
        let shape = ToolShape::new(call);
        let (meta, file) = match &shape {
            ToolShape::Command {
                description,
                command,
            } => (
                Some(description.clone().unwrap_or_else(|| command.clone())),
                None,
            ),
            ToolShape::Mcp { tool, .. } => (Some(tool.clone()), None),
            ToolShape::File { path, line } => (None, Some(NamedFile::new(folder, path, *line))),
            ToolShape::Other => (
                (!call.summary.is_empty()).then(|| call.summary.clone()),
                None,
            ),
        };
        let edit = call.edit.as_ref();
        let file = file.or_else(|| edit.map(|edit| NamedFile::new(folder, &edit.path, None)));
        // The file's name says what the summary would.
        let meta = meta.filter(|_| file.is_none());
        // An edit too large to keep holds no texts, so it has no counts to show.
        let changes = edit
            .filter(|edit| edit.texts == EditTexts::Kept)
            .map(|edit| {
                let ended = call.status != ToolCallStatus::Running;
                if ended && let Some(known) = self.counted.get(&id) {
                    return *known;
                }
                let diff = render::diff_lines(&edit.old_text, &edit.new_text, None, 0, 1, 0);
                let counted = LineChanges {
                    added: diff.added,
                    removed: diff.removed,
                };
                if ended {
                    self.counted.insert(id, counted);
                }
                counted
            });
        CallLine {
            name: tool_shape::call_name(call),
            meta,
            file,
            changes,
            stage: CallStage::new(call, awaits_approval),
            allowed: self.allowed.contains(&id),
            input: shape.input().map(str::to_owned),
            output: call.output.as_deref().map(last_lines),
        }
    }
}

/// The last lines of a call's output, which say how it ended, in at most `OUTPUT_BYTES`.
fn last_lines(output: &str) -> String {
    let lines: Vec<&str> = output.lines().collect();
    let skipped = lines.len().saturating_sub(OUTPUT_LINES);
    let kept = lines.get(skipped..).unwrap_or_default().join("\n");
    let mut start = kept.len().saturating_sub(OUTPUT_BYTES);
    while !kept.is_char_boundary(start) {
        start += 1;
    }
    match kept.get(start..) {
        Some(tail) if start > 0 => format!("…{tail}"),
        _ => kept,
    }
}

/// Whether the steps' line runs through it: a user's message starts a turn, and a notice and a
/// turn's end stand apart.
fn is_step(step: &Step) -> bool {
    !matches!(
        step.shape,
        StepShape::User { .. } | StepShape::Notice { .. } | StepShape::TurnEnd { .. }
    )
}

/// Links each step to the next one of the same turn. The "New" divider breaks the line.
fn linked(mut steps: Vec<Step>) -> Vec<Step> {
    for at in 0..steps.len() {
        let next_is_step = steps
            .get(at + 1)
            .is_some_and(|next| is_step(next) && !next.new_above);
        if let Some(step) = steps.get_mut(at) {
            step.linked_below = is_step(step) && next_is_step;
        }
    }
    steps
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use cockpit_app::sample::{self, item};
    use cockpit_app::state::fixtures::{state_with, summary};
    use cockpit_protocol::{
        AnswerState, ApprovalAnswer, ApprovalDecision, CostUsd, Decline, HistoryPage, ItemBody,
        OlderItems, Timestamp, TokenUsage, TurnEnd,
    };

    use super::*;

    const AGENT: u32 = 1;

    fn state(status: AgentStatus, items: Vec<TranscriptItem>) -> AppState {
        let mut state = state_with(vec![summary(AGENT, status)]);
        let entry = state.agents.get_mut(&AgentId::new(AGENT)).unwrap();
        for added in items {
            entry.transcript.append(added);
        }
        entry
            .transcript
            .set_history(HistoryState::Loaded { has_older: true });
        state
    }

    fn chat(status: AgentStatus, items: Vec<TranscriptItem>) -> ChatView {
        let state = state(status, items);
        view(
            &state,
            AgentId::new(AGENT),
            SystemTime::now(),
            &mut CountedEdits::new(),
        )
        .unwrap()
    }

    fn bash(id: u32, status: ToolCallStatus) -> TranscriptItem {
        let call = sample::bash("Run the tests", "cargo test", status, Some("ok"));
        item(id, None, ItemBody::ToolCall(call))
    }

    fn read(id: u32) -> TranscriptItem {
        let mut call = sample::bash("", "", ToolCallStatus::Done, Some("1 line"));
        call.tool = "Read".to_owned();
        call.summary = "src/tz.rs".to_owned();
        call.input = serde_json::json!({"file_path": "/home/dev/tides/src/tz.rs"});
        item(id, None, ItemBody::ToolCall(call))
    }

    fn edit(id: u32, old_text: &str, new_text: &str) -> TranscriptItem {
        use cockpit_protocol::{EditTexts, FileEdit};

        let mut call = sample::bash("", "", ToolCallStatus::Done, None);
        call.tool = "Edit".to_owned();
        call.summary = "/home/dev/tides/src/tz.rs".to_owned();
        call.input = serde_json::json!({"file_path": "/home/dev/tides/src/tz.rs"});
        call.edit = Some(FileEdit {
            path: "/home/dev/tides/src/tz.rs".into(),
            old_text: old_text.to_owned(),
            new_text: new_text.to_owned(),
            texts: EditTexts::default(),
        });
        item(id, None, ItemBody::ToolCall(call))
    }

    fn links(steps: &[Step]) -> Vec<bool> {
        steps.iter().map(|step| step.linked_below).collect()
    }

    #[test]
    fn a_turn_shows_the_message_then_its_steps_linked_to_each_other() {
        let shown = chat(
            AgentStatus::Idle,
            vec![
                item(1, None, sample::user("Fix the tide offset.")),
                item(2, None, sample::text("Found it.")),
                bash(3, ToolCallStatus::Done),
            ],
        );

        let shapes: Vec<&StepShape> = shown.steps.iter().map(|step| &step.shape).collect();
        assert!(
            matches!(shapes[0], StepShape::User { text, .. } if text == "Fix the tide offset.")
        );
        assert!(matches!(shapes[1], StepShape::Says { markdown, .. } if markdown == "Found it."));
        let StepShape::Call(call) = shapes[2] else {
            panic!("{shapes:?}");
        };
        assert_eq!(call.name, "Bash");
        assert_eq!(call.meta.as_deref(), Some("Run the tests"));
        assert_eq!(call.input.as_deref(), Some("cargo test"));
        assert_eq!(
            links(&shown.steps),
            [false, true, false],
            "a message links to nothing"
        );
        assert_eq!(shown.history, HistoryLine::Older);
        assert_eq!(shown.work_line, None);
    }

    #[test]
    fn calls_in_a_row_fold_into_one_line_that_says_what_they_did() {
        let shown = chat(
            AgentStatus::Idle,
            vec![
                bash(1, ToolCallStatus::Done),
                bash(2, ToolCallStatus::Failed),
            ],
        );

        let [step] = shown.steps.as_slice() else {
            panic!("{:?}", shown.steps);
        };
        let StepShape::Run {
            fold,
            words,
            failed,
            state,
            opens,
            steps,
            ..
        } = &step.shape
        else {
            panic!("{step:?}");
        };
        assert_eq!(words, "Ran 2 commands");
        assert_eq!(*failed, 1);
        assert_eq!(*state, StepState::Failed);
        assert!(!opens, "a run that ended stays folded");
        assert_eq!(steps.len(), 2);
        assert_eq!(*fold, FoldKey::Run(ItemId::new(1)));
    }

    /// A run, the reads it starts with and their first call have the same first item: each folds
    /// on its own.
    #[test]
    fn a_run_and_the_row_it_starts_with_fold_apart() {
        let shown = chat(
            AgentStatus::Idle,
            vec![read(1), read(2), bash(3, ToolCallStatus::Done)],
        );

        let StepShape::Run {
            fold: run, steps, ..
        } = &shown.steps[0].shape
        else {
            panic!("{:?}", shown.steps);
        };
        let StepShape::Run { fold: reads, .. } = &steps[0].shape else {
            panic!("{steps:?}");
        };
        assert_eq!(*run, FoldKey::Run(ItemId::new(1)));
        assert_eq!(*reads, FoldKey::Explored(ItemId::new(1)));
    }

    #[test]
    fn a_run_that_an_older_page_extends_keeps_its_fold() {
        let mut state = state(AgentStatus::Idle, Vec::new());
        let mut folds = Vec::new();
        for page in [
            vec![read(10), read(11), bash(12, ToolCallStatus::Done)],
            vec![bash(7, ToolCallStatus::Done), read(8), read(9)],
        ] {
            let entry = state.agents.get_mut(&AgentId::new(AGENT)).unwrap();
            entry.transcript.merge_page(HistoryPage {
                items: page,
                older_items: OlderItems::Exist,
                ancestors: Vec::new(),
            });
            let now = SystemTime::now();
            let shown = view(&state, AgentId::new(AGENT), now, &mut CountedEdits::new()).unwrap();
            let StepShape::Run {
                fold,
                extended,
                steps,
                ..
            } = &shown.steps[0].shape
            else {
                panic!("{:?}", shown.steps);
            };
            let reads = steps.iter().find_map(|step| match step.shape {
                StepShape::Run { fold, extended, .. } => Some((fold, extended)),
                _ => None,
            });
            folds.push(((*fold, *extended), reads));
        }

        let ten = ItemId::new(10);
        assert_eq!(
            folds,
            [false, true].map(|extended| (
                (FoldKey::Run(ten), extended),
                Some((FoldKey::Explored(ten), extended))
            ))
        );
    }

    #[test]
    fn the_run_that_ends_a_working_turn_stays_open() {
        let shown = chat(
            AgentStatus::Working,
            vec![bash(1, ToolCallStatus::Done), bash(2, ToolCallStatus::Done)],
        );

        assert!(matches!(
            shown.steps[0].shape,
            StepShape::Run { opens: true, .. }
        ));
        assert!(shown.work_line.is_some());
        assert_eq!(
            links(&shown.steps),
            [true],
            "the line goes down to the working line"
        );
    }

    #[test]
    fn a_chat_without_a_message_ends_with_the_line_of_the_program_that_starts() {
        let since = Timestamp::from_unix_millis(1_000);
        let mut starting = state(AgentStatus::Idle, Vec::new());
        let entry = starting.agents.get_mut(&AgentId::new(AGENT)).unwrap();
        entry.summary.starting_since = Some(since);

        let shown = view(
            &starting,
            AgentId::new(AGENT),
            SystemTime::now(),
            &mut CountedEdits::new(),
        )
        .unwrap();

        assert!(shown.steps.is_empty());
        assert!(matches!(
            shown.work_line,
            Some(WorkLine::Starting { since: counted, .. }) if counted == since
        ));
    }

    #[test]
    fn the_steps_line_stops_at_a_turns_end() {
        let end = ItemBody::TurnEnd(TurnEnd {
            duration: Duration::from_secs(3),
            cost: CostUsd::new(0.0),
            usage: TokenUsage::default(),
            outcome: TurnOutcome::Completed,
            error: None,
            ended_at: None,
        });
        let shown = chat(
            AgentStatus::Idle,
            vec![
                item(1, None, sample::text("Done.")),
                item(2, None, end),
                item(3, None, sample::text("Next turn.")),
            ],
        );

        assert_eq!(links(&shown.steps), [false, false, false]);
    }

    #[test]
    fn the_steps_line_stops_at_a_notice() {
        let notice = ItemBody::Notice {
            text: "Conversation compacted".to_owned(),
            detail: None,
            kind: NoticeKind::Plain,
        };
        let shown = chat(
            AgentStatus::Idle,
            vec![
                item(1, None, sample::text("Before.")),
                item(2, None, notice),
                item(3, None, sample::text("After.")),
            ],
        );

        assert_eq!(links(&shown.steps), [false, false, false]);
    }

    #[test]
    fn a_failed_load_says_which_page_failed() {
        assert_eq!(
            history_line(&HistoryState::Failed("gone".to_owned())),
            HistoryLine::Failed("gone".to_owned())
        );
        assert_eq!(
            history_line(&HistoryState::OlderFailed("busy".to_owned())),
            HistoryLine::OlderFailed("busy".to_owned())
        );
    }

    #[test]
    fn a_turns_end_says_how_it_ended() {
        let end = |outcome: TurnOutcome| {
            ItemBody::TurnEnd(TurnEnd {
                duration: Duration::from_secs(3),
                cost: CostUsd::new(0.0),
                usage: TokenUsage::default(),
                outcome,
                error: Some("overloaded".to_owned()),
                ended_at: None,
            })
        };

        let shown = chat(
            AgentStatus::Idle,
            vec![
                item(1, None, end(TurnOutcome::Failed)),
                item(2, None, end(TurnOutcome::Completed)),
            ],
        );

        assert!(matches!(
            &shown.steps[0].shape,
            StepShape::TurnEnd { text, failed: true } if text == "The turn failed after 3 s: overloaded"
        ));
        assert!(matches!(
            &shown.steps[1].shape,
            StepShape::TurnEnd { failed: false, .. }
        ));
    }

    #[test]
    fn an_edit_names_its_file_and_counts_its_lines_once_it_ended() {
        let state = state(AgentStatus::Idle, vec![edit(1, "a\nb\n", "a\nc\nd\n")]);
        let mut counted = CountedEdits::new();

        let shown = view(&state, AgentId::new(AGENT), SystemTime::now(), &mut counted).unwrap();

        let StepShape::Call(line) = &shown.steps[0].shape else {
            panic!("{:?}", shown.steps);
        };
        let file = line.file.as_ref().unwrap();
        assert_eq!((file.name.as_str(), file.line), ("tz.rs", None));
        assert_eq!(file.path, Path::new("/home/dev/tides/src/tz.rs"));
        assert_eq!(line.meta, None, "the name says what the summary would");
        let changes = LineChanges {
            added: 2,
            removed: 1,
        };
        assert_eq!(line.changes, Some(changes));
        assert_eq!(
            counted.get(&ItemId::new(1)),
            Some(&changes),
            "kept for the next build"
        );
    }

    #[test]
    fn a_message_counts_its_images() {
        use cockpit_protocol::{Base64, Image, ImageMediaType};

        let mut message = sample::user("The test says:");
        if let ItemBody::UserMessage(sent) = &mut message {
            sent.images.push(Image {
                media_type: ImageMediaType::Png,
                data: Base64::new(String::new()),
            });
        }

        let shown = chat(AgentStatus::Idle, vec![item(1, None, message)]);

        assert!(matches!(
            &shown.steps[0].shape,
            StepShape::User { images: 1, .. }
        ));
    }

    #[test]
    fn a_long_output_shows_its_last_lines_and_bytes() {
        let lines: Vec<String> = (1..=20).map(|line| format!("line {line}")).collect();
        let one_long_line = "é".repeat(OUTPUT_BYTES);

        let shown = last_lines(&lines.join("\n"));
        let cut = last_lines(&one_long_line);

        assert_eq!(shown.lines().count(), OUTPUT_LINES);
        assert!(shown.ends_with("line 20"));
        assert!(cut.starts_with('…'));
        assert!(cut.len() <= OUTPUT_BYTES + '…'.len_utf8(), "{}", cut.len());
    }

    #[test]
    fn the_chat_is_built_again_on_a_new_day() {
        let state = state(AgentStatus::Idle, Vec::new());
        let now = SystemTime::now();
        let agent = AgentId::new(AGENT);

        let today = source(&state, agent, now);
        let tomorrow = source(&state, agent, now + Duration::from_secs(24 * 60 * 60));

        assert_ne!(today, tomorrow);
        assert_eq!(today, source(&state, agent, now));
    }

    fn approval(answer: AnswerState<ApprovalAnswer>) -> Approval {
        Approval {
            pending: PendingId::new("request-1".to_owned()),
            tool: "Bash".to_owned(),
            summary: "git push".to_owned(),
            input: serde_json::json!({"command": "git push -u origin fix-links"}),
            edit: None,
            reason: Some("Push the branch.".to_owned()),
            answer,
            tool_call: None,
            always: Vec::new(),
            allow_once: AllowOnce::Offered,
        }
    }

    fn first_shape(state: &AppState) -> StepShape {
        let built = view(
            state,
            AgentId::new(AGENT),
            SystemTime::now(),
            &mut CountedEdits::new(),
        );
        let first = built.unwrap().steps.into_iter().next();
        first.map(|step| step.shape).unwrap()
    }

    #[test]
    fn a_waiting_approval_shows_its_command_and_takes_no_second_answer_once_sent() {
        let pending = PendingId::new("request-1".to_owned());
        let item = item(1, None, ItemBody::Approval(approval(AnswerState::Waiting)));
        let mut state = state(AgentStatus::NeedsYou, vec![item]);
        let shown = |state: &AppState| match first_shape(state) {
            StepShape::Approval(ApprovalStep::Waiting(card)) => card,
            other => panic!("{other:?}"),
        };

        let before = shown(&state);
        let entry = state.agents.get_mut(&AgentId::new(AGENT)).unwrap();
        entry.answers_sent.insert(pending, SentAnswer::Answer);
        let after = shown(&state);

        assert_eq!(before.heading, "Claude asks to run a command");
        assert_eq!(before.asked, "git push -u origin fix-links");
        assert_eq!(before.reason.as_deref(), Some("Push the branch."));
        assert!(!before.sent);
        assert!(after.sent, "the answer is on its way");
    }

    #[test]
    fn a_question_says_why_its_answer_was_refused() {
        let pending = PendingId::new("request-2".to_owned());
        let question = Question {
            pending: pending.clone(),
            questions: Vec::new(),
            answer: AnswerState::Waiting,
            decline: Decline::Unavailable,
        };
        let asked = item(1, None, ItemBody::Question(question));
        let mut state = state(AgentStatus::NeedsYou, vec![asked]);
        let agent = AgentId::new(AGENT);
        let before = source(&state, agent, SystemTime::now());
        let why = "Hours takes a whole number".to_owned();
        let entry = state.agents.get_mut(&agent).unwrap();
        entry.answers_refused.insert(pending, why.clone());

        assert!(
            source(&state, agent, SystemTime::now()) != before,
            "the page builds the chat again"
        );
        let StepShape::Question { refusal, .. } = first_shape(&state) else {
            panic!("a question card");
        };
        assert_eq!(refusal, Some(why));
    }

    #[test]
    fn an_answered_approval_is_one_line_with_what_became_of_it() {
        let denied = AnswerState::Answered(ApprovalAnswer {
            decision: ApprovalDecision::Deny,
            message: Some("Not yet.".to_owned()),
            always: None,
        });
        let state = state(
            AgentStatus::Idle,
            vec![item(1, None, ItemBody::Approval(approval(denied)))],
        );

        let StepShape::Approval(ApprovalStep::Answered(line)) = first_shape(&state) else {
            panic!("an answered approval is a line");
        };
        assert_eq!(line.answer, RequestAnswer::Denied);
        assert_eq!(line.detail.line, "git push -u origin fix-links");
        assert_eq!(line.detail.said.as_deref(), Some("You said: Not yet."));
    }

    /// The card of an approval answered a moment ago folds away as its line takes its place; an
    /// approval allowed on its call's line leaves only that line, which says so.
    #[test]
    fn an_answered_card_leaves_for_its_line_or_its_calls() {
        use std::time::Instant;

        let allowed = AnswerState::Answered(ApprovalAnswer {
            decision: ApprovalDecision::Allow,
            message: None,
            always: None,
        });
        let mut on_its_call = approval(allowed.clone());
        let call = bash(1, ToolCallStatus::Running);
        on_its_call.tool_call = Some(call.id);
        let mut state = state(
            AgentStatus::Working,
            vec![
                call,
                item(2, None, ItemBody::Approval(on_its_call)),
                item(3, None, ItemBody::Approval(approval(allowed))),
            ],
        );
        let entry = state.agents.get_mut(&AgentId::new(AGENT)).unwrap();
        entry.cards_leaving.insert(ItemId::new(3), Instant::now());

        let built = view(
            &state,
            AgentId::new(AGENT),
            SystemTime::now(),
            &mut CountedEdits::new(),
        );
        let shapes: Vec<StepShape> = built
            .unwrap()
            .steps
            .into_iter()
            .map(|step| step.shape)
            .collect();

        let [
            StepShape::Call(call),
            StepShape::Approval(ApprovalStep::Leaving { card, then }),
        ] = shapes.as_slice()
        else {
            panic!("{shapes:?}");
        };
        assert!(call.allowed, "the call's line says you allowed it");
        assert!(
            card.sent,
            "a leaving card keeps the look it had once its answer went"
        );
        assert!(
            then.as_ref()
                .is_some_and(|line| line.answer == RequestAnswer::Allowed)
        );
    }

    #[test]
    fn an_edit_too_large_to_keep_shows_no_change_and_no_counts() {
        use cockpit_protocol::{EditTexts, FileEdit};

        let too_large = FileEdit {
            path: "/home/dev/tides/src/tz.rs".into(),
            old_text: String::new(),
            new_text: String::new(),
            texts: EditTexts::TooLarge,
        };
        let mut asked = approval(AnswerState::Waiting);
        asked.tool = "Edit".to_owned();
        asked.edit = Some(too_large.clone());
        asked.allow_once = AllowOnce::Unavailable;
        let mut call = sample::bash("", "", ToolCallStatus::Done, None);
        call.tool = "Edit".to_owned();
        call.edit = Some(too_large);
        let state = state(
            AgentStatus::NeedsYou,
            vec![
                item(1, None, ItemBody::ToolCall(call)),
                item(2, None, ItemBody::Approval(asked)),
            ],
        );

        let built = view(
            &state,
            AgentId::new(AGENT),
            SystemTime::now(),
            &mut CountedEdits::new(),
        );
        let shapes: Vec<StepShape> = built
            .unwrap()
            .steps
            .into_iter()
            .map(|step| step.shape)
            .collect();
        let [
            StepShape::Call(line),
            StepShape::Approval(ApprovalStep::Waiting(approval)),
        ] = shapes.as_slice()
        else {
            panic!("{shapes:?}");
        };
        assert_eq!(line.changes, None, "no counts to show");
        let edit = approval.edit.as_ref().unwrap();
        assert_eq!(edit.file.name, "tz.rs");
        assert_eq!(edit.diff, EditDiff::TooLarge);
        assert_eq!(approval.allow_once, AllowOnce::Unavailable);
    }

    #[test]
    fn an_answered_plan_says_what_was_chosen() {
        use cockpit_protocol::{Plan, PlanAnswer, PlanDecision};

        let plan = Plan {
            pending: PendingId::new("request-2".to_owned()),
            markdown: "Add a cache.".to_owned(),
            answer: AnswerState::Answered(PlanAnswer {
                decision: PlanDecision::AskBeforeEdits,
                message: None,
            }),
        };

        let shown = chat(AgentStatus::Idle, vec![item(1, None, ItemBody::Plan(plan))]);

        let Some(StepShape::Plan(plan)) = shown.steps.first().map(|step| &step.shape) else {
            panic!("{:?}", shown.steps);
        };
        assert_eq!(
            plan.state,
            CardState::Ended {
                outcome: "You approved the plan. Claude asks before each edit.".to_owned()
            }
        );
    }

    #[test]
    fn the_turn_that_found_no_login_ends_with_the_sign_in_card() {
        let failed = |id| {
            item(
                id,
                None,
                ItemBody::TurnEnd(TurnEnd {
                    duration: Duration::from_millis(900),
                    cost: CostUsd::new(0.0),
                    usage: TokenUsage::default(),
                    outcome: TurnOutcome::NotSignedIn,
                    error: None,
                    ended_at: None,
                }),
            )
        };
        let notice = ItemBody::Notice {
            text: "The profile Work is not signed in.".to_owned(),
            detail: None,
            kind: NoticeKind::Plain,
        };
        let mut state = state(
            AgentStatus::NeedsYou,
            vec![
                item(1, None, sample::user("Export the invoices.")),
                item(2, None, notice),
                failed(3),
            ],
        );
        let entry = state.agents.get_mut(&AgentId::new(AGENT)).unwrap();
        entry.summary.sign_in_wait = SignInWait::Waiting;

        let shapes = |state: &AppState| -> Vec<StepShape> {
            let shown = view(
                state,
                AgentId::new(AGENT),
                SystemTime::now(),
                &mut CountedEdits::new(),
            )
            .unwrap();
            shown.steps.into_iter().map(|step| step.shape).collect()
        };
        let waiting = shapes(&state);

        assert!(
            matches!(
                waiting[..],
                [StepShape::User { .. }, StepShape::SignIn { waits: true }]
            ),
            "{waiting:?}"
        );
        let entry = state.agents.get_mut(&AgentId::new(AGENT)).unwrap();
        entry
            .transcript
            .append(item(4, None, sample::user("Export the invoices.")));
        entry.transcript.append(failed(5));
        let earlier = shapes(&state);
        assert!(
            matches!(
                earlier.get(2),
                Some(StepShape::TurnEnd { failed: true, .. })
            ),
            "only the last turn's end is a card: {earlier:?}"
        );
    }

    #[test]
    fn the_new_divider_stands_above_the_first_entry_that_came_while_scrolled_up() {
        let mut state = state(
            AgentStatus::Idle,
            vec![item(1, None, sample::text("Found it."))],
        );
        let agent = AgentId::new(AGENT);
        let built = |state: &AppState| {
            view(state, agent, SystemTime::now(), &mut CountedEdits::new()).unwrap()
        };
        let at_its_end = built(&state).new;

        actions::chat_at_bottom(&mut state, agent, false);
        let transcript = &mut state.agents.get_mut(&agent).unwrap().transcript;
        transcript.append(item(2, None, sample::text("Fixed it.")));
        transcript.append(bash(3, ToolCallStatus::Done));
        transcript.append(bash(4, ToolCallStatus::Done));
        let scrolled_up = built(&state);
        let before = source(&state, agent, SystemTime::now());
        actions::chat_at_bottom(&mut state, agent, true);
        let back = built(&state);

        assert_eq!(at_its_end, None);
        assert_eq!(scrolled_up.new, Some(2), "a run counts once");
        let new_above = |view: &ChatView| -> Vec<bool> {
            view.steps.iter().map(|step| step.new_above).collect()
        };
        assert_eq!(new_above(&scrolled_up), [false, true, false]);
        assert_eq!(links(&scrolled_up.steps), [false, true, false]);
        assert_eq!(back.new, None);
        assert_eq!(new_above(&back), [false, true, false], "it stays once read");
        assert_ne!(before, source(&state, agent, SystemTime::now()));
    }

    #[test]
    fn a_gone_agent_has_no_chat() {
        let state = state_with(vec![summary(AGENT, AgentStatus::Idle)]);

        assert!(
            view(
                &state,
                AgentId::new(2),
                SystemTime::now(),
                &mut CountedEdits::new()
            )
            .is_none()
        );
    }
}
