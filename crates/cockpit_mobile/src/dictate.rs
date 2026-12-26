//! Runs a dictation: tells the page's script what the phone does, follows what it says, and puts
//! the words in their field.

use std::time::{Duration, Instant};

use cockpit_app::state::actions::{self, PaletteChange};
use cockpit_app::state::{Drafts, PaletteOrigin, Popover, Utf16Offset, field_palette, quotes};
use cockpit_protocol::AgentId;
use dioxus::prelude::*;

use crate::dictation::{Dictation, Effect, Field, Landed, Phase, REFUSED};
use crate::first_message::FIRST_MESSAGE;
use crate::phone::Phone;
use crate::speech::{FromSpeech, ToSpeech};
use crate::ui;

/// How long the last words may take after the user is done. Some recognizers never say that they
/// ended.
const LAST_WORDS: Duration = Duration::from_secs(4);

/// Takes `ToSpeech` and sends `FromSpeech`. The words around the caret come from a file of its own
/// that `deno test` can load.
const SCRIPT: &str = concat!(
    include_str!("ui/caret_text.js"),
    include_str!("ui/dictation.js")
);

/// The same, on a made-up recognizer for a page that has none.
const DEMO_SCRIPT: &str = concat!(
    include_str!("ui/dictation_demo.js"),
    include_str!("ui/caret_text.js"),
    include_str!("ui/dictation.js")
);

/// Whose voice the app listens to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Voice {
    Users,
    /// The demo's, which says the same words each time.
    MadeUp,
}

impl Phone {
    /// Starts to dictate into `field`, which the top screen shows.
    pub fn dictate(&self, field: Field) {
        let screen = self.phone.peek().screens.last().copied();
        self.step_dictation(|dictation| dictation.start(field, screen));
    }

    /// Changes the dictation, then does what follows.
    pub fn step_dictation(&self, step: impl FnOnce(&mut Dictation) -> Vec<Effect>) {
        let mut dictation = self.dictation;
        let effects = step(&mut dictation.write());
        for effect in effects {
            self.follow(effect);
        }
    }

    /// Ends the dictation with its words, before something reads the text they go into.
    pub fn keep_dictation(&self) {
        self.step_dictation(Dictation::keep);
    }

    /// Opens the comment field on another passage. The words dictated into the open one stay with
    /// it.
    pub fn open_comment(&self, open: impl FnOnce(&mut Drafts)) {
        self.keep_dictation();
        let mut drafts = self.drafts;
        open(&mut drafts.write());
    }

    /// Ends the dictation into `field`, whose place in the page goes. The words stay where the
    /// field's text is kept.
    pub fn leave_dictation(&self, field: &Field) {
        if self.dictation.peek().session_of(field).is_none() {
            return;
        }
        let mut dictation = self.dictation;
        let effects = dictation.write().keep();
        for effect in effects {
            match effect {
                Effect::Tell(command) => self.tell_speech(&command),
                Effect::Land(landed) => {
                    self.put(&landed);
                }
                _ => {}
            }
        }
    }

    /// Asks the phone what it recognizes, for the menu of languages.
    pub fn ask_languages(&self) {
        let service = self.dictation.peek().settings.service_allowed;
        self.tell_speech(&ToSpeech::Support { service });
    }

    pub fn open_app_settings(&self) {
        self.tell_speech(&ToSpeech::Settings);
    }

    fn tell_speech(&self, command: &ToSpeech) {
        if let Some(script) = *self.speech.peek()
            && let Err(error) = script.send(command)
        {
            tracing::warn!("cannot reach the speech recognizer: {error}");
        }
    }

    fn follow(&self, effect: Effect) {
        match effect {
            Effect::Tell(command) => self.tell_speech(&command),
            Effect::Land(landed) => {
                if let Some((text, caret)) = self.put(&landed) {
                    ui::write_field(landed.field.id(), text, Some(caret));
                }
            }
            Effect::Show(picker) => self.change_phone(|own| own.picker = Some(picker)),
            Effect::Report(text) => self.update(|state, _| state.ui.report(text)),
            Effect::ReportRefused => {
                let mut note = None;
                self.update(|state, _| {
                    state.ui.report(REFUSED.to_owned());
                    note = state.ui.errors.last().map(|note| note.id);
                });
                let mut dictation = self.dictation;
                dictation.write().refused_note = note;
            }
            Effect::Inform(text) => self.update(|state, _| state.ui.inform(text)),
            Effect::Save => self.save_dictation(&self.dictation.peek().settings),
        }
    }

