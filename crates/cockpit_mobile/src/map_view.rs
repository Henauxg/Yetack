//! What the agent map and a subagent's page show.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::SystemTime;

use cockpit_app::format;
use cockpit_app::state::agent_map::{self, MapRow, MapView, StopKind};
use cockpit_app::state::agent_map_rows::{
    self, AgentFacts, BACKGROUND, RowView, SecondLine, THIS_AGENT,
};
use cockpit_app::state::call_stage::StepState;
use cockpit_app::state::{
    AgentEntry, AppState, HistoryState, Revision, SentAnswer, chat_rows, subagent_menu,
};
use cockpit_protocol::{
    AgentId, ItemBody, ItemId, PendingId, Subagent, SubagentRun, SubagentStatus, ToolCall,
    TranscriptItem,
};

use crate::chat_view::{self, CountedEdits, HistoryLine, Step, StepShape};

/// What the map's head counts of the turn's subagents, for one of them and for several. Those that
/// want a look come first.
const COUNTS: [(SubagentStatus, &str, &str); 5] = [
    (SubagentStatus::NeedsYou, "waits", "wait"),
    (SubagentStatus::Running, "runs", "run"),
    (SubagentStatus::Failed, "failed", "failed"),
    (SubagentStatus::Done, "done", "done"),
    (SubagentStatus::Stopped, "stopped", "stopped"),
];

/// Whether `agent` started a subagent: only then does it have a map.
pub fn has_map(state: &AppState, agent: AgentId) -> bool {
    let details = state
        .agents
        .get(&agent)
        .and_then(|entry| entry.details.loaded());
    details.is_some_and(|details| !details.subagents.is_empty())
}

#[derive(Debug, Clone, PartialEq)]
pub struct MapPage {
    /// The agent's.
    pub title: String,
    pub counts: Vec<Count>,
    pub only_live: bool,
    pub rows: Vec<MapLine>,
}

/// "2 run", with the class that colors its dot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Count {
    pub class: &'static str,
    pub words: String,
}

/// A row of the outline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapLine {
    pub row: MapRow,
    pub depth: u16,
    pub folded: Option<bool>,
    /// The classes of its dot. `None` for a row that stands for several subagents.
    pub status: Option<String>,
    pub title: String,
    pub second: Option<SecondLine>,
    /// "reviewer · 5 calls · 2 min · 54k tokens".
    pub numbers: String,
}

/// `agent`'s map as `map` folds it. `None` while the app holds no details of the agent.
pub fn page(state: &AppState, agent: AgentId, map: &MapView, now: SystemTime) -> Option<MapPage> {
    let entry = state.agents.get(&agent)?;
    let subagents = &entry.details.loaded()?.subagents;
    let facts = AgentFacts::of(state, entry, now);
    let waiting = agent_map_rows::waiting_by_subagent(entry.transcript.items());
    let rows = agent_map::outline(subagents, facts.turn, map);
    let rows = agent_map_rows::row_views(&rows, subagents, &facts, &waiting, now);
    let earlier = rows.iter().position(|row| row.row == MapRow::Earlier);
    let rows = rows.into_iter().enumerate().map(|(at, row)| {
        // The earlier turns stand beside the agent: a phone has no room for a level that says nothing.
        let outdent = u16::from(earlier.is_some_and(|earlier| at >= earlier));
        map_line(row, outdent)
    });
    let in_turn = agent_map::turn_subagents(subagents, facts.turn);
    Some(MapPage {
        title: facts.title.to_owned(),
        counts: counts(&in_turn),
        only_live: map.only_live,
        rows: rows.collect(),
    })
}

fn map_line(row: RowView, outdent: u16) -> MapLine {
    let kind = row.agent_type.into_iter().chain(row.tags);
    let numbers = Some(row.numbers).filter(|numbers| !numbers.is_empty());
    MapLine {
        row: row.row,
        depth: row.depth.saturating_sub(outdent),
        folded: row.folded,
        status: row.status,
        title: row.title,
        second: row.second,
        numbers: dotted(kind.chain(numbers)),
    }
}

