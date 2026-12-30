//! The notes an action leaves, such as why a message was not sent, over every screen. An error stays
//! until the user closes it. What an action did goes by itself, and a closed agent's note offers it
//! back.

use std::collections::BTreeSet;
use std::time::Duration;

use cockpit_app::state::note_ages::NoteAges;
use cockpit_app::state::notes::{self, Note, NoteAction};
use cockpit_app::state::{NoteKind, actions, reopen_files};
use dioxus::dioxus_core::Task;
use dioxus::prelude::*;

use super::icons::{Icon, IconKind};
use super::parts::{Button, ButtonKind};
use super::presence::EXIT;
use crate::phone::Phone;

/// How often the notes' time is counted: longer than `EXIT`, so a note that leaves is counted no
/// more.
const TICK: Duration = Duration::from_millis(250);

#[component]
pub fn Notes() -> Element {
    let phone: Phone = use_context();
    // The notes closed a moment ago, which play their exit before the state lets them go.
    let leaving = use_signal(BTreeSet::<u32>::new);
    // The note whose Undo was just tapped: the state holds it no more, and it plays its exit too.
    let undone = use_signal(|| None::<Note>);
    use_passing(phone, leaving);
    // The note that the microphone is refused: Android's settings can allow it.
    let refused = use_memo(move || phone.dictation.read().refused_note);
    let listed = use_memo(move || notes::listed(&phone.state.read().ui));
    rsx! {
        div { class: "notes", role: "status",
            for note in listed().into_iter().chain(undone()) {
                {
                    let id = note.id;
                    let gone = leaving.read().contains(&id);
                    let kind = if note.kind == NoteKind::Error { " error" } else { "" };
                    let class = if gone { format!("note{kind} leaving") } else { format!("note{kind}") };
                    rsx! {
                        div { key: "{id}", class, inert: gone.then_some(true),
                            span { class: "note-text", "{note.text}" }
                            if note.action.is_some() {
                                Button {
                                    kind: ButtonKind::Plain,
                                    onclick: move |()| undo(phone, leaving, undone, note.clone()),
                                    "Undo"
                                }
                            }
                            if refused() == Some(id) {
                                Button {
                                    kind: ButtonKind::Plain,
                                    onclick: move |()| phone.open_app_settings(),
                                    "Settings"
                                }
                            }
                            button {
                                class: "tap",
                                r#type: "button",
                                aria_label: "Close the note",
                                onclick: move |_| close(phone, leaving, id),
                                Icon { kind: IconKind::Close, size: 16 }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Takes back what the note says, at once: a later close would take the note's place.
fn undo(
    phone: Phone,
    mut leaving: Signal<BTreeSet<u32>>,
    mut undone: Signal<Option<Note>>,
    note: Note,
) {
    let (id, action) = (note.id, note.action);
    leaving.write().insert(id);
    undone.set(Some(note));
    match action {
        Some(NoteAction::UndoClose) => phone.change(|state, _| actions::undo_close(state)),
        Some(NoteAction::ReopenFiles) => phone.update(|state, _| reopen_files::undo(state)),
        Some(NoteAction::Connect(machine)) => phone.connect(machine),
        None => {}
    }
    spawn(async move {
        tokio::time::sleep(EXIT).await;
        undone.set(None);
        leaving.write().remove(&id);
    });
}

fn close(phone: Phone, mut leaving: Signal<BTreeSet<u32>>, id: u32) {
    leaving.write().insert(id);
    spawn(async move {
        tokio::time::sleep(EXIT).await;
        phone.update(|state, _| notes::dismiss(&mut state.ui, id));
        leaving.write().remove(&id);
    });
}

/// Closes the notes that go by themselves once their time is over. It counts only while there is
/// one, and while the user sees the app: a note that comes behind others or under the lock waits.
fn use_passing(phone: Phone, leaving: Signal<BTreeSet<u32>>) {
    let mut ages = use_hook(|| CopyValue::new(NoteAges::default()));
    let mut counting = use_hook(|| CopyValue::new(None::<Task>));
    let counts = use_memo(move || phone.is_seen() && !passing(phone).is_empty());
    use_effect(move || {
        let counts = counts();
        if let Some(task) = counting.take() {
            task.cancel();
        }
        if !counts {
            return;
        }
        let task = spawn(async move {
            loop {
                tokio::time::sleep(TICK).await;
                let over = ages.with_mut(|ages| ages.grow(passing(phone), TICK));
                for id in over {
                    close(phone, leaving, id);
                }
            }
        });
        counting.set(Some(task));
    });
}

/// The notes that go by themselves.
fn passing(phone: Phone) -> Vec<u32> {
    notes::listed(&phone.state.read().ui)
        .into_iter()
        .filter(|note| note.kind.goes_by_itself())
        .map(|note| note.id)
        .collect()
}

#[cfg(test)]
mod tests {
    use cockpit_app::state::note_ages::NOTE_LIFE;

    use super::*;
    use crate::app_lock::AppLock;
    use crate::demo;
    use crate::phone::testing;

    fn page() -> Element {
        rsx! {
            Notes {}
        }
    }

    fn texts(phone: Phone) -> Vec<String> {
        notes::listed(&phone.state.peek().ui)
            .into_iter()
            .map(|note| note.text)
            .collect()
    }

    #[tokio::test(start_paused = true)]
    async fn a_closed_agents_note_offers_it_back_for_a_while() {
        let (state, own) = demo::agents();
        let agent = demo::first_agent();
        let title = state.agents[&agent].summary.title.clone();
        let mut dom = testing::dom(state, own, page);
        dom.rebuild_in_place();
        let phone = testing::phone(&dom);
        dom.in_scope(ScopeId::APP, || {
            let mut drafts = phone.drafts;
            // No daemon is connected: the close is not sent, which would be an error of its own.
            phone.update(|state, own| drop(own.close_agent(state, &mut drafts.write(), agent)));
        });

        testing::run_for(&mut dom, NOTE_LIFE.checked_sub(TICK * 2).unwrap()).await;
        let early = notes::listed(&phone.state.peek().ui);
        testing::run_for(&mut dom, TICK * 4).await;

        let [note] = early.as_slice() else {
            panic!("one note: {early:?}");
        };
        assert_eq!(note.text, format!("Closed {title}"));
        assert_eq!(note.action, Some(NoteAction::UndoClose));
        assert_eq!(texts(phone), [""; 0]);
    }

    #[tokio::test(start_paused = true)]
    async fn what_an_action_did_goes_by_itself_and_an_error_stays() {
        let (state, own) = demo::agents();
        let mut dom = testing::dom(state, own, page);
        dom.rebuild_in_place();
        let phone = testing::phone(&dom);
        dom.in_scope(ScopeId::APP, || {
            phone.update(|state, _| {
                state.ui.report("Cannot open a.pdf".to_owned());
                state.ui.inform("Moved to kestrel".to_owned());
            });
        });

        testing::run_for(&mut dom, NOTE_LIFE.checked_sub(TICK * 2).unwrap()).await;
        let early = texts(phone);
        testing::run_for(&mut dom, TICK * 4).await;

        assert_eq!(early, ["Cannot open a.pdf", "Moved to kestrel"]);
        assert_eq!(texts(phone), ["Cannot open a.pdf"]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_note_that_comes_while_the_app_is_behind_waits_for_the_user() {
        let (state, own) = demo::agents();
        let mut dom = testing::dom(state, own, page);
        dom.rebuild_in_place();
        let phone = testing::phone(&dom);
        dom.in_scope(ScopeId::APP, || {
            phone.behind();
            phone.update(|state, _| state.ui.inform("Moved to kestrel".to_owned()));
        });

        testing::run_for(&mut dom, NOTE_LIFE * 10).await;
        let behind = texts(phone);
        dom.in_scope(ScopeId::APP, || phone.in_front());
        testing::run_for(&mut dom, NOTE_LIFE + TICK * 4).await;

        assert_eq!(behind, ["Moved to kestrel"]);
        assert_eq!(texts(phone), [""; 0]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_note_that_comes_under_the_lock_waits_for_the_user() {
        let (state, own) = demo::agents();
        let mut dom = testing::dom(state, own, page);
        dom.rebuild_in_place();
        let phone = testing::phone(&dom);
        let mut lock = phone.lock;
        dom.in_scope(ScopeId::APP, || {
            lock.set(AppLock::made_up(/* is_locked */ true));
            phone.update(|state, _| state.ui.inform("Moved to kestrel".to_owned()));
        });

        testing::run_for(&mut dom, NOTE_LIFE * 10).await;
        let locked = texts(phone);
        dom.in_scope(ScopeId::APP, || {
            lock.set(AppLock::made_up(/* is_locked */ false));
        });
        testing::run_for(&mut dom, NOTE_LIFE + TICK * 4).await;

        assert_eq!(locked, ["Moved to kestrel"]);
        assert_eq!(texts(phone), [""; 0]);
    }
}
