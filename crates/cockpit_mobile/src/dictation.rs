//! Dictation into a field: the words the phone hears show in the field's place, and go into its
//! text once the listening ends. The field itself is left alone until then, so a cancel has
//! nothing to undo.

use std::time::Instant;

use cockpit_app::state::quotes::Opening;
use cockpit_app::state::{Utf16Offset, dictated_text};
use cockpit_protocol::{AgentId, PendingId};
use serde::{Deserialize, Serialize};

use crate::phone_state::{Picker, Screen};
use crate::speech::{FromSpeech, Lacks, Plan, SpeechLanguage, SpeechProblem, Support, ToSpeech};

/// What the user chose, which a file keeps.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DictationSettings {
    /// A tag such as `fr-FR`. `None`: the phone's language.
    pub language: Option<String>,
    /// The user agreed to the phone's speech service, which may send the voice away.
    #[serde(default)]
    pub service_allowed: bool,
}

/// A field that takes dictated words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Field {
    Message(AgentId),
    /// The comment on a quote.
    Comment(Opening),
    /// The "Other" answer to a question of a waiting card, by its place among the card's.
    Answer {
        agent: AgentId,
        pending: PendingId,
        asked: usize,
    },
    /// A new agent's first message.
    FirstMessage,
}

impl Field {
    /// The field's id in the page.
    pub fn id(&self) -> String {
        match self {
            Self::Message(agent) => format!("composer-{}", agent.get()),
            Self::Comment(opening) => format!("comment-{opening}"),
            Self::Answer { pending, asked, .. } => format!("answer-{}-{asked}", pending.as_str()),
            Self::FirstMessage => "first-message".to_owned(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// The phone does not listen yet.
    Starting,
    Listening {
        since: Instant,
    },
    /// The last words are on their way.
    Finishing,
}

/// A dictation under way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub id: u32,
    pub field: Field,
    /// The top screen as it started: on another one, nobody sees that the phone listens.
    screen: Option<Screen>,
    pub phase: Phase,
    /// The field's text on each side of its caret, once the page gave it.
    around: Option<(String, String)>,
    settled: String,
    /// The words that may still change.
    last: String,
    /// The name of the language the phone was told to listen for.
    language: Option<String>,
}

/// What shows in the field's place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spoken {
    /// The field's text before the caret, and the words that stay.
    pub sure: String,
    pub last: String,
    pub after: String,
}

/// Dictated words, for their field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Landed {
    pub field: Field,
    before: String,
    words: String,
    after: String,
}

impl Landed {
    /// `text`, which the field holds now, with the words in it, and the place after them: at the
    /// caret, or at the end when something else changed the text while the phone listened.
    pub fn in_text(&self, text: &str) -> (String, Utf16Offset) {
        let around = (self.before.as_str(), self.after.as_str());
        let is_same = text.strip_prefix(around.0) == Some(around.1);
        let (before, after) = if is_same { around } else { (text, "") };
        dictated_text::between(before, &self.words, after)
    }
}

impl Session {
    fn words(&self) -> String {
        let mut words = self.settled.clone();
        if !self.last.is_empty() {
            dictated_text::append(&mut words, &self.last);
        }
        words
    }

    /// `None` until the page gave the field's text.
    pub fn spoken(&self) -> Option<Spoken> {
        let (before, after) = self.around.as_ref()?;
        let mut sure = before.clone();
        if !self.settled.is_empty() {
            dictated_text::append(&mut sure, &self.settled);
        }
        let mut last = String::new();
        if !self.last.is_empty() {
            let mut heard = sure.clone();
            dictated_text::append(&mut heard, &self.last);
            last = heard.split_off(sure.len());
        }
        let has_words = !self.words().is_empty();
        let gap = has_words.then(|| dictated_text::gap_before(after));
        let after = format!("{}{after}", gap.unwrap_or_default());
        Some(Spoken { sure, last, after })
    }

    /// `None` when nothing was heard: the field stays as it is.
    fn landed(self) -> Option<Landed> {
        let words = self.words();
        if words.is_empty() {
            return None;
        }
        let (before, after) = self.around?;
        Some(Landed {
            field: self.field,
            before,
            words,
            after,
        })
    }
}

