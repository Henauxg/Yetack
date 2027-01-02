//! The conversation: user bubbles, agent text, tool calls, inline diffs, subagents and the cards
//! that wait for an answer. The steps of a turn sit on a vertical line, each with a dot whose
//! color says where the step stands.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use cockpit_app::keymap::Command;
use cockpit_app::perf::{self, Timed};
use cockpit_app::prefs::ToolCallDetail;
use cockpit_app::render::{self, Diff, Found, Language, OutputPart, SearchTool, diff_lines};
use cockpit_app::state::agent_activity::WorkLine;
use cockpit_app::state::call_stage::{CallStage, StepState};
use cockpit_app::state::cards::{RequestAnswer, RequestDetail};
use cockpit_app::state::chat_rows::{self, CardLeaves, Row, TopItems, waits_for_answer};
use cockpit_app::state::message_origin::OriginLine;
use cockpit_app::state::send_later::LimitStop;
use cockpit_app::state::sending::{SendingPlace, SendingPrompt};
use cockpit_app::state::tool_shape::{self, ToolAction, ToolShape};
use cockpit_app::state::work_runs::{self, Unit, WorkSummary};
use cockpit_app::state::{
    self, AgentEntry, AppState, CARD_EXIT, ChatReveal, HistoryState, Revision, actions,
    chat_images, file_edits, message_origin, profiles, send_later, turn_end,
};
use cockpit_app::{format, path_style};
use cockpit_protocol::{
    AgentId, AgentStatus, AnswerState, Approval, EditTexts, ItemBody, ItemId, NoticeKind,
    SignInWait, Timestamp, ToolCall, ToolCallStatus, TranscriptItem, TurnEnd, TurnOutcome,
    UserMessage,
};
use dioxus::prelude::*;
use jiff::civil::Date;
use serde::Serialize;

use crate::connection::{Clock, Cockpit, Today};
use crate::perf_box::{self, ChatStage};
use crate::ui::cards::{ApprovalCard, PlanCard};
use crate::ui::chat_scroll::{
    self, CHAT_SCROLL_ID, ENTRY_CLASS, FOLD_BUTTON_CLASS, InView, JumpToLatest, NewDivider,
};
use crate::ui::code::{LineMarks, LineNumbers, diff_row, too_large_to_show};
use crate::ui::find::SKIP_CLASS;
use crate::ui::find_folds::{self, FoldChip, FoldKey};
use crate::ui::icons::{Icon, IconKind};
use crate::ui::kept_folds::{KeptFold, KeptFolds, use_kept_fold};
use crate::ui::loading::{OlderSkeleton, TranscriptSkeleton};
use crate::ui::markdown::{MARKDOWN_CLASS, MarkdownView};
use crate::ui::model_servers::ModelFailedCard;
use crate::ui::presence::{Shown, use_presence, use_screen_presence};
use crate::ui::profiles::SignInCard;
use crate::ui::question_card::{CardPlace, QuestionCard};
use crate::ui::send_later::LimitStopActions;
use crate::ui::stop_button::{StopButton, StopPlace};
use crate::ui::tool_rows::{ExploredView, SkillView};

/// What a call's line says while it runs, before its time or its count of calls.
const RUNNING_WORD: &str = "running";

/// What an edit's line says once it ran, when the daemon left its texts out.
const TOO_LARGE_META: &str = "too large to show";

/// Screen lines a folded IN or OUT row keeps, wrapped lines counted.
const IN_FOLD_LINES: u8 = 3;
const OUT_FOLD_LINES: u8 = 5;

/// Screen lines a long message you sent keeps while folded.
const MESSAGE_FOLD_LINES: u8 = 8;

/// The classes the fold script looks for: an IN or OUT row, the box that cuts its text, and the
/// label it writes on the row's button.
const IO_ROW_CLASS: &str = "io-row";
pub(super) const IO_CLIP_CLASS: &str = "io-clip";
const FOLD_LABEL_CLASS: &str = "fold-more";
/// Marks a row that keeps its last screen lines when folded.
const FOLD_LAST_CLASS: &str = "fold-last";

/// The same for a message you sent: the bubble, and the box that cuts its text.
const MESSAGE_ROW_CLASS: &str = "message-fold";
/// A message you sent. The quotes' script finds the quotes in it.
pub const USER_BUBBLE_CLASS: &str = "user-bubble";
pub(super) const MESSAGE_CLIP_CLASS: &str = "message-clip";

/// The CSS property in which a row tells the fold script how many screen lines it keeps.
const FOLD_LINES_PROPERTY: &str = "--fold-lines";

/// A call's line that a click folds or unfolds. The fold script keeps a click that selects text
/// in it from folding.
const CALL_LINE_CLASS: &str = "foldable";

/// Marks a call's input and output, or its diff, that a click showed: they come in with an
/// animation.
const UNFOLDED_CLASS: &str = "unfolded";

/// Folds IN and OUT rows, and long messages you sent, by their lines on screen, which only the
/// page knows: wrapping depends on the width. It marks `data-tall` each row whose text takes more
/// screen lines than the `--fold-lines` the row sets, and writes on its button how many lines the
/// fold hides. A message's Markdown has gaps between its blocks, so the script counts its lines
/// of text and cuts it where its last kept line ends. A row that keeps its last lines starts them
/// where a line of its text starts, unless that line alone takes more than the kept screen lines.
/// The script sets on each clip the height of
/// its kept lines (`--fold-height`) and of its whole text (`--full-height`), and a fold or an
/// unfold animates the clip between the two. A ResizeObserver measures each row's text when it
/// appears and when its width or its text changes, so a resize of the window renders nothing.
/// Message fields are serde's names for `FoldClasses`.
const FOLD_SCRIPT: &str = include_str!("transcript.js");

/// Diff rows an inline edit shows before "open in the file view".
pub(super) const EDIT_PREVIEW_ROWS: usize = 8;

/// Unchanged lines kept around each change of an inline edit.
pub(super) const EDIT_CONTEXT_LINES: usize = 2;

/// The tags Claude Code puts around a tool's error.
const TOOL_ERROR_OPEN: &str = "<tool_use_error>";
const TOOL_ERROR_CLOSE: &str = "</tool_use_error>";

/// The rows a chat draws in the frame it opens, enough to fill the window. The older rows follow
/// in chunks, one per frame: drawing a long conversation at once keeps the window from answering
/// a click for about 100 ms.
const FIRST_ROWS: usize = 40;
/// The older rows each following frame adds.
const CHUNK_ROWS: usize = 40;
/// The rows a chat draws on its own when it opens. Older rows it holds wait until the view nears
/// the top: each render compares every row drawn, and with the 2,000 rows a morning of work leaves
/// drawn, each chunk takes 350 to 900 ms.
const OPEN_ROWS: usize = 120;
/// The older rows the chat adds each time the view nears its top.
const MORE_ROWS: usize = 60;

/// How far up the chat draws the selected agent's rows, past the frame it opens in. A row's item
/// marks the edge, so a row the working agent adds below moves nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Drawn {
    /// From this item's row on.
    From(AgentId, ItemId),
    All(AgentId),
}

/// An agent's chat is scrolled up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ScrolledUp {
    /// The agent's last entry when the chat left its bottom.
    last_seen: Option<ItemId>,
}

impl ScrolledUp {
    fn of(state: &AppState, agent: AgentId) -> Option<Self> {
        let last_seen = *state.ui.chat_scrolled_up.get(&agent)?;
        Some(Self { last_seen })
    }
}

/// The next step after the chat drew `drawn` of `rows`, the ids of its rows, oldest first: the
/// next chunk's edge, until [`OPEN_ROWS`] rows are drawn. A chat that opens on a place scrolled
/// up draws at once, since its skeleton shows until then: from [`OPEN_ROWS`] above the last entry
/// seen, or from [`FIRST_ROWS`] above `place`, the first row in view when the chat was left, if
/// that is higher. The scroll script goes back to that place only once its row is drawn.
fn next_drawn(
    agent: AgentId,
    drawn: Option<Drawn>,
    rows: &[ItemId],
    scrolled_up: Option<ScrolledUp>,
    place: Option<ItemId>,
) -> Option<Drawn> {
    let next = match drawn {
        Some(Drawn::All(shown)) if shown == agent => return None,
        Some(Drawn::From(shown, from)) if shown == agent => {
            let first = rows.iter().position(|id| *id >= from).unwrap_or(rows.len());
            if rows.len() - first >= OPEN_ROWS {
                return None;
            }
            first.saturating_sub(CHUNK_ROWS)
        }
        _ => match scrolled_up {
            Some(ScrolledUp { last_seen }) => {
                let after = last_seen.map_or(rows.len(), |seen| {
                    rows.iter().position(|id| *id > seen).unwrap_or(rows.len())
                });
                let above_place = place
                    .and_then(|place| rows.iter().position(|id| *id >= place))
                    .map_or(rows.len(), |at| at.saturating_sub(FIRST_ROWS));
                after.saturating_sub(OPEN_ROWS).min(above_place)
            }
            None => rows
                .len()
                .saturating_sub(FIRST_ROWS)
                .saturating_sub(CHUNK_ROWS),
        },
    };
    Some(drawn_from(agent, rows, next))
}

/// [`MORE_ROWS`] more rows above the drawn ones, once the view nears the top. `None` once every
/// row the chat holds is drawn: older ones must come from the daemon.
fn more_drawn(agent: AgentId, drawn: Option<Drawn>, rows: &[ItemId]) -> Option<Drawn> {
    let Some(Drawn::From(shown, from)) = drawn else {
        return None;
    };
    if shown != agent {
        return None;
    }
    let first = rows.iter().position(|id| *id >= from)?;
    (first > 0).then(|| drawn_from(agent, rows, first.saturating_sub(MORE_ROWS)))
}

/// The rows to draw for a reveal of the top-level `item`, whose row is above the drawn ones: from
/// [`FIRST_ROWS`] above it. `None` when its row is drawn, or the chat draws no row of `agent` yet.
fn revealed_drawn(
    agent: AgentId,
    drawn: Option<Drawn>,
    rows: &[ItemId],
    item: ItemId,
) -> Option<Drawn> {
    let Some(Drawn::From(shown, from)) = drawn else {
        return None;
    };
    if shown != agent {
        return None;
    }
    let row = rows.iter().rposition(|id| *id <= item)?;
    let first = rows.iter().position(|id| *id >= from)?;
    (row < first).then(|| drawn_from(agent, rows, row.saturating_sub(FIRST_ROWS)))
}

/// Whether `shown` of `rows` draws the row of the top-level `item`.
fn draws_item(shown: ShownRows, rows: &[ItemId], item: ItemId) -> bool {
    rows.iter()
        .rposition(|id| *id <= item)
        .is_some_and(|row| row >= shown.first(rows.len()))
}

/// The rows from index `first` on.
fn drawn_from(agent: AgentId, rows: &[ItemId], first: usize) -> Drawn {
    match rows.get(first) {
        Some(id) if first > 0 => Drawn::From(agent, *id),
        _ => Drawn::All(agent),
    }
}

/// Which rows of the main conversation the chat draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShownRows {
    All,
    /// The latest rows, from this index on, in the frame the chat opens.
    Latest(usize),
    /// No row but the skeleton, in the frame the chat opens on a place scrolled up: the latest
    /// rows may not hold that place.
    Skeleton,
}

impl ShownRows {
    /// The rows of `agent`'s chat, whose rows have the ids `rows`, oldest first, as far as
    /// `drawn` reached. Only the opening frame looks at `scrolled_up`: a scroll while the chunks
    /// come keeps the rows drawn.
    fn of(agent: AgentId, drawn: Option<Drawn>, rows: &[ItemId], scrolled_up: bool) -> Self {
        match drawn {
            Some(Drawn::All(shown)) if shown == agent => Self::All,
            Some(Drawn::From(shown, from)) if shown == agent => {
                match rows.iter().position(|id| *id >= from) {
                    Some(first) if first > 0 => Self::Latest(first),
                    Some(_) | None => Self::All,
                }
            }
            _ => Self::opening(rows.len(), scrolled_up),
        }
    }

    /// In the frame a chat of `rows` rows opens.
    fn opening(rows: usize, scrolled_up: bool) -> Self {
        if rows <= FIRST_ROWS {
            Self::All
        } else if scrolled_up {
            Self::Skeleton
        } else {
            Self::Latest(rows - FIRST_ROWS)
        }
    }

    /// The index of the first row drawn, `rows` when none is.
    fn first(self, rows: usize) -> usize {
        match self {
            Self::All => 0,
            Self::Latest(first) => first,
            Self::Skeleton => rows,
        }
    }

    /// Whether the chat drew the rows it opens with, of `rows`: all of them, or [`OPEN_ROWS`].
    fn is_named(self, rows: usize) -> bool {
        match self {
            Self::All => true,
            Self::Latest(first) => rows.saturating_sub(first) >= OPEN_ROWS,
            Self::Skeleton => false,
        }
    }

    /// The rows of `rows` the chat holds but has not drawn, once it drew the rows it opens with:
    /// the rows the next frames draw do not count.
    fn undrawn(self, rows: usize) -> usize {
        if self.is_named(rows) {
            self.first(rows)
        } else {
            0
        }
    }
}

/// What the chat's rows depend on, cheap to compare: the selected agent's transcript by its
/// revision, and the few other things that change what the rows show. The chat builds its rows
/// again only when these change, not at each event of another agent.
#[derive(Debug, Clone, PartialEq)]
struct ChatInputs {
    agent: AgentId,
    revision: Revision,
    history: HistoryState,
    folder: PathBuf,
    status: AgentStatus,
    work_line: Option<WorkLine>,
    quiet_since: Option<Timestamp>,
    sign_in_wait: SignInWait,
    scrolled_up: Option<ScrolledUp>,
    new_from: Option<ItemId>,
    sending: Vec<SendingPrompt>,
    /// The requests answered while the chat showed them, whose card is leaving.
    leaving: BTreeSet<ItemId>,
    /// Follows the summary and the plan's use too, which change no transcript.
    limit_stop: Option<LimitStop>,
}

impl ChatInputs {
    fn of(state: &AppState) -> Option<Self> {
        let entry = state.selected()?;
        let agent = entry.id();
        Some(Self {
            agent,
            revision: entry.transcript.revision(),
            history: entry.transcript.history().clone(),
            folder: entry.summary.folder.clone(),
            status: entry.summary.status,
            work_line: WorkLine::of(state, entry),
            quiet_since: entry.summary.quiet_since,
            sign_in_wait: entry.summary.sign_in_wait,
            scrolled_up: ScrolledUp::of(state, agent),
            new_from: state.ui.chat_new_from.get(&agent).copied(),
            sending: entry
                .sending
                .in_place(SendingPlace::Chat)
                .cloned()
                .collect(),
            leaving: entry.cards_leaving_ids(),
            limit_stop: send_later::limit_stop(state, entry, SystemTime::now()),
        })
    }
}

/// The first items the chat draws. Older rows change one of them, also when they only extend a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FirstItems {
    drawn: Option<ItemId>,
    /// The first one past the subagent calls held before the loaded messages.
    past_held: Option<ItemId>,
}

impl FirstItems {
    /// The text the scroll script compares.
    fn attribute(self) -> String {
        let text = |item: Option<ItemId>| item.map_or("none".to_owned(), |id| id.get().to_string());
        format!("{} {}", text(self.drawn), text(self.past_held))
    }
}

/// What the chat shows of the selected agent, built from the state once per change of its
/// [`ChatInputs`].
#[derive(Debug, Clone, PartialEq)]
struct ChatView {
    agent: AgentId,
    folder: PathBuf,
    work_line: Option<WorkLine>,
    quiet_since: Option<Timestamp>,
    working_linked: bool,
    shown: ShownRows,
    /// The ids of all the rows, drawn or not, oldest first: a run of work is one row.
    row_ids: Vec<ItemId>,
    first_items: FirstItems,
    /// The subagent calls held before the first loaded message, whose work runs under them.
    /// Older messages arrive below them, where the history note stands.
    early: Vec<TopUnit>,
    top: Vec<TopUnit>,
    history: HistoryState,
    started: Option<String>,
    /// The chat has drawn the rows it opens with, and names its agent to the scroll script.
    named: bool,
    /// Scrolling near the top draws held rows not drawn yet, or loads older messages.
    loads_older: bool,
    sending: Vec<SendingPrompt>,
    scrolled_up: bool,
    /// The entries that arrived while the chat was scrolled up, as rows.
    waiting: usize,
}

