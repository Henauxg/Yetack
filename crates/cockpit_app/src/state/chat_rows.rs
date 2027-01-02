//! The rows of an agent's main conversation, as every app's chat shows them: the items at its top
//! level, a skill's call with the instructions that follow it, and a run of reads and searches
//! folded into one row.

use std::collections::{BTreeMap, BTreeSet};

use cockpit_protocol::{
    AnswerState, Approval, ApprovalAnswer, ApprovalDecision, ItemBody, ItemId, ToolCall,
    TranscriptItem,
};
use serde_json::Value;

use super::tool_shape::ToolAction;
use super::transcript::PageStarts;
use super::work_runs::{self, Unit};
use super::{AgentEntry, AppState, actions, awaiting_approval, profiles};

/// The input fields of a skill's call.
const SKILL_FIELD: &str = "skill";
const ARGS_FIELD: &str = "args";

/// A run of reads and searches shorter than this shows each call on its own row.
const MIN_EXPLORED: usize = 2;

/// A row of the main conversation, over the items it shows.
#[derive(Debug, Clone, PartialEq)]
pub enum Row<'item> {
    Item(&'item TranscriptItem),
    /// A skill's call, with the notice of its instructions once that notice came.
    Skill {
        call: &'item TranscriptItem,
        instructions: Option<&'item TranscriptItem>,
    },
    /// Reads and searches in a row, under the same parent.
    Explored {
        first: &'item TranscriptItem,
        rest: Vec<&'item TranscriptItem>,
    },
}
impl<'item> Row<'item> {
    /// The item that names the row. A run of reads and searches keeps its name when an older page
    /// extends it.
    pub fn name(&self, page_starts: &PageStarts) -> ItemId {
        let first = self.first().id;
        match self {
            Self::Item(_) | Self::Skill { .. } => first,
            Self::Explored { .. } => page_starts.name(&self.items()).unwrap_or(first),
        }
    }

    /// The item the row starts with.
    pub fn first(&self) -> &'item TranscriptItem {
        match self {
            Self::Item(item)
            | Self::Skill { call: item, .. }
            | Self::Explored { first: item, .. } => item,
        }
    }

    /// Every item the row shows, in order.
    pub fn items(&self) -> Vec<&'item TranscriptItem> {
        match self {
            Self::Item(item) => vec![item],
            Self::Skill { call, instructions } => {
                let mut items = vec![*call];
                items.extend(instructions);
                items
            }
            Self::Explored { first, rest } => {
                let mut items = vec![*first];
                items.extend(rest);
                items
            }
        }
    }
}
/// The rows of the main conversation's items, in order. A skill's call takes the notice of its
/// instructions right after it. Two reads or searches in a row or more, under the same parent,
/// take one row. A call that waits for approval stays on its own row, beside its card. A run ends
/// before `divider`, the first new item, so that the "New" divider stays above new items only.
pub fn rows<'item>(
    items: &[&'item TranscriptItem],
    awaiting: &BTreeSet<ItemId>,
    divider: Option<ItemId>,
) -> Vec<Row<'item>> {
    let mut rows = Vec::new();
    let mut rest = items;
    while let Some((&item, after)) = rest.split_first() {
        if let Some(call) = skill_call(item) {
            let instructions = after
                .first()
                .copied()
                .filter(|next| is_instructions_of(next, item, call));
            rest = after
                .get(usize::from(instructions.is_some())..)
                .unwrap_or_default();
            rows.push(Row::Skill {
                call: item,
                instructions,
            });
            continue;
        }
        let run: Vec<&TranscriptItem> = rest
            .iter()
            .copied()
            .enumerate()
            .take_while(|&(at, next)| {
                explores(next, awaiting)
                    && next.parent == item.parent
                    && (at == 0 || Some(next.id) != divider)
            })
            .map(|(_, next)| next)
            .collect();
        if run.len() >= MIN_EXPLORED {
            rest = rest.get(run.len()..).unwrap_or_default();
            rows.push(Row::Explored {
                first: item,
                rest: run.into_iter().skip(1).collect(),
            });
            continue;
        }
        rest = after;
        rows.push(Row::Item(item));
    }
    rows
}
fn skill_call(item: &TranscriptItem) -> Option<&ToolCall> {
    match &item.body {
        ItemBody::ToolCall(call) if is_skill(call) => Some(call),
        _ => None,
    }
}
pub fn is_skill(call: &ToolCall) -> bool {
    ToolAction::of(call) == ToolAction::Skill
}
/// The notice Claude Code adds after a skill's call, which holds the skill's instructions.
fn is_instructions_of(next: &TranscriptItem, item: &TranscriptItem, call: &ToolCall) -> bool {
    let ItemBody::Notice {
        text,
        detail: Some(_),
        ..
    } = &next.body
    else {
        return false;
    };
    next.parent == item.parent
        && *text == cockpit_protocol::skill_instructions_title(&skill_name(call))
}
/// A read or a search that does not wait for approval.
fn explores(item: &TranscriptItem, awaiting: &BTreeSet<ItemId>) -> bool {
    let ItemBody::ToolCall(call) = &item.body else {
        return false;
    };
    only_looks(call) && !awaiting.contains(&item.id)
}
/// A read or a search: a call that only looks at the agent's files.
fn only_looks(call: &ToolCall) -> bool {
    matches!(ToolAction::of(call), ToolAction::Read | ToolAction::Search) && call.edit.is_none()
}
/// Whether a call can show in a row with other items: a skill's call, a read or a search.
pub fn shares_a_row(call: &ToolCall) -> bool {
    is_skill(call) || only_looks(call)
}
/// The skill a call starts, without its slash.
pub fn skill_name(call: &ToolCall) -> String {
    text_field(&call.input, SKILL_FIELD).unwrap_or_else(|| call.summary.clone())
}

