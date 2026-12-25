//! The subagents of an agent, each in a session of its own. A program tells of them in the
//! protocol's form, or in opencode's.

use std::collections::HashMap;

use acp_protocol::{
    ChildSession, ChildStatus, OpenWord, Patch, PermissionRequest, SessionId, SubagentActivity,
    SubagentState, SubagentStop, SubagentUpdate,
};
use cockpit_protocol::{BackgroundTaskId, BackgroundTaskStatus, ItemId, Timestamp};

use crate::harness::acp::calls;
use crate::harness::acp::track::Track;
use crate::transcript::{AgentView, SubagentStart};

/// The most subagents of one process. What another one does goes unseen, but for its questions.
pub(super) const MAX_SUBAGENTS: usize = 4_096;
const UNTITLED: &str = "Subagent";
pub(super) const TOKENS_SPENT: &str = "the model reached the most tokens it may write";
pub(super) const REQUESTS_SPENT: &str = "the agent reached the most requests of a turn";
pub(super) const REFUSED: &str = "the agent refused to go on";

/// How one subagent stops, and no other work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StopWay {
    /// The protocol's own way.
    Cancel,
    /// opencode's: it takes no cancel of a subagent's session.
    Close,
}

/// What a program tells of a subagent. The first word on it makes it known.
#[derive(Debug, PartialEq)]
pub(crate) struct ToldSubagent {
    pub(super) session: SessionId,
    /// The session that started it.
    pub(super) parent: SessionId,
    title: Patch<String>,
    description: Patch<String>,
    pub(super) stop: Patch<StopWay>,
    state: Option<ToldState>,
}

#[derive(Debug, PartialEq)]
enum ToldState {
    /// It has a session, and does not work yet.
    Made,
    Works,
    /// The program cannot tell any more whether it works.
    Lost,
    Ended {
        status: BackgroundTaskStatus,
        error: Option<String>,
    },
}

impl ToldSubagent {
    /// In the protocol's form, as the session `parent` tells it.
    pub(super) fn new(parent: SessionId, update: SubagentUpdate) -> Self {
        Self {
            session: update.session_id,
            parent,
            title: update.title,
            description: update.description,
            stop: match update.capabilities {
                Patch::Set(can) if can.cancel => Patch::Set(StopWay::Cancel),
                Patch::Set(_) | Patch::Cleared => Patch::Cleared,
                Patch::Unchanged => Patch::Unchanged,
            },
            state: match update.state {
                Patch::Set(state) => ToldState::new(state),
                Patch::Cleared => Some(ToldState::Lost),
                Patch::Unchanged => None,
            },
        }
    }

    /// In opencode's form. `closes` says whether the program can end the work of one session.
    pub(super) fn of_opencode(
        child: ChildSession,
        closes: bool,
        status: &OpenWord<ChildStatus>,
        error: Option<String>,
    ) -> Self {
        let ended = |status| ToldState::Ended { status, error };
        Self {
            session: child.id,
            parent: child.parent,
            title: child.title.map_or(Patch::Unchanged, Patch::Set),
            description: Patch::Unchanged,
            stop: if closes {
                Patch::Set(StopWay::Close)
            } else {
                Patch::Unchanged
            },
            state: match status {
                OpenWord::Known(ChildStatus::Created) => Some(ToldState::Made),
                OpenWord::Known(ChildStatus::Running) => Some(ToldState::Works),
                OpenWord::Known(ChildStatus::Completed) => Some(ended(BackgroundTaskStatus::Done)),
                OpenWord::Known(ChildStatus::Failed) => Some(ended(BackgroundTaskStatus::Failed)),
                OpenWord::Known(ChildStatus::Interrupted) => {
                    Some(ended(BackgroundTaskStatus::Stopped))
                }
                OpenWord::Unknown(_) => None,
            },
        }
    }

