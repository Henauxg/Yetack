//! What the agent map says of an agent and its subagents: the words of the outline's rows and of a
//! subagent's page, as every app shows them.

use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};

use cockpit_protocol::{
    AgentStatus, ItemBody, ItemId, Subagent, SubagentRun, SubagentStatus, Timestamp, TranscriptItem,
};

use super::agent_activity::WorkLine;
use super::agent_map::{self, MapRow, OutlineRow, RowKind};
use super::app_state::{AgentEntry, AppState};
use super::chat_rows;
use crate::format;

/// What stands for the agent itself: its row's tag, and the one that started a subagent.
pub const THIS_AGENT: &str = "this agent";
/// Tags a subagent that runs beside the turn of what started it.
pub const BACKGROUND: &str = "background";
pub const NO_MESSAGES: &str = "No messages from it yet.";
pub const NO_CALLS: &str = "No tool calls yet.";
/// The second line of a stopped subagent's row.
pub const STOPPED: &str = "Stopped by you";
pub const STOPPED_BY_YOU: &str = "You stopped it.";
pub const PROMPT_NOT_HELD: &str = "The prompt is not in the part of the chat the app holds.";
pub const MESSAGES_NOT_HELD: &str =
    "Its messages are older than the part of the chat the app holds.";

/// What a row's second line says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecondLine {
    /// The subagent's latest tool call.
    Tool {
        tool: String,
        summary: String,
    },
    /// The subagent waits for a subagent it started.
    WaitsFor {
        item: ItemId,
        description: String,
    },
    /// Its approval, question or plan waits for you.
    WaitsForYou(String),
    Failed(String),
    Stopped,
    Plain(String),
}

/// A row of the outline, ready to draw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowView {
    pub row: MapRow,
    pub depth: u16,
    pub folded: Option<bool>,
    /// The status classes of the row's dot; `None` for a row without one.
    pub status: Option<String>,
    pub title: String,
    pub agent_type: Option<String>,
    pub tags: Vec<String>,
    pub second: Option<SecondLine>,
    pub calls: String,
    pub time: String,
    pub tokens: String,
    /// The calls, time and tokens in one line, which a dock too narrow for their columns shows
    /// under the name.
    pub numbers: String,
}

/// A row's calls, time and tokens in one line, such as "5 calls · 6 min · 54.1k tokens". A value
/// the row lacks is left out.
fn row_numbers(calls: Option<u32>, time: &str, tokens: &str) -> String {
    let calls = calls.map(|calls| {
        format::count(
            usize::try_from(calls).unwrap_or(usize::MAX),
            "call",
            "calls",
        )
    });
    let tokens = (!tokens.is_empty()).then(|| format!("{tokens} tokens"));
    let time = (!time.is_empty()).then(|| time.to_owned());
    [calls, time, tokens]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ")
}

/// What each subagent waits for you about, by the subagent's item.
pub fn waiting_by_subagent<'item>(
    items: impl Iterator<Item = &'item TranscriptItem>,
) -> BTreeMap<ItemId, String> {
    let mut waiting = BTreeMap::new();
    for item in items {
        let Some(parent) = item.parent.filter(|_| chat_rows::waits_for_answer(item)) else {
            continue;
        };
        let what = match &item.body {
            ItemBody::Approval(approval) => format!("approve {}", approval.tool),
            ItemBody::Question(_) => "answer a question".to_owned(),
            ItemBody::Plan(_) => "review a plan".to_owned(),
            _ => continue,
        };
        waiting.insert(parent, what);
    }
    waiting
}

/// How long the subagent ran, or runs so far.
fn run_time(started: Timestamp, ended: Option<Timestamp>, now: SystemTime) -> Option<Duration> {
    let end = match ended {
        Some(ended) => ended.to_system_time()?,
        None => now,
    };
    // The daemon's clock may run ahead of the laptop's: a subagent that starts later than now
    // has just started.
    let elapsed = end
        .duration_since(started.to_system_time()?)
        .unwrap_or(Duration::ZERO);
    Some(Duration::from_secs(elapsed.as_secs()))
}

pub fn subagent_time(subagent: &Subagent, now: SystemTime) -> Option<Duration> {
    if subagent.ended_at.is_none() && !subagent.status.is_running() {
        return None;
    }
    run_time(subagent.started_at, subagent.ended_at, now)
}