impl ChatView {
    /// `quoted` holds the items a quote being written points to: a run that holds one stays open.
    fn of(
        state: &AppState,
        entry: &AgentEntry,
        drawn: Option<Drawn>,
        today: Date,
        quoted: &BTreeSet<(AgentId, ItemId)>,
        limit_stop: Option<&LimitStop>,
    ) -> Self {
        let agent = entry.id();
        let status = entry.summary.status;
        let working = status == AgentStatus::Working;
        let items: Vec<&TranscriptItem> = entry.transcript.items().collect();
        let loaded: BTreeSet<ItemId> = items.iter().map(|item| item.id).collect();
        let children = children_by_parent(&items);
        let awaiting = state::awaiting_approval(&items);
        // The card of a turn that found no login says what its notice says.
        let sign_in = profiles::sign_in_turn(state, entry);
        let sign_in_notice = sign_in.as_ref().and_then(|turn| turn.notice);
        let sign_in_end = sign_in.as_ref().map(|turn| turn.turn_end);
        let waits_for_sign_in = entry.summary.sign_in_wait == SignInWait::Waiting;
        let TopItems {
            items: top_items,
            allowed,
            leaving,
        } = TopItems::of(&items, &loaded, sign_in_notice, &entry.cards_leaving_ids());
        let divider = actions::new_divider(state, agent);
        let top_rows = chat_rows::rows(&top_items, &awaiting, divider);
        let started: Option<String> = top_items
            .first()
            .and_then(|item| match &item.body {
                ItemBody::UserMessage(message) => message.sent_at,
                _ => None,
            })
            .and_then(|sent_at| format::message_time(sent_at, today));
        let states: Vec<Option<StepState>> = top_rows
            .iter()
            .map(|row| {
                let item = row.first();
                if Some(item.id) == sign_in_end {
                    return Some(if waits_for_sign_in {
                        StepState::Waiting
                    } else {
                        StepState::Plain
                    });
                }
                match row {
                    Row::Explored { .. } => Some(StepState::of_run(&row.items())),
                    Row::Item(_) | Row::Skill { .. } => {
                        StepState::new(item, awaiting.contains(&item.id))
                    }
                }
            })
            .collect();
        let is_step: Vec<bool> = states.iter().map(Option::is_some).collect();
        let loaded_from = entry.transcript.loaded_from();
        let page_starts = entry.transcript.page_starts();
        // The subagent calls kept before the first loaded item, which the history note follows.
        let held = top_rows
            .iter()
            .take_while(|row| loaded_from.is_some_and(|from| row.first().id < from))
            .count();
        let work_line = WorkLine::of(state, entry);
        let links = step_links(&is_step, held, work_line.is_some());
        let working_linked = held < is_step.len() && is_step.last().copied().unwrap_or(false);
        let firsts: Vec<&TranscriptItem> = top_rows.iter().map(Row::first).collect();
        let notes = older_step_notes(&firsts, &loaded);
        let scrolled_up = state.ui.chat_scrolled_up.get(&agent).copied();
        let units = work_runs::units(&top_rows, &awaiting, divider);
        // A run of work is one row of the chat: the chunks count it once.
        let row_ids: Vec<ItemId> = units
            .iter()
            .filter_map(|unit| firsts.get(unit.first()).map(|item| item.id))
            .collect();
        let shown = ShownRows::of(agent, drawn, &row_ids, scrolled_up.is_some());
        let grouped = grouped_times(&firsts, today);
        let first = shown.first(units.len());
        let top_row = |index: usize| -> Option<TopRow> {
            let row = top_rows.get(index)?;
            let links = links.get(index).copied().unwrap_or_default();
            Some(TopRow {
                id: row.name(page_starts),
                hides_time: grouped.contains(&row.first().id),
                new_above: divider
                    .is_some_and(|divider| row.items().iter().any(|item| item.id == divider)),
                view: RowView::of(
                    row,
                    &children,
                    &awaiting,
                    &allowed,
                    &leaving,
                    sign_in_end,
                    limit_stop,
                ),
                step: states
                    .get(index)
                    .copied()
                    .flatten()
                    .map(|state| Step::new(row, state, links)),
                older_step: notes.get(index).copied().unwrap_or(false),
            })
        };
        let last_unit = work_runs::last_work_unit(&top_rows, &units);
        let mut top: Vec<TopUnit> = Vec::new();
        for (at, unit) in units.iter().enumerate().skip(first) {
            let range = match unit {
                Unit::Row(index) => {
                    top.extend(top_row(*index).map(|row| TopUnit::Row(Box::new(row))));
                    continue;
                }
                Unit::Run(range) => range.clone(),
            };
            let Some(run_rows) = top_rows.get(range.clone()) else {
                continue;
            };
            let last = range.end.saturating_sub(1);
            let summary = WorkSummary::of(run_rows);
            let items: Vec<&TranscriptItem> = run_rows.iter().flat_map(Row::items).collect();
            let mut inner: Vec<TopRow> = range.clone().filter_map(top_row).collect();
            let Some(head) = inner.first_mut() else {
                continue;
            };
            let (new_above, older_step) = (head.new_above, head.older_step);
            let id = work_runs::run_name(run_rows, page_starts).unwrap_or(head.id);
            // The run's line takes them, and its first row hangs under the line.
            head.new_above = false;
            head.older_step = false;
            if let Some(step) = &mut head.step {
                step.links.above = true;
            }
            top.push(TopUnit::Run(TopRun {
                id,
                new_above,
                older_step,
                words: summary.words(),
                failed: summary.failed,
                state: StepState::of_run(&items),
                links: StepLinks {
                    above: links.get(range.start).is_some_and(|links| links.above),
                    below: links.get(last).is_some_and(|links| links.below),
                },
                open_by_default: work_runs::opens_by_default(
                    &summary,
                    &items,
                    working && at == last_unit,
                    |item| quoted.contains(&(agent, item)),
                ),
                extended: run_rows
                    .first()
                    .is_some_and(|row| work_runs::is_extended(id, row.first().id)),
                rows: inner,
            }));
        }
        let history = entry.transcript.history().clone();
        let named = shown.is_named(row_ids.len());
        let loads_older = match shown {
            ShownRows::All => history == HistoryState::Loaded { has_older: true },
            ShownRows::Latest(_) => named,
            ShownRows::Skeleton => false,
        };
        // A run of new reads or of work counts once, as it shows.
        let waiting = work_runs::waiting_units(state, entry, &top_rows, &units);
        let early_count = top
            .iter()
            .take_while(|unit| loaded_from.is_some_and(|from| unit.id() < from))
            .count();
        let early: Vec<TopUnit> = top.drain(..early_count).collect();
        let first_items = FirstItems {
            drawn: row_ids.get(first).copied(),
            past_held: row_ids.get(first.saturating_add(early_count)).copied(),
        };
        Self {
            agent,
            folder: entry.summary.folder.clone(),
            work_line,
            quiet_since: entry.summary.quiet_since,
            working_linked,
            shown,
            row_ids,
            first_items,
            early,
            top,
            history,
            started,
            named,
            loads_older,
            sending: entry
                .sending
                .in_place(SendingPlace::Chat)
                .cloned()
                .collect(),
            scrolled_up: scrolled_up.is_some(),
            waiting,
        }
    }
}

/// What the chat's find learns of the rows the chat holds but has not drawn, which the page, and
/// so the find, cannot search. Its "Search them" asks the chat to draw them all.
#[derive(Clone, Copy)]
pub struct UndrawnRows {
    /// For the selected agent.
    pub count: Signal<Option<UndrawnCount>>,
    /// The agent whose rows the chat must all draw.
    pub draw_all: Signal<Option<AgentId>>,
}

/// The rows of an agent's chat not drawn yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UndrawnCount {
    pub agent: AgentId,
    pub rows: usize,
}

/// Provides [`UndrawnRows`] to the chat and its find.
pub fn use_undrawn_rows() {
    use_context_provider(|| UndrawnRows {
        count: Signal::new(None),
        draw_all: Signal::new(None),
    });
}

#[component]
pub fn TranscriptView(in_view: Signal<Option<InView>>) -> Element {
    let _timer = perf::Timer::start(Timed::ChatRender);
    use_hook(start_fold_script);
    let cockpit: Cockpit = use_context();
    find_folds::use_chat_folds(cockpit);
    let Today(today) = use_context::<Today>();
    let CallDetail { quoted, .. } = use_context();
    // The agent whose conversation the chat opened, once its first page came or failed. A
    // failure shows above all the rows.
    let opened = use_memo(move || {
        let state = cockpit.state.read();
        state
            .selected()
            .filter(|entry| !entry.transcript.history().awaits_first_page())
            .map(AgentEntry::id)
    });
    // Effects run once the frame's changes are on the page: the chat draws its latest rows in
    // one frame, then a chunk of older ones in each following frame, up to `OPEN_ROWS`. The rows'
    // ids come from the last render, which the effect follows.
    let mut drawn = use_signal(|| None::<Drawn>);
    let mut rows = use_hook(|| CopyValue::new((None::<AgentId>, Vec::<ItemId>::new())));
    // Near the top, the chat draws more of the rows it holds, then asks for older messages.
    let near_top = use_callback(move |agent: AgentId| {
        let more = {
            let (rows_agent, ids) = &*rows.peek();
            if *rows_agent == Some(agent) {
                more_drawn(agent, *drawn.peek(), ids)
            } else {
                None
            }
        };
        match more {
            Some(more) => drawn.set(Some(more)),
            None => cockpit.change(|state| actions::load_older(state, agent)),
        }
    });
    // The first row in view of each agent whose chat is scrolled up.
    let mut places = use_hook(|| CopyValue::new(BTreeMap::<AgentId, ItemId>::new()));
    use_effect(move || {
        let Some(view) = in_view() else {
            return;
        };
        let mut places = places.write();
        if view.at_bottom {
            places.remove(&view.agent);
        } else {
            places.insert(view.agent, view.top);
        }
    });
    use_effect(move || {
        let Some(agent) = opened() else {
            return;
        };
        let current = drawn();
        let scrolled_up = ScrolledUp::of(&cockpit.state.peek(), agent);
        let place = places.peek().get(&agent).copied();
        let next = {
            let (rows_agent, ids) = &*rows.read();
            if *rows_agent != Some(agent) {
                return;
            }
            next_drawn(agent, current, ids, scrolled_up, place)
        };
        if let Some(next) = next {
            drawn.set(Some(next));
        }
    });
    let inputs = use_memo(move || ChatInputs::of(&cockpit.state.read()));
    // A request answered a moment ago keeps its card while it shrinks, then the chat drops it.
    // Each card that starts to leave starts a wait of its own.
    let cards_leaving = use_memo(move || inputs().map(|inputs| inputs.leaving).unwrap_or_default());
    use_effect(move || {
        if !cards_leaving.read().is_empty() {
            spawn(async move {
                tokio::time::sleep(CARD_EXIT).await;
                cockpit.update(|state| {
                    for entry in state.agents.values_mut() {
                        entry.drop_cards_left();
                    }
                });
            });
        }
    });
    let view = use_memo(move || {
        let inputs = inputs()?;
        let _timer = perf::Timer::start(Timed::ChatBuild);
        let state = cockpit.state.peek();
        let entry = state.agents.get(&inputs.agent)?;
        Some(ChatView::of(
            &state,
            entry,
            drawn(),
            today(),
            &quoted.read(),
            inputs.limit_stop.as_ref(),
        ))
    });
    // The scroll script reveals only an entry the chat draws: a reveal of a row above the drawn
    // ones draws from above it first, once per reveal, and goes to the script once it is drawn.
    let reveal = use_memo(move || cockpit.state.read().ui.chat_reveal);
    let mut widened = use_hook(|| CopyValue::new(None::<ChatReveal>));
    use_effect(move || {
        let Some(reveal) = reveal() else {
            return;
        };
        let current = drawn();
        if *widened.peek() == Some(reveal) {
            return;
        }
        let wider = {
            let (rows_agent, ids) = &*rows.peek();
            let drawing = matches!(
                current,
                Some(Drawn::From(agent, _) | Drawn::All(agent)) if agent == reveal.agent
            );
            if *rows_agent != Some(reveal.agent) || !drawing {
                return;
            }
            revealed_drawn(reveal.agent, current, ids, reveal.item)
        };
        widened.set(Some(reveal));
        if let Some(wider) = wider {
            drawn.set(Some(wider));
        }
    });
    let drawn_reveal = use_memo(move || {
        let reveal = reveal()?;
        let view = view.read();
        view.as_ref()
            .filter(|view| {
                view.agent == reveal.agent && draws_item(view.shown, &view.row_ids, reveal.item)
            })
            .map(|_| reveal)
    });
    chat_scroll::use_chat_scroll(cockpit, in_view, near_top, drawn_reveal);
    let UndrawnRows {
        count: mut undrawn,
        mut draw_all,
    } = use_context();
    use_effect(move || {
        let Some(agent) = draw_all() else {
            return;
        };
        draw_all.set(None);
        if rows.peek().0 == Some(agent) {
            drawn.set(Some(Drawn::All(agent)));
        }
    });
    use_effect(move || {
        let now = view.read().as_ref().map(|view| UndrawnCount {
            agent: view.agent,
            rows: view.shown.undrawn(view.row_ids.len()),
        });
        if *undrawn.peek() != now {
            undrawn.set(now);
        }
    });
    // The performance info notes the chat's first rows of an agent, then the rows it opens with.
    let mut timed = use_hook(|| CopyValue::new((None::<AgentId>, false)));
    use_effect(move || {
        let view = view.read();
        let Some(view) = view.as_ref() else {
            return;
        };
        let (agent, opened) = *timed.peek();
        let rows = view.row_ids.len();
        let drawn = view.early.len() + view.top.len();
        if agent != Some(view.agent) {
            timed.set((Some(view.agent), view.named));
            perf_box::chat_drawn(drawn, rows, ChatStage::First);
        } else if view.named && !opened {
            timed.set((Some(view.agent), true));
            perf_box::chat_drawn(drawn, rows, ChatStage::Opened);
        }
    });
    let new_agent_keys = use_memo(move || {
        cockpit
            .state
            .read()
            .prefs
            .keys
            .shown(Command::NewAgent)
            .to_string()
    });
    let Some(view) = view() else {
        return rsx! {
            div { class: "chat-scroll scroll",
                div { class: "chat-column",
                    p { class: "chat-empty", "Pick an agent on the left, or start one with {new_agent_keys}." }
                }
            }
        };
    };
    rows.set((Some(view.agent), view.row_ids.clone()));
    let ChatView {
        agent,
        folder,
        work_line,
        quiet_since,
        working_linked,
        shown,
        first_items,
        early,
        top,
        history,
        started,
        named,
        loads_older,
        sending,
        scrolled_up,
        waiting,
        ..
    } = view;
    rsx! {
        div {
            id: CHAT_SCROLL_ID,
            class: "chat-scroll scroll",
            // The chat's scroll script keeps each agent's place. It goes back to that place once
            // the chat draws the rows it opens with.
            "data-agent": named.then(|| agent.get().to_string()),
            // `chat_scroll::LOADS_OLDER_ATTRIBUTE`, written out: an attribute name takes no constant.
            "data-loads-older": loads_older.then_some("true"),
            // `chat_scroll::DRAWN_FROM_ATTRIBUTE`, written out too.
            "data-drawn-from": first_items.attribute(),
            div { class: "chat-column",
                // `chat_scroll::EARLY_ATTRIBUTE`, written out: an attribute name takes no constant.
                div { class: "early-rows", "data-early": "true",
                    {top_units(early, agent, &folder)}
                }
                if shown == ShownRows::Skeleton {
                    TranscriptSkeleton {}
                } else if shown == ShownRows::All {
                    {history_note(history, started, cockpit, agent)}
                } else if named {
                    OlderSkeleton { loading: false }
                }
                {top_units(top, agent, &folder)}
                if shown != ShownRows::Skeleton {
                    for prompt in sending {
                        div {
                            key: "{agent.get()}-sending-{prompt.id.get()}",
                            class: "sending-message",
                            title: "Sending",
                            UserBubble {
                                agent,
                                folder: folder.clone(),
                                // The daemon's copy shows a time too: the bubble keeps its height.
                                message: UserMessage {
                                    text: prompt.text,
                                    images: prompt.images,
                                    sent_at: prompt.sent_at,
                                    origin: None,
                                },
                            }
                        }
                    }
                }
                WorkingLine {
                    agent,
                    line: work_line,
                    hidden: shown == ShownRows::Skeleton,
                    quiet_since,
                    linked: working_linked,
                }
                ModelFailedCard { agent }
            }
        }
        JumpToLatest { shown: scrolled_up, count: waiting }
    }
}

/// Rows and runs of the main conversation. Dioxus reads a loop's key only from an element written
/// in the loop itself. Without one, older rows that come above make it draw every row again.
fn top_units(units: Vec<TopUnit>, agent: AgentId, folder: &Path) -> Element {
    rsx! {
        for unit in units {
            TopUnitView { key: "{unit.key(agent)}", agent, folder: folder.to_path_buf(), unit }
        }
    }
}

#[component]
fn TopUnitView(agent: AgentId, folder: PathBuf, unit: TopUnit) -> Element {
    let folds = try_use_context::<KeptFolds>();
    match unit {
        TopUnit::Row(row) => {
            let TopRow {
                id,
                hides_time,
                new_above,
                view,
                step,
                older_step,
            } = *row;
            if let Some(folds) = folds {
                let run = FoldKey::Run(id);
                match view {
                    RowView::Explored(_) => folds.forget_groups(agent, &[run]),
                    _ => folds.forget_groups(agent, &[run, FoldKey::Explored(id)]),
                }
            }
            rsx! {
                TranscriptRow { agent, folder, new_above, id, hides_time, view, step, older_step }
            }
        }
        TopUnit::Run(run) => rsx! {
            WorkRunView { agent, folder, run }
        },
    }
}

/// What stands above the conversation's first loaded item: the skeleton while the first page
/// loads, rows where older messages will go, the start of the conversation with the time of its
/// first message, or why messages did not load.
fn history_note(
    history: HistoryState,
    started: Option<String>,
    cockpit: Cockpit,
    agent: AgentId,
) -> Element {
    match history {
        HistoryState::NotLoaded | HistoryState::Loading => rsx! {
            TranscriptSkeleton {}
        },
        // The chat asks for them as the view nears its top.
        HistoryState::LoadingOlder => rsx! {
            OlderSkeleton { loading: true }
        },
        HistoryState::Loaded { has_older: true } => rsx! {
            OlderSkeleton { loading: false }
        },
        HistoryState::OlderFailed(error) => rsx! {
            p { class: "history-note",
                "Older messages did not load: {error}. "
                button {
                    class: "link-button",
                    onclick: move |_| cockpit.change(|state| actions::load_older(state, agent)),
                    "Retry"
                }
            }
        },
        HistoryState::Loaded { has_older: false } => rsx! {
            p { class: "conversation-start",
                match started {
                    Some(started) => rsx! { "Start of the conversation · {started}" },
                    None => rsx! { "Start of the conversation" },
                }
            }
        },
        HistoryState::Failed(error) => rsx! {
            p { class: "history-note",
                "The conversation did not load: {error}. "
                button {
                    class: "link-button",
                    onclick: move |_| cockpit.update(|state| actions::retry_history(state, agent)),
                    "Retry"
                }
            }
        },
    }
}