/// A question that waits before a dictation can start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    Download(SpeechLanguage),
    /// Whether the speech service may listen, then into which field.
    Service {
        lacks: Lacks,
        field: Field,
    },
}

/// What a step of the dictation asks of the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    Tell(ToSpeech),
    Land(Landed),
    Show(Picker),
    /// An error for the user.
    Report(String),
    /// The microphone is refused: Android's settings can allow it.
    ReportRefused,
    Inform(String),
    /// The settings changed.
    Save,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Dictation {
    /// The phone has a recognizer. The microphone shows only then.
    pub is_available: bool,
    pub settings: DictationSettings,
    pub session: Option<Session>,
    /// What the phone said last that it recognizes.
    pub support: Option<Support>,
    pub ask: Option<Ask>,
    /// The error note that says the microphone is refused.
    pub refused_note: Option<u32>,
    /// The number of the last session.
    sessions: u32,
}

impl Dictation {
    pub fn with_settings(settings: DictationSettings) -> Self {
        Self {
            settings,
            ..Self::default()
        }
    }

    pub fn session_of(&self, field: &Field) -> Option<&Session> {
        self.session
            .as_ref()
            .filter(|session| session.field == *field)
    }

    fn current(&mut self, id: u32) -> Option<&mut Session> {
        self.session.as_mut().filter(|session| session.id == id)
    }

    fn take(&mut self, id: u32) -> Option<Session> {
        self.session.take_if(|session| session.id == id)
    }

    /// Starts to dictate into `field`, which `screen` shows. The dictation under way ends first,
    /// and keeps its words.
    pub fn start(&mut self, field: Field, screen: Option<Screen>) -> Vec<Effect> {
        let mut effects = self.keep();
        self.sessions = self.sessions.wrapping_add(1);
        let begin = ToSpeech::Begin {
            session: self.sessions,
            id: field.id(),
            service: self.settings.service_allowed,
        };
        self.session = Some(Session {
            id: self.sessions,
            field,
            screen,
            phase: Phase::Starting,
            around: None,
            settled: String::new(),
            last: String::new(),
            language: None,
        });
        effects.push(Effect::Tell(begin));
        effects
    }

    /// The user is done talking: the last words still come. Before the phone listens, there are
    /// none.
    pub fn finish(&mut self) -> Vec<Effect> {
        let Some(session) = &mut self.session else {
            return Vec::new();
        };
        match session.phase {
            Phase::Starting => self.cancel(),
            Phase::Listening { .. } => {
                session.phase = Phase::Finishing;
                vec![Effect::Tell(ToSpeech::Stop)]
            }
            Phase::Finishing => Vec::new(),
        }
    }

    /// Ends the dictation at once, with the words heard so far.
    pub fn keep(&mut self) -> Vec<Effect> {
        let Some(session) = self.session.take() else {
            return Vec::new();
        };
        let landed = session.landed().map(Effect::Land);
        [Effect::Tell(ToSpeech::Cancel)]
            .into_iter()
            .chain(landed)
            .collect()
    }

    /// Ends the dictation at once, without its words.
    pub fn cancel(&mut self) -> Vec<Effect> {
        match self.session.take() {
            Some(_) => vec![Effect::Tell(ToSpeech::Cancel)],
            None => Vec::new(),
        }
    }

    /// Whether the field is out of sight, with `screen` on top.
    pub fn is_out_of_sight(&self, screen: Option<Screen>, covered: bool) -> bool {
        self.session
            .as_ref()
            .is_some_and(|session| covered || session.screen != screen)
    }

    /// Keeps the language picked from the menu, and offers to download one the phone lacks.
    pub fn pick_language(&mut self, tag: Option<String>) -> Vec<Effect> {
        self.settings.language = tag;
        let mut effects = vec![Effect::Save];
        let plan = self.support.as_ref().map(|support| {
            support.plan(
                self.settings.language.as_deref(),
                self.settings.service_allowed,
            )
        });
        if let Some(Plan::Download(language)) = plan {
            self.ask = Some(Ask::Download(language));
            effects.push(Effect::Show(Picker::DictationDownload));
        }
        effects
    }