    /// Whether it works no more, however it ended.
    pub(super) fn has_ended(&self) -> bool {
        matches!(&self.state, Some(ToldState::Ended { .. }))
    }

    pub(super) fn works(&self) -> bool {
        self.state == Some(ToldState::Works)
    }

    /// Whether what the subagent asked needs no answer any more.
    pub(super) fn drops_questions(&self) -> bool {
        matches!(
            &self.state,
            Some(ToldState::Ended {
                status: BackgroundTaskStatus::Failed | BackgroundTaskStatus::Stopped,
                ..
            })
        )
    }
}

impl ToldState {
    fn new(told: SubagentState) -> Option<Self> {
        match told.state {
            OpenWord::Known(SubagentActivity::Running | SubagentActivity::RequiresAction) => {
                return Some(Self::Works);
            }
            OpenWord::Known(SubagentActivity::Unknown) => return Some(Self::Lost),
            OpenWord::Unknown(_) => return None,
            OpenWord::Known(SubagentActivity::Idle) => {}
        }
        let failed = |why: &str| (BackgroundTaskStatus::Failed, Some(why.to_owned()));
        let (status, error) = match told.stop_reason {
            Some(OpenWord::Known(SubagentStop::Cancelled)) => (BackgroundTaskStatus::Stopped, None),
            Some(OpenWord::Known(SubagentStop::Error)) => (
                BackgroundTaskStatus::Failed,
                told.error.map(|error| error.message),
            ),
            Some(OpenWord::Known(SubagentStop::MaxTokens)) => failed(TOKENS_SPENT),
            Some(OpenWord::Known(SubagentStop::MaxTurnRequests)) => failed(REQUESTS_SPENT),
            Some(OpenWord::Known(SubagentStop::Refusal)) => failed(REFUSED),
            Some(OpenWord::Known(SubagentStop::EndTurn) | OpenWord::Unknown(_)) | None => {
                (BackgroundTaskStatus::Done, None)
            }
        };
        Some(Self::Ended { status, error })
    }
}

#[derive(Debug)]
struct Subagent {
    item: ItemId,
    track: Track,
    /// Whether a call of the program names it, in the call's own words.
    named_by_call: bool,
    title: Option<String>,
    description: Option<String>,
    state: State,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// The program does not tell whether it works. The agent's turn is the most it can last then.
    Untold,
    Works,
    Ended,
}

/// By their sessions.
#[derive(Debug, Default)]
pub(super) struct Subagents(HashMap<SessionId, Subagent>);

impl Subagents {
    pub(super) fn is_known(&self, session: &SessionId) -> bool {
        self.0.contains_key(session)
    }

    pub(super) fn track_mut(&mut self, session: &SessionId) -> Option<&mut Track> {
        self.0.get_mut(session).map(|subagent| &mut subagent.track)
    }

    /// Reads what the program tells of a subagent. `own` is the agent's session, which stands for
    /// a parent that is not known.
    pub(super) fn told(
        &mut self,
        view: &mut AgentView,
        own: &mut Track,
        told: ToldSubagent,
        now: Timestamp,
    ) {
        let ToldSubagent {
            session,
            parent,
            title,
            description,
            stop,
            state,
        } = told;
        let mut subagent = match self.0.remove(&session) {
            Some(mut known) => {
                title.apply(&mut known.title);
                description.apply(&mut known.description);
                known.rename(view);
                known
            }
            None => {
                if self.0.len() >= MAX_SUBAGENTS || parent == session {
                    return;
                }
                let above = self.0.get_mut(&parent);
                let above = above.map_or(own, |parent| &mut parent.track);
                let (mut own_title, mut own_description) = (None, None);
                title.apply(&mut own_title);
                description.apply(&mut own_description);
                Subagent::start(view, above, own_title, own_description, now)
            }
        };
        let task = || BackgroundTaskId::new(session.as_str().to_owned());
        match stop {
            Patch::Set(_) => view.set_subagent_task(subagent.item, Some(task())),
            Patch::Cleared => view.set_subagent_task(subagent.item, None),
            Patch::Unchanged => {}
        }
        let waits_for_work = state == Some(ToldState::Made);
        match state {
            None | Some(ToldState::Made) => {}
            Some(ToldState::Works) => subagent.works(view),
            Some(ToldState::Lost) => subagent.lost(),
            Some(ToldState::Ended { status, error }) => subagent.end(view, status, error, now),
        }
        // No turn runs that would end it.
        if !waits_for_work && !view.is_working() {
            subagent.end_untold(view, now);
        }
        self.0.insert(session, subagent);
    }

