//! What you type before it is sent: the composer's drafts, the command palette's filter, the
//! answers being chosen on question cards, and the fields of the pages and dialogs. The window
//! holds them in a signal of their own, apart from the agents' data, so that typing does not
//! render the transcript again.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use cockpit_protocol::{AgentId, AskedQuestion, FreeText, Image, PendingId, Question, Selection};

use super::find::Finds;
use super::folder_field::FieldOwner;
use super::list_search::ListSearch;
use super::model_servers::AddServerDraft;
use super::pages::TaskTab;
use super::prompt_box::PromptDraft;
use super::quotes::{Quote, QuoteEditor};
use super::tasks::TaskDraft;
use super::utf16_offset::Utf16Offset;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Draft {
    pub text: String,
    pub images: Vec<Image>,
    /// The passages of the chat the message quotes, in the chat's order.
    pub quotes: Vec<Quote>,
}

impl Draft {
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty() && self.images.is_empty() && self.quotes.is_empty()
    }
}

/// The answers being chosen on a question card, one entry per asked question.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct QuestionDraft {
    /// The indexes of the picked options.
    pub picks: Vec<BTreeSet<usize>>,
    /// The "Other" fields.
    pub other: Vec<String>,
    /// The index of the question on screen, which the number keys answer.
    pub shown: usize,
    /// The questions that were on screen.
    seen: BTreeSet<usize>,
    /// The questions the user picked an option of. The pick of another is its program's proposal.
    picked: BTreeSet<usize>,
}

impl QuestionDraft {
    /// The draft of a card the user has not touched: the answers its program proposes.
    pub fn untouched(question: &Question) -> Self {
        let count = question.questions.len();
        let mut draft = Self {
            picks: Vec::with_capacity(count),
            other: Vec::with_capacity(count),
            shown: 0,
            seen: BTreeSet::from([0]),
            picked: BTreeSet::new(),
        };
        for asked in &question.questions {
            let picks = proposed_picks(asked);
            let typed = proposed_text(asked).filter(|_| {
                // A single choice sends its pick alone.
                asked.selection == Selection::Multiple || picks.is_empty()
            });
            draft.picks.push(picks);
            draft.other.push(typed.unwrap_or_default().to_owned());
        }
        draft
    }

    /// Puts question `asked` on screen.
    pub(super) fn show(&mut self, asked: usize) {
        self.shown = asked;
        self.seen.insert(asked);
    }

    pub(super) fn was_shown(&self, asked: usize) -> bool {
        self.seen.contains(&asked)
    }

    /// Notes that the user picks an option of question `asked`. Returns whether it is the first
    /// time.
    pub(super) fn first_pick(&mut self, asked: usize) -> bool {
        self.picked.insert(asked)
    }

    /// Whether question `asked` has a pick or an "Other" text.
    pub fn has_answer(&self, asked: usize) -> bool {
        let picked = self.picks.get(asked).is_some_and(|picks| !picks.is_empty());
        let typed = self
            .other
            .get(asked)
            .is_some_and(|text| !text.trim().is_empty());
        picked || typed
    }
}

/// The options the program proposes, by their indexes. A label the question does not have counts
/// for nothing.
fn proposed_picks(asked: &AskedQuestion) -> BTreeSet<usize> {
    let Some(proposed) = &asked.default_answer else {
        return BTreeSet::new();
    };
    let options = asked.options.iter().enumerate();
    let picks = options.filter(|(_, option)| proposed.selected.contains(&option.label));
    let most = match asked.selection {
        Selection::Single => 1,
        Selection::Multiple => asked.options.len(),
    };
    picks.map(|(index, _)| index).take(most).collect()
}

/// The text the program proposes, for a question with a field to type in.
fn proposed_text(asked: &AskedQuestion) -> Option<&str> {
    let proposed = asked.default_answer.as_ref()?;
    let typed = proposed.other.as_deref()?;
    (asked.free_text == FreeText::Accepted).then_some(typed)
}

/// A "/" word in the composer's draft, as byte offsets: from its "/" to its end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlashWord {
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Palette {
    pub query: String,
    /// The "/" word the caret is in, when typing opened the palette: a pick replaces it.
    pub word: Option<SlashWord>,
    /// An index into the filtered commands.
    pub highlighted: usize,
    /// Up or Down moved the highlight since the filter last changed. Left and Right change the
    /// highlighted setting only then, and else move the filter's caret.
    pub moved: bool,
}

/// The new agent page's fields, while it is open.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NewAgentDraft {
    /// The first message.
    pub prompt: PromptDraft,
    /// The agent's name. Empty lets the daemon name it, after the first message or the folder.
    pub name: String,
    /// The "Resume a session" tab's search and its highlighted row.
    pub sessions: ListSearch,
    /// When the search field last changed: the search inside the conversations waits for it to
    /// stay still.
    pub session_typed_at: Option<Instant>,
}

static NO_FOLDER: FolderDraft = FolderDraft {
    text: String::new(),
    highlighted: None,
};

static NO_TASK: TaskDraft = TaskDraft {
    name: String::new(),
    prompt: PromptDraft::EMPTY,
    agents: ListSearch {
        query: String::new(),
        highlighted: 0,
    },
};

/// A folder field's text, with the row of its list the keys or the pointer highlight.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FolderDraft {
    pub text: String,
    /// An index into the rows under the field. `None` until a filter or a key picks a row.
    pub highlighted: Option<usize>,
}

/// The "Add a profile" page's fields, while it is open.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AddProfileDraft {
    pub name: String,
    /// Empty takes the letters from the name.
    pub letters: String,
    pub folder: String,
    /// The folder was typed in: it no longer follows the name.
    pub folder_typed: bool,
    /// The command of a program of the ACP.
    pub command: String,
    /// The names of the variables that give it the folder, apart by spaces or commas.
    pub folder_variables: String,
}

