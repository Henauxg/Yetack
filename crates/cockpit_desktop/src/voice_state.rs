use std::fmt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use cockpit_app::format;
use cockpit_app::state::prompt_box::PromptField;
use cockpit_app::state::quotes::Opening;
use cockpit_app::state::{AgentEntry, AppState, Drafts, NewAgentTab, actions, cards, pages};
use cockpit_protocol::{AgentId, AgentStatus, ItemId};
use serde::{Deserialize, Serialize};

use crate::voice_prefs::{AfterDictation, DictationModel, SpeechProcessor};

/// A press of the talk key shorter than this latches the recording on, until the next press.
const TAP: Duration = Duration::from_millis(300);
/// What ends a sentence. An error's text that ends with one gets no full stop added.
pub const SENTENCE_ENDS: [char; 3] = ['.', '!', '?'];

/// Dictation as the window shows it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct VoiceState {
    pub dictation: Dictation,
    pub phase: VoicePhase,
    pub live: LiveWords,
    /// The model chosen in Settings.
    pub model: ModelStatus,
    /// The other models whose files are all on this computer.
    pub others_on_disk: Vec<DictationModel>,
    /// Why the last download of `model` failed. Its row in Settings says so until the next
    /// download or a change of model.
    pub download_failed: Option<String>,
    /// The card above the mic button.
    pub card: Option<VoiceCard>,
    /// The field the last dictation started in: its mic shows the card.
    pub card_above: Option<Destination>,
    /// The microphones Settings lists, once listed.
    pub microphones: Option<MicrophoneList>,
    /// The agents' folders where the card offered speech hints since the app started: it offers
    /// them once per folder.
    pub hints_offered: Vec<PathBuf>,
    /// Where the model that loaded last runs, and what it loaded for.
    pub loaded_on: Option<RunsKnown>,
    /// Where the model would run, as the Voice tab last asked.
    pub expected_on: Option<RunsExpected>,
    /// The GPU's warm-up that the recording waits for.
    pub preparing: Option<WarmUp>,
    /// How many speech hints the recording gave its model. The daemon's next answer, asked for at
    /// the recording's start, waits for the next recording.
    pub hints_given: usize,
    /// The microphone of the recording is open, and the words count. A recording waits for it
    /// while the worker loads or warms up a model kept ready.
    pub listening: bool,
    /// The app stopped while the GPU ran code for the first time in its last run, so the switch
    /// turned the GPU off. The Voice tab says so until the GPU is on again.
    pub gpu_turned_off: bool,
}

/// How far the GPU's warm-up is: `done` steps of `of`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WarmUp {
    pub done: usize,
    pub of: usize,
}

/// Where the speech model runs, as Settings shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunsOn {
    /// A dedicated GPU, by the name its driver gives.
    Gpu(String),
    /// The CPU, as the switch asks.
    Cpu,
    /// The CPU, though the switch asks for the GPU.
    CpuInstead(CpuBecause),
    /// The speech library did not start: the text says why.
    Unknown(String),
}

/// Why the speech model runs on the CPU though the switch asks for the GPU.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CpuBecause {
    /// This build has no GPU support.
    NotBuilt,
    /// No dedicated GPU has a Vulkan driver here.
    NoneFound,
    /// No dedicated GPU has `needs` bytes free: the first one, `gpu`, has `free`.
    LowMemory { gpu: String, free: u64, needs: u64 },
    /// The app started with the switch Off, which kept the GPU's driver out until it restarts.
    Restart,
    /// The model failed on this GPU.
    Failed { gpu: String, error: String },
}

/// Where the model would run on `processor`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunsExpected {
    pub processor: SpeechProcessor,
    pub on: RunsOn,
}

impl CpuBecause {
    /// Why, as Settings' "Runs on" says it.
    pub fn sentence(&self) -> String {
        match self {
            Self::NotBuilt => {
                "This build has no GPU support. Build it with --features gpu, as just run-gpu does."
                    .to_owned()
            }
            Self::NoneFound => "No GPU found that can run it.".to_owned(),
            Self::LowMemory { gpu, free, needs } => format!(
                "{gpu} has only {} free, and the model needs {}.",
                format::bytes(*free),
                format::bytes(*needs)
            ),
            Self::Restart => "Restart the app to use the GPU.".to_owned(),
            Self::Failed { gpu, error } => {
                let stop = if error.ends_with(SENTENCE_ENDS) {
                    ""
                } else {
                    "."
                };
                format!("{gpu} failed: {error}{stop}")
            }
        }
    }
}

/// Why a model that needs a GPU cannot run, as the card says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GpuMissing {
    /// The switch in Settings keeps the GPU off.
    Off,
    /// No GPU can run it: the reason, as a sentence.
    Elsewhere(String),
}

impl GpuMissing {
    /// Why no GPU runs models, where they run `on`. `None` when a GPU does, or when the speech
    /// library did not say.
    pub fn of(on: &RunsOn) -> Option<Self> {
        match on {
            RunsOn::Gpu(_) | RunsOn::Unknown(_) => None,
            RunsOn::Cpu => Some(Self::Off),
            RunsOn::CpuInstead(CpuBecause::NoneFound) => Some(Self::Elsewhere(
                "No dedicated GPU was found on this computer.".to_owned(),
            )),
            RunsOn::CpuInstead(why) => Some(Self::Elsewhere(why.sentence())),
        }
    }

    /// What the card says.
    pub fn sentence(&self) -> String {
        match self {
            Self::Off => "The GPU is off in Settings. Turn it on, or choose a Parakeet model there: they run on the CPU too.".to_owned(),
            Self::Elsewhere(why) => {
                format!("{why} Choose a Parakeet model in Settings: they run on the CPU too.")
            }
        }
    }
}

/// Where a model runs, and what it loaded for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunsKnown {
    pub model: DictationModel,
    pub processor: SpeechProcessor,
    pub on: RunsOn,
}

/// Whether dictation can run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Dictation {
    /// This build has no dictation: the window shows none.
    #[default]
    NotBuilt,
    /// This computer cannot run it. The window shows no mic, and Settings' Voice tab says why.
    Unavailable(Unavailable),
    Available,
}

/// Why this computer cannot run dictation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unavailable {
    /// The processor lacks the instructions the speech model needs to run fast enough.
    Processor,
    /// The app has no state folder to keep the models in.
    NoFolder,
    /// The speech library is not in the app's folder, as in a Windows zip that the update of an
    /// older version brought without it: the text says where the app looked. Nothing loaded, so
    /// the library can still load once it comes.
    #[cfg_attr(
        all(not(windows), not(test)),
        expect(
            dead_code,
            reason = "elsewhere the app links the library at its start, so it cannot be missing"
        )
    )]
    LibraryMissing(String),
    /// A DLL of the speech library is missing or did not load, or the library is not the app's
    /// version: the text says which.
    Library(String),
    /// The app's update put the next release's speech library in place, which this app does not
    /// load. ggml's CPU modules would load from it against the library this app loaded.
    Updated,
}

impl fmt::Display for Unavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Processor => f.write_str(
                "the speech model needs a processor with AVX2, as Intel's since 2013 and AMD's since 2015",
            ),
            Self::NoFolder => f.write_str("the app has no folder to keep the speech model in"),
            Self::LibraryMissing(why) | Self::Library(why) => f.write_str(why),
            Self::Updated => f.write_str("restart the app to use the updated speech library"),
        }
    }
}

/// The microphones of this computer, by name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MicrophoneList {
    /// The system default's name, when there is one.
    pub default: Option<String>,
    pub names: Vec<String>,
}

/// When the microphone chosen in Settings went missing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MicMissing {
    /// It was not connected when the dictation started.
    AtStart,
    /// It was disconnected during the dictation.
    MidWay,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VoicePhase {
    #[default]
    Idle,
    /// Recording into `to`. A latched recording goes on without the key held.
    Recording {
        to: Destination,
        since: Instant,
        latched: bool,
    },
    /// Stopped, its last words on their way. `covered` when a dialog over the chat stopped it.
    Finishing { to: Destination, covered: bool },
}

/// A recording whose last words came.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Finished {
    pub to: Destination,
    /// A dialog over the chat stopped it: the words land as under the dialog, even once it
    /// closed.
    pub covered: bool,
}

/// The field a dictation starts in: the talk key's focus, or the mic the user clicked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Field {
    #[default]
    Message,
    /// The comment field of a quote.
    Comment,
    /// The "Other" field of question `asked` on the card of the question `item`.
    Answer { item: ItemId, asked: usize },
    /// A page's prompt: the new agent page's first message, or a task's prompt.
    Prompt(PromptField),
}

/// Where a dictation's text goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Destination {
    Message {
        agent: AgentId,
    },
    /// The comment field, while the opening the dictation started in stays open.
    Comment {
        agent: AgentId,
        opening: Opening,
    },
    /// The "Other" field of question `asked` on the card of the question `item`, while it waits.
    Answer {
        agent: AgentId,
        item: ItemId,
        asked: usize,
    },
    /// A page's prompt, while its page stays open.
    Prompt(PromptField),
}

impl Destination {
    pub fn field(self) -> Field {
        match self {
            Self::Message { .. } => Field::Message,
            Self::Comment { .. } => Field::Comment,
            Self::Answer { item, asked, .. } => Field::Answer { item, asked },
            Self::Prompt(prompt) => Field::Prompt(prompt),
        }
    }

    /// The agent the text is for. A page's prompt is for no agent yet.
    pub fn agent(self) -> Option<AgentId> {
        match self {
            Self::Message { agent } | Self::Comment { agent, .. } | Self::Answer { agent, .. } => {
                Some(agent)
            }
            Self::Prompt(_) => None,
        }
    }
}