/// A row of the main conversation, or a run of the agent's work that folds into one line.
#[derive(Debug, Clone, PartialEq)]
enum TopUnit {
    Row(Box<TopRow>),
    Run(TopRun),
}

impl TopUnit {
    /// The item that names the row or run, and its entry.
    fn id(&self) -> ItemId {
        match self {
            Self::Row(row) => row.id,
            Self::Run(run) => run.id,
        }
    }

    /// Item ids repeat across agents: with the agent in the key, another agent's item never takes
    /// over the state of this one's (a fold, a typed answer).
    fn key(&self, agent: AgentId) -> String {
        match self {
            Self::Row(row) => format!("{}-{}", agent.get(), row.id.get()),
            Self::Run(run) => format!("{}-run-{}", agent.get(), run.id.get()),
        }
    }
}

/// A run of the agent's work, as `WorkRunView` takes it.
#[derive(Debug, Clone, PartialEq)]
struct TopRun {
    /// The item that names the run's line.
    id: ItemId,
    new_above: bool,
    older_step: bool,
    /// What the run did, as its line says it.
    words: String,
    failed: usize,
    state: StepState,
    links: StepLinks,
    /// The run shows its rows until a click decides (`opens_by_default`).
    open_by_default: bool,
    /// An older page added rows to it (`is_extended`).
    extended: bool,
    rows: Vec<TopRow>,
}

/// What a row of the main conversation needs, as `TranscriptRow` takes it.
#[derive(Debug, Clone, PartialEq)]
struct TopRow {
    /// The item that names the row's entry.
    id: ItemId,
    /// A message whose time the next one, sent at the same minute, shows.
    hides_time: bool,
    /// The "New" divider goes above the row: it holds the first new item.
    new_above: bool,
    view: RowView,
    step: Option<Step>,
    older_step: bool,
}

/// What a row of the main conversation shows.
#[derive(Debug, Clone, PartialEq)]
enum RowView {
    Item {
        item: TranscriptItem,
        nested: Vec<TranscriptItem>,
        awaits_approval: bool,
        /// The item is a call you allowed when asked: its line says so.
        allowed: bool,
        /// The item is a request answered a moment ago, whose card is leaving.
        leaving: Option<CardLeaves>,
        /// The item is the end of a turn that found no login: it shows as the sign-in card.
        sign_in_card: bool,
        /// The item is the end of a turn that stopped at the plan's limit: buttons under it send a
        /// message once the limit resets.
        limit_stop: Option<LimitStop>,
    },
    Skill {
        item: TranscriptItem,
        /// The Markdown of the notice that follows the call.
        instructions: Option<String>,
        awaits_approval: bool,
    },
    Explored(Vec<TranscriptItem>),
}

impl RowView {
    fn of(
        row: &Row<'_>,
        children: &Children<'_>,
        awaiting: &BTreeSet<ItemId>,
        allowed: &BTreeSet<ItemId>,
        leaving: &BTreeMap<ItemId, CardLeaves>,
        sign_in_end: Option<ItemId>,
        limit_stop: Option<&LimitStop>,
    ) -> Self {
        match row {
            Row::Item(item) => Self::Item {
                item: (*item).clone(),
                nested: subtree(children, item.id),
                awaits_approval: awaiting.contains(&item.id),
                allowed: allowed.contains(&item.id),
                leaving: leaving.get(&item.id).copied(),
                sign_in_card: Some(item.id) == sign_in_end,
                limit_stop: limit_stop.filter(|stop| stop.turn_end == item.id).cloned(),
            },
            Row::Skill { call, instructions } => Self::Skill {
                item: (*call).clone(),
                awaits_approval: awaiting.contains(&call.id),
                instructions: instructions.and_then(|notice| match &notice.body {
                    ItemBody::Notice { detail, .. } => detail.clone(),
                    _ => None,
                }),
            },
            Row::Explored { .. } => Self::Explored(row.items().into_iter().cloned().collect()),
        }
    }
}

/// The class of a step's dot.
fn step_class(state: StepState) -> &'static str {
    match state {
        StepState::Plain => "step-plain",
        StepState::Running => "step-running",
        StepState::Done => "step-done",
        StepState::Failed => "step-failed",
        StepState::Waiting => "step-waiting",
    }
}

/// A call's stage as a class alone. A tool line's class adds it to "tool".
pub(crate) fn stage_name(stage: CallStage) -> &'static str {
    match stage {
        CallStage::AwaitsApproval => "waiting",
        CallStage::Running => "running",
        CallStage::Done => "done",
        CallStage::Failed => "failed",
    }
}

pub(crate) fn stage_class(stage: CallStage) -> String {
    format!("tool {}", stage_name(stage))
}

/// Whether the line that links a turn's steps comes down to a step's dot, and goes on below it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct StepLinks {
    above: bool,
    below: bool,
}

/// A step's dot, and the line that links it to the turn's other steps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Step {
    state: StepState,
    links: StepLinks,
    look: StepLook,
    /// A class for the row's kind: a thinking, whose dot is hollow, a subagent, or a run's line.
    kind: Option<&'static str>,
}

/// What a step's row shows, which sets its size and its marker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StepLook {
    /// The agent's text to you, with room around it.
    Says,
    /// A row as small and dim as a tool call ([`is_call`]).
    Call,
    /// A card, which keeps its own size.
    Card,
}

impl StepLook {
    fn of(row: &Row<'_>) -> Self {
        match &row.first().body {
            ItemBody::AssistantText { .. } => Self::Says,
            _ if is_call(row) => Self::Call,
            _ => Self::Card,
        }
    }
}

impl Step {
    fn new(row: &Row<'_>, state: StepState, links: StepLinks) -> Self {
        Self {
            state,
            links,
            look: StepLook::of(row),
            kind: row_kind(row),
        }
    }

    fn class(self) -> String {
        let mut class = format!("step {}", step_class(self.state));
        match self.look {
            StepLook::Call => class.push_str(" step-call"),
            StepLook::Says => class.push_str(" agent-says"),
            StepLook::Card => {}
        }
        if let Some(kind) = self.kind {
            class.push(' ');
            class.push_str(kind);
        }
        if self.links.above {
            class.push_str(" linked-above");
        }
        if self.links.below {
            class.push_str(" linked-below");
        }
        class
    }
}

/// Whether a row is as small as a tool call: one call, an edit, a run of reads, a skill, a
/// thinking, or a subagent's line.
fn is_call(row: &Row<'_>) -> bool {
    match &row.first().body {
        ItemBody::ToolCall(_) | ItemBody::Thinking { .. } | ItemBody::Subagent(_) => true,
        // Answered, a request shows as one line, as a call does.
        ItemBody::Approval(approval) => approval.answer != AnswerState::Waiting,
        _ => false,
    }
}

/// The class a call-sized row's kind adds to its step.
fn row_kind(row: &Row<'_>) -> Option<&'static str> {
    match row.first().body {
        ItemBody::Thinking { .. } => Some("thinking-step"),
        ItemBody::Subagent(_) => Some("subagent-step"),
        _ => None,
    }
}

/// The links of each item, given which items are steps: a user message, a notice or a turn's end
/// breaks the line, and so does the history note after the first `held` items. With `working`,
/// the last step links down to the working line.
fn step_links(is_step: &[bool], held: usize, working: bool) -> Vec<StepLinks> {
    let mut links = Vec::with_capacity(is_step.len());
    for (index, &step) in is_step.iter().enumerate() {
        let previous = index
            .checked_sub(1)
            .filter(|before| before + 1 != held)
            .and_then(|before| is_step.get(before))
            .copied()
            .unwrap_or(false);
        let next = index + 1 != held && is_step.get(index + 1).copied().unwrap_or(working);
        links.push(StepLinks {
            above: step && previous,
            below: step && next,
        });
    }
    links
}

/// The last step of a running turn, or of a program that starts: a spinner on the steps' line, the
/// time since the start, and how long a turn's agent has written nothing, once the daemon says it is
/// quiet.
///
/// A start folds in and out, since it can end with nothing in its place. A working line goes at
/// once: the end of its turn takes its place. `hidden` is for the frame that shows the skeleton: the
/// line comes with its agent all the same, and does not fold in after it.
#[component]
fn WorkingLine(
    agent: AgentId,
    line: Option<WorkLine>,
    hidden: bool,
    quiet_since: Option<Timestamp>,
    linked: bool,
) -> Element {
    let Clock(now) = use_context::<Clock>();
    let now = now();
    let shown = use_screen_presence(Some(agent), line);
    let starts = |line: &WorkLine| line.is_start();
    let drawn = shown.filter(|shown| !hidden && (!shown.leaving || starts(&shown.value)));
    let Some(shown) = drawn else {
        return rsx! {};
    };
    let line = shown.value;
    let fold = match (starts(&line), shown.leaving) {
        (true, true) => "work-line start leaving",
        (true, false) if !shown.instant => "work-line start",
        (_, _) => "work-line",
    };
    let (words, text) = (line.words(), line.text(now));
    let quiet = quiet_since.filter(|_| matches!(line, WorkLine::Working { .. }));
    let quiet = quiet.map(|quiet_since| quiet_text(quiet_since, now));
    let link_class = if linked { " linked-above" } else { "" };
    rsx! {
        div { class: fold, inert: shown.leaving.then_some(true),
            div { class: "step working{link_class} {SKIP_CLASS}",
                span { class: "step-marker",
                    span { class: "spinner", role: "status", aria_label: "{words}" }
                }
                "{text}"
                if let Some(quiet) = quiet {
                    span { class: "working-quiet", " · {quiet}" }
                }
            }
        }
    }
}

/// "no output for 57 s", from the time the daemon says the agent last wrote.
fn quiet_text(quiet_since: Timestamp, now: SystemTime) -> String {
    let quiet = format::duration(Duration::from_secs(
        format::since(quiet_since, now).as_secs(),
    ));
    format!("no output for {quiet}")
}

/// Where an item shows in the chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ChatPlace {
    /// The item that names the entry of the item's row: a read or a search in a run of them shows
    /// in the run's row.
    pub entry: ItemId,
    /// The name of the run of work that holds the row, which must be open to show it.
    pub run: Option<ItemId>,
}

pub(crate) fn chat_place(state: &AppState, agent: AgentId, item: ItemId) -> ChatPlace {
    let alone = ChatPlace {
        entry: item,
        run: None,
    };
    let Some(entry) = state.agents.get(&agent) else {
        return alone;
    };
    let chat = chat_rows::chat_units(state, entry);
    let page_starts = entry.transcript.page_starts();
    let Some((index, row)) = chat
        .rows
        .iter()
        .enumerate()
        .find(|(_, row)| row.items().iter().any(|shown| shown.id == item))
    else {
        return alone;
    };
    let run = chat.units.iter().find_map(|unit| match unit {
        Unit::Run(range) if range.contains(&index) => {
            work_runs::run_name(chat.rows.get(range.clone())?, page_starts)
        }
        Unit::Row(_) | Unit::Run(_) => None,
    });
    ChatPlace {
        entry: row.name(page_starts),
        run,
    }
}

/// For each top item, whether a note goes above it: the item starts a run of items whose parent,
/// the step they belong to, is not loaded.
fn older_step_notes(top_items: &[&TranscriptItem], loaded: &BTreeSet<ItemId>) -> Vec<bool> {
    let mut notes = Vec::with_capacity(top_items.len());
    let mut run: Option<ItemId> = None;
    for item in top_items {
        let unloaded_parent = item.parent.filter(|parent| !loaded.contains(parent));
        notes.push(unloaded_parent.is_some() && unloaded_parent != run);
        run = unloaded_parent;
    }
    notes
}

/// Each item's direct children. Built once per render, so that the subtrees cost one pass over
/// the transcript instead of one per item.
pub(crate) type Children<'item> = BTreeMap<ItemId, Vec<&'item TranscriptItem>>;

pub(crate) fn children_by_parent<'item>(items: &[&'item TranscriptItem]) -> Children<'item> {
    let mut children = Children::new();
    for item in items {
        if let Some(parent) = item.parent {
            children.entry(parent).or_default().push(item);
        }
    }
    children
}

/// Every item nested under `root`, at any depth, in transcript order. Each item comes once, even
/// when parents form a cycle.
pub(crate) fn subtree(children: &Children<'_>, root: ItemId) -> Vec<TranscriptItem> {
    let mut found: Vec<TranscriptItem> = Vec::new();
    let mut seen = BTreeSet::from([root]);
    let mut pending = vec![root];
    while let Some(parent) = pending.pop() {
        for child in children.get(&parent).into_iter().flatten() {
            if seen.insert(child.id) {
                found.push((*child).clone());
                pending.push(child.id);
            }
        }
    }
    found.sort_by_key(|item| item.id);
    found
}

/// The note above an item whose step sits in older messages the window has not loaded.
const OLDER_STEP_NOTE: &str = "Part of a step in older messages: scroll up to see it.";

/// Marks an entry whose step shows its time on hover, left of its dot.
const TIMED_ENTRY_CLASS: &str = "timed-entry";

/// A row of the main conversation, on the steps' line when it is a step of a turn.
#[component]
fn TranscriptRow(
    agent: AgentId,
    folder: PathBuf,
    /// The "New" divider goes above the entry.
    new_above: bool,
    /// The item that names the row's entry.
    id: ItemId,
    /// A message whose time the next one shows.
    hides_time: bool,
    view: RowView,
    step: Option<Step>,
    /// The item starts a run whose step sits in older messages the window has not loaded.
    older_step: bool,
) -> Element {
    let item_id = id;
    let id = chat_scroll::entry_id(agent, item_id);
    // A card that leaves alone takes its row and the column's gap above it.
    let class = if matches!(
        view,
        RowView::Item {
            leaving: Some(CardLeaves::Nothing),
            ..
        }
    ) {
        format!("{ENTRY_CLASS} row-leaving")
    } else {
        ENTRY_CLASS.to_owned()
    };
    let marked: Vec<ItemId> = match &view {
        RowView::Item {
            sign_in_card: true, ..
        } => Vec::new(),
        RowView::Item { item, .. } | RowView::Skill { item, .. } => vec![item.id],
        RowView::Explored(calls) => calls.iter().map(|call| call.id).collect(),
    };
    let written = match &view {
        RowView::Item {
            item:
                TranscriptItem {
                    body:
                        ItemBody::AssistantText {
                            sent_at: Some(sent_at),
                            ..
                        },
                    ..
                },
            ..
        } => Some(*sent_at),
        _ => None,
    };
    // The time to the minute, and the whole moment for the tooltip.
    let written: Option<(String, String)> =
        written.filter(|_| step.is_some()).and_then(|sent_at| {
            let shown = format::time_to_minute(sent_at)?;
            Some((shown, format::full_time(sent_at).unwrap_or_default()))
        });
    let class = if written.is_some() {
        format!("{class} {TIMED_ENTRY_CLASS}")
    } else {
        class
    };
    let view = match view {
        RowView::Item {
            sign_in_card: true, ..
        } => rsx! {
            SignInCard { agent }
        },
        RowView::Item {
            item,
            nested,
            awaits_approval,
            allowed,
            leaving,
            limit_stop,
            ..
        } => rsx! {
            ItemView { agent, folder, item, nested, awaits_approval, allowed, leaving, hides_time }
            if let Some(stop) = limit_stop {
                LimitStopActions { agent, stop }
            }
        },
        RowView::Skill {
            item:
                TranscriptItem {
                    body: ItemBody::ToolCall(call),
                    ..
                },
            instructions,
            awaits_approval,
        } => rsx! {
            SkillView { agent, folder, id: item_id, stage: CallStage::new(&call, awaits_approval), call, instructions }
        },
        RowView::Skill { item, .. } => rsx! {
            ItemView { agent, folder, item, nested: Vec::new(), awaits_approval: false }
        },
        RowView::Explored(calls) => rsx! {
            ExploredView { agent, folder, name: item_id, calls }
        },
    };
    let row = match step {
        Some(step) => rsx! {
            div { class: step.class(),
                StatusMark { agent, calls: marked, dot_class: "step-dot" }
                if let Some((shown, full)) = written {
                    span { class: "step-time", title: "{full}", "data-text": "{shown}" }
                }
                {view}
            }
        },
        None => view,
    };
    rsx! {
        div { id, class,
            if new_above {
                NewDivider {}
            }
            if older_step {
                p { class: "history-note", "{OLDER_STEP_NOTE}" }
            }
            {row}
        }
    }
}