    /// The user agrees to the speech service, or takes it back.
    pub fn allow_service(&mut self, allowed: bool) -> Vec<Effect> {
        self.settings.service_allowed = allowed;
        vec![Effect::Save]
    }

    /// Has Android download the language asked about.
    pub fn download(&mut self) -> Vec<Effect> {
        let Some(Ask::Download(language)) = &self.ask else {
            return Vec::new();
        };
        let effects = vec![
            Effect::Tell(ToSpeech::Download {
                language: language.tag.clone(),
            }),
            Effect::Inform(downloading(&language.name)),
        ];
        // It says that the language is missing.
        self.support = None;
        effects
    }

    /// Follows what the phone says at `now`. What it says of an earlier dictation is ignored.
    pub fn hear(&mut self, event: FromSpeech, now: Instant) -> Vec<Effect> {
        match event {
            FromSpeech::Available { recognizes } => {
                self.is_available = recognizes;
                Vec::new()
            }
            FromSpeech::Opened { session, text } => {
                match (self.current(session), text) {
                    (Some(current), Some(text)) => current.around = Some(text),
                    (Some(_), None) => return self.cancel(),
                    (None, _) => {}
                }
                Vec::new()
            }
            FromSpeech::Support(support) => {
                let effects = self.follow_plan(&support);
                self.support = Some(support);
                effects
            }
            FromSpeech::Ready { session } => {
                if let Some(current) = self.current(session)
                    && current.phase == Phase::Starting
                {
                    current.phase = Phase::Listening { since: now };
                }
                Vec::new()
            }
            FromSpeech::Words { session, text } => {
                if let Some(current) = self.current(session) {
                    current.last = text.trim().to_owned();
                }
                Vec::new()
            }
            FromSpeech::Settled { session, text } => {
                if let Some(current) = self.current(session) {
                    let text = text.trim();
                    if !text.is_empty() {
                        dictated_text::append(&mut current.settled, text);
                    }
                    current.last.clear();
                }
                Vec::new()
            }
            FromSpeech::Ended { session } => {
                let landed = self.take(session).and_then(Session::landed);
                landed.map(Effect::Land).into_iter().collect()
            }
            FromSpeech::Failed { session, problem } => match self.take(session) {
                Some(session) => failed(session, problem),
                None => Vec::new(),
            },
            FromSpeech::Downloaded { language } => {
                self.support = None;
                let service = self.settings.service_allowed;
                vec![
                    Effect::Inform(format!("{language} is on this phone: you can dictate.")),
                    // For a menu of languages that is open.
                    Effect::Tell(ToSpeech::Support { service }),
                ]
            }
            FromSpeech::DownloadFailed { language } => {
                vec![Effect::Report(format!(
                    "{language} speech could not be downloaded."
                ))]
            }
        }
    }

    /// Listens, or says what a dictation that starts lacks.
    fn follow_plan(&mut self, support: &Support) -> Vec<Effect> {
        let settings = &self.settings;
        let Some(session) = self
            .session
            .as_mut()
            .filter(|session| session.phase == Phase::Starting && session.language.is_none())
        else {
            return Vec::new();
        };
        let plan = support.plan(settings.language.as_deref(), settings.service_allowed);
        if let Plan::Listen { engine, language } = plan {
            session.language = Some(support.name_of(&language));
            let session = session.id;
            return vec![Effect::Tell(ToSpeech::Listen {
                session,
                engine,
                language,
            })];
        }
        let Some(session) = self.session.take() else {
            return Vec::new();
        };
        match plan {
            Plan::Download(language) => {
                self.ask = Some(Ask::Download(language));
                vec![Effect::Show(Picker::DictationDownload)]
            }
            Plan::Wait(language) => vec![Effect::Inform(downloading(&language.name))],
            Plan::AskForService { lacks } => {
                self.ask = Some(Ask::Service {
                    lacks,
                    field: session.field,
                });
                vec![Effect::Show(Picker::DictationService)]
            }
            Plan::Unavailable {
                lacks: Lacks::Language(name),
            } => vec![Effect::Report(cannot_recognize(&name))],
            Plan::Unavailable {
                lacks: Lacks::Speech,
            } => vec![Effect::Report(NO_RECOGNIZER.to_owned())],
            Plan::Listen { .. } => Vec::new(),
        }
    }
}