/// What became of the field a dictation writes into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldState {
    Open,
    /// A dialog covers the chat the field is in: the recording stops, and its text still goes in
    /// the field, never sent.
    Covered,
    /// The comment closed or gave way, the question no longer waits, or a page's prompt is out of
    /// sight (the new agent page shows its other tab, or another tab took the page's place): the
    /// recording stops, and its text goes where [`landing`] says.
    Closed,
    /// The agent is gone, or the prompt's page closed: the text has nowhere to go.
    Gone,
}

/// How the final text goes in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Landing {
    /// At the caret of the message, on screen.
    MessageCaret,
    /// At the end of the agent's message, which waits there to be sent.
    MessageEnd(AgentId),
    /// At the end of the agent's message, which then goes.
    MessageEndAndSend(AgentId),
    /// At the caret of the comment field, on screen.
    CommentCaret,
    /// At the end of the comment, whose field is open for an agent not on screen.
    CommentEnd,
    /// At the caret of the "Other" field, on screen.
    AnswerCaret {
        agent: AgentId,
        item: ItemId,
        asked: usize,
    },
    /// At the end of the "Other" text, whose card waits for an agent not on screen.
    AnswerEnd {
        agent: AgentId,
        item: ItemId,
        asked: usize,
    },
    /// At the caret of a page's prompt.
    PromptCaret(PromptField),
    /// At the end of a page's prompt, which is out of sight.
    PromptEnd(PromptField),
}

/// The text of the recording so far.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LiveWords {
    /// Before the last pause: it no longer changes.
    pub said: String,
    /// Since the last pause: it may still change.
    pub hearing: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ModelStatus {
    #[default]
    Missing,
    Downloading {
        done: u64,
        total: u64,
        from: DownloadFrom,
    },
    Ready,
}

/// What the row of a language in Settings shows of its model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelRowState {
    pub status: ModelStatus,
    /// Why the last download of the model failed.
    pub failed: Option<String>,
}

/// Where the user started the model's download.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadFrom {
    /// The card above the mic, which then stays open to say that the model is ready.
    Card,
    Settings,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceCard {
    /// The model to download, or its download.
    Model,
    /// Why the last dictation or download failed.
    Failed(String),
    /// The dictation records from the system default, `using`, since the microphone chosen is
    /// missing.
    Fallback {
        chosen: String,
        using: Option<String>,
        missing: MicMissing,
    },
    /// The model chosen needs a GPU, and none can run it.
    NeedsGpu(GpuMissing),
    /// No speech hints were found for the agent dictated into: the card offers to have it write
    /// them in `file`.
    OfferHints { agent: AgentId, file: PathBuf },
}

impl VoiceCard {
    /// Whether the card shows above the mic of `agent`'s message, or of the new agent page's
    /// first message for `None`. The offer of speech hints shows only above its own agent's.
    pub fn shows_above(&self, agent: Option<AgentId>) -> bool {
        match self {
            Self::OfferHints { agent: offered, .. } => agent == Some(*offered),
            Self::Model | Self::Failed(_) | Self::Fallback { .. } | Self::NeedsGpu(_) => true,
        }
    }
}

/// What the voice worker has to do after a change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerOrder {
    Start,
    Stop,
    Cancel,
    Nothing,
}

/// The agent a dictation can start for: the selected one, unless it exited, since its message
/// field is then off.
pub fn dictation_target(state: &AppState) -> Option<AgentId> {
    state
        .selected()
        .filter(|entry| entry.summary.status != AgentStatus::Exited)
        .map(AgentEntry::id)
}

/// Where a dictation started in `field` writes: a page's prompt on screen, or else for
/// the agent [`dictation_target`] gives, the comment field open for it, the "Other" field of its
/// waiting question, or its message.
pub fn target(field: Field, state: &AppState, drafts: &Drafts) -> Option<Destination> {
    if let Field::Prompt(prompt) = field
        && prompt_shown(state, prompt)
    {
        return Some(Destination::Prompt(prompt));
    }
    let agent = dictation_target(state)?;
    let to = match (field, &drafts.quote_editor) {
        (Field::Comment, Some(editor)) if editor.agent == agent => Destination::Comment {
            agent,
            opening: editor.opening,
        },
        (Field::Answer { item, asked }, _) if answer_waits(state, agent, item, asked) => {
            Destination::Answer { agent, item, asked }
        }
        (Field::Message | Field::Comment | Field::Answer { .. } | Field::Prompt(_), _) => {
            Destination::Message { agent }
        }
    };
    Some(to)
}

/// Whether the page of `prompt` shows it: its tab shows in its dock, and the new agent page is on
/// "Start in a folder".
pub fn prompt_shown(state: &AppState, prompt: PromptField) -> bool {
    let start = match prompt {
        PromptField::NewAgent => state
            .ui
            .pages
            .new_agent()
            .is_some_and(|form| form.tab == NewAgentTab::Start),
        PromptField::Task(_) => prompt.is_open(state),
    };
    let page = prompt.page();
    let shows = state
        .ui
        .pages
        .dock_of(&page)
        .is_some_and(|dock| pages::shown_page(state, dock) == Some(page));
    start && shows
}

/// Whether question `asked` of the agent's question `item` waits for its answer.
fn answer_waits(state: &AppState, agent: AgentId, item: ItemId, asked: usize) -> bool {
    state
        .agents
        .get(&agent)
        .and_then(|entry| actions::waiting_question(entry, item))
        .and_then(|question| question.questions.get(asked))
        .is_some_and(|asked| cards::text_field(asked).is_some())
}

/// What became of the field `to` names.
///
/// `covered` says that a dialog of the desktop's own covers the window, as a shared one would.
pub fn field_state(
    to: Destination,
    state: &AppState,
    drafts: &Drafts,
    covered: bool,
) -> FieldState {
    let open = match to {
        Destination::Prompt(prompt) => {
            return if prompt_shown(state, prompt) {
                FieldState::Open
            } else if prompt.is_open(state) {
                FieldState::Closed
            } else {
                FieldState::Gone
            };
        }
        Destination::Message { agent }
        | Destination::Comment { agent, .. }
        | Destination::Answer { agent, .. }
            if !state.agents.contains_key(&agent) =>
        {
            return FieldState::Gone;
        }
        Destination::Message { .. } => true,
        Destination::Comment { agent, opening } => comment_open(drafts, agent, opening),
        Destination::Answer { agent, item, asked } => answer_waits(state, agent, item, asked),
    };
    match (open, state.ui.dialog.is_some() || covered) {
        (false, _) => FieldState::Closed,
        (true, true) => FieldState::Covered,
        (true, false) => FieldState::Open,
    }
}

/// How the final text of `finished` goes in: at the caret of its field when the field shows, else
/// at the end of its text. A comment or an answer takes the text only while its field is open,
/// and never sends anything: once closed, it leaves the text at the end of the message. A message
/// under a dialog, or whose recording a dialog stopped, sends nothing either. The new agent
/// page's first message keeps the text while the page shows its other tab or "Profiles". A
/// field gone with its agent or its page takes nothing: the text can come in before the cancel.
pub fn landing(
    finished: Finished,
    after: AfterDictation,
    state: &AppState,
    drafts: &Drafts,
    covered: bool,
) -> Option<Landing> {
    let to = finished.to;
    let field = field_state(to, state, drafts, covered);
    let open = match field {
        FieldState::Open | FieldState::Covered => true,
        FieldState::Closed => false,
        FieldState::Gone => return None,
    };
    let covered = finished.covered || field == FieldState::Covered;
    let shown = to
        .agent()
        .is_some_and(|agent| state.ui.selected == Some(agent));
    let landing = match to {
        Destination::Message { agent } => match after {
            AfterDictation::InsertAndSend if !covered => Landing::MessageEndAndSend(agent),
            AfterDictation::Insert | AfterDictation::InsertAndSend if shown => {
                Landing::MessageCaret
            }
            AfterDictation::Insert | AfterDictation::InsertAndSend => Landing::MessageEnd(agent),
        },
        Destination::Comment { agent, .. } => match (open, shown) {
            (true, true) => Landing::CommentCaret,
            (true, false) => Landing::CommentEnd,
            (false, _) => Landing::MessageEnd(agent),
        },
        Destination::Answer { agent, item, asked } => match (open, shown) {
            (true, true) => Landing::AnswerCaret { agent, item, asked },
            (true, false) => Landing::AnswerEnd { agent, item, asked },
            (false, _) => Landing::MessageEnd(agent),
        },
        Destination::Prompt(prompt) if open => Landing::PromptCaret(prompt),
        Destination::Prompt(prompt) => Landing::PromptEnd(prompt),
    };
    Some(landing)
}

/// Whether the comment field's `opening` is still open for `agent`.
fn comment_open(drafts: &Drafts, agent: AgentId, opening: Opening) -> bool {
    drafts
        .quote_editor
        .as_ref()
        .is_some_and(|editor| editor.agent == agent && editor.opening == opening)
}

impl VoiceState {
    /// This build has dictation, and this computer can run it.
    pub fn available(&self) -> bool {
        self.dictation == Dictation::Available
    }

    /// The app's update put its files in place: dictation turns off until the restart, unless it
    /// was off for another reason. A recording that runs goes on: the mic and the talk key would
    /// go with dictation, so it turns off once the recording ended. Returns whether it turned off.
    pub fn update_placed(&mut self) -> bool {
        let loaded_or_missing = matches!(
            self.dictation,
            Dictation::Available | Dictation::Unavailable(Unavailable::LibraryMissing(_))
        );
        if !loaded_or_missing || self.phase != VoicePhase::Idle {
            return false;
        }
        self.dictation = Dictation::Unavailable(Unavailable::Updated);
        true
    }