/// A run of the agent's work on one line that says what it did, such as "Ran 4 commands, thought 2
/// times". A click shows its rows under the line, and folds them again.
#[component]
fn WorkRunView(agent: AgentId, folder: PathBuf, run: TopRun) -> Element {
    let decided = use_kept_fold(agent, FoldKey::Run(run.id));
    let opens_by_row = decided.opens_by_row(run.extended);
    let open = decided
        .decided()
        .unwrap_or(run.open_by_default || opens_by_row);
    // A run drawn open shows its rows at once: only a click makes them unfold.
    let drawn_open = use_hook(|| open);
    let rows = use_presence(open.then(|| run.rows.clone()));
    let line = Step {
        state: run.state,
        links: StepLinks {
            above: run.links.above,
            below: run.links.below || open,
        },
        look: StepLook::Call,
        kind: Some("work-run"),
    };
    let label = if open {
        "Hide the steps"
    } else {
        "Show the steps"
    };
    let rows_class = match &rows {
        Some(Shown { leaving: true, .. }) => "work-rows leaving",
        Some(Shown { opening, .. }) if !drawn_open || *opening > 1 => "work-rows arriving",
        Some(_) | None => "work-rows",
    };
    let rows_id = format!("run-rows-{}-{}", agent.get(), run.id.get());
    rsx! {
        div { id: chat_scroll::run_entry_id(agent, run.id), class: ENTRY_CLASS,
            if run.new_above {
                NewDivider {}
            }
            if run.older_step {
                p { class: "history-note", "{OLDER_STEP_NOTE}" }
            }
            div { class: line.class(),
                span { class: "step-dot", aria_hidden: true }
                button {
                    class: "fold-button tool-head",
                    aria_expanded: open,
                    // The find goes back into the rows from their end.
                    aria_controls: "{rows_id}",
                    title: label,
                    onclick: move |_| decided.set(!open),
                    span { class: "work-words", "{run.words}" }
                    if run.failed > 0 {
                        span { class: "tool-meta work-failed", "{run.failed} failed" }
                    }
                    if !open {
                        FoldChip { fold: FoldKey::Run(run.id) }
                    }
                    span { class: if open { "chevron open" } else { "chevron" }, Icon { kind: IconKind::ChevronRight, size: 12 } }
                }
            }
        }
        if let Some(Shown { value: rows, leaving, .. }) = rows {
            div { id: "{rows_id}", class: rows_class, inert: leaving.then_some(true),
                // `chat_scroll::GROUP_ROWS_ATTRIBUTE`, written out: an attribute name takes no constant.
                div { class: "work-rows-clip", "data-group-rows": "true",
                    for TopRow { id, hides_time, new_above, view, step, older_step } in rows {
                        TranscriptRow { key: "{agent.get()}-{id.get()}", agent, folder: folder.clone(), new_above, id, hides_time, view, step, older_step }
                    }
                }
            }
        }
    }
}

#[component]
pub fn ItemView(
    agent: AgentId,
    folder: PathBuf,
    item: TranscriptItem,
    nested: Vec<TranscriptItem>,
    /// Whether the item is a running tool call whose approval card waits for an answer.
    awaits_approval: bool,
    /// Whether the item is a call you allowed when asked.
    #[props(default)]
    allowed: bool,
    /// For a request answered a moment ago, whose card is leaving: what takes its place.
    #[props(default)]
    leaving: Option<CardLeaves>,
    /// A message whose time the next one, sent at the same minute, shows.
    #[props(default)]
    hides_time: bool,
) -> Element {
    let id = item.id;
    // A message under a subagent is the prompt the agent wrote for it: it shows no time.
    let untimed = item.parent.is_some();
    match item.body {
        ItemBody::UserMessage(message) => rsx! {
            UserBubble { agent, folder, message, item: Some(id), hides_time, untimed }
        },
        ItemBody::AssistantText { markdown, .. } => rsx! {
            MarkdownView { agent, folder, markdown, item: Some(id) }
        },
        ItemBody::Thinking { text } => rsx! {
            ThinkingView { agent, id, text }
        },
        ItemBody::ToolCall(call) if call.edit.is_some() => rsx! {
            EditView { agent, id, folder, stage: CallStage::new(&call, awaits_approval), call, allowed }
        },
        ItemBody::ToolCall(call) => rsx! {
            ToolView { agent, id, folder, stage: CallStage::new(&call, awaits_approval), call, allowed }
        },
        ItemBody::Subagent(call) => rsx! {
            SubagentView { agent, folder, id, call, nested }
        },
        ItemBody::Approval(approval) if approval.answer == AnswerState::Waiting => rsx! {
            ApprovalCard { agent, folder, approval, chat_item: id }
        },
        // The card shrinks away, and the request's line unfolds above it, so the rows around them
        // do not jump.
        ItemBody::Approval(approval) if leaving == Some(CardLeaves::Line) => rsx! {
            div { class: "card-to-line",
                div { class: "line-arriving",
                    div { class: "line-arriving-body",
                        ApprovalLine { agent, id, folder: folder.clone(), approval: approval.clone() }
                    }
                }
                div { class: "card-leaving", inert: true,
                    div { class: "card-leaving-body",
                        ApprovalCard { agent, folder, approval, leaving: true }
                    }
                }
            }
        },
        ItemBody::Approval(approval) if leaving.is_some() => rsx! {
            div { class: "card-leaving", inert: true,
                div { class: "card-leaving-body",
                    ApprovalCard { agent, folder, approval, leaving: true }
                }
            }
        },
        ItemBody::Approval(approval) => rsx! {
            ApprovalLine { agent, id, folder, approval }
        },
        ItemBody::Question(question) => rsx! {
            QuestionCard { agent, item: id, question, place: CardPlace::Chat }
        },
        ItemBody::Plan(plan) => rsx! {
            PlanCard { agent, folder, plan, item: Some(id), chat_item: id }
        },
        ItemBody::TurnEnd(end) => rsx! {
            TurnEndView { agent, end }
        },
        ItemBody::Notice {
            text,
            detail,
            kind:
                kind @ (NoticeKind::Message
                | NoticeKind::TaskDone
                | NoticeKind::TaskFailed
                | NoticeKind::TaskStopped),
        } => rsx! {
            NoticeLine { agent, folder, id, kind, text, detail }
        },
        ItemBody::Notice {
            text,
            detail: Some(detail),
            kind: NoticeKind::Plain,
        } => rsx! {
            NoticeWithDetail { agent, folder, id, title: text, markdown: detail }
        },
        ItemBody::Notice {
            text,
            detail: None,
            kind: NoticeKind::Plain,
        } => rsx! {
            p { class: "notice", "{text}" }
        },
    }
}

/// The user's message. Its text renders as Markdown, as the agent's text does. A long one keeps
/// its first screen lines until "Show more", as a command's output does. A click on an attached
/// image shows it over the whole window. Its time shows under it, faint. It folds away once the
/// next message, sent at the same minute, shows it.
#[component]
fn UserBubble(
    agent: AgentId,
    folder: PathBuf,
    message: UserMessage,
    /// The message in the chat, `None` for one on its way.
    item: Option<ItemId>,
    #[props(default)] hides_time: bool,
    /// A subagent's prompt, which the agent wrote: no time line at all.
    #[props(default)]
    untimed: bool,
) -> Element {
    let cockpit: Cockpit = use_context();
    let Today(today) = use_context::<Today>();
    let mut unfolded = use_signal(|| false);
    let open = unfolded();
    let state = if open { " unfolded" } else { "" };
    let Clock(clock) = use_context::<Clock>();
    let UserMessage {
        text,
        images,
        sent_at,
        origin,
    } = message;
    let time = sent_at.filter(|_| !untimed).and_then(|sent_at| {
        let shown = format::message_time(sent_at, today())?;
        Some((shown, format::full_time(sent_at).unwrap_or_default()))
    });
    let origin = origin
        .filter(|_| !untimed)
        .map(|origin| OriginLine::new(&origin, today()));
    let images = images.into_iter().map(Arc::new);
    rsx! {
        div { class: "user-message",
            for (index, image) in images.enumerate() {
                button {
                    key: "{index}",
                    class: "message-image-button",
                    title: "Show the image",
                    onclick: {
                        let image = Arc::clone(&image);
                        move |_| {
                            let image = Arc::clone(&image);
                            cockpit.update(|state| chat_images::open_attached_image(state, agent, image));
                        }
                    },
                    img { class: "message-image", src: render::image_url(&image), alt: "Attached image" }
                }
            }
            if !text.is_empty() {
                div {
                    class: "{USER_BUBBLE_CLASS} {MESSAGE_ROW_CLASS}{state}",
                    style: "{FOLD_LINES_PROPERTY}: {MESSAGE_FOLD_LINES}",
                    div { class: MESSAGE_CLIP_CLASS,
                        MarkdownView { agent, folder, markdown: text, item }
                    }
                    button {
                        class: FOLD_BUTTON_CLASS,
                        aria_expanded: open,
                        onclick: move |_| unfolded.toggle(),
                        span { class: FOLD_LABEL_CLASS }
                        span { class: "fold-less", "Show less" }
                    }
                }
            }
            if let Some(line) = origin {
                OriginTimeLine {
                    agent,
                    line,
                    time: time.unwrap_or_default(),
                    now: clock,
                }
            } else if let Some((shown, full)) = time {
                span {
                    class: if hides_time { "message-time folded" } else { "message-time" },
                    title: "{full}",
                    aria_hidden: hides_time,
                    "{shown}"
                }
            }
        }
    }
}

/// The time line of a message that a task or Send later sent: what sent it, then its time. A
/// task's name opens the task's page.
#[component]
fn OriginTimeLine(
    agent: AgentId,
    line: OriginLine,
    /// The time to the minute, and the whole moment.
    time: (String, String),
    now: Signal<SystemTime>,
) -> Element {
    let cockpit: Cockpit = use_context();
    let (shown, full) = time;
    let title = line.title(&full);
    let icon = match line {
        OriginLine::Task { .. } => IconKind::CalendarClock,
        OriginLine::SendLater { .. } => IconKind::Clock,
    };
    rsx! {
        span { class: "message-time message-origin", title: "{title}",
            Icon { kind: icon, size: 11 }
            match &line {
                OriginLine::Task { task, name } => {
                    let (task, name) = (*task, name.clone());
                    rsx! {
                        span { class: "origin-lead", "{line.lead()}" }
                        button {
                            class: "origin-task",
                            title: "Open the task {name}",
                            onclick: move |_| {
                                let name = name.clone();
                                cockpit.update_with_drafts(move |state, drafts| {
                                    message_origin::open_task(state, drafts, agent, task, Some(&name), now());
                                });
                            },
                            "{name}"
                        }
                    }
                }
                OriginLine::SendLater { trigger, .. } => rsx! {
                    span { class: "origin-lead", "{line.lead()}" }
                    if let Some(trigger) = trigger {
                        span { class: "origin-trigger", ", {trigger}" }
                    }
                },
            }
            if !shown.is_empty() {
                span { class: "origin-time", "\u{b7} {shown}" }
            }
        }
    }
}

/// The user's messages whose time the next row shows: a message right before another one sent at
/// the same minute. A run of messages sent together then reads as one, with its time under the
/// last.
fn grouped_times(firsts: &[&TranscriptItem], today: Date) -> BTreeSet<ItemId> {
    // A message that a task or Send later sent keeps its line: it says more than the time.
    let time = |item: &TranscriptItem| match &item.body {
        ItemBody::UserMessage(message) if item.parent.is_none() && message.origin.is_none() => {
            message
                .sent_at
                .and_then(|sent_at| format::message_time(sent_at, today))
        }
        _ => None,
    };
    firsts
        .windows(2)
        .filter_map(|pair| {
            let [this, next] = pair else {
                return None;
            };
            let shown = time(this)?;
            (time(next) == Some(shown)).then_some(this.id)
        })
        .collect()
}

/// A notice that unfolds to the Markdown it titles, such as a skill's instructions, folded as
/// thinking is.
#[component]
fn NoticeWithDetail(
    agent: AgentId,
    folder: PathBuf,
    id: ItemId,
    title: String,
    markdown: String,
) -> Element {
    let mut expanded = use_signal(|| false);
    let open = expanded();
    rsx! {
        div { class: "thinking notice-with-detail",
            button {
                class: "fold-button",
                aria_expanded: open,
                onclick: move |_| expanded.toggle(),
                span { class: "dim", "{title}" }
                if !open {
                    FoldChip { fold: FoldKey::Item(id) }
                }
                span { class: if open { "chevron open" } else { "chevron" }, Icon { kind: IconKind::ChevronRight, size: 12 } }
            }
            if open {
                div { class: "notice-detail",
                    MarkdownView { agent, folder, markdown }
                }
            }
        }
    }
}

/// A message from another session, or a background task that ended, as one line beside the
/// calls: an icon, a bold label, and the text cut to the line. A message unfolds to its whole
/// text.
#[component]
fn NoticeLine(
    agent: AgentId,
    folder: PathBuf,
    id: ItemId,
    kind: NoticeKind,
    text: String,
    detail: Option<String>,
) -> Element {
    let mut expanded = use_signal(|| false);
    let open = expanded();
    let (icon, tone) = match kind {
        NoticeKind::Message => (IconKind::Reply, "message"),
        NoticeKind::TaskFailed => (IconKind::Close, "failed"),
        NoticeKind::TaskStopped => (IconKind::Close, "stopped"),
        NoticeKind::TaskDone | NoticeKind::Plain => (IconKind::Check, "done"),
    };
    let (label, rest) = match kind {
        NoticeKind::Message => (Some("Message"), text.as_str()),
        _ => task_label(&text),
    };
    let content = rsx! {
        span { class: "notice-line-icon {tone}", aria_hidden: true, Icon { kind: icon, size: 12 } }
        if let Some(label) = label {
            span { class: "notice-line-label", "{label}" }
        }
        span { class: "notice-line-text", title: "{text}", "{rest}" }
    };
    let Some(markdown) = detail else {
        return rsx! {
            div { class: "notice-line", {content} }
        };
    };
    rsx! {
        div { class: "notice-line-block",
            button {
                class: "notice-line foldable",
                aria_expanded: open,
                onclick: move |_| expanded.toggle(),
                {content}
                if !open {
                    FoldChip { fold: FoldKey::Item(id) }
                }
                span { class: if open { "chevron open" } else { "chevron" }, Icon { kind: IconKind::ChevronRight, size: 12 } }
            }
            if open {
                div { class: "notice-detail",
                    MarkdownView { agent, folder, markdown }
                }
            }
        }
    }
}

/// A task's summary split into its first word as a label and the rest, when Claude Code wrote it
/// as `Agent "Fix the cart" finished`. Any other text has no label.
fn task_label(text: &str) -> (Option<&str>, &str) {
    match text.split_once(' ') {
        Some((word, rest))
            if rest.starts_with('"')
                && !word.is_empty()
                && word.chars().all(char::is_alphabetic) =>
        {
            (Some(word), rest)
        }
        _ => (None, text),
    }
}

#[component]
fn ThinkingView(agent: AgentId, id: ItemId, text: String) -> Element {
    let decided = use_kept_fold(agent, FoldKey::Item(id));
    let open = decided.decided().unwrap_or(false);
    rsx! {
        div { class: "thinking",
            button {
                class: "fold-button",
                aria_expanded: open,
                onclick: move |_| decided.set(!open),
                span { class: "think-label", "{THINKING_LABEL}" }
                if !open {
                    FoldChip { fold: FoldKey::Item(id) }
                }
                span { class: if open { "chevron open" } else { "chevron" }, Icon { kind: IconKind::ChevronRight, size: 12 } }
            }
            if open {
                p { class: decided.body_class("thinking-text"), "{text}" }
            }
        }
    }
}

/// Where a tool call's title line shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TitleLayout {
    /// Over the IN and OUT block, which holds the command.
    Full,
    /// Alone, in a subagent or on a folded call's line: the command takes the place of a missing
    /// description.
    Compact,
}

/// The tool's name in bold, then the description, the summary, or the file's name and folder.
fn tool_title(
    agent: AgentId,
    folder: &Path,
    call: &ToolCall,
    shape: &ToolShape,
    layout: TitleLayout,
) -> Element {
    match shape {
        ToolShape::Command {
            description: Some(description),
            ..
        } => rsx! {
            span { class: "tool-name", "{call.tool}" }
            span { class: "call-description", "{description}" }
        },
        ToolShape::Command {
            description: None, ..
        } if layout == TitleLayout::Full => rsx! {
            span { class: "tool-name", "{call.tool}" }
        },
        ToolShape::Mcp { server, tool, .. } => rsx! {
            span {
                class: "tool-name mcp-server",
                title: if tool.is_empty() { "{server}" } else { "{server} [{tool}]" },
                "{server}"
            }
            if !tool.is_empty() {
                code { class: "tool-summary", title: "{tool}", "[{tool}]" }
            }
        },
        ToolShape::File { path, line } if !call.summary.is_empty() => {
            let shown = file_edits::call_path(folder, path);
            rsx! {
                span { class: "tool-name", "{call.tool}" }
                FileLink { agent, path: path.clone(), line: *line, text: shown.name }
                {call_folder(&shown.folder, path)}
            }
        }
        ToolShape::Command { .. } | ToolShape::File { .. } | ToolShape::Other => rsx! {
            span { class: "tool-name", "{call.tool}" }
            if !call.summary.is_empty() {
                code { class: "tool-summary", title: "{call.summary}", "{call.summary}" }
            }
        },
    }
}

/// A grey word on a call's line, after a green check or a red cross: whether you allowed or denied
/// what the agent's program asked.
#[component]
fn AnswerTag(agent: AgentId, answer: RequestAnswer) -> Element {
    let cockpit: Cockpit = use_context();
    let (class, sign) = match answer {
        RequestAnswer::Allowed => ("answer-tag allowed", Some(IconKind::Check)),
        RequestAnswer::Denied => ("answer-tag denied", Some(IconKind::Close)),
        RequestAnswer::Withdrawn => ("answer-tag", None),
    };
    let (text, title) = (answer.word(), answer.title(cockpit.product(agent)));
    rsx! {
        span { class, title,
            if let Some(sign) = sign {
                Icon { kind: sign, size: 13 }
            }
            "{text}"
        }
    }
}