fn second_line(
    subagent: &Subagent,
    by_item: &BTreeMap<ItemId, &Subagent>,
    waiting: &BTreeMap<ItemId, String>,
) -> Option<SecondLine> {
    match subagent.status {
        SubagentStatus::NeedsYou => Some(SecondLine::WaitsForYou(
            waiting.get(&subagent.item).map_or_else(
                || "Waits for your answer".to_owned(),
                |what| format!("Waits for you to {what}"),
            ),
        )),
        SubagentStatus::Running => {
            let call = subagent.last_tool.as_ref()?;
            let started = call.item.and_then(|item| by_item.get(&item));
            match started {
                Some(child) if child.status.is_running() => Some(SecondLine::WaitsFor {
                    item: child.item,
                    description: child.description.clone(),
                }),
                Some(_) | None => Some(SecondLine::Tool {
                    tool: call.tool.clone(),
                    summary: call.summary.clone(),
                }),
            }
        }
        SubagentStatus::Failed => Some(SecondLine::Failed(
            subagent
                .error
                .clone()
                .unwrap_or_else(|| "Failed".to_owned()),
        )),
        SubagentStatus::Stopped => Some(SecondLine::Stopped),
        SubagentStatus::Done => None,
    }
}

/// What the agent's own row says under its title.
fn agent_line(status: AgentStatus, turn: u32, running: usize) -> String {
    match status {
        AgentStatus::Working | AgentStatus::NeedsYou if running > 0 => {
            format!("Turn {turn}, waiting for its subagents")
        }
        AgentStatus::Working => format!("Turn {turn}, working"),
        AgentStatus::NeedsYou => format!("Turn {turn}, waiting for you"),
        AgentStatus::Idle if turn == 0 => "No turn yet".to_owned(),
        AgentStatus::Idle => format!("Turn {turn} ended"),
        AgentStatus::Exited => "Exited".to_owned(),
    }
}

/// The facts the rows and the details need about the agent.
pub struct AgentFacts<'facts> {
    pub title: &'facts str,
    pub status: AgentStatus,
    /// Its dot's classes, which say the background work of an idle agent too.
    pub status_class: String,
    pub turn: u32,
    /// How long its program has been starting, else how long its turn has run.
    pub time: Option<Duration>,
    /// "Starting opencode", while its program starts.
    pub starting: Option<String>,
}

impl<'facts> AgentFacts<'facts> {
    pub fn of(state: &AppState, entry: &'facts AgentEntry, now: SystemTime) -> Self {
        let summary = &entry.summary;
        let (starting, time) = match WorkLine::of(state, entry) {
            Some(line @ (WorkLine::Starting { since, .. } | WorkLine::StartingModel { since })) => {
                (Some(line.words()), Some(format::since(since, now)))
            }
            Some(WorkLine::Working { .. }) | None => {
                (None, entry.turn_start().map(|start| start.elapsed(now)))
            }
        };
        Self {
            title: &summary.title,
            status: summary.status,
            status_class: format::agent_status_class(summary),
            turn: agent_map::current_turn(summary),
            time,
            starting,
        }
    }
}

/// "Waiting for its subagents, 2 min" while a subagent runs. `waits_for_child`: one that it started
/// runs.
pub fn working_words(subagent: &Subagent, waits_for_child: bool, now: SystemTime) -> String {
    let time = subagent_time(subagent, now)
        .map(format::duration)
        .unwrap_or_default();
    if waits_for_child {
        format!("Waiting for its subagents, {time}")
    } else {
        format!("Working, {time}")
    }
}

/// What the call that started a subagent says of it: "running, 5 tool calls".
pub fn call_words(subagent: &Subagent, now: SystemTime) -> String {
    let calls = format::count(
        usize::try_from(subagent.tool_calls).unwrap_or(usize::MAX),
        "tool call",
        "tool calls",
    );
    match subagent.status {
        SubagentStatus::Running | SubagentStatus::NeedsYou => format!("running, {calls}"),
        SubagentStatus::Failed => format!("failed, {calls}"),
        SubagentStatus::Stopped => format!("stopped, {calls}"),
        SubagentStatus::Done => match subagent_time(subagent, now) {
            Some(time) => format!("{calls}, {}", format::duration(time)),
            None => calls,
        },
    }
}