    /// The talk key went down. `target` is where a recording would write, as [`target`] gives:
    /// without one, the key only stops a recording.
    pub fn press(&mut self, target: Option<Destination>, now: Instant) -> WorkerOrder {
        match (self.phase, target) {
            (VoicePhase::Idle, Some(target)) => self.start(target, now, /* latched */ false),
            (VoicePhase::Recording { latched: true, .. }, _) => self.finish(),
            (VoicePhase::Idle, None)
            | (VoicePhase::Recording { latched: false, .. } | VoicePhase::Finishing { .. }, _) => {
                WorkerOrder::Nothing
            }
        }
    }

    /// The window lost the focus with the talk key down, whose release then never comes: a
    /// recording the key holds stops, however short. A tapped one goes on.
    pub fn blur(&mut self) -> WorkerOrder {
        match self.phase {
            VoicePhase::Recording { latched: false, .. } => self.finish(),
            VoicePhase::Idle
            | VoicePhase::Recording { latched: true, .. }
            | VoicePhase::Finishing { .. } => WorkerOrder::Nothing,
        }
    }

    /// The talk key came up: it stops a recording it held, unless it was only tapped.
    pub fn release(&mut self, now: Instant) -> WorkerOrder {
        match self.phase {
            VoicePhase::Recording {
                to,
                since,
                latched: false,
            } => {
                if now.saturating_duration_since(since) < TAP {
                    self.phase = VoicePhase::Recording {
                        to,
                        since,
                        latched: true,
                    };
                    WorkerOrder::Nothing
                } else {
                    self.finish()
                }
            }
            VoicePhase::Idle | VoicePhase::Recording { .. } | VoicePhase::Finishing { .. } => {
                WorkerOrder::Nothing
            }
        }
    }

    /// A click on the mic button: it starts a recording that runs until the next click. `target`
    /// is as for [`Self::press`].
    pub fn click(&mut self, target: Option<Destination>, now: Instant) -> WorkerOrder {
        match (self.phase, target) {
            (VoicePhase::Idle, Some(target)) => self.start(target, now, /* latched */ true),
            (VoicePhase::Recording { .. }, _) => self.finish(),
            (VoicePhase::Idle, None) | (VoicePhase::Finishing { .. }, _) => WorkerOrder::Nothing,
        }
    }

    /// Enter: it stops the recording as the talk key's second tap does, whether tapped or held.
    /// The next Enter sends the message, adds the quote, answers or starts the agent.
    pub fn stop(&mut self) -> WorkerOrder {
        match self.phase {
            VoicePhase::Recording { .. } => self.finish(),
            VoicePhase::Idle | VoicePhase::Finishing { .. } => WorkerOrder::Nothing,
        }
    }

    /// The agents, the drafts or the dialog changed. A recording into a field that closed, gave
    /// way to another, or that a dialog covers, stops as Enter stops it. A dictation into an
    /// agent that is gone, closed or removed by its daemon, or into the new agent page once it
    /// closed, stops and drops its text, which has nowhere to go.
    pub fn fields_changed(
        &mut self,
        state: &AppState,
        drafts: &Drafts,
        covered: bool,
    ) -> WorkerOrder {
        let Some(to) = self.writing() else {
            return WorkerOrder::Nothing;
        };
        match field_state(to, state, drafts, covered) {
            FieldState::Open => WorkerOrder::Nothing,
            FieldState::Covered => match self.phase {
                VoicePhase::Recording { to, .. } => {
                    self.phase = VoicePhase::Finishing { to, covered: true };
                    WorkerOrder::Stop
                }
                VoicePhase::Idle | VoicePhase::Finishing { .. } => WorkerOrder::Nothing,
            },
            FieldState::Closed => self.stop(),
            FieldState::Gone => self.cancel(),
        }
    }

    /// Esc: the recording and its text go.
    pub fn cancel(&mut self) -> WorkerOrder {
        if self.phase == VoicePhase::Idle {
            return WorkerOrder::Nothing;
        }
        self.phase = VoicePhase::Idle;
        self.live = LiveWords::default();
        self.preparing = None;
        WorkerOrder::Cancel
    }

    /// The worker's final text came: where it goes.
    pub fn done(&mut self) -> Option<Finished> {
        let finished = match self.phase {
            VoicePhase::Recording { to, .. } => Some(Finished { to, covered: false }),
            VoicePhase::Finishing { to, covered } => Some(Finished { to, covered }),
            VoicePhase::Idle => None,
        };
        self.phase = VoicePhase::Idle;
        self.live = LiveWords::default();
        self.preparing = None;
        finished
    }

    /// The microphone chosen is missing, and the dictation goes on with the system default: the
    /// card says so, and stays after the dictation until closed.
    pub fn fell_back(&mut self, chosen: String, using: Option<String>, missing: MicMissing) {
        self.card = Some(VoiceCard::Fallback {
            chosen,
            using,
            missing,
        });
    }

    pub fn failed(&mut self, why: String) {
        self.phase = VoicePhase::Idle;
        self.live = LiveWords::default();
        self.preparing = None;
        self.card = Some(VoiceCard::Failed(why));
    }

    /// The model's download starts, and the card shows its progress.
    pub fn download_started(&mut self, from: DownloadFrom, total: u64) {
        self.model = ModelStatus::Downloading {
            done: 0,
            total,
            from,
        };
        self.download_failed = None;
        self.card = Some(VoiceCard::Model);
    }

    pub fn download_progress(&mut self, bytes: u64) {
        if let ModelStatus::Downloading { done, .. } = &mut self.model {
            *done = bytes;
        }
    }

    /// The download ended. Started from the card, the card stays to say that the model is
    /// ready, unless the user hid it. Started from Settings, it closes.
    pub fn download_ended(&mut self, result: Result<(), String>) {
        let from = match self.model {
            ModelStatus::Downloading { from, .. } => Some(from),
            ModelStatus::Missing | ModelStatus::Ready => None,
        };
        match result {
            Ok(()) => {
                self.model = ModelStatus::Ready;
                if from != Some(DownloadFrom::Card) {
                    self.card = None;
                }
            }
            Err(why) => {
                self.model = ModelStatus::Missing;
                self.download_failed = Some(why.clone());
                self.card = Some(VoiceCard::Failed(why));
            }
        }
    }

    /// A dictation into `agent` ended, and no speech hints were found from its `folder` up: the
    /// card offers to have the agent write them in `file`, once per folder until the app
    /// restarts. It does not replace another card.
    pub fn offer_hints(&mut self, agent: AgentId, folder: PathBuf, file: PathBuf) {
        if self.card.is_some() || self.hints_offered.contains(&folder) {
            return;
        }
        self.hints_offered.push(folder);
        self.card = Some(VoiceCard::OfferHints { agent, file });
    }

    /// A press or a click that would start a recording, while the model chosen needs a GPU and
    /// none can run it: the card says why, and nothing records. Returns whether it refused.
    pub fn refuse_without_gpu(&mut self, target: Option<Destination>, missing: GpuMissing) -> bool {
        if !self.available() || self.phase != VoicePhase::Idle || target.is_none() {
            return false;
        }
        self.card_above = target;
        self.card = Some(VoiceCard::NeedsGpu(missing));
        true
    }

    /// Why `model`, which runs only on a GPU, cannot run on `processor`, as Settings' "Runs on"
    /// shows it. `None` while a GPU may run it.
    pub fn gpu_missing(
        &self,
        model: DictationModel,
        processor: SpeechProcessor,
    ) -> Option<GpuMissing> {
        match processor {
            SpeechProcessor::Cpu => Some(GpuMissing::Off),
            SpeechProcessor::Gpu => self.runs_on(model, processor).and_then(GpuMissing::of),
        }
    }

    /// The model changed in Settings: the download that failed was another model's.
    pub fn model_changed(&mut self) {
        self.download_failed = None;
    }

    /// The row of `model`, which is the one chosen or not. Only the model chosen downloads, so
    /// only its row says why a download failed.
    pub fn model_row(&self, model: DictationModel, chosen: bool) -> ModelRowState {
        if chosen {
            return ModelRowState {
                status: self.model,
                failed: self.download_failed.clone(),
            };
        }
        let status = if self.others_on_disk.contains(&model) {
            ModelStatus::Ready
        } else {
            ModelStatus::Missing
        };
        ModelRowState {
            status,
            failed: None,
        }
    }

    /// Where `model` runs on `processor`: where it ran when it last loaded for them, or else
    /// where the Voice tab expects it to. A load knows more, such as a GPU that failed.
    pub fn runs_on(&self, model: DictationModel, processor: SpeechProcessor) -> Option<&RunsOn> {
        match &self.loaded_on {
            Some(known) if known.model == model && known.processor == processor => Some(&known.on),
            _ => self
                .expected_on
                .as_ref()
                .filter(|expected| expected.processor == processor)
                .map(|expected| &expected.on),
        }
    }

    /// A step of the GPU's warm-up ended: the strip shows how far it is, until it is over.
    pub fn prepared(&mut self, done: usize, of: usize) {
        self.preparing =
            (done < of && self.phase != VoicePhase::Idle).then_some(WarmUp { done, of });
    }

    /// The worker heard words: the warm-up is over, if there was one.
    pub fn heard(&mut self, live: LiveWords) {
        self.live = live;
        self.preparing = None;
    }

    /// The agent the text is for, while a recording runs or finishes.
    pub fn dictating(&self) -> Option<AgentId> {
        self.writing().and_then(Destination::agent)
    }