/// What the note beside the way to Android's settings says.
pub const REFUSED: &str = "Yetack may not use the microphone.";
const NO_RECOGNIZER: &str = "This phone cannot recognize speech.";

fn cannot_recognize(language: &str) -> String {
    format!("This phone cannot recognize {language}.")
}

fn downloading(language: &str) -> String {
    format!("Android downloads {language}. You can dictate once it is on this phone.")
}

/// The words heard before the problem stay.
fn failed(session: Session, problem: SpeechProblem) -> Vec<Effect> {
    let report = |text: &str| Effect::Report(text.to_owned());
    let said = match problem {
        SpeechProblem::Refused => Effect::ReportRefused,
        SpeechProblem::Network => report("The speech service cannot be reached."),
        SpeechProblem::Busy => report("Another app uses the speech recognizer. Try again."),
        SpeechProblem::Audio => report("The microphone gives no sound."),
        SpeechProblem::Language => match &session.language {
            Some(language) => Effect::Report(cannot_recognize(language)),
            None => report(NO_RECOGNIZER),
        },
        SpeechProblem::Other => report("The phone stopped recognizing speech."),
    };
    let landed = session.landed().map(Effect::Land);
    landed.into_iter().chain([said]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::speech::Engine;

    const FIELD: Field = Field::FirstMessage;
    const SCREEN: Option<Screen> = Some(Screen::NewAgent);

    fn french() -> SpeechLanguage {
        SpeechLanguage {
            tag: "fr-FR".to_owned(),
            name: "French".to_owned(),
            region: "France".to_owned(),
        }
    }

    /// A phone in French that recognizes it by itself.
    fn phone() -> Support {
        Support {
            phone_language: french(),
            on_device: true,
            service: true,
            is_listed: true,
            installed: vec![french()],
            ..Support::default()
        }
    }

    /// As `phone`, before it downloaded French.
    fn phone_without_french() -> Support {
        Support {
            installed: Vec::new(),
            downloadable: vec![french()],
            ..phone()
        }
    }

    fn hear(dictation: &mut Dictation, event: FromSpeech) -> Vec<Effect> {
        dictation.hear(event, Instant::now())
    }

    fn say(dictation: &mut Dictation, words: &str) {
        let (session, text) = (dictation.sessions, words.to_owned());
        assert_eq!(hear(dictation, FromSpeech::Words { session, text }), []);
    }

    fn settle(dictation: &mut Dictation, words: &str) {
        let (session, text) = (dictation.sessions, words.to_owned());
        assert_eq!(hear(dictation, FromSpeech::Settled { session, text }), []);
    }

    /// A dictation whose field holds `before`, the caret, then `after`.
    fn opened(before: &str, after: &str) -> Dictation {
        let mut dictation = Dictation::default();
        dictation.start(FIELD, SCREEN);
        let opened = FromSpeech::Opened {
            session: 1,
            text: Some((before.to_owned(), after.to_owned())),
        };
        assert_eq!(hear(&mut dictation, opened), []);
        dictation
    }

    fn listening(before: &str, after: &str) -> Dictation {
        let mut dictation = opened(before, after);
        hear(&mut dictation, FromSpeech::Support(phone()));
        hear(&mut dictation, FromSpeech::Ready { session: 1 });
        dictation
    }

    fn landed(before: &str, words: &str, after: &str) -> Effect {
        Effect::Land(Landed {
            field: FIELD,
            before: before.to_owned(),
            words: words.to_owned(),
            after: after.to_owned(),
        })
    }

    #[test]
    fn a_text_that_changed_meanwhile_stays_and_the_words_follow_it() {
        let Effect::Land(landed) = landed("Now", "run it", "twice") else {
            panic!("it lands");
        };
        let land = |text| {
            let (text, caret) = landed.in_text(text);
            (text, caret.get())
        };

        assert_eq!(land("Nowtwice"), ("Now run it twice".to_owned(), 10));
        assert_eq!(
            land("Run the tests."),
            ("Run the tests. run it".to_owned(), 21)
        );
        assert_eq!(land(""), ("run it".to_owned(), 6));
    }

    #[test]
    fn a_language_that_arrives_is_asked_about_again_for_an_open_menu() {
        let mut dictation = Dictation {
            support: Some(phone_without_french()),
            ..Dictation::default()
        };
        let arrived = FromSpeech::Downloaded {
            language: "French".to_owned(),
        };

        let effects = hear(&mut dictation, arrived);

        let ask = Effect::Tell(ToSpeech::Support { service: false });
        assert_eq!(effects.last(), Some(&ask));
        assert_eq!(dictation.support, None);
    }

    fn shown(dictation: &Dictation) -> [String; 3] {
        let session = dictation.session.as_ref().unwrap();
        let Spoken { sure, last, after } = session.spoken().unwrap();
        [sure, last, after]
    }

    #[test]
    fn a_dictation_asks_for_the_field_then_listens_in_the_phones_language() {
        let mut dictation = Dictation::default();

        let started = dictation.start(Field::Message(AgentId::new(2)), None);
        let supported = hear(&mut dictation, FromSpeech::Support(phone()));
        let again = hear(&mut dictation, FromSpeech::Support(phone()));

        assert_eq!(
            started,
            [Effect::Tell(ToSpeech::Begin {
                session: 1,
                id: "composer-2".to_owned(),
                service: false,
            })]
        );
        assert_eq!(
            supported,
            [Effect::Tell(ToSpeech::Listen {
                session: 1,
                engine: Engine::OnDevice,
                language: "fr-FR".to_owned(),
            })]
        );
        assert_eq!(again, [], "the menu asked");
    }

    #[test]
    fn the_words_land_at_the_caret_once_the_last_ones_came() {
        let mut dictation = listening("Now add a test", "please");

        settle(&mut dictation, "for old entries,");
        say(&mut dictation, "and run ");
        let heard = shown(&dictation);
        let finished = dictation.finish();
        let twice = dictation.finish();
        settle(&mut dictation, "and run it.");
        let ended = hear(&mut dictation, FromSpeech::Ended { session: 1 });

        assert_eq!(
            heard,
            ["Now add a test for old entries,", " and run", " please"]
        );
        assert_eq!(finished, [Effect::Tell(ToSpeech::Stop)]);
        assert_eq!(twice, []);
        assert_eq!(
            ended,
            [landed(
                "Now add a test",
                "for old entries, and run it.",
                "please"
            )]
        );
        assert_eq!(dictation.session, None);
    }

    #[test]
    fn a_cancel_and_a_dictation_without_words_leave_the_field_alone() {
        let mut dictation = listening("Now ", "");
        say(&mut dictation, "run it");
        assert_eq!(dictation.cancel(), [Effect::Tell(ToSpeech::Cancel)]);
        assert_eq!(dictation.session, None);

        let mut silent = listening("Now ", "");
        assert_eq!(hear(&mut silent, FromSpeech::Ended { session: 1 }), []);

        let mut starting = opened("Now ", "");
        assert_eq!(starting.finish(), [Effect::Tell(ToSpeech::Cancel)]);
    }

    #[test]
    fn a_dictation_out_of_sight_keeps_its_words() {
        let mut dictation = listening("", "");
        say(&mut dictation, "run it");

        assert!(!dictation.is_out_of_sight(SCREEN, /* covered */ false));
        assert!(dictation.is_out_of_sight(SCREEN, /* covered */ true));
        assert!(dictation.is_out_of_sight(None, /* covered */ false));
        assert_eq!(
            dictation.keep(),
            [Effect::Tell(ToSpeech::Cancel), landed("", "run it", "")]
        );
        assert!(!dictation.is_out_of_sight(None, /* covered */ true));
    }

    #[test]
    fn what_the_phone_says_of_an_earlier_dictation_is_ignored() {
        let mut dictation = listening("", "");
        dictation.start(FIELD, SCREEN);
        let late = FromSpeech::Words {
            session: 1,
            text: "old".to_owned(),
        };
        let failed = FromSpeech::Failed {
            session: 1,
            problem: SpeechProblem::Other,
        };

        assert_eq!(hear(&mut dictation, late), []);
        assert_eq!(hear(&mut dictation, failed), []);
        assert_eq!(hear(&mut dictation, FromSpeech::Ended { session: 1 }), []);
        let session = dictation.session.unwrap();
        assert_eq!((session.id, session.words().as_str()), (2, ""));
    }

    #[test]
    fn a_missing_language_is_offered_and_the_field_stays() {
        let mut dictation = opened("Now ", "");

        let asked = hear(&mut dictation, FromSpeech::Support(phone_without_french()));
        let downloads = dictation.download();

        assert_eq!(asked, [Effect::Show(Picker::DictationDownload)]);
        assert_eq!(dictation.session, None);
        assert_eq!(
            downloads.first(),
            Some(&Effect::Tell(ToSpeech::Download {
                language: "fr-FR".to_owned()
            }))
        );
        assert_eq!(dictation.support, None, "the menu asks the phone again");
    }

    #[test]
    fn a_missing_language_picked_from_the_menu_is_offered_at_once() {
        let mut dictation = Dictation {
            support: Some(phone_without_french()),
            ..Dictation::default()
        };

        let picked = dictation.pick_language(Some("fr-FR".to_owned()));

        assert_eq!(
            picked,
            [Effect::Save, Effect::Show(Picker::DictationDownload)]
        );
        assert_eq!(dictation.ask, Some(Ask::Download(french())));
        assert_eq!(dictation.settings.language.as_deref(), Some("fr-FR"));
    }

    #[test]
    fn the_service_is_asked_about_once() {
        let old_phone = Support {
            on_device: false,
            ..phone()
        };
        let mut dictation = opened("Now ", "");

        let asked = hear(&mut dictation, FromSpeech::Support(old_phone.clone()));
        let allowed = dictation.allow_service(/* allowed */ true);
        dictation.start(FIELD, SCREEN);
        let listens = hear(&mut dictation, FromSpeech::Support(old_phone));

        assert_eq!(asked, [Effect::Show(Picker::DictationService)]);
        assert_eq!(
            dictation.ask,
            Some(Ask::Service {
                lacks: Lacks::Speech,
                field: FIELD,
            })
        );
        assert_eq!(allowed, [Effect::Save]);
        assert_eq!(
            listens,
            [Effect::Tell(ToSpeech::Listen {
                session: 2,
                engine: Engine::Service,
                language: "fr-FR".to_owned(),
            })]
        );
    }

    #[test]
    fn a_problem_keeps_the_words_and_says_what_is_wrong() {
        let mut dictation = listening("", "");
        say(&mut dictation, "run it");
        let failed = |problem| FromSpeech::Failed {
            session: 1,
            problem,
        };

        let network = hear(&mut dictation, failed(SpeechProblem::Network));
        let refused = hear(&mut opened("", ""), failed(SpeechProblem::Refused));
        let language = hear(&mut listening("", ""), failed(SpeechProblem::Language));

        assert_eq!(
            network,
            [
                landed("", "run it", ""),
                Effect::Report("The speech service cannot be reached.".to_owned()),
            ]
        );
        assert_eq!(refused, [Effect::ReportRefused]);
        assert_eq!(
            language,
            [Effect::Report(
                "This phone cannot recognize French.".to_owned()
            )]
        );
    }

    #[test]
    fn a_field_that_is_gone_ends_the_dictation() {
        let mut dictation = Dictation::default();
        dictation.start(FIELD, SCREEN);

        let gone = FromSpeech::Opened {
            session: 1,
            text: None,
        };

        assert_eq!(hear(&mut dictation, gone), [Effect::Tell(ToSpeech::Cancel)]);
        assert_eq!(dictation.session, None);
    }
}