pub fn row_views(
    rows: &[OutlineRow<'_>],
    subagents: &[Subagent],
    agent: &AgentFacts<'_>,
    waiting: &BTreeMap<ItemId, String>,
    now: SystemTime,
) -> Vec<RowView> {
    let by_item: BTreeMap<ItemId, &Subagent> = subagents
        .iter()
        .map(|subagent| (subagent.item, subagent))
        .collect();
    let in_turn = agent_map::turn_subagents(subagents, agent.turn);
    let running = in_turn
        .iter()
        .filter(|subagent| subagent.status.is_running())
        .count();
    let duration = |time: Option<Duration>| time.map(format::duration).unwrap_or_default();
    rows.iter()
        .map(|row| {
            let base = RowView {
                row: row.row,
                depth: row.depth,
                folded: row.folded,
                status: None,
                title: String::new(),
                agent_type: None,
                tags: Vec::new(),
                second: None,
                calls: String::new(),
                time: String::new(),
                tokens: String::new(),
                numbers: String::new(),
            };
            match row.kind {
                RowKind::Agent => {
                    let time = duration(agent.time);
                    let tokens = agent_map::total_tokens(in_turn.iter().copied())
                        .map(format::tokens)
                        .unwrap_or_default();
                    RowView {
                        status: Some(agent.status_class.clone()),
                        title: agent.title.to_owned(),
                        tags: vec![THIS_AGENT.to_owned()],
                        second: Some(SecondLine::Plain(
                            agent
                                .starting
                                .clone()
                                .unwrap_or_else(|| agent_line(agent.status, agent.turn, running)),
                        )),
                        numbers: row_numbers(None, &time, &tokens),
                        time,
                        tokens,
                        ..base
                    }
                }
                RowKind::Subagent(subagent) => {
                    let mut tags = Vec::new();
                    if subagent.run == SubagentRun::Background {
                        tags.push(BACKGROUND.to_owned());
                    }
                    if !agent_map::in_current_turn(subagent, agent.turn) {
                        tags.push(format!("turn {}", subagent.turn));
                    }
                    let time = duration(subagent_time(subagent, now));
                    let tokens = subagent.tokens.map(format::tokens).unwrap_or_default();
                    RowView {
                        status: Some(format::subagent_status_class(subagent.status).to_owned()),
                        title: subagent.description.clone(),
                        agent_type: subagent.agent_type.clone(),
                        tags,
                        second: second_line(subagent, &by_item, waiting),
                        calls: subagent.tool_calls.to_string(),
                        numbers: row_numbers(Some(subagent.tool_calls), &time, &tokens),
                        time,
                        tokens,
                        ..base
                    }
                }
                RowKind::Earlier { turns, subagents } => RowView {
                    title: format!(
                        "Earlier turns: {}, {}",
                        format::count(turns, "turn", "turns"),
                        format::count(subagents, "subagent", "subagents")
                    ),
                    ..base
                },
                RowKind::More { count, all_done } => RowView {
                    title: if all_done {
                        format!("{count} more done")
                    } else {
                        format!("{count} more ended")
                    },
                    ..base
                },
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::{AgentId, SubagentToolCall};

    use super::*;
    use crate::state::agent_map::MapView;
    use crate::state::fixtures::{acp_state, summary};

    /// A narrow dock shows a row's numbers under its name, with their units, as the columns'
    /// headers would name them.
    #[test]
    fn a_rows_numbers_read_as_one_line_without_the_missing_ones() {
        assert_eq!(
            row_numbers(Some(5), "6 min", "54.1k"),
            "5 calls · 6 min · 54.1k tokens"
        );
        assert_eq!(row_numbers(Some(1), "", ""), "1 call");
        assert_eq!(row_numbers(None, "3 min", "180k"), "3 min · 180k tokens");
        assert_eq!(row_numbers(None, "", ""), "");
    }

    #[test]
    fn the_agents_row_names_a_program_that_starts() {
        let mut starting = summary(1, AgentStatus::Working);
        starting.starting_since = Some(Timestamp::from_unix_millis(1_000));
        starting.turn_started_at = Some(Timestamp::from_unix_millis(9_000));
        let mut state = acp_state("opencode acp", vec![starting]);
        let agent = AgentId::new(1);
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(13);
        let shown = |state: &AppState| {
            let facts = AgentFacts::of(state, &state.agents[&agent], now);
            let view = MapView::new(agent);
            let rows = agent_map::outline(&[], facts.turn, &view);
            let row = row_views(&rows, &[], &facts, &BTreeMap::new(), now).remove(0);
            (row.second, row.time)
        };
        let plain = |words: &str| Some(SecondLine::Plain(words.to_owned()));

        let named = (plain("Starting opencode"), "12 s".to_owned());
        assert_eq!(shown(&state), named, "not the time of the turn that waits");
        let entry = state.agents.get_mut(&agent).unwrap();
        entry.summary.starting_since = None;
        let (second, time) = shown(&state);
        assert_ne!(second, plain("Starting opencode"));
        assert_eq!(time, "4 s");
    }

    fn subagent(item: u32, status: SubagentStatus) -> Subagent {
        Subagent {
            item: ItemId::new(item),
            parent: None,
            description: format!("Subagent {item}"),
            agent_type: None,
            run: SubagentRun::Foreground,
            status,
            started_at: Timestamp::from_unix_millis(1_000_000),
            ended_at: None,
            tokens: None,
            tool_calls: 0,
            last_tool: None,
            error: None,
            turn: 1,
            task: None,
        }
    }

    #[test]
    fn a_running_subagent_shows_its_call_or_the_subagent_it_waits_for() {
        let child = subagent(5, SubagentStatus::Running);
        let mut parent = subagent(4, SubagentStatus::Running);
        parent.last_tool = Some(SubagentToolCall {
            item: Some(ItemId::new(5)),
            tool: "Agent".to_owned(),
            summary: "Subagent 5".to_owned(),
        });
        let by_item = BTreeMap::from([(child.item, &child)]);
        let none = BTreeMap::new();

        assert_eq!(
            second_line(&parent, &by_item, &none),
            Some(SecondLine::WaitsFor {
                item: ItemId::new(5),
                description: "Subagent 5".to_owned()
            })
        );
        assert_eq!(
            second_line(&parent, &BTreeMap::new(), &none),
            Some(SecondLine::Tool {
                tool: "Agent".to_owned(),
                summary: "Subagent 5".to_owned()
            })
        );
    }

    #[test]
    fn an_ended_subagent_says_how_it_ended() {
        let mut failed = subagent(1, SubagentStatus::Failed);
        failed.error = Some("API error 529: overloaded".to_owned());
        let waiting = BTreeMap::from([(ItemId::new(2), "approve Bash".to_owned())]);
        let none: BTreeMap<ItemId, &Subagent> = BTreeMap::new();
        let nothing: BTreeMap<ItemId, String> = BTreeMap::new();

        assert_eq!(
            second_line(&failed, &none, &nothing),
            Some(SecondLine::Failed("API error 529: overloaded".to_owned()))
        );
        assert_eq!(
            second_line(&subagent(2, SubagentStatus::NeedsYou), &none, &waiting),
            Some(SecondLine::WaitsForYou(
                "Waits for you to approve Bash".to_owned()
            ))
        );
        assert_eq!(
            second_line(&subagent(3, SubagentStatus::Stopped), &none, &nothing),
            Some(SecondLine::Stopped)
        );
        assert_eq!(
            second_line(&subagent(4, SubagentStatus::Done), &none, &nothing),
            None
        );
    }

    #[test]
    fn a_subagents_words_say_what_it_waits_for_and_how_it_ended() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_120);
        let mut running = subagent(1, SubagentStatus::Running);
        running.tool_calls = 1;
        let mut done = subagent(2, SubagentStatus::Done);
        done.tool_calls = 4;
        let without_end = call_words(&done, now);
        done.ended_at = Some(Timestamp::from_unix_millis(1_012_500));

        assert_eq!(working_words(&running, false, now), "Working, 2 min");
        assert_eq!(
            working_words(&running, true, now),
            "Waiting for its subagents, 2 min"
        );
        assert_eq!(call_words(&running, now), "running, 1 tool call");
        assert_eq!(without_end, "4 tool calls");
        assert_eq!(call_words(&done, now), "4 tool calls, 12 s");
        assert_eq!(
            call_words(&subagent(3, SubagentStatus::Failed), now),
            "failed, 0 tool calls"
        );
    }

    #[test]
    fn a_stopped_subagent_without_an_end_shows_no_time() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_042);
        let running = subagent(1, SubagentStatus::Running);
        let mut done = subagent(2, SubagentStatus::Done);
        done.ended_at = Some(Timestamp::from_unix_millis(1_012_500));

        assert_eq!(subagent_time(&running, now), Some(Duration::from_secs(42)));
        assert_eq!(subagent_time(&done, now), Some(Duration::from_secs(12)));
        assert_eq!(
            subagent_time(&subagent(3, SubagentStatus::Stopped), now),
            None
        );
    }
}