    /// Whether the dictation that runs or finishes writes into the comment field's `opening`.
    pub fn writes_comment(&self, opening: Opening) -> bool {
        matches!(
            self.writing(),
            Some(Destination::Comment { opening: into, .. }) if into == opening
        )
    }

    /// The page's prompt whose mic shows the card: the one the last dictation started in, while it
    /// shows. Otherwise the composer's mic shows it, so that one card shows at a time.
    pub fn card_prompt(&self, state: &AppState) -> Option<PromptField> {
        match self.card_above {
            Some(Destination::Prompt(field)) if prompt_shown(state, field) => Some(field),
            Some(_) | None => None,
        }
    }

    /// Where the dictation that runs or finishes writes.
    pub fn writing(&self) -> Option<Destination> {
        match self.phase {
            VoicePhase::Recording { to, .. } | VoicePhase::Finishing { to, .. } => Some(to),
            VoicePhase::Idle => None,
        }
    }

    /// Without the model, the card offers its download instead.
    fn start(&mut self, to: Destination, now: Instant, latched: bool) -> WorkerOrder {
        if !self.available() {
            return WorkerOrder::Nothing;
        }
        self.card_above = Some(to);
        if self.model != ModelStatus::Ready {
            self.card = Some(VoiceCard::Model);
            return WorkerOrder::Nothing;
        }
        self.card = None;
        self.live = LiveWords::default();
        self.preparing = None;
        self.listening = false;
        self.phase = VoicePhase::Recording {
            to,
            since: now,
            latched,
        };
        WorkerOrder::Start
    }

    fn finish(&mut self) -> WorkerOrder {
        let Some(to) = self.writing() else {
            return WorkerOrder::Nothing;
        };
        self.phase = VoicePhase::Finishing { to, covered: false };
        WorkerOrder::Stop
    }
}

#[cfg(test)]
mod tests {
    use cockpit_app::state::pages::{Page, PageKey};
    use cockpit_app::state::{Dialog, NewAgentForm, state_with, summary};
    use cockpit_protocol::{
        AnswerState, AskedQuestion, Decline, FreeText, ItemBody, PendingId, Question,
        QuestionOption, Requirement, Selection, TranscriptItem,
    };

    use super::*;
    use crate::local;

    fn ready() -> VoiceState {
        VoiceState {
            dictation: Dictation::Available,
            model: ModelStatus::Ready,
            ..VoiceState::default()
        }
    }

    fn agent() -> AgentId {
        AgentId::new(3)
    }

    fn into_message() -> Option<Destination> {
        Some(Destination::Message { agent: agent() })
    }

    /// A recording into `to` that no dialog stopped.
    fn finished(to: Destination) -> Finished {
        Finished { to, covered: false }
    }

    /// The app with agent 3 on screen, and its question 9 waiting, with two questions in it.
    fn asking() -> (AppState, ItemId) {
        let mut state = state_with(vec![summary(3, AgentStatus::Working)]);
        state.ui.selected = Some(agent());
        let item = ItemId::new(9);
        let asked = |text: &str| AskedQuestion {
            header: String::new(),
            text: text.to_owned(),
            options: vec![QuestionOption {
                label: "Keep".to_owned(),
                description: String::new(),
            }],
            selection: Selection::Single,
            requirement: Requirement::Required,
            free_text: FreeText::Accepted,
            default_answer: None,
        };
        let question = Question {
            pending: PendingId::new("request-9".to_owned()),
            questions: vec![asked("The fixtures?"), asked("The snapshots?")],
            answer: AnswerState::Waiting,
            decline: Decline::Unavailable,
        };
        if let Some(entry) = state.agents.get_mut(&agent()) {
            entry.transcript.append(TranscriptItem {
                id: item,
                parent: None,
                body: ItemBody::Question(question),
            });
        }
        (state, item)
    }

    /// Answers the agent's question `item`, as the daemon's update does.
    fn answer(state: &mut AppState, item: ItemId) {
        let Some(entry) = state.agents.get_mut(&agent()) else {
            return;
        };
        let Some(mut changed) = entry.transcript.get(item).cloned() else {
            return;
        };
        if let ItemBody::Question(question) = &mut changed.body {
            question.answer = AnswerState::Cancelled;
        }
        entry.transcript.change(changed);
    }

    /// Opens the new agent page on its "Start in a folder" tab.
    fn new_agent_page(state: &mut AppState) {
        state.ui.pages.open(Page::NewAgent(NewAgentForm::default()));
    }

    /// Opens the comment field for `agent` on a passage, and returns its opening.
    fn open_comment(drafts: &mut Drafts, agent: AgentId) -> Opening {
        use cockpit_app::state::Utf16Offset;
        use cockpit_app::state::quotes::{self, Passage, QuoteAnchor, QuotePlace};

        let passage = Passage {
            anchor: QuotePlace::Chat(QuoteAnchor {
                item: ItemId::new(7),
                start: Utf16Offset::new(0),
                end: Utf16Offset::new(4),
            }),
            raw: "lexer".to_owned(),
            text: "lexer".to_owned(),
            code: false,
        };
        quotes::start(drafts, agent, passage);
        drafts.quote_editor.as_ref().unwrap().opening
    }

    /// Drafts with a comment field open for `agent`, at `opening`.
    fn comment_open(agent: AgentId) -> (Drafts, Opening) {
        let mut drafts = Drafts::default();
        let opening = open_comment(&mut drafts, agent);
        (drafts, opening)
    }

    /// The app with agents 3 and 4, and agent 3 on screen.
    fn two_agents() -> AppState {
        let mut state = state_with(vec![
            summary(3, AgentStatus::Idle),
            summary(4, AgentStatus::Idle),
        ]);
        state.ui.selected = Some(agent());
        state
    }

    #[test]
    fn a_dictation_started_in_the_comment_writes_into_that_opening() {
        let mut state = two_agents();
        let (drafts, opening) = comment_open(agent());
        let comment = Destination::Comment {
            agent: agent(),
            opening,
        };

        assert_eq!(target(Field::Comment, &state, &drafts), Some(comment));
        assert_eq!(target(Field::Message, &state, &drafts), into_message());
        // The comment field of another agent, or none, leaves the message.
        assert_eq!(
            target(Field::Comment, &state, &Drafts::default()),
            into_message()
        );
        state.ui.selected = Some(AgentId::new(4));
        assert_eq!(
            target(Field::Comment, &state, &drafts),
            Some(Destination::Message {
                agent: AgentId::new(4)
            })
        );

        let mut voice = ready();
        voice.click(Some(comment), Instant::now());
        assert_eq!(voice.writing(), Some(comment));
        assert!(voice.writes_comment(opening));
        voice.stop();
        assert_eq!(
            voice.phase,
            VoicePhase::Finishing {
                to: comment,
                covered: false
            }
        );
        assert_eq!(voice.done(), Some(finished(comment)));
    }

    #[test]
    fn a_comment_takes_the_text_only_while_its_opening_stays_open() {
        use cockpit_app::state::quotes;

        let mut state = two_agents();
        let (mut drafts, opening) = comment_open(agent());
        let into_comment = Destination::Comment {
            agent: agent(),
            opening,
        };

        assert_eq!(
            landing(
                finished(into_comment),
                AfterDictation::default(),
                &state,
                &drafts,
                false
            ),
            Some(Landing::CommentCaret)
        );
        state.ui.selected = Some(AgentId::new(4));
        assert_eq!(
            landing(
                finished(into_comment),
                AfterDictation::default(),
                &state,
                &drafts,
                false
            ),
            Some(Landing::CommentEnd)
        );
        state.ui.selected = Some(agent());
        // Another field opened: the text goes at the end of the message.
        let mut reopened = drafts.clone();
        open_comment(&mut reopened, agent());
        assert_eq!(
            landing(
                finished(into_comment),
                AfterDictation::default(),
                &state,
                &reopened,
                false
            ),
            Some(Landing::MessageEnd(agent()))
        );
        // The field closed.
        quotes::cancel(&mut drafts, Some(agent()));
        assert_eq!(
            landing(
                finished(into_comment),
                AfterDictation::default(),
                &state,
                &drafts,
                false
            ),
            Some(Landing::MessageEnd(agent()))
        );
    }