/// The agent switcher's search, while it is open.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SwitcherDraft {
    pub query: String,
    /// An index into the agents the query leaves.
    pub highlighted: usize,
}

/// The file view's list of open files, while it is open.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FileListDraft {
    pub query: String,
    /// An index into the files the query leaves.
    pub highlighted: usize,
}

/// The "Open file" dialog's path field, while it is open.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OpenFileDraft {
    pub path: String,
    /// An index into the dialog's rows. `None` until a filter or a key picks a row.
    pub highlighted: Option<usize>,
    /// A key moved the highlight since the text last changed.
    pub chosen: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Drafts {
    pub composer: BTreeMap<AgentId, Draft>,
    /// Counts, per agent, the times the app changed a draft's text itself, as opposed to typing.
    /// The composer takes the draft's text at each, and else leaves its text to the keyboard: a
    /// render that lags behind typing would put an older text back.
    composer_writes: BTreeMap<AgentId, u64>,
    /// Where the caret goes in the text the app wrote last. Without one, it goes at the end.
    composer_carets: BTreeMap<AgentId, Utf16Offset>,
    /// Per agent, the start of the "/" word whose palette Esc closed: it stays closed until
    /// another word, or until the app writes that agent's draft.
    pub palette_dismissed: BTreeMap<AgentId, usize>,
    /// Of the cards the user changed. [`Self::question`] reads any card's.
    pub questions: BTreeMap<PendingId, QuestionDraft>,
    pub palette: Palette,
    /// The text of the title field, the header's or a sidebar row's, while a title is edited.
    pub title: String,
    pub new_agent: NewAgentDraft,
    pub add_profile: AddProfileDraft,
    pub add_server: AddServerDraft,
    pub switcher: SwitcherDraft,
    pub open_file: OpenFileDraft,
    pub file_list: FileListDraft,
    /// Each task page's name and prompt.
    pub tasks: BTreeMap<TaskTab, TaskDraft>,
    /// Each folder field's text.
    pub folders: BTreeMap<FieldOwner, FolderDraft>,
    /// The field where a comment on a quote is written, while it is open.
    pub quote_editor: Option<QuoteEditor>,
    /// The last quote id or opening of the comment field given out.
    pub(super) quote_serial: u32,
    /// What each agent's finds look for (Ctrl+F).
    pub finds: Finds,
}

impl Drafts {
    /// The text of `owner`'s folder field.
    pub fn folder(&self, owner: FieldOwner) -> &str {
        self.folders
            .get(&owner)
            .map_or("", |draft| draft.text.as_str())
    }

    pub fn folder_draft(&self, owner: FieldOwner) -> &FolderDraft {
        self.folders.get(&owner).unwrap_or(&NO_FOLDER)
    }

    pub fn folder_mut(&mut self, owner: FieldOwner) -> &mut FolderDraft {
        self.folders.entry(owner).or_default()
    }

    /// The name and prompt of the task page `tab`.
    pub fn task(&self, tab: TaskTab) -> &TaskDraft {
        self.tasks.get(&tab).unwrap_or(&NO_TASK)
    }

    pub fn task_mut(&mut self, tab: TaskTab) -> &mut TaskDraft {
        self.tasks.entry(tab).or_default()
    }

    /// The answers on the card of `question`: the ones being chosen, or the ones it starts with.
    pub fn question(&self, question: &Question) -> Cow<'_, QuestionDraft> {
        match self.questions.get(&question.pending) {
            Some(draft) => Cow::Borrowed(draft),
            None => Cow::Owned(QuestionDraft::untouched(question)),
        }
    }

    pub fn draft(&self, agent: AgentId) -> Option<&Draft> {
        self.composer.get(&agent)
    }

    pub fn draft_mut(&mut self, agent: AgentId) -> &mut Draft {
        self.composer.entry(agent).or_default()
    }

    /// For a draft text the app changed, so that the composer shows it when it shows `agent`.
    pub fn draft_written(&mut self, agent: AgentId) {
        self.composer_carets.remove(&agent);
        self.palette_dismissed.remove(&agent);
        let writes = self.composer_writes.entry(agent).or_default();
        *writes = writes.wrapping_add(1);
    }

    /// As `draft_written`, with the caret at `caret`.
    pub fn draft_written_at(&mut self, agent: AgentId, caret: Utf16Offset) {
        self.draft_written(agent);
        self.composer_carets.insert(agent, caret);
    }

    /// Where the caret goes in the text the app wrote last; `None` at its end.
    pub fn written_caret(&self, agent: AgentId) -> Option<Utf16Offset> {
        self.composer_carets.get(&agent).copied()
    }

    /// Typing moved on from the text the app wrote.
    pub fn draft_typed(&mut self, agent: AgentId) {
        self.composer_carets.remove(&agent);
    }

    pub fn composer_writes(&self, agent: AgentId) -> u64 {
        self.composer_writes
            .get(&agent)
            .copied()
            .unwrap_or_default()
    }

    /// Drops the drafts of the agents `keep` refuses.
    pub fn retain_agents(&mut self, keep: impl Fn(AgentId) -> bool) {
        self.composer.retain(|&agent, _| keep(agent));
        self.composer_writes.retain(|&agent, _| keep(agent));
        self.composer_carets.retain(|&agent, _| keep(agent));
        self.finds.retain(&keep);
        self.folders
            .retain(|owner, _| !matches!(owner, FieldOwner::Relocate(agent) if !keep(*agent)));
        if self
            .quote_editor
            .as_ref()
            .is_some_and(|editor| !keep(editor.agent))
        {
            self.quote_editor = None;
        }
    }
}