/// A request the agent no longer waits on, whose call does not show its answer: one line with
/// the tool, the answer and what it asked about. A click shows the whole request.
#[component]
fn ApprovalLine(agent: AgentId, id: ItemId, folder: PathBuf, approval: Approval) -> Element {
    let (open, decided) = use_call_fold(agent, id);
    let Some(answer) = RequestAnswer::of(&approval.answer) else {
        return rsx! {};
    };
    let RequestDetail { line, asked, said } = RequestDetail::of(&folder, &approval);
    let foldable = !asked.is_empty() || said.is_some();
    let unfolded = if decided.clicked() {
        UNFOLDED_CLASS
    } else {
        ""
    };
    rsx! {
        div { class: "tool",
            div {
                class: if foldable { "tool-head {CALL_LINE_CLASS}" } else { "tool-head" },
                onclick: move |_| {
                    if foldable {
                        decided.set(!open);
                    }
                },
                span { class: "tool-name", "{approval.tool}" }
                AnswerTag { agent, answer }
                code { class: "tool-summary approval-asked", "{line}" }
                if foldable && !open {
                    FoldChip { fold: FoldKey::Item(id) }
                }
                if foldable {
                    CallFold { open, decided }
                }
            }
            if foldable && open {
                div { class: "tool-io {unfolded}",
                    if !asked.is_empty() {
                        IoRow { kind: IoKind::In, text: asked, fold: FoldEnd::First }
                    }
                    if let Some(said) = said {
                        p { class: "approval-denial", "{said}" }
                    }
                }
            }
        }
    }
}

/// Where a call's file is, dim after its name, and its whole path on hover. Nothing for a file at
/// the top of the agent's folder.
fn call_folder(folder: &str, path: &Path) -> Element {
    if folder.is_empty() {
        return rsx! {};
    }
    let whole = path_style::shown(path);
    rsx! {
        span { class: "call-folder mono", title: "{whole}", "{folder}" }
    }
}

/// A tool call's file name that opens the file in the file view.
#[component]
fn FileLink(agent: AgentId, path: PathBuf, line: Option<u32>, text: String) -> Element {
    let cockpit: Cockpit = use_context();
    rsx! {
        button {
            class: "tool-summary path-link",
            title: "Open the file",
            // A click on the link opens the file and leaves the call's fold as it is.
            onclick: move |event| {
                event.stop_propagation();
                let path = path.clone();
                cockpit.update(|state| actions::open_file(state, agent, path, line));
            },
            "{text}"
        }
    }
}

/// A row of a tool call's framed block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IoKind {
    /// The command or the input the call got.
    In,
    /// What it answered.
    Out,
}

impl IoKind {
    fn label(self) -> &'static str {
        match self {
            Self::In => "IN",
            Self::Out => "OUT",
        }
    }

    fn class(self) -> &'static str {
        match self {
            Self::In => "io-in",
            Self::Out => "io-out",
        }
    }

    fn fold_lines(self) -> u8 {
        match self {
            Self::In => IN_FOLD_LINES,
            Self::Out => OUT_FOLD_LINES,
        }
    }
}

#[derive(Serialize)]
struct FoldClasses {
    row: &'static str,
    clip: &'static str,
    label: &'static str,
    last: &'static str,
    message_row: &'static str,
    message_clip: &'static str,
    markdown: &'static str,
    lines_property: &'static str,
    call_line: &'static str,
}

const FOLD_CLASSES: FoldClasses = FoldClasses {
    row: IO_ROW_CLASS,
    clip: IO_CLIP_CLASS,
    label: FOLD_LABEL_CLASS,
    last: FOLD_LAST_CLASS,
    message_row: MESSAGE_ROW_CLASS,
    message_clip: MESSAGE_CLIP_CLASS,
    markdown: MARKDOWN_CLASS,
    lines_property: FOLD_LINES_PROPERTY,
    call_line: CALL_LINE_CLASS,
};

fn start_fold_script() {
    let script = document::eval(FOLD_SCRIPT);
    if let Err(error) = script.send(FOLD_CLASSES) {
        tracing::warn!("cannot start the script that folds tool output and messages: {error}");
    }
}

/// Where a folded OUT row keeps its lines. A command's last lines say how it ended, but JSON's are
/// closing brackets.
fn out_fold(shape: &ToolShape, output: &str) -> FoldEnd {
    let json = output.trim_start().starts_with(JSON_STARTS);
    match shape {
        ToolShape::Command { .. } if !json => FoldEnd::Last,
        ToolShape::Command { .. }
        | ToolShape::Mcp { .. }
        | ToolShape::File { .. }
        | ToolShape::Other => FoldEnd::First,
    }
}

/// How a JSON document starts.
const JSON_STARTS: [char; 2] = ['{', '['];

/// Which screen lines a folded IN or OUT row keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FoldEnd {
    First,
    /// The last ones, under the button that shows the earlier ones.
    Last,
}

/// Folded, a row taller than its fold keeps its first or its last screen lines; the page script
/// decides which rows are taller. The fold stays as the user set it when the call's output
/// arrives. An OUT row shows a run of lines that say the same thing once, with its count.
#[component]
fn IoRow(kind: IoKind, text: String, fold: FoldEnd) -> Element {
    let mut unfolded = use_signal(|| false);
    let open = unfolded();
    let state = if open { " unfolded" } else { "" };
    let end = match fold {
        FoldEnd::First => "",
        FoldEnd::Last => FOLD_LAST_CLASS,
    };
    let button = rsx! {
        button {
            class: FOLD_BUTTON_CLASS,
            aria_expanded: open,
            onclick: move |_| unfolded.toggle(),
            span { class: FOLD_LABEL_CLASS }
            span { class: "fold-less", "Show less" }
        }
    };
    let parts = match kind {
        IoKind::In => vec![OutputPart::Lines(text)],
        IoKind::Out => render::output_parts(&text),
    };
    rsx! {
        div {
            class: "{IO_ROW_CLASS} {kind.class()} {end}{state}",
            style: "{FOLD_LINES_PROPERTY}: {kind.fold_lines()}",
            span { class: "io-label", "{kind.label()}" }
            div { class: "io-text",
                if fold == FoldEnd::Last {
                    {button.clone()}
                }
                div { class: IO_CLIP_CLASS,
                    OutputText { parts }
                }
                if fold == FoldEnd::First {
                    {button}
                }
            }
        }
    }
}

/// The text of an IN or OUT row. A run of repeated lines shows once, with a button that shows
/// each of its lines.
#[component]
fn OutputText(parts: Vec<OutputPart>) -> Element {
    let mut shown_runs = use_signal(BTreeSet::<usize>::new);
    let open_runs = shown_runs();
    rsx! {
        pre {
            for (index, part) in parts.into_iter().enumerate() {
                if index > 0 {
                    "\n"
                }
                match part {
                    OutputPart::Lines(text) => rsx! { "{text}" },
                    OutputPart::Repeated { shown, count, lines } => {
                        let open = open_runs.contains(&index);
                        rsx! {
                            if open { "{lines}" } else { "{shown}" }
                            button {
                                class: if open { "repeat-count open" } else { "repeat-count" },
                                aria_pressed: open,
                                title: if open { "Show these lines once" } else { "Show each of these lines" },
                                onclick: move |_| {
                                    shown_runs.with_mut(|runs| {
                                        if !runs.remove(&index) {
                                            runs.insert(index);
                                        }
                                    });
                                },
                                "× {count}"
                            }
                        }
                    }
                }
            }
        }
    }
}

/// "running, 1 min 4 s" while a call runs, counted from when the app saw it start, or "running"
/// for a call already running when the app connected. It draws again each second, apart from its
/// card.
#[component]
pub(crate) fn RunningMeta(agent: AgentId, item: ItemId) -> Element {
    let cockpit: Cockpit = use_context();
    let Clock(now) = use_context();
    // Read for its tick alone: the time counts from an `Instant`.
    let _ = now();
    let since = cockpit
        .state
        .peek()
        .agents
        .get(&agent)
        .and_then(|entry| entry.calls_running_since.get(&item).copied());
    let text = match since {
        Some(since) => format!(
            "{RUNNING_WORD}, {}",
            format::duration(Duration::from_secs(since.elapsed().as_secs()))
        ),
        None => RUNNING_WORD.to_owned(),
    };
    rsx! {
        span { class: "tool-meta {SKIP_CLASS}", "{text}" }
    }
}

/// A call's status dot, or its Stop while the call runs as a task that can be stopped. `calls`
/// are the calls the dot stands for: one, or a folded run of reads and searches.
#[component]
pub(crate) fn StatusMark(agent: AgentId, calls: Vec<ItemId>, dot_class: &'static str) -> Element {
    let cockpit: Cockpit = use_context();
    // The task comes and goes with the agent's details.
    let task = use_memo(use_reactive((&agent, &calls), move |(agent, calls)| {
        let state = cockpit.state.read();
        calls
            .iter()
            .find_map(|call| actions::call_task(&state, agent, *call))
    }));
    match task() {
        Some(task) => rsx! {
            StopButton {
                aria_label: "Stop this call",
                title: "Stop this call: {cockpit.product(agent).speaker()} gets it as stopped, goes on, and reads the messages it has",
                place: StopPlace::Dot,
                extra_class: SKIP_CLASS,
                onclick: move |event: MouseEvent| {
                    event.stop_propagation();
                    let task = task.clone();
                    cockpit.change(|_| actions::stop_task(agent, task));
                },
            }
        },
        None => rsx! {
            span { class: dot_class, aria_hidden: true }
        },
    }
}

pub(crate) fn tool_meta(call: &ToolCall, stage: CallStage) -> String {
    match (stage, call.exit_code) {
        (CallStage::AwaitsApproval, _) => "waiting for approval".to_owned(),
        (CallStage::Running, _) => RUNNING_WORD.to_owned(),
        (_, Some(code)) => format!("exit {code}"),
        (CallStage::Failed, None)
            if matches!(ToolAction::of(call), ToolAction::Read | ToolAction::Skill) =>
        {
            call.output
                .as_deref()
                .and_then(error_line)
                .unwrap_or_else(|| "failed".to_owned())
        }
        (CallStage::Failed, None) => "failed".to_owned(),
        (CallStage::Done, None) => done_meta(call).unwrap_or_default(),
    }
}

/// What a finished `Read`, `Grep` or `Glob` returned, in a few words.
fn done_meta(call: &ToolCall) -> Option<String> {
    let output = call.output.as_deref()?;
    if tool_shape::reads_in_file_view(call) {
        let lines = render::read_lines(output)?;
        return Some(if lines.first == lines.last {
            format!("line {}", lines.first)
        } else {
            format!("lines {}–{}", lines.first, lines.last)
        });
    }
    let search: SearchTool = call.tool.parse().ok()?;
    Some(match render::found(search, output) {
        Found::Files(files) => format::count(files, "file", "files"),
        Found::Lines(lines) => format::count(lines, "line", "lines"),
        Found::Matches(matches) => format::count(matches, "match", "matches"),
        Found::Nothing => "no matches".to_owned(),
    })
}

/// The first line of a tool's error, without the tags Claude Code puts around it.
fn error_line(output: &str) -> Option<String> {
    let line = output
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())?;
    let line = line.strip_prefix(TOOL_ERROR_OPEN).unwrap_or(line);
    let line = line.strip_suffix(TOOL_ERROR_CLOSE).unwrap_or(line);
    Some(line.to_owned())
}

/// A tool whose output the chat leaves out once it ran: the file view shows what a `Read` read.
pub(super) fn hides_output(call: &ToolCall, stage: CallStage) -> bool {
    tool_shape::reads_in_file_view(call) && matches!(stage, CallStage::Done | CallStage::Failed)
}

/// The end of an edit's line: what the edit did once it ran, where it stands before that.
#[derive(Debug, PartialEq, Eq)]
enum EditMeta {
    Stage(String),
    Created { lines: usize },
    Changed { added: usize, removed: usize },
    TooLarge,
}

impl EditMeta {
    fn new(call: &ToolCall, stage: CallStage, added: usize, removed: usize) -> Self {
        let too_large = call
            .edit
            .as_ref()
            .is_some_and(|edit| edit.texts == EditTexts::TooLarge);
        // A `Write` has no old text until it ran, even over a file: the daemon reads that text
        // from the result.
        let created = call
            .edit
            .as_ref()
            .is_some_and(|edit| edit.old_text.is_empty());
        match stage {
            CallStage::Done if too_large => Self::TooLarge,
            CallStage::Done if created => Self::Created { lines: added },
            CallStage::Done => Self::Changed { added, removed },
            CallStage::AwaitsApproval | CallStage::Running | CallStage::Failed => {
                Self::Stage(tool_meta(call, stage))
            }
        }
    }
}

/// How much of each tool call the chat shows, as the preferences say, and the items that hold the
/// passage of a quote being written, whose calls show in full so that the quote finds it.
#[derive(Clone, Copy)]
struct CallDetail {
    detail: Memo<ToolCallDetail>,
    quoted: Memo<BTreeSet<(AgentId, ItemId)>>,
}

/// Provides the window's `CallDetail`. A row reads these memos, so a change of the state runs them
/// once, not once per call in the chat.
pub fn use_call_detail(cockpit: Cockpit) {
    let detail = use_memo(move || cockpit.state.read().prefs.chat.tool_calls);
    let quoted: Memo<BTreeSet<(AgentId, ItemId)>> = use_memo(move || {
        cockpit
            .drafts
            .read()
            .composer
            .iter()
            .flat_map(|(agent, draft)| {
                draft
                    .quotes
                    .iter()
                    .filter_map(|quote| Some((*agent, quote.passage.anchor.chat()?.item)))
            })
            .collect()
    });
    use_context_provider(|| CallDetail { detail, quoted });
}

/// Whether a call's input and output show, and the toggle a click on its line or its chevron
/// gives. A call shows them as the preferences say, or while a quote being written holds a
/// passage of them, until a click decides for it.
fn use_call_fold(agent: AgentId, item: ItemId) -> (bool, KeptFold) {
    let CallDetail { detail, quoted } = use_context();
    let decided = use_kept_fold(agent, FoldKey::Item(item));
    let shown = detail() == ToolCallDetail::Full || quoted.read().contains(&(agent, item));
    (decided.decided().unwrap_or(shown), decided)
}

/// The chevron at the end of a call's line, which shows or hides its input and output.
#[component]
fn CallFold(open: bool, decided: KeptFold) -> Element {
    let label = if open {
        "Hide the input and output"
    } else {
        "Show the input and output"
    };
    rsx! {
        button {
            class: "call-fold",
            aria_expanded: open,
            aria_label: label,
            title: label,
            onclick: move |event| {
                event.stop_propagation();
                decided.set(!open);
            },
            span { class: if open { "chevron open" } else { "chevron" }, Icon { kind: IconKind::ChevronRight, size: 12 } }
        }
    }
}

#[component]
fn ToolView(
    agent: AgentId,
    id: ItemId,
    folder: PathBuf,
    call: ToolCall,
    stage: CallStage,
    /// You allowed the call when asked.
    #[props(default)]
    allowed: bool,
) -> Element {
    let (open, decided) = use_call_fold(agent, id);
    let shape = ToolShape::new(&call);
    let meta = tool_meta(&call, stage);
    let input = shape.input().map(str::to_owned);
    let output = call
        .output
        .clone()
        .filter(|output| !output.is_empty() && !hides_output(&call, stage));
    // A command's last lines say how it ended.
    let out_fold = out_fold(&shape, output.as_deref().unwrap_or_default());
    let framed = input.is_some() || output.is_some();
    let layout = if framed && open {
        TitleLayout::Full
    } else {
        TitleLayout::Compact
    };
    let unfolded = if decided.clicked() {
        UNFOLDED_CLASS
    } else {
        ""
    };
    rsx! {
        div { class: stage_class(stage),
            div {
                class: if framed { "tool-head {CALL_LINE_CLASS}" } else { "tool-head" },
                onclick: move |_| {
                    if framed {
                        decided.set(!open);
                    }
                },
                {tool_title(agent, &folder, &call, &shape, layout)}
                if allowed {
                    AnswerTag { agent, answer: RequestAnswer::Allowed }
                }
                if stage == CallStage::Running {
                    RunningMeta { agent, item: id }
                } else if !meta.is_empty() {
                    span { class: "tool-meta", "{meta}" }
                }
                if framed && !open {
                    FoldChip { fold: FoldKey::Item(id) }
                }
                if framed {
                    CallFold { open, decided }
                }
            }
            if framed && open {
                div { class: "tool-io {unfolded}",
                    if let Some(input) = input {
                        IoRow { kind: IoKind::In, text: input, fold: FoldEnd::First }
                    }
                    if let Some(output) = output {
                        IoRow { kind: IoKind::Out, text: output, fold: out_fold }
                    }
                }
            }
        }
    }
}