    #[test]
    fn a_recording_into_a_comment_stops_once_the_comment_closes_or_gives_way() {
        use cockpit_app::state::quotes::{self, QuoteId};
        use cockpit_protocol::PromptDelivery;

        let mut state = state_with(vec![summary(3, AgentStatus::Idle)]);
        let recording_into = |opening| {
            let mut voice = ready();
            let to = Destination::Comment {
                agent: agent(),
                opening,
            };
            voice.click(Some(to), Instant::now());
            voice
        };
        let first_quote = |drafts: &Drafts| -> Option<QuoteId> {
            drafts
                .draft(agent())
                .and_then(|draft| draft.quotes.first())
                .map(|quote| quote.id)
        };
        let mut stops = Vec::new();

        // While the comment stays open, the recording goes on.
        let (mut drafts, opening) = comment_open(agent());
        let mut voice = recording_into(opening);
        stops.push(voice.fields_changed(&state, &drafts, false) == WorkerOrder::Nothing);
        // Its ×.
        quotes::cancel(&mut drafts, Some(agent()));
        stops.push(voice.fields_changed(&state, &drafts, false) == WorkerOrder::Stop);
        stops.push(matches!(
            voice.phase,
            VoicePhase::Finishing {
                to: Destination::Comment { .. },
                ..
            }
        ));
        // Reply on another passage.
        let opening = open_comment(&mut drafts, agent());
        let mut voice = recording_into(opening);
        open_comment(&mut drafts, agent());
        stops.push(voice.fields_changed(&state, &drafts, false) == WorkerOrder::Stop);
        // Editing a quote.
        quotes::commit(&mut drafts, state.prefs.chat.comments);
        let quote = first_quote(&drafts);
        if let Some(quote) = quote {
            quotes::edit(&mut drafts, agent(), quote);
        }
        let mut voice = recording_into(drafts.quote_editor.as_ref().unwrap().opening);
        if let Some(quote) = quote {
            quotes::edit(&mut drafts, agent(), quote);
        }
        stops.push(voice.fields_changed(&state, &drafts, false) == WorkerOrder::Stop);
        // Removing the quote whose comment is open.
        let mut voice = recording_into(drafts.quote_editor.as_ref().unwrap().opening);
        if let Some(quote) = quote {
            quotes::remove(&mut drafts, agent(), quote);
        }
        stops.push(voice.fields_changed(&state, &drafts, false) == WorkerOrder::Stop);
        // Sending the message, which takes the open comment with it.
        let opening = open_comment(&mut drafts, agent());
        let mut voice = recording_into(opening);
        actions::send_prompt(
            &mut state,
            &mut drafts,
            agent(),
            None,
            PromptDelivery::Steer,
        );
        stops.push(voice.fields_changed(&state, &drafts, false) == WorkerOrder::Stop);
        // A recording into the message, or one already finishing, goes on as it is.
        let mut voice = ready();
        voice.click(into_message(), Instant::now());
        stops.push(voice.fields_changed(&state, &Drafts::default(), false) == WorkerOrder::Nothing);
        voice.stop();
        stops.push(voice.fields_changed(&state, &Drafts::default(), false) == WorkerOrder::Nothing);

        assert_eq!(stops, [true; 9]);
    }

    #[test]
    fn insert_and_send_never_sends_from_a_comment_or_an_answer() {
        let (mut state, item) = asking();
        let mut after = AfterDictation::InsertAndSend;
        let (drafts, opening) = comment_open(agent());
        let into_comment = Destination::Comment {
            agent: agent(),
            opening,
        };
        let into_answer = Destination::Answer {
            agent: agent(),
            item,
            asked: 0,
        };
        let into_message = Destination::Message { agent: agent() };

        assert_eq!(
            landing(finished(into_comment), after, &state, &drafts, false),
            Some(Landing::CommentCaret)
        );
        assert_eq!(
            landing(
                finished(into_comment),
                after,
                &state,
                &Drafts::default(),
                false
            ),
            Some(Landing::MessageEnd(agent()))
        );
        assert_eq!(
            landing(finished(into_answer), after, &state, &drafts, false),
            Some(Landing::AnswerCaret {
                agent: agent(),
                item,
                asked: 0
            })
        );
        assert_eq!(
            landing(finished(into_message), after, &state, &drafts, false),
            Some(Landing::MessageEndAndSend(agent()))
        );
        after = AfterDictation::Insert;
        assert_eq!(
            landing(finished(into_message), after, &state, &drafts, false),
            Some(Landing::MessageCaret)
        );
        state.ui.selected = None;
        assert_eq!(
            landing(finished(into_message), after, &state, &drafts, false),
            Some(Landing::MessageEnd(agent()))
        );
    }

    #[test]
    fn a_question_that_only_its_options_answer_takes_no_dictation() {
        let (mut state, item) = asking();
        let entry = state.agents.get_mut(&agent()).unwrap();
        let mut changed = entry.transcript.get(item).cloned().unwrap();
        let ItemBody::Question(question) = &mut changed.body else {
            panic!("a question card");
        };
        question.questions[0].free_text = FreeText::Refused;
        entry.transcript.change(changed);
        let into = |asked| target(Field::Answer { item, asked }, &state, &Drafts::default());

        assert_eq!(into(0), into_message());
        assert_eq!(
            into(1),
            Some(Destination::Answer {
                agent: agent(),
                item,
                asked: 1
            })
        );
    }

    #[test]
    fn a_dictation_started_in_an_answer_writes_into_it_while_the_question_waits() {
        let (mut state, item) = asking();
        let drafts = Drafts::default();
        let second = Destination::Answer {
            agent: agent(),
            item,
            asked: 1,
        };

        assert_eq!(
            target(Field::Answer { item, asked: 1 }, &state, &drafts),
            Some(second)
        );
        // A question the card does not ask, or a card that asks nothing, leaves the message.
        assert_eq!(
            target(Field::Answer { item, asked: 2 }, &state, &drafts),
            into_message()
        );
        assert_eq!(
            target(
                Field::Answer {
                    item: ItemId::new(8),
                    asked: 0
                },
                &state,
                &drafts
            ),
            into_message()
        );
        let mut voice = ready();
        voice.click(Some(second), Instant::now());
        assert_eq!(voice.dictating(), Some(agent()));
        assert_eq!(
            voice.fields_changed(&state, &drafts, false),
            WorkerOrder::Nothing
        );
        // Out of sight, the text goes at the end of the answer.
        state.ui.selected = None;
        assert_eq!(
            landing(
                finished(second),
                AfterDictation::default(),
                &state,
                &drafts,
                false
            ),
            Some(Landing::AnswerEnd {
                agent: agent(),
                item,
                asked: 1
            })
        );
        // Answered or withdrawn: the recording stops, and its text goes at the end of the
        // message.
        answer(&mut state, item);
        assert_eq!(
            voice.fields_changed(&state, &drafts, false),
            WorkerOrder::Stop
        );
        assert_eq!(
            voice.phase,
            VoicePhase::Finishing {
                to: second,
                covered: false
            }
        );
        assert_eq!(
            landing(
                finished(second),
                AfterDictation::default(),
                &state,
                &drafts,
                false
            ),
            Some(Landing::MessageEnd(agent()))
        );
        assert_eq!(
            target(Field::Answer { item, asked: 1 }, &state, &drafts),
            None,
            "no agent on screen"
        );
    }

    #[test]
    fn a_dictation_into_the_new_agent_page_needs_no_agent_and_ends_with_the_page() {
        let mut state = state_with(Vec::new());
        let drafts = Drafts::default();

        assert_eq!(
            target(Field::Prompt(PromptField::NewAgent), &state, &drafts),
            None
        );
        new_agent_page(&mut state);
        assert_eq!(
            target(Field::Prompt(PromptField::NewAgent), &state, &drafts),
            Some(Destination::Prompt(PromptField::NewAgent))
        );
        assert_eq!(
            landing(
                finished(Destination::Prompt(PromptField::NewAgent)),
                AfterDictation::default(),
                &state,
                &drafts,
                false
            ),
            Some(Landing::PromptCaret(PromptField::NewAgent))
        );
        let mut voice = ready();
        voice.click(
            Some(Destination::Prompt(PromptField::NewAgent)),
            Instant::now(),
        );
        assert_eq!(voice.dictating(), None);
        assert_eq!(
            voice.fields_changed(&state, &drafts, false),
            WorkerOrder::Nothing
        );
        // The other tab hides the first message: the recording stops, and the text goes at its
        // end.
        if let Some(form) = state.ui.pages.new_agent_mut() {
            form.tab = NewAgentTab::Resume;
        }
        assert_eq!(
            voice.fields_changed(&state, &drafts, false),
            WorkerOrder::Stop
        );
        assert_eq!(
            landing(
                finished(Destination::Prompt(PromptField::NewAgent)),
                AfterDictation::default(),
                &state,
                &drafts,
                false
            ),
            Some(Landing::PromptEnd(PromptField::NewAgent))
        );
        assert_eq!(
            target(Field::Prompt(PromptField::NewAgent), &state, &drafts),
            None
        );
        // The page closed: the next opening starts from an empty message, so the text goes.
        state.ui.pages.close(PageKey::NewAgent);
        assert_eq!(
            voice.fields_changed(&state, &drafts, false),
            WorkerOrder::Cancel
        );
        assert_eq!(voice.phase, VoicePhase::Idle);
    }

    /// A task page's prompt takes dictation while its tab shows. Another page shown in its place
    /// keeps the text at the prompt's end, and closing the page drops it.
    #[test]
    fn a_dictation_into_a_task_prompt_follows_its_tab() {
        use std::time::SystemTime;

        use cockpit_app::state::pages::TaskTab;
        use cockpit_app::state::{SettingsView, tasks};

        let mut state = state_with(Vec::new());
        let mut drafts = Drafts::default();
        let task = PromptField::Task(TaskTab::New);
        let lands = |state: &AppState, drafts: &Drafts| {
            landing(
                finished(Destination::Prompt(task)),
                AfterDictation::default(),
                state,
                drafts,
                false,
            )
        };

        tasks::open_new(&mut state, &mut drafts, SystemTime::UNIX_EPOCH);
        let on_screen = target(Field::Prompt(task), &state, &drafts);
        let at_caret = lands(&state, &drafts);
        state.ui.pages.open(Page::Settings(SettingsView::default()));
        let hidden = field_state(Destination::Prompt(task), &state, &drafts, false);
        let at_end = lands(&state, &drafts);
        state.ui.pages.close(PageKey::Task(TaskTab::New));

        assert_eq!(on_screen, Some(Destination::Prompt(task)));
        assert_eq!(at_caret, Some(Landing::PromptCaret(task)));
        assert_eq!(hidden, FieldState::Closed);
        assert_eq!(at_end, Some(Landing::PromptEnd(task)));
        assert_eq!(
            field_state(Destination::Prompt(task), &state, &drafts, false),
            FieldState::Gone
        );
    }