    /// The agent's turn ended, and its subagents run on. One whose program does not tell that it
    /// works ends here, or it might never.
    pub(super) fn turn_ended(&mut self, view: &mut AgentView, now: Timestamp) {
        for subagent in self.0.values_mut() {
            subagent.end_untold(view, now);
        }
    }

    /// Shows what each one said so far: the process or the conversation ended.
    pub(super) fn say(&mut self, view: &mut AgentView, now: Timestamp) {
        for subagent in self.0.values_mut() {
            subagent.track.say(view, now);
        }
    }
}

impl Subagent {
    /// It starts from the session of `above`: from the call there that describes it, if any.
    fn start(
        view: &mut AgentView,
        above: &mut Track,
        title: Option<String>,
        description: Option<String>,
        now: Timestamp,
    ) -> Self {
        above.say(view, now);
        let call = title
            .as_deref()
            .and_then(|title| above.name_subagent(title));
        let item = call.unwrap_or_else(|| {
            let name = name_of(title.as_ref(), description.as_ref());
            let parent = above.parent();
            let call = calls::subagent_call(name);
            let summary = call.summary.clone();
            let item = view.start_tool_call(parent, call);
            let start = SubagentStart {
                item,
                parent,
                summary,
                description: name.to_owned(),
                agent_type: None,
                background: true,
            };
            view.start_subagent(start, now);
            item
        });
        Self {
            item,
            track: Track::of_subagent(item, title.as_deref()),
            named_by_call: call.is_some(),
            title,
            description,
            state: State::Untold,
        }
    }

    fn rename(&self, view: &mut AgentView) {
        if !self.named_by_call {
            let name = name_of(self.title.as_ref(), self.description.as_ref());
            view.rename_subagent(self.item, name);
        }
    }

    fn works(&mut self, view: &mut AgentView) {
        self.state = State::Works;
        view.subagent_works(self.item);
    }

    fn lost(&mut self) {
        if self.state == State::Works {
            self.state = State::Untold;
        }
    }

    fn end_untold(&mut self, view: &mut AgentView, now: Timestamp) {
        if self.state == State::Untold {
            self.end(view, BackgroundTaskStatus::Done, None, now);
        }
    }

    fn end(
        &mut self,
        view: &mut AgentView,
        status: BackgroundTaskStatus,
        error: Option<String>,
        now: Timestamp,
    ) {
        self.state = State::Ended;
        self.track.settle(view, status, now);
        if let Some(result) = self.track.take_result() {
            view.note_subagent_result(self.item, result);
        }
        view.end_subagent(self.item, status, error, now);
    }
}

/// The session whose work `asked` holds up: that of the subagent it names, else its own.
pub(super) fn asker(
    asked: &PermissionRequest,
    is_known: impl Fn(&SessionId) -> bool,
) -> &SessionId {
    let named = asked.tool_call.child.as_ref().map(|child| &child.id);
    named
        .filter(|session| is_known(session))
        .unwrap_or(&asked.session_id)
}

fn name_of<'words>(
    title: Option<&'words String>,
    description: Option<&'words String>,
) -> &'words str {
    let mut words = title.into_iter().chain(description);
    words
        .find(|words| !words.trim().is_empty())
        .map_or(UNTITLED, String::as_str)
}