#[component]
fn EditView(
    agent: AgentId,
    id: ItemId,
    folder: PathBuf,
    call: ToolCall,
    stage: CallStage,
    /// You allowed the edit when asked.
    #[props(default)]
    allowed: bool,
) -> Element {
    let cockpit: Cockpit = use_context();
    let (open, decided) = use_call_fold(agent, id);
    let Some(edit) = call.edit.clone() else {
        return rsx! {};
    };
    let language = Language::from_path(&edit.path);
    let Diff {
        rows: preview,
        more,
        added,
        removed,
    } = diff_lines(
        &edit.old_text,
        &edit.new_text,
        language,
        EDIT_CONTEXT_LINES,
        1,
        EDIT_PREVIEW_ROWS,
    );
    let numbers = if edit.old_text.is_empty() {
        LineNumbers::Shown
    } else {
        LineNumbers::Hidden
    };
    let shown = file_edits::call_path(&folder, &edit.path);
    let path = edit.path.clone();
    // A click on the path opens the file and leaves the call's fold as it is.
    let open_file = move |event: MouseEvent| {
        event.stop_propagation();
        let path = path.clone();
        cockpit.update(|state| actions::open_file(state, agent, path, None));
    };
    let open_more = open_file.clone();
    let more_text = format!(
        "{} more, open in the file view",
        format::count(more, "line", "lines")
    );
    let meta = EditMeta::new(&call, stage, added, removed);
    let failure = call
        .output
        .clone()
        .filter(|_| call.status == ToolCallStatus::Failed);
    let too_large = edit.texts == EditTexts::TooLarge;
    let foldable = !preview.is_empty() || too_large || failure.is_some();
    let unfolded = if decided.clicked() {
        UNFOLDED_CLASS
    } else {
        ""
    };
    rsx! {
        div { class: stage_class(stage),
            div {
                class: if foldable { "tool-head {CALL_LINE_CLASS}" } else { "tool-head" },
                onclick: move |_| {
                    if foldable {
                        decided.set(!open);
                    }
                },
                span { class: "tool-name", "{call.tool}" }
                button { class: "path-link mono", onclick: open_file, "{shown.name}" }
                {call_folder(&shown.folder, &edit.path)}
                if allowed {
                    AnswerTag { agent, answer: RequestAnswer::Allowed }
                }
                match meta {
                    EditMeta::Stage(words) => rsx! {
                        span { class: "tool-meta", "{words}" }
                    },
                    EditMeta::Created { lines } => {
                        let lines = format::count(lines, "line", "lines");
                        rsx! {
                            span { class: "tool-meta", "Created, {lines}" }
                        }
                    }
                    EditMeta::Changed { added, removed } => rsx! {
                        span { class: "tool-meta mono",
                            span { class: "added", "+{added}" }
                            " "
                            span { class: "removed", "-{removed}" }
                        }
                    },
                    EditMeta::TooLarge => rsx! {
                        span { class: "tool-meta", "{TOO_LARGE_META}" }
                    },
                }
                if foldable && !open {
                    FoldChip { fold: FoldKey::Item(id) }
                }
                if foldable {
                    CallFold { open, decided }
                }
            }
            if open && !preview.is_empty() {
                div { class: "diff-box inline-diff scroll-x {unfolded}",
                    div { class: "diff-rows",
                        for row in preview.iter() {
                            {diff_row(row, numbers, LineMarks::marked(None))}
                        }
                    }
                    if more > 0 {
                        button { class: "more-lines", onclick: open_more, "{more_text}" }
                    }
                }
            }
            if open && too_large {
                div { class: "diff-box inline-diff {unfolded}", {too_large_to_show()} }
            }
            if open {
                if let Some(output) = failure {
                    div { class: "tool-io {unfolded}",
                        IoRow { kind: IoKind::Out, text: output, fold: FoldEnd::First }
                    }
                }
            }
        }
    }
}

#[component]
fn SubagentView(
    agent: AgentId,
    folder: PathBuf,
    id: ItemId,
    call: ToolCall,
    nested: Vec<TranscriptItem>,
) -> Element {
    let decided = use_kept_fold(agent, FoldKey::Item(id));
    let open = decided.decided().unwrap_or(false);
    let calls = nested
        .iter()
        .filter(|item| matches!(item.body, ItemBody::ToolCall(_) | ItemBody::Subagent(_)))
        .count();
    let calls_text = format::count(calls, "tool call", "tool calls");
    let meta = match call.status {
        ToolCallStatus::Running => format!("{RUNNING_WORD}, {calls_text}"),
        ToolCallStatus::Done => calls_text,
        ToolCallStatus::Failed => format!("failed, {calls_text}"),
    };
    let nested_refs: Vec<&TranscriptItem> = nested.iter().collect();
    let by_parent = children_by_parent(&nested_refs);
    let awaiting = state::awaiting_approval(&nested_refs);
    let children: Vec<(TranscriptItem, Vec<TranscriptItem>, bool)> = nested
        .iter()
        .filter(|item| item.parent == Some(id) && !waits_for_answer(item))
        .map(|item| {
            let grandchildren = subtree(&by_parent, item.id);
            (item.clone(), grandchildren, awaiting.contains(&item.id))
        })
        .collect();
    rsx! {
        div { class: stage_class(CallStage::new(&call, false)),
            button {
                class: "fold-button tool-head",
                aria_expanded: open,
                onclick: move |_| decided.set(!open),
                span { class: "tool-name", "{SUBAGENT_NAME}" }
                span { class: "subagent-title", "{call.summary}" }
                span { class: "tool-meta", "{meta}" }
                if !open {
                    FoldChip { fold: FoldKey::Item(id) }
                }
                span { class: if open { "chevron open" } else { "chevron" }, Icon { kind: IconKind::ChevronRight, size: 12 } }
            }
            if open {
                div { class: decided.body_class("subagent-body"),
                    for (child, grandchildren, awaits_approval) in children {
                        CompactItem { key: "{child.id.get()}", agent, folder: folder.clone(), item: child, nested: grandchildren, awaits_approval }
                    }
                    if let Some(result) = &call.output {
                        p { class: "subagent-result", "{result}" }
                    }
                }
            }
        }
    }
}

/// What a subagent's line calls it.
pub(super) const SUBAGENT_NAME: &str = "Agent";
/// The line of a thinking.
pub(super) const THINKING_LABEL: &str = "Thinking";

/// The words of a call's line in a subagent or a run of reads, as `CompactItem` shows them: its
/// name and its description, file or summary, then its result in a word. The find counts them
/// while the fold above hides them.
pub(super) fn compact_line(folder: &Path, call: &ToolCall, stage: CallStage) -> Vec<String> {
    let file_words = |path: &Path| {
        let shown = file_edits::call_path(folder, path);
        vec![call.tool.clone(), shown.name, shown.folder]
    };
    let mut words = match &call.edit {
        Some(edit) => file_words(&edit.path),
        None => match ToolShape::new(call) {
            ToolShape::Command {
                description: Some(description),
                ..
            } => vec![call.tool.clone(), description],
            ToolShape::Mcp { server, tool, .. } if tool.is_empty() => vec![server],
            ToolShape::Mcp { server, tool, .. } => vec![server, format!("[{tool}]")],
            ToolShape::File { path, .. } if !call.summary.is_empty() => file_words(&path),
            ToolShape::Command { .. } | ToolShape::File { .. } | ToolShape::Other => {
                vec![call.tool.clone(), call.summary.clone()]
            }
        },
    };
    // A running call's time changes every second, and the find leaves it out.
    if stage != CallStage::Running {
        words.push(tool_meta(call, stage));
    }
    words
}

/// A subagent's item: tool calls on one line, the rest as in the main conversation. A search's
/// line opens the list of what it found.
#[component]
pub(crate) fn CompactItem(
    agent: AgentId,
    folder: PathBuf,
    item: TranscriptItem,
    nested: Vec<TranscriptItem>,
    awaits_approval: bool,
) -> Element {
    let decided = use_kept_fold(agent, FoldKey::Item(item.id));
    match &item.body {
        ItemBody::ToolCall(call) => {
            let stage = CallStage::new(call, awaits_approval);
            let meta = tool_meta(call, stage);
            let found = call
                .output
                .clone()
                .filter(|output| !output.is_empty() && tool_shape::opens_on_output(call));
            if let Some(output) = found {
                let open = decided.decided().unwrap_or(false);
                let title = tool_title(
                    agent,
                    &folder,
                    call,
                    &ToolShape::new(call),
                    TitleLayout::Compact,
                );
                return rsx! {
                    div { class: "compact-search",
                        button {
                            class: "fold-button compact-tool {stage_class(stage)}",
                            aria_expanded: open,
                            onclick: move |_| decided.set(!open),
                            span { class: "tool-dot", aria_hidden: true }
                            {title}
                            if !meta.is_empty() {
                                span { class: "tool-meta", "{meta}" }
                            }
                            if !open {
                                FoldChip { fold: FoldKey::Item(item.id) }
                            }
                            span { class: if open { "chevron open" } else { "chevron" }, Icon { kind: IconKind::ChevronRight, size: 12 } }
                        }
                        if open {
                            div { class: decided.body_class("tool-io"),
                                IoRow { kind: IoKind::Out, text: output, fold: FoldEnd::First }
                            }
                        }
                    }
                };
            }
            let title = match &call.edit {
                Some(edit) => {
                    let shown = file_edits::call_path(&folder, &edit.path);
                    rsx! {
                        span { class: "tool-name", "{call.tool}" }
                        code { class: "tool-summary", title: "{path_style::shown(&edit.path)}", "{shown.name}" }
                        {call_folder(&shown.folder, &edit.path)}
                    }
                }
                None => tool_title(
                    agent,
                    &folder,
                    call,
                    &ToolShape::new(call),
                    TitleLayout::Compact,
                ),
            };
            rsx! {
                div { class: "compact-tool {stage_class(stage)}",
                    StatusMark { agent, calls: vec![item.id], dot_class: "tool-dot" }
                    {title}
                    if stage == CallStage::Running {
                        RunningMeta { agent, item: item.id }
                    } else if !meta.is_empty() {
                        span { class: "tool-meta", "{meta}" }
                    }
                }
            }
        }
        _ => rsx! {
            ItemView { agent, folder, item: item.clone(), nested, awaits_approval }
        },
    }
}