    /// One card at a time: above the mic of the page's prompt the last dictation started in,
    /// while that prompt shows, else above the composer's.
    #[test]
    fn the_card_shows_above_the_field_the_dictation_started_in() {
        use std::time::SystemTime;

        use cockpit_app::state::pages::TaskTab;
        use cockpit_app::state::tasks;

        let mut state = state_with(vec![summary(3, AgentStatus::Idle)]);
        state.ui.selected = Some(agent());
        let mut drafts = Drafts::default();
        new_agent_page(&mut state);
        tasks::open_new(&mut state, &mut drafts, SystemTime::UNIX_EPOCH);
        let task = PromptField::Task(TaskTab::New);
        let mut voice = VoiceState {
            dictation: Dictation::Available,
            ..VoiceState::default()
        };

        let before = voice.card_prompt(&state);
        voice.click(Some(Destination::Prompt(task)), Instant::now());
        let in_task = (voice.card.clone(), voice.card_prompt(&state));
        voice.click(into_message(), Instant::now());
        let in_message = voice.card_prompt(&state);
        voice.click(Some(Destination::Prompt(task)), Instant::now());
        pages::show(&mut state, PageKey::NewAgent);
        let task_hidden = voice.card_prompt(&state);

        assert_eq!(
            before, None,
            "the composer's mic shows a card no dictation placed"
        );
        assert_eq!(in_task, (Some(VoiceCard::Model), Some(task)));
        assert_eq!(in_message, None);
        assert_eq!(
            task_hidden, None,
            "the task page gave way to the new agent page"
        );
    }

    /// The card that says no GPU runs the model shows above the mic that was clicked.
    #[test]
    fn the_gpu_card_shows_above_the_page_prompt_it_refused() {
        let mut state = state_with(vec![summary(3, AgentStatus::Idle)]);
        state.ui.selected = Some(agent());
        new_agent_page(&mut state);
        let mut voice = ready();

        voice.refuse_without_gpu(
            Some(Destination::Prompt(PromptField::NewAgent)),
            GpuMissing::Off,
        );

        assert_eq!(voice.card_prompt(&state), Some(PromptField::NewAgent));
    }

    #[test]
    fn the_text_of_a_field_gone_goes_nowhere() {
        let (mut state, item) = asking();
        let (drafts, opening) = comment_open(agent());
        state.agents.remove(&agent());
        let gone = [
            Destination::Message { agent: agent() },
            Destination::Comment {
                agent: agent(),
                opening,
            },
            Destination::Answer {
                agent: agent(),
                item,
                asked: 0,
            },
            Destination::Prompt(PromptField::NewAgent),
        ];

        let landed = gone.map(|to| {
            landing(
                finished(to),
                AfterDictation::default(),
                &state,
                &drafts,
                false,
            )
        });

        assert_eq!(landed, [None; 4]);
    }

    #[test]
    fn a_dialog_over_the_chat_stops_a_dictation_whose_text_stays_in_its_field_unsent() {
        let (mut state, item) = asking();
        let after = AfterDictation::InsertAndSend;
        let (drafts, opening) = comment_open(agent());
        let into_message = Destination::Message { agent: agent() };
        let into_comment = Destination::Comment {
            agent: agent(),
            opening,
        };
        let into_answer = Destination::Answer {
            agent: agent(),
            item,
            asked: 0,
        };
        let mut stops = Vec::new();
        for to in [into_message, into_comment, into_answer] {
            state.ui.dialog = None;
            let mut voice = ready();
            voice.click(Some(to), Instant::now());
            stops.push(voice.fields_changed(&state, &drafts, false) == WorkerOrder::Nothing);
            state.ui.dialog = Some(Dialog::Switcher);
            stops.push(voice.fields_changed(&state, &drafts, false) == WorkerOrder::Stop);
        }

        assert_eq!(stops, [true; 6]);
        assert_eq!(
            [into_message, into_comment, into_answer].map(|to| landing(
                finished(to),
                after,
                &state,
                &drafts,
                false
            )),
            [
                Some(Landing::MessageCaret),
                Some(Landing::CommentCaret),
                Some(Landing::AnswerCaret {
                    agent: agent(),
                    item,
                    asked: 0
                }),
            ],
            "the text stays in its field, and the message is not sent"
        );
    }

    #[test]
    fn a_message_a_dialog_stopped_stays_unsent_when_the_dialog_closes_before_its_words() {
        let mut state = two_agents();
        let after = AfterDictation::InsertAndSend;
        let drafts = Drafts::default();
        let mut voice = ready();
        voice.click(into_message(), Instant::now());
        state.ui.dialog = Some(Dialog::Switcher);
        voice.fields_changed(&state, &drafts, false);

        state.ui.dialog = None;
        let landed = voice
            .done()
            .and_then(|done| landing(done, after, &state, &drafts, false));

        assert_eq!(landed, Some(Landing::MessageCaret));
    }

    #[test]
    fn profiles_opened_from_the_new_agent_page_stop_its_dictation_and_keep_the_text() {
        use cockpit_app::state::profiles;

        let mut state = state_with(Vec::new());
        let drafts = Drafts::default();
        new_agent_page(&mut state);
        let mut voice = ready();
        voice.click(
            Some(Destination::Prompt(PromptField::NewAgent)),
            Instant::now(),
        );

        profiles::open_profiles(&mut state, None);

        assert_eq!(
            voice.fields_changed(&state, &drafts, false),
            WorkerOrder::Stop
        );
        assert_eq!(
            landing(
                finished(Destination::Prompt(PromptField::NewAgent)),
                AfterDictation::default(),
                &state,
                &drafts,
                false
            ),
            Some(Landing::PromptEnd(PromptField::NewAgent))
        );
    }

    #[test]
    fn leaving_the_window_stops_a_held_recording_however_short() {
        let mut voice = ready();
        let now = Instant::now();
        voice.press(into_message(), now);

        assert_eq!(voice.blur(), WorkerOrder::Stop);
        assert_eq!(
            voice.phase,
            VoicePhase::Finishing {
                to: Destination::Message { agent: agent() },
                covered: false
            }
        );
        assert_eq!(voice.release(now), WorkerOrder::Nothing);
    }

    #[test]
    fn leaving_the_window_keeps_a_tapped_recording() {
        let mut voice = ready();
        let now = Instant::now();
        voice.press(into_message(), now);
        voice.release(now + Duration::from_millis(120));

        assert_eq!(voice.blur(), WorkerOrder::Nothing);
        assert!(matches!(
            voice.phase,
            VoicePhase::Recording { latched: true, .. }
        ));
    }

    #[test]
    fn enter_stops_a_tapped_or_held_recording_and_never_starts_one() {
        let mut voice = ready();
        let now = Instant::now();
        assert_eq!(voice.stop(), WorkerOrder::Nothing);
        assert_eq!(voice.phase, VoicePhase::Idle);

        voice.press(into_message(), now);
        voice.release(now + Duration::from_millis(120));
        assert_eq!(voice.stop(), WorkerOrder::Stop);
        assert!(matches!(voice.phase, VoicePhase::Finishing { .. }));
        assert_eq!(voice.stop(), WorkerOrder::Nothing);

        voice.done();
        voice.press(into_message(), now);
        assert_eq!(voice.stop(), WorkerOrder::Stop);
        assert_eq!(
            voice.release(now + Duration::from_secs(2)),
            WorkerOrder::Nothing
        );
    }

    #[test]
    fn an_exited_agent_takes_no_dictation() {
        let mut state = state_with(vec![
            summary(1, AgentStatus::Idle),
            summary(2, AgentStatus::Exited),
        ]);
        state.ui.selected = Some(AgentId::new(1));
        let running = target(Field::Message, &state, &Drafts::default());
        state.ui.selected = Some(AgentId::new(2));
        let exited = target(Field::Message, &state, &Drafts::default());
        let mut voice = ready();
        let now = Instant::now();

        assert_eq!(running.and_then(Destination::agent), Some(AgentId::new(1)));
        assert_eq!(exited, None);
        assert_eq!(voice.press(exited, now), WorkerOrder::Nothing);
        assert_eq!(voice.click(exited, now), WorkerOrder::Nothing);
        assert_eq!(voice.phase, VoicePhase::Idle);
        // A recording that runs still stops from there.
        voice.click(running, now);
        assert_eq!(voice.press(exited, now), WorkerOrder::Stop);
    }

    #[test]
    fn a_failed_download_says_why_in_settings_until_the_next_one() {
        let mut voice = VoiceState::default();
        voice.download_started(DownloadFrom::Settings, 10);
        voice.download_ended(Err("no network".to_owned()));
        let failed = (voice.model, voice.download_failed.clone());
        voice.download_started(DownloadFrom::Settings, 10);
        let again = voice.download_failed.clone();
        voice.download_ended(Ok(()));

        assert_eq!(
            failed,
            (ModelStatus::Missing, Some("no network".to_owned()))
        );
        assert_eq!(again, None);
        assert_eq!(
            (voice.model, voice.download_failed),
            (ModelStatus::Ready, None)
        );
    }

    #[test]
    fn only_the_chosen_models_row_says_why_its_download_failed() {
        let mut voice = VoiceState::default();
        voice.download_started(DownloadFrom::Settings, 10);
        voice.download_ended(Err("no network".to_owned()));

        assert_eq!(
            voice.model_row(DictationModel::ParakeetUnifiedEn, /* chosen */ true),
            ModelRowState {
                status: ModelStatus::Missing,
                failed: Some("no network".to_owned()),
            }
        );
        assert_eq!(
            voice.model_row(DictationModel::ParakeetUltra, /* chosen */ false),
            ModelRowState {
                status: ModelStatus::Missing,
                failed: None,
            }
        );
    }