    /// Closes the list of the "/" word typed in `agent`'s message, whose text changes.
    fn close_typed_list(&self, agent: AgentId) {
        let open = Some(Popover::Palette(PaletteOrigin::Typed));
        if self.state.peek().ui.popover == open {
            self.change(|state, _| actions::change_palette(state, agent, PaletteChange::Close));
        }
    }

    /// Puts the words in the text the app keeps for their field, as typing does. Returns what to
    /// write into the page's field, with the caret: the message's writes itself.
    fn put(&self, landed: &Landed) -> Option<(String, Utf16Offset)> {
        let mut drafts = self.drafts;
        let mut drafts = drafts.write();
        match &landed.field {
            Field::Message(agent) => {
                let draft = drafts.draft_mut(*agent);
                let (text, caret) = landed.in_text(&draft.text);
                draft.text = text;
                drafts.draft_written_at(*agent, caret);
                self.close_typed_list(*agent);
                None
            }
            Field::Comment(opening) => {
                let editor = drafts.quote_editor.as_ref();
                let editor = editor.filter(|editor| editor.opening == *opening)?;
                let written = landed.in_text(&editor.text);
                quotes::type_comment(&mut drafts, written.0.clone());
                Some(written)
            }
            Field::Answer {
                agent,
                pending,
                asked,
            } => {
                let state = self.state.peek();
                let question = state
                    .agents
                    .get(agent)
                    .and_then(|entry| entry.transcript.waiting_question(pending))?;
                let written = {
                    let draft = drafts.question(question);
                    landed.in_text(draft.other.get(*asked).map_or("", String::as_str))
                };
                actions::set_other_answer(&mut drafts, question, *asked, written.0.clone());
                Some(written)
            }
            Field::FirstMessage => {
                let prompt = &mut drafts.new_agent.prompt;
                let written = landed.in_text(&prompt.text);
                prompt.text = written.0.clone();
                field_palette::close(&mut drafts, FIRST_MESSAGE);
                Some(written)
            }
        }
    }
}

/// Follows the phone's recognizer while the app lives.
pub fn use_speech(phone: Phone, voice: Voice) {
    use_future(move || async move {
        let mut script = document::eval(match voice {
            Voice::Users => SCRIPT,
            Voice::MadeUp => DEMO_SCRIPT,
        });
        let mut speech = phone.speech;
        speech.set(Some(script));
        loop {
            match script.recv::<FromSpeech>().await {
                Ok(event) => {
                    phone.step_dictation(|dictation| dictation.hear(event, Instant::now()));
                }
                Err(document::EvalError::Serialization(error)) => {
                    tracing::warn!("cannot read what the speech recognizer says: {error}");
                }
                Err(_) => return,
            }
        }
    });
    use_ended_out_of_sight(phone);
    use_last_words_awaited(phone);
}

/// Nobody sees that the phone listens once another screen, a menu or the lock covers the field.
fn use_ended_out_of_sight(phone: Phone) {
    let place = use_memo(move || {
        let own = phone.phone.read();
        let is_locked = phone.lock.read().is_locked();
        (own.screens.last().copied(), own.is_covered() || is_locked)
    });
    use_effect(move || {
        let (screen, covered) = place();
        let ends = phone.dictation.peek().is_out_of_sight(screen, covered);
        if ends {
            phone.keep_dictation();
        }
    });
}