#[component]
fn TurnEndView(agent: AgentId, end: TurnEnd) -> Element {
    let cockpit: Cockpit = use_context();
    // `peek`: the daemon tells what a program reports before any of its items.
    let shows_cost = turn_end::shows_cost(&cockpit.state.peek(), agent);
    let Today(today) = use_context::<Today>();
    let ended = end
        .ended_at
        .and_then(|ended_at| format::moment_in_sentence(ended_at, today()));
    let text = turn_end::text(&end, ended.as_deref(), shows_cost);
    let class = match end.outcome {
        TurnOutcome::Failed | TurnOutcome::NotSignedIn => "turn-end failed",
        TurnOutcome::Stopped | TurnOutcome::Completed => "turn-end",
    };
    rsx! {
        p { class, "{text}" }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::time::UNIX_EPOCH;

    use cockpit_app::state::product::Product;
    use cockpit_protocol::{
        CostUsd, EditTexts, FileEdit, HistoryPage, MessageOrigin, NoticeKind, OlderItems, TaskId,
        Timestamp, TokenUsage,
    };
    use dioxus::dioxus_core::{AttributeValue, Mutation, Mutations};

    use super::*;
    use crate::ui::kept_folds::use_kept_folds;

    thread_local! {
        static CHAT_END: RefCell<Option<Signal<ChatEnd>>> = const { RefCell::new(None) };
        static UNITS: RefCell<Option<Signal<Vec<TopUnit>>>> = const { RefCell::new(None) };
        static KEPT: RefCell<Option<KeptFolds>> = const { RefCell::new(None) };
    }

    fn starting() -> Option<WorkLine> {
        Some(WorkLine::Starting {
            program: Product::Opencode,
            since: Timestamp::from_unix_millis(1_000),
        })
    }

    /// The agent on screen, and how its chat ends.
    #[derive(Clone, Copy)]
    struct ChatEnd {
        agent: AgentId,
        line: Option<WorkLine>,
        hidden: bool,
    }

    /// The chat of `agent`, which ends with `line`.
    fn chat_end(agent: u32, line: Option<WorkLine>) -> ChatEnd {
        ChatEnd {
            agent: AgentId::new(agent),
            line,
            hidden: false,
        }
    }

    /// The end of the first agent's chat, which a test changes.
    #[component]
    fn EndOnScreen() -> Element {
        use_context_provider(|| Clock(Signal::new(UNIX_EPOCH)));
        let end = use_signal(|| chat_end(1, None));
        CHAT_END.with(|slot| slot.replace(Some(end)));
        let ChatEnd {
            agent,
            line,
            hidden,
        } = end();
        rsx! {
            WorkingLine { agent, line, hidden, quiet_since: None, linked: false }
        }
    }

    /// Draws `ends` one after the other. Returns the class each draw gave the line, `None` for a
    /// draw that gave it none.
    fn line_classes(ends: &[ChatEnd]) -> Vec<Option<String>> {
        let mut dom = VirtualDom::new(EndOnScreen);
        drop(dom.rebuild_to_vec());
        let mut end = CHAT_END
            .with(|slot| *slot.borrow())
            .expect("the first draw keeps the signal");
        let mut drawn = Vec::new();
        for &next in ends {
            dom.in_runtime(|| end.set(next));
            drawn.push(line_class(&dom.render_immediate_to_vec()));
        }
        drawn
    }

    fn line_class(mutations: &Mutations) -> Option<String> {
        mutations.edits.iter().find_map(|edit| match edit {
            Mutation::SetAttribute {
                name: "class",
                value: AttributeValue::Text(class),
                ..
            } if class.starts_with("work-line") => Some(class.clone()),
            _ => None,
        })
    }

    // The line's exit waits on a Tokio timer.
    #[tokio::test]
    async fn a_start_folds_in_and_out_on_its_agents_screen() {
        let classes = line_classes(&[chat_end(1, starting()), chat_end(1, None)]);

        assert_eq!(
            classes,
            [
                Some("work-line start".to_owned()),
                Some("work-line start leaving".to_owned())
            ]
        );
    }

    /// From an agent at work, and to a chat whose first frame is the skeleton.
    #[tokio::test]
    async fn a_switch_to_an_agent_that_starts_folds_nothing_in() {
        let working = Some(WorkLine::Working { since: None });
        let from_work = line_classes(&[chat_end(1, working), chat_end(2, starting())]);
        let behind_skeleton = ChatEnd {
            hidden: true,
            ..chat_end(2, starting())
        };
        let after_skeleton = line_classes(&[behind_skeleton, chat_end(2, starting())]);

        let plain = || Some("work-line".to_owned());
        assert_eq!(from_work, [plain(), None], "the line stays as it is");
        assert_eq!(after_skeleton, [None, plain()]);
    }

    /// The chat's rows and runs, which a test changes.
    #[component]
    fn UnitsOnScreen() -> Element {
        use_kept_folds();
        KEPT.with(|slot| slot.replace(Some(use_context())));
        let units = use_signal(|| vec![work_run(5), empty_row(6)]);
        UNITS.with(|slot| slot.replace(Some(units)));
        rsx! {
            div { {top_units(units(), AgentId::new(1), Path::new("/home/dev/calc"))} }
        }
    }

    /// A run of work drawn open, without the rows it holds.
    fn work_run(id: u32) -> TopUnit {
        TopUnit::Run(top_run(id))
    }

    fn top_run(id: u32) -> TopRun {
        TopRun {
            id: ItemId::new(id),
            new_above: false,
            older_step: false,
            words: "Ran 2 commands".to_owned(),
            failed: 0,
            state: StepState::Done,
            links: StepLinks::default(),
            open_by_default: true,
            extended: false,
            rows: Vec::new(),
        }
    }

    /// A row that shows no call, so that it draws without the app's state.
    fn empty_row(id: u32) -> TopUnit {
        reads_row(id, Vec::new())
    }

    fn reads_row(id: u32, calls: Vec<TranscriptItem>) -> TopUnit {
        TopUnit::Row(Box::new(TopRow {
            id: ItemId::new(id),
            hides_time: false,
            new_above: false,
            view: RowView::Explored(calls),
            step: None,
            older_step: false,
        }))
    }

    /// The ids of the entries that `mutations` creates.
    fn entries_drawn(mutations: &Mutations) -> Vec<String> {
        mutations
            .edits
            .iter()
            .filter_map(|edit| match edit {
                Mutation::SetAttribute {
                    name: "id",
                    value: AttributeValue::Text(id),
                    ..
                } if id.starts_with("entry-") => Some(id.clone()),
                _ => None,
            })
            .collect()
    }

    /// Whether the group `mutations` draws is open.
    fn group_open(mutations: &Mutations) -> Option<bool> {
        mutations.edits.iter().find_map(|edit| match edit {
            Mutation::SetAttribute {
                name: "aria-expanded",
                value: AttributeValue::Bool(open),
                ..
            } => Some(*open),
            _ => None,
        })
    }

    /// Draws `units` one after the other, with the item 7 opened. Returns whether the group of each
    /// draw is open.
    fn groups_open(units: Vec<Vec<TopUnit>>) -> Vec<Option<bool>> {
        let mut dom = VirtualDom::new(UnitsOnScreen);
        dom.rebuild_in_place();
        let mut shown = UNITS
            .with(|slot| *slot.borrow())
            .expect("the first draw keeps the signal");
        let kept = KEPT
            .with(|slot| *slot.borrow())
            .expect("the first draw keeps the folds");
        dom.in_runtime(|| {
            kept.open(AgentId::new(1), FoldKey::Item(ItemId::new(7)));
            shown.set(Vec::new());
        });
        drop(dom.render_immediate_to_vec());
        let mut open = Vec::new();
        for next in units {
            dom.in_runtime(|| shown.set(next));
            open.push(group_open(&dom.render_immediate_to_vec()));
        }
        open
    }

    fn read(id: u32) -> TranscriptItem {
        let done = call("Read", "src/main.rs", ToolCallStatus::Done);
        item(id, None, ItemBody::ToolCall(done))
    }

    fn folded_run(extended: bool) -> TopUnit {
        TopUnit::Run(TopRun {
            open_by_default: false,
            extended,
            ..top_run(7)
        })
    }

    #[test]
    fn a_run_an_older_page_makes_of_an_opened_row_is_drawn_open() {
        assert_eq!(groups_open(vec![vec![folded_run(true)]]), [Some(true)]);
    }

    /// The user goes to another agent and back after the page.
    #[test]
    fn a_closed_run_that_a_page_extends_stays_closed_when_drawn_again() {
        let open = groups_open(vec![
            vec![folded_run(false)],
            Vec::new(),
            vec![folded_run(true)],
        ]);

        assert_eq!(open, [Some(false), None, Some(false)]);
    }

    /// The app drops the messages around the row, and the older page comes again.
    #[test]
    fn a_closed_run_made_again_of_opened_reads_is_drawn_open() {
        let mut dom = VirtualDom::new(UnitsOnScreen);
        dom.rebuild_in_place();
        let mut shown = UNITS
            .with(|slot| *slot.borrow())
            .expect("the first draw keeps the signal");
        let kept = KEPT
            .with(|slot| *slot.borrow())
            .expect("the first draw keeps the folds");
        let mut draw = |unit: TopUnit| {
            dom.in_runtime(|| shown.set(vec![unit]));
            group_open(&dom.render_immediate_to_vec())
        };

        let first = draw(folded_run(true));
        draw(empty_row(7));
        kept.open(AgentId::new(1), FoldKey::Explored(ItemId::new(7)));
        let again = draw(folded_run(true));

        assert_eq!([first, again], [Some(false), Some(true)]);
    }

    #[test]
    fn closed_reads_made_again_of_an_opened_read_are_drawn_open() {
        // A call would need the app's state to draw.
        let thought = ItemBody::Thinking {
            text: "Read the cart".to_owned(),
        };
        let thought = item(7, None, thought);
        let alone = TopUnit::Row(Box::new(TopRow {
            id: ItemId::new(7),
            hides_time: false,
            new_above: false,
            view: RowView::Item {
                item: thought,
                nested: Vec::new(),
                awaits_approval: false,
                allowed: false,
                sign_in_card: false,
                leaving: None,
                limit_stop: None,
            },
            step: None,
            older_step: false,
        }));
        let open = groups_open(vec![
            vec![reads_row(7, vec![read(7), read(8)])],
            vec![alone],
            vec![reads_row(7, vec![read(6), read(7)])],
        ]);

        assert_eq!([open[0], open[2]], [Some(false), Some(true)]);
    }

    #[test]
    fn reads_an_older_page_adds_to_an_opened_read_are_drawn_open() {
        let row = reads_row(7, vec![read(6), read(7)]);

        assert_eq!(groups_open(vec![vec![row]]), [Some(true)]);
    }

    /// A row drawn again loses the height the page measured, which makes the chat jump.
    #[test]
    fn older_rows_come_in_without_drawing_the_others_again() {
        let mut dom = VirtualDom::new(UnitsOnScreen);
        let opened = entries_drawn(&dom.rebuild_to_vec());
        let mut units = UNITS
            .with(|slot| *slot.borrow())
            .expect("the first draw keeps the signal");

        dom.in_runtime(|| {
            units.set(vec![empty_row(3), work_run(4), work_run(5), empty_row(6)]);
        });
        let older = dom.render_immediate_to_vec();

        assert_eq!(opened, ["entry-1-run-5", "entry-1-6"]);
        assert_eq!(entries_drawn(&older), ["entry-1-3", "entry-1-run-4"]);
        assert!(
            !older
                .edits
                .iter()
                .any(|edit| matches!(edit, Mutation::Remove { .. } | Mutation::ReplaceWith { .. })),
            "no row leaves the page"
        );
    }

    #[test]
    fn the_working_line_says_how_long_the_agent_has_been_quiet() {
        let now = UNIX_EPOCH + Duration::from_secs(1_000);

        assert_eq!(
            quiet_text(Timestamp::from_unix_millis(943_000), now),
            "no output for 57 s"
        );
        assert_eq!(
            quiet_text(Timestamp::from_unix_millis(1_010_000), now),
            "no output for 0 s",
            "a daemon clock ahead"
        );
    }

    #[test]
    fn a_task_summary_gives_its_first_word_as_the_label() {
        assert_eq!(
            task_label("Agent \"Fix the cart\" finished"),
            (Some("Agent"), "\"Fix the cart\" finished")
        );
        assert_eq!(
            task_label("A background task ended"),
            (None, "A background task ended")
        );
        assert_eq!(task_label(" \"Fix\" ended"), (None, " \"Fix\" ended"));
    }

    #[test]
    fn a_short_chat_draws_older_rows_in_chunks_up_to_all() {
        let agent = AgentId::new(7);
        let other = AgentId::new(8);
        // 100 rows, whose ids skip some numbers, as nested items leave gaps.
        let rows: Vec<ItemId> = (0..100).map(|row| ItemId::new(row * 2 + 1)).collect();
        let row = |index: usize| rows[index];

        let first = next_drawn(agent, None, &rows, None, None);
        let second = next_drawn(agent, first, &rows, None, None);
        let third = next_drawn(agent, second, &rows, None, None);

        // The opening frame drew the latest 40, rows 60 on, and the next one adds 40.
        assert_eq!(first, Some(Drawn::From(agent, row(20))));
        assert_eq!(second, Some(Drawn::All(agent)));
        assert_eq!(third, None, "all drawn: nothing more to do");
        assert_eq!(
            next_drawn(agent, Some(Drawn::All(other)), &rows, None, None),
            first,
            "another agent's progress starts again"
        );
        assert_eq!(
            next_drawn(agent, None, &rows[..20], None, None),
            Some(Drawn::All(agent))
        );
    }

    #[test]
    fn a_long_chat_draws_its_latest_rows_and_the_older_ones_near_the_top() {
        let agent = AgentId::new(7);
        let rows: Vec<ItemId> = (0..300).map(ItemId::new).collect();
        let from = |index: u32| Some(Drawn::From(agent, ItemId::new(index)));

        let first = next_drawn(agent, None, &rows, None, None);
        let second = next_drawn(agent, first, &rows, None, None);
        let third = next_drawn(agent, second, &rows, None, None);

        // 80 rows, then 120: the chat stops there.
        assert_eq!((first, second), (from(220), from(180)));
        assert_eq!(third, None);
        assert!(ShownRows::Latest(180).is_named(rows.len()));
        assert!(!ShownRows::Latest(220).is_named(rows.len()));
        assert_eq!(more_drawn(agent, from(180), &rows), from(120));
        assert_eq!(more_drawn(agent, from(30), &rows), Some(Drawn::All(agent)));
        assert_eq!(
            more_drawn(agent, Some(Drawn::All(agent)), &rows),
            None,
            "every row drawn: older ones come from the daemon"
        );
        assert_eq!(more_drawn(AgentId::new(8), from(180), &rows), None);
        assert_eq!(
            next_drawn(
                agent,
                None,
                &rows,
                Some(ScrolledUp {
                    last_seen: Some(ItemId::new(250))
                }),
                None
            ),
            from(131),
            "a chat scrolled up draws from 120 rows above the last entry seen"
        );
        assert_eq!(
            next_drawn(
                agent,
                None,
                &rows[..100],
                Some(ScrolledUp {
                    last_seen: Some(ItemId::new(90))
                }),
                None
            ),
            Some(Drawn::All(agent))
        );
    }

    /// The scroll script goes back to the first row in view only once that row is drawn: the
    /// user read further up than the last entry seen when the chat left its bottom.
    #[test]
    fn a_chat_scrolled_up_far_draws_from_above_the_place_it_goes_back_to() {
        let agent = AgentId::new(7);
        let rows: Vec<ItemId> = (0..300).map(ItemId::new).collect();
        let scrolled_up = Some(ScrolledUp {
            last_seen: Some(ItemId::new(250)),
        });

        let far = next_drawn(agent, None, &rows, scrolled_up, Some(ItemId::new(60)));
        let near = next_drawn(agent, None, &rows, scrolled_up, Some(ItemId::new(200)));

        assert_eq!(far, Some(Drawn::From(agent, ItemId::new(20))));
        assert_eq!(
            near,
            Some(Drawn::From(agent, ItemId::new(131))),
            "a place below 120 rows above the last entry seen changes nothing"
        );
        assert_eq!(
            next_drawn(agent, far, &rows, scrolled_up, Some(ItemId::new(60))),
            None
        );
    }

    /// The scroll script reveals only an entry the chat draws, such as the message the last
    /// instruction bar shows, which a long turn leaves far above the rows a chat opens with.
    #[test]
    fn a_reveal_above_the_drawn_rows_draws_from_above_its_row() {
        let agent = AgentId::new(7);
        // 300 rows, two items each: the row of item 41 starts at item 40.
        let rows: Vec<ItemId> = (0..300).map(|row| ItemId::new(row * 2)).collect();
        let drawn = Some(Drawn::From(agent, ItemId::new(360)));
        let shown = ShownRows::of(agent, drawn, &rows, false);

        let wider = revealed_drawn(agent, drawn, &rows, ItemId::new(41));

        assert!(!draws_item(shown, &rows, ItemId::new(41)));
        assert!(draws_item(shown, &rows, ItemId::new(361)));
        assert_eq!(wider, Some(Drawn::All(agent)), "row 20, 40 rows above: all");
        assert_eq!(
            revealed_drawn(agent, drawn, &rows, ItemId::new(201)),
            Some(Drawn::From(agent, ItemId::new(120)))
        );
        let wider_shown = ShownRows::of(agent, wider, &rows, false);
        assert!(draws_item(wider_shown, &rows, ItemId::new(41)));
        assert_eq!(revealed_drawn(agent, drawn, &rows, ItemId::new(400)), None);
        assert_eq!(
            revealed_drawn(AgentId::new(8), drawn, &rows, ItemId::new(41)),
            None,
            "the chat draws another agent"
        );
        assert!(!draws_item(ShownRows::Skeleton, &rows, ItemId::new(599)));
    }

    #[test]
    fn a_scroll_up_while_the_chunks_come_keeps_the_rows_drawn() {
        let agent = AgentId::new(7);
        let rows: Vec<ItemId> = (0..100).map(ItemId::new).collect();
        let drawn = Some(Drawn::From(agent, ItemId::new(35)));

        assert_eq!(
            ShownRows::of(agent, drawn, &rows, false),
            ShownRows::Latest(35)
        );
        assert_eq!(
            ShownRows::of(agent, drawn, &rows, true),
            ShownRows::Latest(35),
            "scrolled up meanwhile: no skeleton over the rows"
        );
        assert_eq!(
            ShownRows::of(agent, None, &rows, true),
            ShownRows::Skeleton,
            "opening on a place scrolled up"
        );
    }

    fn notice(id: u32, parent: Option<u32>) -> TranscriptItem {
        TranscriptItem {
            id: ItemId::new(id),
            parent: parent.map(ItemId::new),
            body: ItemBody::Notice {
                text: String::new(),
                detail: None,
                kind: NoticeKind::Plain,
            },
        }
    }

    #[test]
    fn subtree_collects_every_depth_in_order() {
        let items = [
            notice(1, None),
            notice(2, Some(1)),
            notice(3, Some(2)),
            notice(4, None),
            notice(5, Some(1)),
        ];
        let refs: Vec<&TranscriptItem> = items.iter().collect();

        let ids: Vec<u32> = subtree(&children_by_parent(&refs), ItemId::new(1))
            .iter()
            .map(|item| item.id.get())
            .collect();

        assert_eq!(ids, [2, 3, 5]);
    }

    #[test]
    fn a_cycle_of_parents_ends() {
        let items = [notice(1, Some(2)), notice(2, Some(1)), notice(3, Some(3))];
        let refs: Vec<&TranscriptItem> = items.iter().collect();
        let children = children_by_parent(&refs);

        let ids = |root: u32| -> Vec<u32> {
            subtree(&children, ItemId::new(root))
                .iter()
                .map(|item| item.id.get())
                .collect()
        };

        assert_eq!(ids(1), [2]);
        assert!(ids(3).is_empty());
    }

    #[test]
    fn the_line_links_consecutive_steps_only() {
        let none = StepLinks::default();
        let links = |above, below| StepLinks { above, below };

        assert_eq!(
            step_links(&[false, true, true, true, false, true], 0, false),
            [
                none,
                links(false, true),
                links(true, true),
                links(true, false),
                none,
                none
            ]
        );
        assert_eq!(
            step_links(&[false, true], 0, true),
            [none, links(false, true)]
        );
        assert_eq!(step_links(&[true, false], 0, true), [none, none]);
    }

    /// Subagent calls 21 and 22 are kept before the first loaded item, 273: the grey rows of
    /// older messages stand between 22 and 273, and the working line comes after them.
    #[test]
    fn the_history_note_breaks_the_line() {
        let none = StepLinks::default();
        let links = |above, below| StepLinks { above, below };

        assert_eq!(
            step_links(&[true, true, true, true], 2, false),
            [
                links(false, true),
                links(true, false),
                links(false, true),
                links(true, false)
            ]
        );
        assert_eq!(
            step_links(&[true, true], 2, true),
            [links(false, true), links(true, false)]
        );
        assert_eq!(step_links(&[true], 1, true), [none]);
    }

    fn call(tool: &str, summary: &str, status: ToolCallStatus) -> ToolCall {
        ToolCall {
            tool: tool.to_owned(),
            summary: summary.to_owned(),
            kind: None,
            input: serde_json::Value::Null,
            status,
            output: None,
            exit_code: None,
            edit: None,
        }
    }

    fn write_call(status: ToolCallStatus) -> ToolCall {
        ToolCall {
            edit: Some(FileEdit {
                path: PathBuf::from("/work/notes.txt"),
                old_text: String::new(),
                new_text: "one line\n".to_owned(),
                texts: EditTexts::Kept,
            }),
            ..call("Write", "notes.txt", status)
        }
    }

    fn item(id: u32, parent: Option<u32>, body: ItemBody) -> TranscriptItem {
        TranscriptItem {
            id: ItemId::new(id),
            parent: parent.map(ItemId::new),
            body,
        }
    }

    /// Messages 1 and 2 went within one minute, 3 five minutes later. Message 5 shares 3's minute
    /// but a reply stands between them.
    #[test]
    fn a_run_of_messages_sent_at_one_minute_shows_its_time_under_the_last() {
        // A whole minute, in every time zone with whole-minute offsets.
        let minute = 1_794_480_000_000_u64;
        let sent = |id: u32, millis: u64| {
            item(
                id,
                None,
                ItemBody::UserMessage(UserMessage {
                    text: format!("Message {id}"),
                    images: Vec::new(),
                    sent_at: Some(Timestamp::from_unix_millis(minute + millis)),
                    origin: None,
                }),
            )
        };
        let reply = item(
            4,
            None,
            ItemBody::AssistantText {
                markdown: "Done.".to_owned(),
                sent_at: None,
            },
        );
        let items = [
            sent(1, 5_000),
            sent(2, 40_000),
            sent(3, 300_000),
            reply,
            sent(5, 310_000),
        ];
        let firsts: Vec<&TranscriptItem> = items.iter().collect();
        let today = format::local_day(UNIX_EPOCH + Duration::from_millis(minute));

        let grouped = grouped_times(&firsts, today);

        assert_eq!(grouped, BTreeSet::from([ItemId::new(1)]));
    }

    /// A message a task sent keeps its line, which says what sent it, and leaves the message
    /// before it its own time.
    #[test]
    fn a_message_a_task_sent_neither_folds_its_time_nor_takes_one() {
        let minute = 1_794_480_000_000_u64;
        let message = |id: u32, millis: u64, origin: Option<MessageOrigin>| {
            item(
                id,
                None,
                ItemBody::UserMessage(UserMessage {
                    text: format!("Message {id}"),
                    images: Vec::new(),
                    sent_at: Some(Timestamp::from_unix_millis(minute + millis)),
                    origin,
                }),
            )
        };
        let from_task = || {
            Some(MessageOrigin::Task {
                task: TaskId::new(2),
                name: "Deps update".to_owned(),
            })
        };
        let items = [
            message(1, 5_000, None),
            message(2, 10_000, from_task()),
            message(3, 20_000, from_task()),
            message(4, 30_000, None),
        ];
        let firsts: Vec<&TranscriptItem> = items.iter().collect();
        let today = format::local_day(UNIX_EPOCH + Duration::from_millis(minute));

        let grouped = grouped_times(&firsts, today);

        assert!(grouped.is_empty());
    }

    /// A subagent whose call is in older messages shows its prompt at the top, after the user's
    /// message of the same minute. The prompt shows no time, so the message keeps its own.
    #[test]
    fn a_subagents_prompt_takes_no_time_from_the_message_before() {
        let minute = 1_794_480_000_000_u64;
        let message = |id: u32, parent: Option<u32>, millis: u64| {
            item(
                id,
                parent,
                ItemBody::UserMessage(UserMessage {
                    text: format!("Message {id}"),
                    images: Vec::new(),
                    sent_at: Some(Timestamp::from_unix_millis(minute + millis)),
                    origin: None,
                }),
            )
        };
        let items = [message(2, None, 5_000), message(3, Some(1), 30_000)];
        let firsts: Vec<&TranscriptItem> = items.iter().collect();
        let today = format::local_day(UNIX_EPOCH + Duration::from_millis(minute));

        let grouped = grouped_times(&firsts, today);

        assert_eq!(grouped, BTreeSet::new());
    }

    #[test]
    fn tool_meta_shows_the_stage_and_exit_code() {
        let failed = ToolCall {
            exit_code: Some(101),
            ..call("Bash", "cargo test", ToolCallStatus::Failed)
        };
        let meta = |status, awaits_approval| {
            let call = call("Bash", "cargo test", status);
            tool_meta(&call, CallStage::new(&call, awaits_approval))
        };

        assert_eq!(meta(ToolCallStatus::Running, true), "waiting for approval");
        assert_eq!(meta(ToolCallStatus::Running, false), "running");
        assert_eq!(tool_meta(&failed, CallStage::Failed), "exit 101");
        assert_eq!(meta(ToolCallStatus::Failed, false), "failed");
        assert_eq!(meta(ToolCallStatus::Done, false), "");
    }

    #[test]
    fn a_read_or_a_search_says_what_it_returned_on_its_line() {
        let meta = |tool: &str, status, output: &str| {
            let call = ToolCall {
                output: Some(output.to_owned()),
                ..call(tool, "src/lexer.rs", status)
            };
            tool_meta(&call, CallStage::new(&call, false))
        };
        let lines = "    40\tpub fn next_token() {\n   121\t}\n";
        let missing = "<tool_use_error>File does not exist.</tool_use_error>";

        assert_eq!(meta("Read", ToolCallStatus::Done, lines), "lines 40–121");
        assert_eq!(meta("Read", ToolCallStatus::Done, "     7→}"), "line 7");
        assert_eq!(
            meta("Read", ToolCallStatus::Failed, missing),
            "File does not exist."
        );
        assert_eq!(
            meta("Grep", ToolCallStatus::Done, "Found 4 files\na\nb\nc\nd"),
            "4 files"
        );
        assert_eq!(
            meta("Glob", ToolCallStatus::Done, "No files found"),
            "no matches"
        );
        assert_eq!(meta("Bash", ToolCallStatus::Done, "ok"), "");
    }

    #[test]
    fn a_failed_skill_says_why_on_its_line() {
        let failed = ToolCall {
            output: Some("<tool_use_error>Unknown skill: frobnicate</tool_use_error>".to_owned()),
            ..call("Skill", "frobnicate", ToolCallStatus::Failed)
        };

        assert_eq!(
            tool_meta(&failed, CallStage::Failed),
            "Unknown skill: frobnicate"
        );
    }

    #[test]
    fn a_skill_row_keeps_its_wait_for_approval() {
        let skill = item(
            1,
            None,
            ItemBody::ToolCall(call("Skill", "review", ToolCallStatus::Running)),
        );
        let awaiting = BTreeSet::from([ItemId::new(1)]);
        let row = Row::Skill {
            call: &skill,
            instructions: None,
        };

        let view = RowView::of(
            &row,
            &Children::new(),
            &awaiting,
            &BTreeSet::new(),
            &BTreeMap::new(),
            None,
            None,
        );

        assert!(matches!(
            view,
            RowView::Skill {
                awaits_approval: true,
                ..
            }
        ));
    }

    #[test]
    fn a_command_keeps_its_last_lines_unless_it_answers_json() {
        let command = ToolShape::Command {
            description: None,
            command: "cargo test".to_owned(),
        };

        assert_eq!(out_fold(&command, "running 4 tests\nok"), FoldEnd::Last);
        assert_eq!(
            out_fold(&command, "  [\n  {\"case\": 1}\n]"),
            FoldEnd::First
        );
        assert_eq!(out_fold(&command, "{\"ok\": true}"), FoldEnd::First);
        assert_eq!(out_fold(&ToolShape::Other, "a\nb"), FoldEnd::First);
    }

    #[test]
    fn only_a_read_that_ran_leaves_its_output_out() {
        let read = call("Read", "src/lexer.rs", ToolCallStatus::Done);
        let bash = call("Bash", "cargo test", ToolCallStatus::Done);

        assert!(hides_output(&read, CallStage::Done));
        assert!(hides_output(&read, CallStage::Failed));
        assert!(!hides_output(&read, CallStage::Running));
        assert!(!hides_output(&bash, CallStage::Done));
    }

    #[test]
    fn an_edit_shows_its_result_only_once_it_ran() {
        let meta = |status, awaits_approval| {
            let call = write_call(status);
            EditMeta::new(&call, CallStage::new(&call, awaits_approval), 1, 0)
        };

        assert_eq!(
            meta(ToolCallStatus::Running, true),
            EditMeta::Stage("waiting for approval".to_owned())
        );
        assert_eq!(
            meta(ToolCallStatus::Running, false),
            EditMeta::Stage("running".to_owned())
        );
        assert_eq!(
            meta(ToolCallStatus::Failed, false),
            EditMeta::Stage("failed".to_owned())
        );
        assert_eq!(
            meta(ToolCallStatus::Done, false),
            EditMeta::Created { lines: 1 }
        );

        let mut edit = write_call(ToolCallStatus::Done);
        if let Some(file) = &mut edit.edit {
            file.old_text = "old line\n".to_owned();
        }
        assert_eq!(
            EditMeta::new(&edit, CallStage::Done, 1, 1),
            EditMeta::Changed {
                added: 1,
                removed: 1
            }
        );
    }

    #[test]
    fn an_edit_too_large_to_keep_says_so_once_it_ran_and_not_that_it_created_a_file() {
        let too_large = |status| {
            let mut call = write_call(status);
            call.edit = Some(FileEdit {
                path: PathBuf::from("/work/prices.csv"),
                old_text: String::new(),
                new_text: String::new(),
                texts: EditTexts::TooLarge,
            });
            call
        };

        assert_eq!(
            EditMeta::new(&too_large(ToolCallStatus::Done), CallStage::Done, 0, 0),
            EditMeta::TooLarge
        );
        assert_eq!(
            EditMeta::new(
                &too_large(ToolCallStatus::Running),
                CallStage::Running,
                0,
                0
            ),
            EditMeta::Stage("running".to_owned())
        );
    }

    /// A subagent's items whose call sits in an older page show at the top level, one note above
    /// each run of them.
    #[test]
    fn items_whose_parent_is_not_loaded_show_at_the_top_under_one_note_per_run() {
        let bash = || ItemBody::ToolCall(call("Bash", "ls", ToolCallStatus::Done));
        let items = [
            item(10, Some(5), bash()),
            item(11, Some(5), bash()),
            item(12, Some(10), bash()),
            item(13, None, bash()),
            item(14, Some(6), bash()),
            item(15, Some(5), bash()),
        ];
        let refs: Vec<&TranscriptItem> = items.iter().collect();
        let loaded: BTreeSet<ItemId> = items.iter().map(|item| item.id).collect();

        let top: Vec<&TranscriptItem> = refs
            .iter()
            .copied()
            .filter(|item| chat_rows::shows_at_top(item, &loaded))
            .collect();
        let ids: Vec<u32> = top.iter().map(|item| item.id.get()).collect();

        assert_eq!(ids, [10, 11, 13, 14, 15]);
        assert_eq!(
            older_step_notes(&top, &loaded),
            [true, false, false, true, true]
        );
    }

    #[test]
    fn a_call_row_shows_as_a_call_and_the_agent_text_does_not() {
        let done = ToolCallStatus::Done;
        let bash = item(
            1,
            None,
            ItemBody::ToolCall(call("Bash", "cargo test", done)),
        );
        let read = item(
            2,
            None,
            ItemBody::ToolCall(call("Read", "src/lib.rs", done)),
        );
        let skill = item(3, None, ItemBody::ToolCall(call("Skill", "review", done)));
        let text = item(
            4,
            None,
            ItemBody::AssistantText {
                markdown: "Done.".to_owned(),
                sent_at: None,
            },
        );
        let subagent = item(5, None, ItemBody::Subagent(call("Agent", "Map", done)));
        let explored = Row::Explored {
            first: &read,
            rest: vec![&bash],
        };
        let skill_row = Row::Skill {
            call: &skill,
            instructions: None,
        };
        let class = |row: &Row<'_>| Step::new(row, StepState::Done, StepLinks::default()).class();

        assert!(is_call(&Row::Item(&bash)));
        assert!(is_call(&explored));
        assert!(is_call(&skill_row));
        assert!(!is_call(&Row::Item(&text)));
        assert!(
            is_call(&Row::Item(&subagent)),
            "a subagent's line is a call's size"
        );
        assert_eq!(class(&Row::Item(&bash)), "step step-done step-call");
        assert_eq!(
            class(&Row::Item(&subagent)),
            "step step-done step-call subagent-step"
        );
        assert_eq!(class(&Row::Item(&text)), "step step-done agent-says");
    }

    #[test]
    fn an_opening_chat_draws_its_latest_rows_or_the_skeleton_over_a_place_scrolled_up() {
        let short = ShownRows::opening(FIRST_ROWS, true);
        let long = ShownRows::opening(140, false);
        let scrolled_up = ShownRows::opening(140, true);

        assert_eq!(short, ShownRows::All);
        assert_eq!(long, ShownRows::Latest(140 - FIRST_ROWS));
        assert_eq!(scrolled_up, ShownRows::Skeleton);
        assert_eq!(ShownRows::All.first(140), 0);
        assert_eq!(long.first(140), 140 - FIRST_ROWS);
        assert_eq!(scrolled_up.first(140), 140);
    }

    /// The find bar shows the count: it would count down, or show then leave, as the chunks come.
    #[test]
    fn the_undrawn_rows_count_once_the_chat_drew_the_rows_it_opens_with() {
        let rows = 300;

        assert_eq!(ShownRows::opening(rows, false).undrawn(rows), 0);
        assert_eq!(ShownRows::opening(rows, true).undrawn(rows), 0);
        assert_eq!(ShownRows::Latest(220).undrawn(rows), 0);
        assert_eq!(ShownRows::Latest(180).undrawn(rows), 180);
        assert_eq!(ShownRows::All.undrawn(rows), 0);
    }

    /// The fold script reads these fields by name: a rename in Rust would make it read
    /// `undefined`, with no error.
    #[test]
    fn the_fields_the_fold_script_reads_are_pinned() {
        assert_eq!(
            serde_json::to_value(FOLD_CLASSES).unwrap(),
            serde_json::json!({
                "row": "io-row",
                "clip": "io-clip",
                "label": "fold-more",
                "last": "fold-last",
                "message_row": "message-fold",
                "message_clip": "message-clip",
                "markdown": "markdown",
                "lines_property": "--fold-lines",
                "call_line": "foldable",
            })
        );
    }

    /// The run keeps the name its fold and its entry go by, while the scroll script still learns
    /// that older rows came.
    #[test]
    fn an_older_page_that_extends_a_run_of_work_leaves_its_name() {
        let mut state = state::state_with(vec![state::summary(1, AgentStatus::Idle)]);
        let agent = AgentId::new(1);
        let bash = |id: u32| {
            let done = call("Bash", "cargo test", ToolCallStatus::Done);
            item(id, None, ItemBody::ToolCall(done))
        };
        let read = |id: u32| {
            let done = call("Read", "src/main.rs", ToolCallStatus::Done);
            item(id, None, ItemBody::ToolCall(done))
        };
        let mut shown = Vec::new();
        for page in [
            vec![read(10), read(11), bash(12)],
            vec![bash(7), read(8), read(9)],
        ] {
            let entry = state.agents.get_mut(&agent).unwrap();
            entry.transcript.merge_page(HistoryPage {
                items: page,
                older_items: OlderItems::Exist,
                ancestors: Vec::new(),
            });
            let chat = ChatView::of(
                &state,
                &state.agents[&agent],
                Some(Drawn::All(agent)),
                jiff::civil::date(2026, 1, 1),
                &BTreeSet::new(),
                None,
            );
            let [TopUnit::Run(run)] = chat.top.as_slice() else {
                panic!("{:?}", chat.top);
            };
            let reads = run.rows.iter().find_map(|row| {
                let RowView::Explored(calls) = &row.view else {
                    return None;
                };
                Some((row.id.get(), calls.len()))
            });
            shown.push((
                run.id.get(),
                run.extended,
                reads,
                chat.first_items.attribute(),
            ));
        }

        assert_eq!(
            shown,
            [
                (10, false, Some((10, 2)), "10 10".to_owned()),
                (10, true, Some((10, 4)), "7 7".to_owned()),
            ]
        );
        assert_eq!(
            chat_place(&state, agent, ItemId::new(8)),
            ChatPlace {
                entry: ItemId::new(10),
                run: Some(ItemId::new(10)),
            },
            "the link to a call finds the names too"
        );
    }

    /// The older page comes below the held call, whose work the first page brought.
    #[test]
    fn a_page_below_a_held_subagent_call_changes_the_first_items() {
        let mut state = state::state_with(vec![state::summary(1, AgentStatus::Idle)]);
        let agent = AgentId::new(1);
        let subagent = || {
            let call = call("Agent", "Fix the cart", ToolCallStatus::Done);
            item(2, None, ItemBody::Subagent(call))
        };
        let bash = |id: u32, parent: Option<u32>| {
            let done = call("Bash", "cargo test", ToolCallStatus::Done);
            item(id, parent, ItemBody::ToolCall(done))
        };
        let mut first_items = Vec::new();
        for (items, ancestors) in [
            (vec![bash(10, None), bash(11, Some(2))], vec![subagent()]),
            (vec![bash(8, None), bash(9, None)], vec![subagent()]),
        ] {
            let entry = state.agents.get_mut(&agent).unwrap();
            entry.transcript.merge_page(HistoryPage {
                items,
                older_items: OlderItems::Exist,
                ancestors,
            });
            let chat = ChatView::of(
                &state,
                &state.agents[&agent],
                Some(Drawn::All(agent)),
                jiff::civil::date(2026, 1, 1),
                &BTreeSet::new(),
                None,
            );
            first_items.push(chat.first_items);
        }

        let past = |item: u32| FirstItems {
            drawn: Some(ItemId::new(2)),
            past_held: Some(ItemId::new(item)),
        };
        assert_eq!(first_items, [past(10), past(8)]);
    }

    /// The link of a message that waits for a running call opens the run that holds the call.
    #[test]
    fn an_item_in_a_run_of_work_names_the_run_to_open() {
        let mut state = state::state_with(vec![state::summary(1, AgentStatus::Working)]);
        let agent = AgentId::new(1);
        let done = ToolCallStatus::Done;
        let items = [
            item(
                1,
                None,
                ItemBody::ToolCall(call("Bash", "cargo build", done)),
            ),
            item(
                2,
                None,
                ItemBody::ToolCall(call("Bash", "cargo test", done)),
            ),
            item(
                3,
                None,
                ItemBody::AssistantText {
                    markdown: "Built.".to_owned(),
                    sent_at: None,
                },
            ),
        ];
        if let Some(entry) = state.agents.get_mut(&agent) {
            for item in items {
                entry.transcript.append(item);
            }
        }

        assert_eq!(
            chat_place(&state, agent, ItemId::new(2)),
            ChatPlace {
                entry: ItemId::new(2),
                run: Some(ItemId::new(1)),
            }
        );
        assert_eq!(
            chat_place(&state, agent, ItemId::new(3)),
            ChatPlace {
                entry: ItemId::new(3),
                run: None,
            }
        );
    }

    #[test]
    fn an_open_run_keeps_its_rows_to_the_chat_width() {
        use crate::style::STYLESHEET;

        // An `auto` column would widen to a row's longest unwrapped line, a command on its call's
        // line, and the rows would wrap and cut at that width instead of the chat's.
        let rule: Vec<&str> = STYLESHEET
            .split_once("\n.work-rows {")
            .and_then(|(_, rest)| rest.split_once('}'))
            .map(|(body, _)| body.lines().map(str::trim).collect())
            .unwrap_or_default();

        assert!(
            rule.contains(&"grid-template-columns: minmax(0, 1fr);"),
            "the open run's rule is {rule:?}"
        );
    }

    #[test]
    fn the_limit_buttons_follow_the_plan_and_the_scheduled_messages() {
        use cockpit_protocol::{PlanUsage, RateLimitStatus, UsageWindow, WindowUsage};

        let agent = AgentId::new(1);
        let mut state = state::state_with(vec![state::summary(1, AgentStatus::Idle)]);
        state.ui.selected = Some(agent);
        let failed = TurnEnd {
            duration: Duration::from_secs(40),
            cost: CostUsd::new(0.1),
            usage: TokenUsage::default(),
            outcome: TurnOutcome::Failed,
            error: Some("Claude usage limit reached".to_owned()),
            ended_at: None,
        };
        state
            .agents
            .get_mut(&agent)
            .unwrap()
            .transcript
            .append(TranscriptItem {
                id: ItemId::new(1),
                parent: None,
                body: ItemBody::TurnEnd(failed),
            });
        let before_the_limit = ChatInputs::of(&state);

        state::fixtures::the_machine_mut(&mut state).plan_usage = PlanUsage {
            windows: BTreeMap::from([(
                UsageWindow::FiveHour,
                WindowUsage {
                    utilization: Some(1.0),
                    resets_at: Timestamp::from_system_time(
                        SystemTime::now() + Duration::from_secs(3_600),
                    ),
                    status: RateLimitStatus::Rejected,
                    updated_at: None,
                },
            )]),
        };
        let at_the_limit = ChatInputs::of(&state);
        state
            .agents
            .get_mut(&agent)
            .unwrap()
            .summary
            .next_scheduled_at =
            Timestamp::from_system_time(SystemTime::now() + Duration::from_secs(3_660));
        let scheduled = ChatInputs::of(&state);

        assert_ne!(before_the_limit, at_the_limit, "the buttons come");
        assert_ne!(at_the_limit, scheduled, "the buttons leave");
    }
}