    #[test]
    fn a_change_of_model_takes_the_failed_download_out_of_settings_but_not_the_card() {
        let mut voice = VoiceState::default();
        voice.download_started(DownloadFrom::Settings, 10);
        voice.download_ended(Err("no network".to_owned()));
        voice.model_changed();

        assert_eq!(
            voice.model_row(DictationModel::ParakeetUltra, /* chosen */ true),
            ModelRowState {
                status: ModelStatus::Missing,
                failed: None,
            }
        );
        assert_eq!(voice.card, Some(VoiceCard::Failed("no network".to_owned())));
    }

    #[test]
    fn a_download_from_the_card_leaves_it_open_to_say_the_model_is_ready() {
        let mut from_card = VoiceState::default();
        from_card.download_started(DownloadFrom::Card, 10);
        from_card.download_progress(4);
        let progress = from_card.model;
        from_card.download_ended(Ok(()));
        let mut hidden = VoiceState::default();
        hidden.download_started(DownloadFrom::Card, 10);
        hidden.card = None;
        hidden.download_ended(Ok(()));
        let mut from_settings = VoiceState::default();
        from_settings.download_started(DownloadFrom::Settings, 10);
        from_settings.download_ended(Ok(()));
        let mut failed = VoiceState::default();
        failed.download_started(DownloadFrom::Card, 10);
        failed.card = None;
        failed.download_ended(Err("no network".to_owned()));

        assert_eq!(
            progress,
            ModelStatus::Downloading {
                done: 4,
                total: 10,
                from: DownloadFrom::Card
            }
        );
        assert_eq!(
            (from_card.model, from_card.card),
            (ModelStatus::Ready, Some(VoiceCard::Model))
        );
        assert_eq!((hidden.model, hidden.card), (ModelStatus::Ready, None));
        assert_eq!(
            (from_settings.model, from_settings.card),
            (ModelStatus::Ready, None)
        );
        assert_eq!(
            (failed.model, failed.card),
            (
                ModelStatus::Missing,
                Some(VoiceCard::Failed("no network".to_owned()))
            )
        );
    }

    #[test]
    fn a_held_key_records_until_it_comes_up() {
        let mut voice = ready();
        let now = Instant::now();
        assert_eq!(voice.press(into_message(), now), WorkerOrder::Start);
        assert_eq!(
            voice.release(now + Duration::from_secs(2)),
            WorkerOrder::Stop
        );
        assert_eq!(
            voice.phase,
            VoicePhase::Finishing {
                to: Destination::Message { agent: agent() },
                covered: false
            }
        );
        assert_eq!(voice.done(), into_message().map(finished));
        assert_eq!(voice.phase, VoicePhase::Idle);
    }

    #[test]
    fn a_tapped_key_records_until_the_next_press() {
        let mut voice = ready();
        let now = Instant::now();
        assert_eq!(voice.press(into_message(), now), WorkerOrder::Start);
        assert_eq!(
            voice.release(now + Duration::from_millis(120)),
            WorkerOrder::Nothing
        );
        assert!(matches!(
            voice.phase,
            VoicePhase::Recording { latched: true, .. }
        ));
        assert_eq!(
            voice.press(into_message(), now + Duration::from_secs(5)),
            WorkerOrder::Stop
        );
        // The release of the press that stopped it changes nothing.
        assert_eq!(
            voice.release(now + Duration::from_secs(5)),
            WorkerOrder::Nothing
        );
    }

    #[test]
    fn the_mic_button_starts_and_stops() {
        let mut voice = ready();
        let now = Instant::now();
        assert_eq!(voice.click(into_message(), now), WorkerOrder::Start);
        assert_eq!(voice.click(into_message(), now), WorkerOrder::Stop);
        assert_eq!(voice.click(into_message(), now), WorkerOrder::Nothing);
    }

    #[test]
    fn a_computer_that_cannot_dictate_starts_no_recording() {
        let mut voice = VoiceState {
            dictation: Dictation::Unavailable(Unavailable::LibraryMissing(
                r"speech\transcribe.dll is missing beside the app".to_owned(),
            )),
            model: ModelStatus::Ready,
            ..VoiceState::default()
        };
        let now = Instant::now();
        assert_eq!(voice.press(into_message(), now), WorkerOrder::Nothing);
        assert_eq!(voice.click(into_message(), now), WorkerOrder::Nothing);
        assert_eq!(voice.phase, VoicePhase::Idle);
        assert_eq!(voice.card, None);
    }

    #[test]
    fn the_updates_files_turn_dictation_off_until_the_restart() {
        let mut voice = ready();

        assert!(voice.update_placed());

        assert_eq!(
            voice.dictation,
            Dictation::Unavailable(Unavailable::Updated)
        );
        assert_eq!(
            Unavailable::Updated.to_string(),
            "restart the app to use the updated speech library"
        );
        let now = Instant::now();
        assert_eq!(voice.press(into_message(), now), WorkerOrder::Nothing);
        assert_eq!(voice.click(into_message(), now), WorkerOrder::Nothing);
        assert_eq!(voice.phase, VoicePhase::Idle);
    }

    #[test]
    fn a_recording_goes_on_when_the_updates_files_land() {
        let mut voice = ready();
        let now = Instant::now();
        assert_eq!(voice.press(into_message(), now), WorkerOrder::Start);

        assert!(!voice.update_placed(), "it waits for the recording's end");
        assert!(voice.available());
        assert_eq!(
            voice.release(now + Duration::from_secs(2)),
            WorkerOrder::Stop
        );
        assert!(!voice.update_placed(), "its last words are on their way");
        assert_eq!(
            voice.done(),
            Some(finished(Destination::Message { agent: agent() }))
        );

        assert!(voice.update_placed());
        assert!(!voice.available());
    }

    #[test]
    fn only_a_loaded_or_missing_library_waits_for_the_restart() {
        let missing = Unavailable::LibraryMissing(r"speech\transcribe.dll is missing".to_owned());
        let damaged = Unavailable::Library(r"speech\ggml.dll is damaged".to_owned());
        let cases = [
            (Dictation::Available, true),
            (Dictation::Unavailable(missing), true),
            (Dictation::Unavailable(damaged), false),
            (Dictation::Unavailable(Unavailable::Processor), false),
            (Dictation::NotBuilt, false),
        ];

        for (dictation, turns_off) in cases {
            let mut voice = VoiceState {
                dictation: dictation.clone(),
                ..VoiceState::default()
            };
            assert_eq!(voice.update_placed(), turns_off, "{dictation:?}");
        }
    }

    #[test]
    fn without_the_model_the_card_offers_it() {
        let mut voice = VoiceState {
            dictation: Dictation::Available,
            ..VoiceState::default()
        };
        assert_eq!(
            voice.press(into_message(), Instant::now()),
            WorkerOrder::Nothing
        );
        assert_eq!(voice.card, Some(VoiceCard::Model));
        assert_eq!(voice.phase, VoicePhase::Idle);
    }

    #[test]
    fn without_dictation_nothing_starts() {
        let mut voice = VoiceState {
            model: ModelStatus::Ready,
            ..VoiceState::default()
        };
        assert_eq!(
            voice.click(into_message(), Instant::now()),
            WorkerOrder::Nothing
        );
        assert_eq!(voice.card, None);
    }

    #[test]
    fn esc_drops_the_recording_and_its_text() {
        let mut voice = ready();
        assert_eq!(voice.cancel(), WorkerOrder::Nothing);
        voice.press(into_message(), Instant::now());
        voice.live.said = "Run just check".to_owned();
        assert_eq!(voice.cancel(), WorkerOrder::Cancel);
        assert_eq!(voice.phase, VoicePhase::Idle);
        assert_eq!(voice.live, LiveWords::default());
    }

    #[test]
    fn a_failure_shows_on_the_card() {
        let mut voice = ready();
        voice.press(into_message(), Instant::now());
        voice.failed("this computer has no microphone".to_owned());
        assert_eq!(voice.phase, VoicePhase::Idle);
        assert_eq!(
            voice.card,
            Some(VoiceCard::Failed(
                "this computer has no microphone".to_owned()
            ))
        );
    }

    #[test]
    fn closing_the_agent_dictated_to_cancels_the_dictation() {
        let mut state = two_agents();
        let mut drafts = Drafts::default();
        let mut voice = ready();
        voice.press(into_message(), Instant::now());
        actions::close_agent(&mut state, &mut drafts, AgentId::new(4));
        let other_closed = voice.fields_changed(&state, &drafts, false);
        actions::close_agent(&mut state, &mut drafts, agent());
        let closed = voice.fields_changed(&state, &drafts, false);

        assert_eq!(other_closed, WorkerOrder::Nothing);
        assert_eq!(closed, WorkerOrder::Cancel);
        assert_eq!(voice.phase, VoicePhase::Idle);
        assert_eq!(
            voice.fields_changed(&state, &drafts, false),
            WorkerOrder::Nothing
        );
    }

    #[test]
    fn the_daemon_removing_the_agent_cancels_a_dictation_still_finishing() {
        use cockpit_app::state::{apply_update, state_with, summary};
        use cockpit_client::SessionUpdate;
        use cockpit_protocol::{Event, EventRecord, Seq};

        let mut state = state_with(vec![summary(3, AgentStatus::Idle)]);
        let (mut drafts, opening) = comment_open(agent());
        let mut voice = ready();
        let to = Destination::Comment {
            agent: agent(),
            opening,
        };
        voice.click(Some(to), Instant::now());
        voice.stop();
        let removed = EventRecord {
            seq: Seq::new(1),
            event: Event::AgentRemoved { agent: agent() },
        };
        apply_update(
            &mut state,
            &mut drafts,
            SessionUpdate::Event(removed),
            Instant::now(),
            local::THIS,
        );

        assert_eq!(
            voice.fields_changed(&state, &drafts, false),
            WorkerOrder::Cancel
        );
        assert_eq!(voice.phase, VoicePhase::Idle);
        assert_eq!(voice.done(), None);
    }