fn use_last_words_awaited(phone: Phone) {
    let finishing = move |dictation: &Dictation| {
        let session = dictation.session.as_ref()?;
        (session.phase == Phase::Finishing).then_some(session.id)
    };
    let awaited = use_memo(move || finishing(&phone.dictation.read()));
    use_effect(move || {
        let Some(session) = awaited() else {
            return;
        };
        spawn(async move {
            tokio::time::sleep(LAST_WORDS).await;
            let still = finishing(&phone.dictation.peek()) == Some(session);
            if still {
                phone.keep_dictation();
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use cockpit_app::sample;
    use cockpit_app::state::AppState;
    use cockpit_app::state::quotes::{Passage, QuoteAnchor, QuotePlace};
    use cockpit_protocol::{
        AnswerState, ItemBody, ItemId, PendingId, Question, QuestionAnswer, TranscriptItem,
    };

    use super::*;
    use crate::app_lock::AppLock;
    use crate::phone::testing;
    use crate::phone_state::{PhoneState, Picker, Screen};
    use crate::{composer_view, demo, quotes_view};

    #[expect(non_snake_case, reason = "a component")]
    fn Watched() -> Element {
        use_ended_out_of_sight(use_context());
        use_last_words_awaited(use_context());
        rsx! {}
    }

    fn app(state: AppState, own: PhoneState) -> (VirtualDom, Phone) {
        let mut dom = testing::dom(state, own, Watched);
        dom.rebuild_in_place();
        let phone = testing::phone(&dom);
        (dom, phone)
    }

    fn hear(phone: Phone, event: FromSpeech) {
        phone.step_dictation(|dictation| dictation.hear(event, Instant::now()));
    }

    /// Dictates "run it" into `field`, which holds "Now", and goes on listening.
    fn talk_after_now(phone: Phone, field: Field) {
        let mut drafts = phone.drafts;
        match &field {
            Field::Message(agent) => drafts.write().draft_mut(*agent).text = "Now".to_owned(),
            Field::Comment(_) => quotes::type_comment(&mut drafts.write(), "Now".to_owned()),
            Field::FirstMessage => drafts.write().new_agent.prompt.text = "Now".to_owned(),
            Field::Answer { .. } => {}
        }
        talk(phone, field);
    }

    /// Dictates "run it" into `field`, whose page shows "Now", and goes on listening.
    fn talk(phone: Phone, field: Field) {
        phone.dictate(field);
        let session = phone.dictation.peek().session.as_ref().unwrap().id;
        let text = Some(("Now".to_owned(), String::new()));
        hear(phone, FromSpeech::Opened { session, text });
        hear(phone, FromSpeech::Ready { session });
        let text = "run it".to_owned();
        hear(phone, FromSpeech::Words { session, text });
    }

    fn passage(raw: &str) -> Passage {
        Passage {
            anchor: QuotePlace::Chat(QuoteAnchor {
                item: ItemId::new(3),
                start: Utf16Offset::new(0),
                end: Utf16Offset::new(4),
            }),
            raw: raw.to_owned(),
            text: raw.to_owned(),
            code: false,
        }
    }

    fn message(phone: Phone, agent: AgentId) -> Option<String> {
        let drafts = phone.drafts.peek();
        drafts.draft(agent).map(|draft| draft.text.clone())
    }

    /// Gives an agent of `state` the sample whose question waits.
    fn wait_for_answer(state: &mut AppState) -> (AgentId, Question) {
        let samples = demo::samples(state).into_iter();
        let waiting = |item: &TranscriptItem| match &item.body {
            ItemBody::Question(question) if question.answer == AnswerState::Waiting => {
                Some(question.clone())
            }
            _ => None,
        };
        let (agent, items, question) = samples
            .filter_map(|(agent, sample)| {
                let question = sample.items.iter().find_map(waiting)?;
                Some((agent, sample.items, question))
            })
            .next()
            .unwrap();
        let entry = state.agents.get_mut(&agent).unwrap();
        for item in items {
            entry.transcript.append(item);
        }
        (agent, question)
    }

    #[test]
    fn the_words_go_into_the_message_with_the_caret_after_them() {
        let (state, own, agent) = demo::opened();
        let (dom, phone) = app(state, own);

        dom.in_scope(ScopeId::APP, || {
            talk_after_now(phone, Field::Message(agent));
            assert_eq!(
                message(phone, agent).as_deref(),
                Some("Now"),
                "not while it listens"
            );
            phone.keep_dictation();
        });

        assert_eq!(message(phone, agent).as_deref(), Some("Now run it"));
        let caret = phone.drafts.peek().written_caret(agent);
        assert_eq!(caret, Some(Utf16Offset::new(10)));
    }

    #[test]
    fn the_words_go_into_an_open_comment_alone() {
        let (state, own, agent) = demo::opened();
        let (dom, phone) = app(state, own);
        let mut drafts = phone.drafts;
        let comment = move || {
            let drafts = phone.drafts.peek();
            let editor = drafts.quote_editor.as_ref().unwrap();
            (editor.opening, editor.text.clone())
        };

        dom.in_scope(ScopeId::APP, || {
            quotes::start(&mut drafts.write(), agent, passage("tide"));
            let (first, _) = comment();
            talk_after_now(phone, Field::Comment(first));
            phone.keep_dictation();
            assert_eq!(comment().1, "Now run it");

            talk_after_now(phone, Field::Comment(first));
            quotes::start(&mut drafts.write(), agent, passage("moon"));
            phone.keep_dictation();
            assert_eq!(comment().1, "", "another passage's comment");
        });
    }

    #[test]
    fn the_words_go_into_the_answer_of_a_question_that_waits() {
        let (mut state, own) = demo::agents();
        let (agent, question) = wait_for_answer(&mut state);
        let (dom, phone) = app(state, own);
        let pending = question.pending.clone();
        let field = Field::Answer {
            agent,
            pending: pending.clone(),
            asked: 0,
        };

        dom.in_scope(ScopeId::APP, || {
            talk(phone, field);
            phone.keep_dictation();
        });

        let drafts = phone.drafts.peek();
        let other = drafts.questions.get(&pending).map(|draft| &draft.other[0]);
        assert_eq!(other.map(String::as_str), Some("run it"));
    }

    #[test]
    fn the_words_go_after_the_answer_a_question_starts_with() {
        let (mut state, own) = demo::agents();
        let (agent, mut question) = wait_for_answer(&mut state);
        question.pending = PendingId::new("request-41".to_owned());
        question.questions[0].default_answer = Some(QuestionAnswer {
            selected: Vec::new(),
            other: Some("Now".to_owned()),
        });
        let field = Field::Answer {
            agent,
            pending: question.pending.clone(),
            asked: 0,
        };
        let entry = state.agents.get_mut(&agent).unwrap();
        entry.transcript.append(TranscriptItem {
            id: ItemId::new(9000),
            body: ItemBody::Question(question.clone()),
            parent: None,
        });
        let (dom, phone) = app(state, own);

        dom.in_scope(ScopeId::APP, || {
            talk(phone, field);
            phone.keep_dictation();
        });

        let drafts = phone.drafts.peek();
        assert_eq!(drafts.question(&question).other[0], "Now run it");
    }

    #[test]
    fn the_words_close_the_list_of_a_slash_word_in_a_chat() {
        let (mut state, own, agent) = demo::opened();
        state.agents.get_mut(&agent).unwrap().commands = sample::commands();
        let (dom, phone) = app(state, own);
        let is_listed = || {
            let (state, drafts) = (phone.state.peek(), phone.drafts.peek());
            composer_view::typed_commands(&state, &drafts, agent).is_some()
        };

        let listed = dom.in_scope(ScopeId::APP, || {
            let mut drafts = phone.drafts;
            let text = "/rev".to_owned();
            drafts.write().draft_mut(agent).text = text.clone();
            let caret = Utf16Offset::end_of(&text);
            let change = {
                let state = phone.state.peek();
                actions::composer_input(&state, &mut drafts.write(), agent, text, caret)
            };
            phone.change(|state, _| actions::change_palette(state, agent, change.unwrap()));
            let listed = is_listed();
            talk(phone, Field::Message(agent));
            phone.keep_dictation();
            listed
        });

        assert!(listed);
        assert!(!is_listed());
    }

    /// The list hides while the phone listens, and the words then change the text it is about.
    #[test]
    fn the_words_close_the_list_of_a_slash_word_in_the_first_message() {
        let (mut state, mut own) = demo::agents();
        let mut drafts = Drafts::default();
        own.open_new_agent(&mut state, &mut drafts);
        let (dom, phone) = app(state, own);
        let is_listed = || field_palette::open(&phone.drafts.peek(), FIRST_MESSAGE).is_some();

        let listed = dom.in_scope(ScopeId::APP, || {
            let mut drafts = phone.drafts;
            drafts.write().new_agent.prompt.text = "/rev".to_owned();
            let caret = Utf16Offset::end_of("/rev");
            field_palette::typed(
                &phone.state.peek(),
                &mut drafts.write(),
                FIRST_MESSAGE,
                "/rev",
                caret,
            );
            let listed = is_listed();
            talk(phone, Field::FirstMessage);
            phone.keep_dictation();
            listed
        });

        assert!(listed);
        assert!(!is_listed());
    }

    #[test]
    fn a_first_message_whose_tab_closes_keeps_the_words() {
        let (state, own) = demo::agents();
        let (dom, phone) = app(state, own);

        dom.in_scope(ScopeId::APP, || {
            talk_after_now(phone, Field::FirstMessage);
            phone.leave_dictation(&Field::Message(demo::first_agent()));
            assert!(phone.dictation.peek().session.is_some(), "another field's");
            phone.leave_dictation(&Field::FirstMessage);
        });

        assert_eq!(phone.drafts.peek().new_agent.prompt.text, "Now run it");
        assert_eq!(phone.dictation.peek().session, None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_menu_or_a_screen_over_the_field_ends_the_dictation() {
        for (covers, by) in [
            (
                (|own| own.picker = Some(Picker::Grouping)) as fn(&mut PhoneState),
                "a menu",
            ),
            (|own| own.open(Screen::Machines), "a screen"),
        ] {
            let (state, own, agent) = demo::opened();
            let (mut dom, phone) = app(state, own);
            dom.in_scope(ScopeId::APP, || {
                talk_after_now(phone, Field::Message(agent))
            });
            testing::run_for(&mut dom, Duration::from_millis(50)).await;
            assert!(phone.dictation.peek().session.is_some(), "{by}");

            dom.in_scope(ScopeId::APP, || phone.change_phone(covers));
            testing::run_for(&mut dom, Duration::from_millis(50)).await;

            assert_eq!(phone.dictation.peek().session, None, "{by}");
            assert_eq!(message(phone, agent).as_deref(), Some("Now run it"), "{by}");
        }
    }

    /// The user may leave while Android asks about the microphone, and answer once the app locked.
    #[tokio::test(start_paused = true)]
    async fn the_phone_does_not_listen_under_the_lock() {
        let (state, own, agent) = demo::opened();
        let (mut dom, phone) = app(state, own);
        dom.in_scope(ScopeId::APP, || phone.dictate(Field::Message(agent)));
        testing::run_for(&mut dom, Duration::from_millis(50)).await;
        let starting = phone.dictation.peek().session.is_some();

        dom.in_scope(ScopeId::APP, || {
            let mut lock = phone.lock;
            lock.set(AppLock::made_up(/* is_locked */ true));
        });
        testing::run_for(&mut dom, Duration::from_millis(50)).await;

        assert!(starting);
        assert_eq!(phone.dictation.peek().session, None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_recognizer_that_never_ends_is_not_awaited_for_long() {
        let (state, own, agent) = demo::opened();
        let (mut dom, phone) = app(state, own);
        dom.in_scope(ScopeId::APP, || {
            talk_after_now(phone, Field::Message(agent));
            phone.step_dictation(Dictation::finish);
        });

        testing::run_for(&mut dom, LAST_WORDS / 2).await;
        let early = message(phone, agent);
        testing::run_for(&mut dom, LAST_WORDS).await;

        assert_eq!(early.as_deref(), Some("Now"));
        assert_eq!(message(phone, agent).as_deref(), Some("Now run it"));
    }

    #[test]
    fn an_app_that_goes_behind_keeps_the_words_but_not_a_dictation_that_starts() {
        let (state, own, agent) = demo::opened();
        let (dom, phone) = app(state, own);

        dom.in_scope(ScopeId::APP, || {
            phone.dictate(Field::Message(agent));
            phone.behind();
        });
        let starting = phone.dictation.peek().session.is_some();
        dom.in_scope(ScopeId::APP, || {
            talk_after_now(phone, Field::Message(agent));
            phone.behind();
        });

        assert!(starting, "Android's question about the microphone shows");
        assert_eq!(phone.dictation.peek().session, None);
        assert_eq!(message(phone, agent).as_deref(), Some("Now run it"));
    }

    #[test]
    fn a_message_put_back_while_the_phone_listens_stays() {
        let (state, own, agent) = demo::opened();
        let (dom, phone) = app(state, own);

        dom.in_scope(ScopeId::APP, || {
            talk_after_now(phone, Field::Message(agent));
            // As a send that fails does.
            let mut drafts = phone.drafts;
            drafts.write().draft_mut(agent).text = "Run the tests.".to_owned();
            phone.keep_dictation();
        });

        let kept = message(phone, agent);
        assert_eq!(kept.as_deref(), Some("Run the tests. run it"));
    }

    #[test]
    fn a_comment_keeps_its_words_when_another_opens() {
        let (state, own, agent) = demo::opened();
        let (dom, phone) = app(state, own);
        let mut drafts = phone.drafts;

        dom.in_scope(ScopeId::APP, || {
            quotes_view::reply(&mut drafts.write(), agent, passage("tide"));
            let opening = phone.drafts.peek().quote_editor.as_ref().unwrap().opening;
            talk_after_now(phone, Field::Comment(opening));
            phone.open_comment(|drafts| quotes_view::reply(drafts, agent, passage("moon")));
        });

        let rows = quotes_view::rows(&phone.drafts.peek(), agent);
        let comments: Vec<&str> = rows.iter().map(|row| row.comment.as_str()).collect();
        assert_eq!(comments, ["Now run it"]);
    }

    #[test]
    fn leaving_the_new_agent_form_keeps_a_message_that_was_only_dictated() {
        let (mut state, mut own) = demo::agents();
        let mut form_drafts = Drafts::default();
        own.open_new_agent(&mut state, &mut form_drafts);
        let (dom, phone) = app(state, own);

        dom.in_scope(ScopeId::APP, || {
            talk(phone, Field::FirstMessage);
            phone.back();
        });

        assert_eq!(phone.dictation.peek().session, None);
        assert_eq!(phone.drafts.peek().new_agent.prompt.text, "run it");
        assert!(phone.state.peek().ui.pages.new_agent().is_some());
    }
}