/// The arguments a skill's call passes the skill.
pub fn skill_args(call: &ToolCall) -> Option<String> {
    text_field(&call.input, ARGS_FIELD)
}
fn text_field(input: &Value, name: &str) -> Option<String> {
    input
        .get(name)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// The items the chat shows at its top level, in order.
pub fn top_items<'item>(
    items: &[&'item TranscriptItem],
    loaded: &BTreeSet<ItemId>,
    sign_in_notice: Option<ItemId>,
) -> Vec<&'item TranscriptItem> {
    TopItems::of(items, loaded, sign_in_notice, &BTreeSet::new()).items
}
/// What takes the place of a request's card while it shrinks away.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardLeaves {
    /// Nothing: its call's line says you allowed it, or it shows in its subagent.
    Nothing,
    /// The request's line, which unfolds as the card shrinks.
    Line,
}
/// The items the chat shows at its top level. A request you allowed shows on its call's line, not
/// on its own.
pub struct TopItems<'item> {
    /// In order.
    pub items: Vec<&'item TranscriptItem>,
    /// The calls among them whose line says you allowed them.
    pub allowed: BTreeSet<ItemId>,
    /// The requests among them whose card is leaving, with what takes its place.
    pub leaving: BTreeMap<ItemId, CardLeaves>,
}
impl<'item> TopItems<'item> {
    /// `leaving` holds the requests whose card is leaving: they keep their row until it left.
    pub fn of(
        items: &[&'item TranscriptItem],
        loaded: &BTreeSet<ItemId>,
        sign_in_notice: Option<ItemId>,
        leaving: &BTreeSet<ItemId>,
    ) -> Self {
        let mut top: Vec<&TranscriptItem> = items
            .iter()
            .copied()
            .filter(|item| {
                (shows_at_top(item, loaded) || leaving.contains(&item.id))
                    && Some(item.id) != sign_in_notice
            })
            .collect();
        let allowed = allowed_calls(&top);
        let leaving: BTreeMap<ItemId, CardLeaves> = top
            .iter()
            .filter(|item| leaving.contains(&item.id))
            .map(|item| {
                let line = shows_at_top(item, loaded) && !answered_on_its_call(item, &allowed);
                let leaves = if line {
                    CardLeaves::Line
                } else {
                    CardLeaves::Nothing
                };
                (item.id, leaves)
            })
            .collect();
        top.retain(|item| leaving.contains_key(&item.id) || !answered_on_its_call(item, &allowed));
        Self {
            items: top,
            allowed,
            leaving,
        }
    }
}
/// Top-level items, the cards still waiting for an answer, even a subagent's, which a folded
/// subagent must not hide, and the items whose parent sits in older messages the window has not
/// loaded, which would show nowhere else.
pub fn shows_at_top(item: &TranscriptItem, loaded: &BTreeSet<ItemId>) -> bool {
    item.parent.is_none_or(|parent| !loaded.contains(&parent)) || waits_for_answer(item)
}
pub fn waits_for_answer(item: &TranscriptItem) -> bool {
    match &item.body {
        ItemBody::Approval(approval) => approval.answer == AnswerState::Waiting,
        ItemBody::Question(question) => question.answer == AnswerState::Waiting,
        ItemBody::Plan(plan) => plan.answer == AnswerState::Waiting,
        _ => false,
    }
}
/// The calls among `items` you allowed when Claude Code asked, which show the answer on their
/// line: a call on its own row. A read, a search or a skill can share its row, and its request
/// keeps its own line.
fn allowed_calls(items: &[&TranscriptItem]) -> BTreeSet<ItemId> {
    let alone: BTreeSet<ItemId> = items
        .iter()
        .filter(|item| matches!(&item.body, ItemBody::ToolCall(call) if !shares_a_row(call)))
        .map(|item| item.id)
        .collect();
    items
        .iter()
        .filter_map(|item| match &item.body {
            ItemBody::Approval(Approval {
                answer:
                    AnswerState::Answered(ApprovalAnswer {
                        decision: ApprovalDecision::Allow,
                        ..
                    }),
                tool_call: Some(call),
                ..
            }) if alone.contains(call) => Some(*call),
            _ => None,
        })
        .collect()
}
/// Whether the item is a request you allowed whose call shows the answer on its line.
fn answered_on_its_call(item: &TranscriptItem, allowed: &BTreeSet<ItemId>) -> bool {
    matches!(
        &item.body,
        ItemBody::Approval(Approval {
            answer: AnswerState::Answered(ApprovalAnswer {
                decision: ApprovalDecision::Allow,
                ..
            }),
            tool_call: Some(call),
            ..
        }) if allowed.contains(call)
    )
}

/// An agent's main conversation, as the chat shows it at its top level.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatUnits<'item> {
    pub rows: Vec<Row<'item>>,
    /// The rows grouped into runs of work.
    pub units: Vec<Unit>,
    /// The calls whose approval card waits for an answer.
    pub awaiting: BTreeSet<ItemId>,
    /// The first new item, which the "New" divider stays above.
    pub divider: Option<ItemId>,
    /// The calls whose line says you allowed them.
    pub allowed: BTreeSet<ItemId>,
    /// The requests answered a moment ago, whose card is leaving, with what takes its place.
    pub leaving: BTreeMap<ItemId, CardLeaves>,
}