    #[test]
    fn a_fallback_shows_on_the_card_while_the_dictation_goes_on_and_after() {
        let mut voice = ready();
        voice.press(into_message(), Instant::now());
        voice.fell_back(
            "Headset".to_owned(),
            Some("Built-in microphone".to_owned()),
            MicMissing::MidWay,
        );
        let recording = voice.dictating();
        voice.release(Instant::now() + TAP);
        voice.done();

        let card = Some(VoiceCard::Fallback {
            chosen: "Headset".to_owned(),
            using: Some("Built-in microphone".to_owned()),
            missing: MicMissing::MidWay,
        });
        assert_eq!(recording, Some(agent()));
        assert_eq!(voice.card, card);
    }

    #[test]
    fn a_recording_listens_only_once_its_microphone_opens() {
        let mut voice = VoiceState {
            listening: true,
            ..ready()
        };

        voice.click(into_message(), Instant::now());

        assert!(
            !voice.listening,
            "the last recording's microphone is closed"
        );
    }

    #[test]
    fn the_strip_shows_the_warm_up_until_it_ends_or_words_come() {
        let mut voice = ready();
        voice.prepared(1, 7);
        assert_eq!(voice.preparing, None, "no recording waits for it");

        voice.click(into_message(), Instant::now());
        voice.prepared(1, 7);
        voice.prepared(3, 7);
        assert_eq!(voice.preparing, Some(WarmUp { done: 3, of: 7 }));
        voice.prepared(7, 7);
        assert_eq!(voice.preparing, None);

        voice.prepared(2, 7);
        voice.heard(LiveWords {
            said: String::new(),
            hearing: "Run the".to_owned(),
        });
        assert_eq!(voice.preparing, None);

        voice.prepared(2, 7);
        voice.cancel();
        assert_eq!(voice.preparing, None);
    }

    #[test]
    fn a_load_says_where_the_model_runs_over_what_the_tab_expected() {
        let failed = RunsOn::CpuInstead(CpuBecause::Failed {
            gpu: "Example GPU 7000".to_owned(),
            error: "out of device memory".to_owned(),
        });
        let mut voice = VoiceState {
            loaded_on: Some(RunsKnown {
                model: DictationModel::ParakeetUnifiedEn,
                processor: SpeechProcessor::Gpu,
                on: failed.clone(),
            }),
            expected_on: Some(RunsExpected {
                processor: SpeechProcessor::Gpu,
                on: RunsOn::Gpu("Example GPU 7000".to_owned()),
            }),
            ..ready()
        };

        let english = voice.runs_on(DictationModel::ParakeetUnifiedEn, SpeechProcessor::Gpu);
        let other = voice.runs_on(DictationModel::ParakeetUltra, SpeechProcessor::Gpu);
        assert_eq!(english, Some(&failed));
        assert_eq!(other, Some(&RunsOn::Gpu("Example GPU 7000".to_owned())));
        assert_eq!(
            voice.runs_on(DictationModel::ParakeetUnifiedEn, SpeechProcessor::Cpu),
            None,
            "the tab has not asked for the CPU yet"
        );

        voice.expected_on = Some(RunsExpected {
            processor: SpeechProcessor::Cpu,
            on: RunsOn::Cpu,
        });
        assert_eq!(
            voice.runs_on(DictationModel::ParakeetUnifiedEn, SpeechProcessor::Cpu),
            Some(&RunsOn::Cpu)
        );
    }

    #[test]
    fn the_card_offers_hints_once_per_folder_and_never_over_another_card() {
        let folder = PathBuf::from("/home/dev/calc-parser");
        let file = folder.join(".yetack").join("speech-hints.txt");
        let elsewhere = PathBuf::from("/home/dev/invoices");
        let mut voice = ready();

        voice.offer_hints(agent(), folder.clone(), file.clone());
        let offered = voice.card.take();
        voice.offer_hints(AgentId::new(3), folder.clone(), file.clone());
        let again = voice.card.take();
        voice.card = Some(VoiceCard::Failed("no network".to_owned()));
        voice.offer_hints(agent(), elsewhere.clone(), file.clone());
        let over_another = voice.card.take();
        voice.offer_hints(agent(), elsewhere, file.clone());

        assert_eq!(
            offered,
            Some(VoiceCard::OfferHints {
                agent: agent(),
                file: file.clone()
            })
        );
        assert_eq!(
            again, None,
            "an agent in the same folder gets no second offer"
        );
        assert_eq!(
            over_another,
            Some(VoiceCard::Failed("no network".to_owned()))
        );
        assert_eq!(
            voice.card,
            Some(VoiceCard::OfferHints {
                agent: agent(),
                file
            }),
            "a folder the busy card kept from its offer gets it at the next dictation"
        );
    }

    /// "Ask the agent" writes in the message of the agent the offer is for.
    #[test]
    fn the_offer_of_hints_shows_only_above_its_agents_message() {
        let offer = VoiceCard::OfferHints {
            agent: agent(),
            file: PathBuf::from("/home/dev/calc-parser/.yetack/speech-hints.txt"),
        };
        let other = Some(AgentId::new(4));

        assert!(offer.shows_above(Some(agent())));
        assert!(!offer.shows_above(other));
        assert!(
            !offer.shows_above(None),
            "the new agent page's first message"
        );
        assert!(VoiceCard::Model.shows_above(other));
        assert!(VoiceCard::Failed("no network".to_owned()).shows_above(None));
    }

    #[test]
    fn a_start_without_the_gpu_a_model_needs_shows_why_and_records_nothing() {
        let mut voice = ready();

        let refused = voice.refuse_without_gpu(into_message(), GpuMissing::Off);
        let card = voice.card.take();
        voice.click(into_message(), Instant::now());
        let while_recording = voice.refuse_without_gpu(into_message(), GpuMissing::Off);

        assert!(refused);
        assert_eq!(card, Some(VoiceCard::NeedsGpu(GpuMissing::Off)));
        assert!(!while_recording, "a recording that runs still stops");
        assert!(!VoiceState::default().refuse_without_gpu(into_message(), GpuMissing::Off));
    }

    #[test]
    fn the_card_says_why_no_gpu_runs_the_model() {
        let none = RunsOn::CpuInstead(CpuBecause::NoneFound);
        let gpu = RunsOn::Gpu("Example GPU 7000".to_owned());

        assert_eq!(
            GpuMissing::of(&none).map(|missing| missing.sentence()),
            Some(
                "No dedicated GPU was found on this computer. Choose a Parakeet model in Settings: they run on the CPU too."
                    .to_owned()
            )
        );
        assert_eq!(GpuMissing::of(&RunsOn::Cpu), Some(GpuMissing::Off));
        assert!(
            GpuMissing::Off
                .sentence()
                .starts_with("The GPU is off in Settings.")
        );
        assert_eq!(GpuMissing::of(&gpu), None);
    }

    /// Whisper kept loaded takes 1 GB of the GPU, so the tab's next look finds too little free.
    #[test]
    fn a_model_loaded_on_the_gpu_is_not_refused_for_the_memory_it_takes() {
        let gpu = RunsOn::Gpu("Example GPU 7000".to_owned());
        let short = RunsOn::CpuInstead(CpuBecause::LowMemory {
            gpu: "Example GPU 7000".to_owned(),
            free: 900_000_000,
            needs: 1_500_000_000,
        });
        let mut voice = VoiceState {
            expected_on: Some(RunsExpected {
                processor: SpeechProcessor::Gpu,
                on: short.clone(),
            }),
            ..ready()
        };

        let before_a_load = voice.gpu_missing(DictationModel::WhisperTurbo, SpeechProcessor::Gpu);
        voice.loaded_on = Some(RunsKnown {
            model: DictationModel::WhisperTurbo,
            processor: SpeechProcessor::Gpu,
            on: gpu,
        });

        assert_eq!(before_a_load, GpuMissing::of(&short));
        assert_eq!(
            voice.gpu_missing(DictationModel::WhisperTurbo, SpeechProcessor::Gpu),
            None
        );
        assert_eq!(
            voice.gpu_missing(DictationModel::WhisperTurbo, SpeechProcessor::Cpu),
            Some(GpuMissing::Off)
        );
    }

    #[test]
    fn a_failed_gpu_reads_as_a_sentence_before_the_card_goes_on() {
        let failed = RunsOn::CpuInstead(CpuBecause::Failed {
            gpu: "Example GPU 7000".to_owned(),
            error: "the speech model: out of device memory".to_owned(),
        });

        assert_eq!(
            GpuMissing::of(&failed).map(|missing| missing.sentence()),
            Some(
                "Example GPU 7000 failed: the speech model: out of device memory. Choose a Parakeet model in Settings: they run on the CPU too."
                    .to_owned()
            )
        );
    }

    /// The speech library did not start: the GPU is not known to be missing, and the worker's
    /// own error says why at the next dictation.
    #[test]
    fn an_unknown_place_is_no_missing_gpu() {
        let unknown =
            RunsOn::Unknown("The speech library found no CPU module to run on.".to_owned());

        assert_eq!(GpuMissing::of(&unknown), None);
    }
}