fn dotted(parts: impl IntoIterator<Item = String>) -> String {
    let parts: Vec<String> = parts.into_iter().collect();
    parts.join(" \u{b7} ")
}

fn counts(subagents: &[&Subagent]) -> Vec<Count> {
    let counted = COUNTS.iter().map(|&(status, one, several)| {
        let subagents = subagents.iter();
        let number = subagents
            .filter(|subagent| subagent.status == status)
            .count();
        (status, number, format::count(number, one, several))
    });
    counted
        .filter(|(_, number, _)| *number > 0)
        .map(|(status, _, words)| Count {
            class: format::subagent_status_class(status),
            words,
        })
        .collect()
}

/// The subagent that started another one, or the agent itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Starter {
    /// `None` for the agent.
    pub item: Option<ItemId>,
    pub name: String,
}

/// What the top of a subagent's page says, which follows the clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentHead {
    pub title: String,
    /// "reviewer · background".
    pub kind: String,
    pub status: &'static str,
    pub status_class: &'static str,
    /// Its time, its tokens and its calls: "2 min", "54k tokens", "5 calls".
    pub facts: Vec<String>,
    pub starter: Starter,
    /// "at 14:02, in the background".
    pub started: String,
    pub stop: Option<StopKind>,
    /// "Working, 2 min" while it runs.
    pub working: Option<String>,
}

fn subagents(entry: &AgentEntry) -> &[Subagent] {
    let details = entry.details.loaded();
    details.map_or(&[], |details| details.subagents.as_slice())
}

fn find(entry: &AgentEntry, item: ItemId) -> Option<&Subagent> {
    let mut subagents = subagents(entry).iter();
    subagents.find(|subagent| subagent.item == item)
}

/// The subagents that the one of `item` started.
fn children(entry: &AgentEntry, item: ItemId) -> impl Iterator<Item = &Subagent> {
    let subagents = subagents(entry).iter();
    subagents.filter(move |subagent| subagent.parent == Some(item))
}

/// The call that started the subagent of `item`, when the app holds it.
fn call_of(entry: &AgentEntry, item: ItemId) -> Option<&ToolCall> {
    match &entry.transcript.get(item)?.body {
        ItemBody::Subagent(call) => Some(call),
        _ => None,
    }
}

/// Whether `agent`'s details list the subagent of `item`. `None` while the app holds no details.
pub fn is_listed(state: &AppState, agent: AgentId, item: ItemId) -> Option<bool> {
    let entry = state.agents.get(&agent)?;
    entry.details.loaded()?;
    Some(find(entry, item).is_some())
}

/// Whether the app holds the call of the subagent of `item`: only then has the chat an entry for it.
pub fn holds_call(state: &AppState, agent: AgentId, item: ItemId) -> bool {
    let entry = state.agents.get(&agent);
    entry.is_some_and(|entry| call_of(entry, item).is_some())
}

/// What stops the subagent of `item`, while it runs.
pub fn stop_kind(state: &AppState, agent: AgentId, item: ItemId) -> Option<StopKind> {
    let subagent = find(state.agents.get(&agent)?, item)?;
    agent_map::stop_kind(state, agent, subagent)
}