/// The rows of `entry`'s chat and their units, as `state` shows them.
pub fn chat_units<'item>(state: &AppState, entry: &'item AgentEntry) -> ChatUnits<'item> {
    let items: Vec<&TranscriptItem> = entry.transcript.items().collect();
    let loaded: BTreeSet<ItemId> = items.iter().map(|item| item.id).collect();
    let awaiting = awaiting_approval(&items);
    let sign_in_notice = profiles::sign_in_turn(state, entry).and_then(|turn| turn.notice);
    let TopItems {
        items: top,
        allowed,
        leaving,
    } = TopItems::of(&items, &loaded, sign_in_notice, &entry.cards_leaving_ids());
    let divider = actions::new_divider(state, entry.id());
    let rows = rows(&top, &awaiting, divider);
    let units = work_runs::units(&rows, &awaiting, divider);
    ChatUnits {
        rows,
        units,
        awaiting,
        divider,
        allowed,
        leaving,
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use cockpit_protocol::{AllowOnce, NoticeKind, PendingId, ToolCallStatus, ToolKind};
    use serde_json::json;

    use super::*;

    fn call(id: u32, tool: &str, summary: &str, status: ToolCallStatus) -> TranscriptItem {
        TranscriptItem {
            id: ItemId::new(id),
            parent: None,
            body: ItemBody::ToolCall(ToolCall {
                tool: tool.to_owned(),
                summary: summary.to_owned(),
                kind: None,
                input: json!({}),
                status,
                output: None,
                exit_code: None,
                edit: None,
            }),
        }
    }

    fn read(id: u32, path: &str) -> TranscriptItem {
        call(id, "Read", path, ToolCallStatus::Done)
    }

    fn text(id: u32) -> TranscriptItem {
        TranscriptItem {
            id: ItemId::new(id),
            parent: None,
            body: ItemBody::AssistantText {
                markdown: "Now the lexer.".to_owned(),
                sent_at: None,
            },
        }
    }
    fn skill(id: u32, name: &str) -> TranscriptItem {
        let mut item = call(id, "Skill", name, ToolCallStatus::Done);
        if let ItemBody::ToolCall(call) = &mut item.body {
            call.input = json!({ "skill": name, "args": "fix" });
        }
        item
    }
    fn notice(id: u32, text: &str) -> TranscriptItem {
        TranscriptItem {
            id: ItemId::new(id),
            parent: None,
            body: ItemBody::Notice {
                text: text.to_owned(),
                detail: Some("Check that the code works.".to_owned()),
                kind: NoticeKind::Plain,
            },
        }
    }
    fn ids(row: &Row<'_>) -> Vec<u32> {
        row.items().iter().map(|item| item.id.get()).collect()
    }
    #[test]
    fn reads_and_searches_in_a_row_take_one_row() {
        let items = [
            read(1, "src/lexer.rs"),
            call(2, "Grep", "column", ToolCallStatus::Done),
            read(3, "src/position.rs"),
            text(4),
            read(5, "src/error.rs"),
            call(6, "Bash", "cargo test", ToolCallStatus::Done),
        ];
        let refs: Vec<&TranscriptItem> = items.iter().collect();

        let rows = rows(&refs, &BTreeSet::new(), None);

        let shapes: Vec<Vec<u32>> = rows.iter().map(ids).collect();
        assert_eq!(shapes, [vec![1, 2, 3], vec![4], vec![5], vec![6]]);
        assert!(matches!(rows.first(), Some(Row::Explored { .. })));
        assert!(matches!(rows.get(2), Some(Row::Item(_))));
    }
    #[test]
    fn commands_that_only_read_and_search_take_one_row() {
        let shell = |id: u32, kind: ToolKind| {
            let mut item = call(id, "Shell", "cat a.rs", ToolCallStatus::Done);
            if let ItemBody::ToolCall(call) = &mut item.body {
                call.kind = Some(kind);
            }
            item
        };
        let read = ToolKind::FileRead {
            path: PathBuf::from("/work/app/a.rs"),
        };
        let items = [
            shell(1, read),
            shell(2, ToolKind::Search),
            shell(3, ToolKind::Command),
        ];
        let refs: Vec<&TranscriptItem> = items.iter().collect();

        let shapes: Vec<Vec<u32>> = rows(&refs, &BTreeSet::new(), None)
            .iter()
            .map(ids)
            .collect();

        assert_eq!(shapes, [vec![1, 2], vec![3]]);
    }
    #[test]
    fn a_run_ends_where_the_new_items_start() {
        let items = [
            read(1, "src/a.rs"),
            read(2, "src/b.rs"),
            read(3, "src/c.rs"),
            read(4, "src/d.rs"),
        ];
        let refs: Vec<&TranscriptItem> = items.iter().collect();

        let shapes: Vec<Vec<u32>> = rows(&refs, &BTreeSet::new(), Some(ItemId::new(3)))
            .iter()
            .map(ids)
            .collect();

        assert_eq!(shapes, [vec![1, 2], vec![3, 4]]);
    }
    #[test]
    fn a_read_that_waits_for_approval_or_has_another_parent_breaks_the_run() {
        let mut nested = read(3, "src/c.rs");
        nested.parent = Some(ItemId::new(9));
        let items = [
            read(1, "src/a.rs"),
            read(2, "src/b.rs"),
            nested,
            read(4, "src/d.rs"),
            read(5, "src/e.rs"),
        ];
        let refs: Vec<&TranscriptItem> = items.iter().collect();
        let awaiting = BTreeSet::from([ItemId::new(4)]);

        let shapes: Vec<Vec<u32>> = rows(&refs, &awaiting, None).iter().map(ids).collect();

        assert_eq!(shapes, [vec![1, 2], vec![3], vec![4], vec![5]]);
    }
    #[test]
    fn a_skill_takes_the_notice_of_its_own_instructions() {
        let items = [
            skill(1, "review"),
            notice(2, "Skill instructions: /review"),
            skill(3, "review"),
            notice(4, "Skill instructions: /simplify"),
            skill(5, "review"),
        ];
        let refs: Vec<&TranscriptItem> = items.iter().collect();

        let rows = rows(&refs, &BTreeSet::new(), None);

        let shapes: Vec<Vec<u32>> = rows.iter().map(ids).collect();
        assert_eq!(shapes, [vec![1, 2], vec![3], vec![4], vec![5]]);
    }

    fn item(id: u32, parent: Option<u32>, body: ItemBody) -> TranscriptItem {
        TranscriptItem {
            id: ItemId::new(id),
            parent: parent.map(ItemId::new),
            body,
        }
    }

    fn tool(tool: &str, summary: &str, status: ToolCallStatus) -> ToolCall {
        ToolCall {
            tool: tool.to_owned(),
            summary: summary.to_owned(),
            kind: None,
            input: Value::Null,
            status,
            output: None,
            exit_code: None,
            edit: None,
        }
    }

    fn request(id: u32, answer: AnswerState<ApprovalAnswer>, call: Option<u32>) -> TranscriptItem {
        TranscriptItem {
            id: ItemId::new(id),
            parent: None,
            body: ItemBody::Approval(Approval {
                pending: PendingId::new(format!("request-{id}")),
                tool: "Bash".to_owned(),
                summary: "cargo test".to_owned(),
                input: Value::Null,
                edit: None,
                reason: None,
                answer,
                tool_call: call.map(ItemId::new),
                always: Vec::new(),
                allow_once: AllowOnce::Offered,
            }),
        }
    }
    fn answered(decision: ApprovalDecision) -> AnswerState<ApprovalAnswer> {
        AnswerState::Answered(ApprovalAnswer {
            decision,
            message: None,
            always: None,
        })
    }
    #[test]
    fn a_request_you_allowed_shows_on_its_call_when_the_call_is_held() {
        let command = item(
            1,
            None,
            ItemBody::ToolCall(tool("Bash", "cargo test", ToolCallStatus::Done)),
        );
        let allowed_held = request(2, answered(ApprovalDecision::Allow), Some(1));
        let allowed_away = request(4, answered(ApprovalDecision::Allow), Some(3));
        let denied = request(5, answered(ApprovalDecision::Deny), Some(1));
        let waiting = request(6, AnswerState::Waiting, Some(1));
        let items = [&command, &allowed_held, &allowed_away, &denied, &waiting];

        let allowed = allowed_calls(&items);

        assert_eq!(allowed, BTreeSet::from([ItemId::new(1)]));
        assert!(answered_on_its_call(&allowed_held, &allowed));
        assert!(
            !answered_on_its_call(&allowed_away, &allowed),
            "its call is not held"
        );
        assert!(!answered_on_its_call(&denied, &allowed));
        assert!(!answered_on_its_call(&waiting, &allowed));
    }
    /// A read joins the reads around it, a skill's call its instructions, and a subagent shows its
    /// own line: none of them shows the tag, so their requests keep their own line.
    #[test]
    fn a_request_you_allowed_keeps_its_line_when_its_call_shares_a_row() {
        let first_read = item(
            1,
            None,
            ItemBody::ToolCall(tool("Read", "src/a.rs", ToolCallStatus::Done)),
        );
        let read = item(
            2,
            None,
            ItemBody::ToolCall(tool("Read", "src/b.rs", ToolCallStatus::Done)),
        );
        let skill = item(
            4,
            None,
            ItemBody::ToolCall(tool("Skill", "review", ToolCallStatus::Done)),
        );
        let subagent = item(
            6,
            None,
            ItemBody::Subagent(tool("Agent", "Explore", ToolCallStatus::Running)),
        );
        let command = item(
            8,
            None,
            ItemBody::ToolCall(tool("Bash", "cargo test", ToolCallStatus::Running)),
        );
        let allow = |id: u32, call: u32| request(id, answered(ApprovalDecision::Allow), Some(call));
        let requests = [allow(3, 2), allow(5, 4), allow(7, 6), allow(9, 8)];
        let mut items = vec![&first_read, &read, &skill, &subagent, &command];
        items.extend(requests.iter());

        assert_eq!(allowed_calls(&items), BTreeSet::from([ItemId::new(8)]));
    }
    /// A subagent's request shows at the top while it waits: answered, its card leaves from there.
    /// A denied request's line takes the place of its card.
    #[test]
    fn a_request_answered_a_moment_ago_keeps_its_row_until_its_card_left() {
        let command = item(
            1,
            None,
            ItemBody::ToolCall(tool("Bash", "cargo test", ToolCallStatus::Running)),
        );
        let allowed = request(2, answered(ApprovalDecision::Allow), Some(1));
        let subagent = item(
            3,
            None,
            ItemBody::Subagent(tool("Agent", "Explore", ToolCallStatus::Running)),
        );
        let nested = TranscriptItem {
            parent: Some(ItemId::new(3)),
            ..request(4, answered(ApprovalDecision::Allow), None)
        };
        let denied = request(5, answered(ApprovalDecision::Deny), Some(1));
        let items = [&command, &allowed, &subagent, &nested, &denied];
        let loaded: BTreeSet<ItemId> = items.iter().map(|item| item.id).collect();
        let top = |leaving: &[u32]| {
            let leaving: BTreeSet<ItemId> = leaving.iter().copied().map(ItemId::new).collect();
            let top = TopItems::of(&items, &loaded, None, &leaving);
            let ids: Vec<u32> = top.items.iter().map(|item| item.id.get()).collect();
            (ids, top.leaving)
        };

        let (ids, leaving) = top(&[2, 4, 5]);
        let (ids_after, leaving_after) = top(&[]);

        assert_eq!(ids, [1, 2, 3, 4, 5]);
        assert_eq!(
            leaving,
            BTreeMap::from([
                (ItemId::new(2), CardLeaves::Nothing),
                (ItemId::new(4), CardLeaves::Nothing),
                (ItemId::new(5), CardLeaves::Line),
            ])
        );
        assert_eq!(ids_after, [1, 3, 5]);
        assert!(leaving_after.is_empty());
    }
}