pub fn head(
    state: &AppState,
    agent: AgentId,
    item: ItemId,
    now: SystemTime,
) -> Option<SubagentHead> {
    let entry = state.agents.get(&agent)?;
    let subagent = find(entry, item)?;
    let background = subagent.run == SubagentRun::Background;
    let time = agent_map_rows::subagent_time(subagent, now).map(format::duration);
    let tokens = subagent
        .tokens
        .map(|tokens| format!("{} tokens", format::tokens(tokens)));
    let calls = usize::try_from(subagent.tool_calls).unwrap_or(usize::MAX);
    let calls = format::count(calls, "call", "calls");
    let starter = subagent.parent.and_then(|parent| find(entry, parent));
    let started = format::time_to_minute(subagent.started_at);
    let place = if background {
        "in the background"
    } else {
        "in the foreground"
    };
    let waits_for_child = children(entry, item).any(|child| child.status.is_running());
    let kind = subagent.agent_type.clone().into_iter();
    let kind = dotted(kind.chain(background.then(|| BACKGROUND.to_owned())));
    Some(SubagentHead {
        title: subagent.description.clone(),
        kind: if kind.is_empty() {
            "subagent".to_owned()
        } else {
            kind
        },
        status: format::subagent_status_label(subagent.status),
        status_class: format::subagent_status_class(subagent.status),
        facts: time.into_iter().chain(tokens).chain([calls]).collect(),
        starter: Starter {
            item: starter.map(|starter| starter.item),
            name: starter.map_or_else(
                || THIS_AGENT.to_owned(),
                |starter| starter.description.clone(),
            ),
        },
        started: match started {
            Some(started) => format!("at {started}, {place}"),
            None => place.to_owned(),
        },
        stop: agent_map::stop_kind(state, agent, subagent),
        working: subagent
            .status
            .is_running()
            .then(|| agent_map_rows::working_words(subagent, waits_for_child, now)),
    })
}

/// A message or a call of a subagent.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub step: Step,
    /// The call started this subagent, whose page a tap opens.
    pub child: Option<Child>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Child {
    pub title: String,
    /// "running, 5 tool calls".
    pub words: String,
    pub state: StepState,
}

/// How a subagent ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ending {
    /// Its last message, as Markdown.
    Result(String),
    Failed(String),
    Stopped,
}

/// What a subagent was asked, and what it did.
#[derive(Debug, Clone, PartialEq)]
pub struct SubagentBody {
    /// The agent's folder, which the Markdown's paths are relative to.
    pub folder: PathBuf,
    /// The approvals, questions and plans that wait for an answer.
    pub waiting: Vec<Step>,
    pub entries: Vec<Entry>,
    pub prompt: Option<String>,
    /// The app holds its call. Else its messages are older than the ones held.
    pub held: bool,
    pub history: HistoryLine,
    pub ending: Option<Ending>,
}

impl Entry {
    pub fn is_call(&self) -> bool {
        self.child.is_some() || matches!(self.step.shape, StepShape::Call(_))
    }
}

/// What a subagent's page shows its body from: a change of it builds the body again.
#[derive(Debug, Clone, PartialEq)]
pub struct BodySource {
    revision: Revision,
    history: HistoryState,
    folder: PathBuf,
    subagent: Subagent,
    children: Vec<Subagent>,
    answers_sent: BTreeMap<PendingId, SentAnswer>,
    answers_refused: BTreeMap<PendingId, String>,
}

pub fn source(state: &AppState, agent: AgentId, item: ItemId) -> Option<BodySource> {
    let entry = state.agents.get(&agent)?;
    Some(BodySource {
        revision: entry.transcript.revision(),
        history: entry.transcript.history().clone(),
        folder: entry.summary.folder.clone(),
        subagent: find(entry, item)?.clone(),
        children: children(entry, item).cloned().collect(),
        answers_sent: entry.answers_sent.clone(),
        answers_refused: entry.answers_refused.clone(),
    })
}

pub fn body(
    state: &AppState,
    agent: AgentId,
    item: ItemId,
    now: SystemTime,
    counted: &mut CountedEdits,
) -> Option<SubagentBody> {
    let entry = state.agents.get(&agent)?;
    let subagent = find(entry, item)?;
    let call = call_of(entry, item);
    let own = entry.transcript.items();
    let (waiting, done): (Vec<&TranscriptItem>, Vec<&TranscriptItem>) = own
        .filter(|held| held.parent == Some(item))
        .partition(|held| chat_rows::waits_for_answer(held));
    let children: BTreeMap<ItemId, &Subagent> = children(entry, item)
        .map(|child| (child.item, child))
        .collect();
    let steps = chat_view::steps_of(state, entry, &done, now, counted);
    let entries = steps.into_iter().map(|step| Entry {
        child: children.get(&step.id).map(|child| Child {
            title: child.description.clone(),
            words: agent_map_rows::call_words(child, now),
            state: child_state(child.status),
        }),
        step,
    });
    let ending = match subagent.status {
        SubagentStatus::Running | SubagentStatus::NeedsYou => None,
        SubagentStatus::Done => call
            .and_then(|call| call.output.clone())
            .map(Ending::Result),
        SubagentStatus::Failed => subagent.error.clone().map(Ending::Failed),
        SubagentStatus::Stopped => Some(Ending::Stopped),
    };
    Some(SubagentBody {
        folder: entry.summary.folder.clone(),
        entries: entries.collect(),
        waiting: chat_view::steps_of(state, entry, &waiting, now, counted),
        prompt: call.and_then(subagent_menu::prompt).map(str::to_owned),
        held: call.is_some(),
        history: chat_view::history_line(entry.transcript.history()),
        ending,
    })
}

fn child_state(status: SubagentStatus) -> StepState {
    match status {
        SubagentStatus::Running => StepState::Running,
        SubagentStatus::NeedsYou => StepState::Waiting,
        SubagentStatus::Done => StepState::Done,
        SubagentStatus::Failed => StepState::Failed,
        SubagentStatus::Stopped => StepState::Plain,
    }
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::{AnswerState, ApprovalAnswer, ApprovalDecision, SubagentRun, Timestamp};

    use super::*;
    use crate::chat_view::{ApprovalStep, CallLine};
    use crate::demo::{self, child_subagent, parent_subagent, waiting_subagent};

    fn map_page(state: &AppState, agent: AgentId, map: &MapView) -> MapPage {
        page(state, agent, map, SystemTime::now()).unwrap()
    }

    fn body_of(state: &AppState, agent: AgentId, item: ItemId) -> SubagentBody {
        let counted = &mut CountedEdits::new();
        body(state, agent, item, SystemTime::now(), counted).unwrap()
    }

    fn details_mut(state: &mut AppState, agent: AgentId) -> &mut Vec<Subagent> {
        let entry = state.agents.get_mut(&agent).unwrap();
        &mut entry.details.loaded_mut().unwrap().subagents
    }

    #[test]
    fn the_map_counts_the_turns_subagents_and_puts_the_earlier_turns_beside_the_agent() {
        let (state, _, agent) = demo::opened_map();

        let page = map_page(&state, agent, &MapView::new(agent));

        let counts: Vec<&str> = page
            .counts
            .iter()
            .map(|count| count.words.as_str())
            .collect();
        assert_eq!(
            counts,
            ["1 waits", "2 run", "1 failed", "3 done", "1 stopped"]
        );
        let depths: Vec<(MapRow, u16)> = page
            .rows
            .iter()
            .map(|line| (line.row, line.depth))
            .collect();
        assert_eq!(depths.first(), Some(&(MapRow::Agent, 0)));
        assert!(depths.contains(&(MapRow::Subagent(parent_subagent()), 1)));
        assert!(depths.contains(&(MapRow::Subagent(child_subagent()), 2)));
        assert_eq!(depths.last(), Some(&(MapRow::Earlier, 0)));
        let earlier = page.rows.last().unwrap();
        assert_eq!(earlier.title, "Earlier turns: 2 turns, 4 subagents");
    }

    #[test]
    fn a_row_says_its_type_its_run_and_its_numbers_in_one_line() {
        let (mut state, _, agent) = demo::opened_map();
        for subagent in details_mut(&mut state, agent) {
            if subagent.item == parent_subagent() {
                subagent.started_at = Timestamp::from_unix_millis(1_000_000);
                subagent.ended_at = Some(Timestamp::from_unix_millis(1_060_000));
            }
        }

        let page = map_page(&state, agent, &MapView::new(agent));

        let parent = MapRow::Subagent(parent_subagent());
        let line = page.rows.iter().find(|line| line.row == parent).unwrap();
        assert_eq!(
            line.numbers,
            "general-purpose · background · 5 calls · 1 min · 54.1k tokens"
        );
    }

    #[test]
    fn the_head_says_who_started_a_subagent_and_what_stops_it() {
        let (state, _, agent) = demo::opened_map();
        let now = SystemTime::now();
        let head = |item| head(&state, agent, item, now).unwrap();

        let (parent, child) = (head(parent_subagent()), head(child_subagent()));

        assert_eq!(parent.starter.item, None);
        assert_eq!(parent.starter.name, THIS_AGENT);
        assert!(parent.started.ends_with("in the background"));
        assert_eq!(parent.stop, Some(StopKind::Task));
        let working = parent.working.unwrap();
        assert!(
            working.starts_with("Waiting for its subagents, "),
            "{working}"
        );
        assert_eq!(child.starter.item, Some(parent_subagent()));
        assert_eq!(child.starter.name, "Implement the token bucket");
        assert_eq!(child.kind, "general-purpose");
        assert_eq!(child.stop, Some(StopKind::Turn));
        assert_eq!(
            child.facts.get(1..),
            Some(&["22.3k tokens".to_owned(), "7 calls".to_owned()][..])
        );
    }

    #[test]
    fn a_subagent_without_a_type_is_called_one() {
        let (mut state, _, agent) = demo::opened_map();
        for subagent in details_mut(&mut state, agent) {
            subagent.agent_type = None;
            subagent.run = SubagentRun::Foreground;
        }

        let head = head(&state, agent, parent_subagent(), SystemTime::now()).unwrap();

        assert_eq!(head.kind, "subagent");
    }

    #[test]
    fn an_answered_request_goes_from_the_top_of_the_page_to_its_call() {
        let (mut state, _, agent) = demo::opened_map();
        let before = body_of(&state, agent, waiting_subagent());
        let entry = state.agents.get_mut(&agent).unwrap();
        let mut request = entry.transcript.get(before.waiting[0].id).unwrap().clone();
        let ItemBody::Approval(approval) = &mut request.body else {
            panic!("the sample's subagent waits for an approval");
        };
        approval.answer = AnswerState::Answered(ApprovalAnswer {
            decision: ApprovalDecision::Allow,
            message: None,
            always: None,
        });
        entry.transcript.change(request);

        let after = body_of(&state, agent, waiting_subagent());

        let allowed = |body: &SubagentBody| -> Vec<bool> {
            let calls = body
                .entries
                .iter()
                .filter_map(|entry| match &entry.step.shape {
                    StepShape::Call(CallLine { allowed, .. }) => Some(*allowed),
                    _ => None,
                });
            calls.collect()
        };
        assert!(matches!(
            before.waiting[0].shape,
            StepShape::Approval(ApprovalStep::Waiting(_))
        ));
        assert_eq!(allowed(&before), [false, false]);
        assert_eq!(after.waiting, []);
        assert_eq!(allowed(&after), [false, true]);
    }

    #[test]
    fn a_call_that_started_a_subagent_links_to_it() {
        let (state, _, agent) = demo::opened_map();

        let body = body_of(&state, agent, parent_subagent());

        let children = body.entries.iter().filter_map(|entry| {
            let child = entry.child.as_ref()?;
            Some((entry.step.id, child.title.as_str(), child.state))
        });
        let children: Vec<_> = children.collect();
        assert_eq!(
            children.last(),
            Some(&(
                child_subagent(),
                "Write property tests for the bucket",
                StepState::Running
            ))
        );
        assert!(
            body.prompt
                .unwrap()
                .starts_with("Implement a per-client token bucket")
        );
        assert_eq!(body.ending, None);
        assert!(body.held);
    }

    #[test]
    fn a_subagent_older_than_the_messages_held_says_so_and_keeps_its_page() {
        let (state, _, agent) = demo::opened_map();
        let earlier = ItemId::new(10);

        let body = body_of(&state, agent, earlier);

        assert!(!body.held);
        assert_eq!((body.prompt, body.entries), (None, vec![]));
        assert!(!holds_call(&state, agent, earlier));
        assert_eq!(is_listed(&state, agent, earlier), Some(true));
        assert_eq!(is_listed(&state, agent, ItemId::new(9_999)), Some(false));
    }
}
