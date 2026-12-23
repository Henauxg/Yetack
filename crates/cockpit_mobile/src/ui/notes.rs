//! The notes an action leaves, such as why a message was not sent, over every screen. An error stays
//! until the user closes it. What an action did goes by itself.

use std::collections::BTreeSet;
use std::time::Duration;

use cockpit_app::state::NoteKind;
use cockpit_app::state::note_ages::NoteAges;
use dioxus::dioxus_core::Task;
use dioxus::prelude::*;

use super::icons::{Icon, IconKind};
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
    use_passing(phone, leaving);
    let notes = phone.state.read().ui.errors.clone();
    rsx! {
        div { class: "notes", role: "status",
            for note in notes {
                {
                    let id = note.id;
                    let gone = leaving.read().contains(&id);
                    let kind = if note.kind == NoteKind::Error { " error" } else { "" };
                    let class = if gone { format!("note{kind} leaving") } else { format!("note{kind}") };
                    rsx! {
                        div { key: "{id}", class, inert: gone.then_some(true),
                            span { class: "note-text", "{note.text}" }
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

fn close(phone: Phone, mut leaving: Signal<BTreeSet<u32>>, id: u32) {
    leaving.write().insert(id);
    spawn(async move {
        tokio::time::sleep(EXIT).await;
        phone.update(|state, _| state.ui.dismiss(id));
        leaving.write().remove(&id);
    });
}

/// Closes the notes that go by themselves once their time is over. It counts only while there is
/// one, and while the app is in front: what an action did behind others waits for the user.
fn use_passing(phone: Phone, leaving: Signal<BTreeSet<u32>>) {
    let mut ages = use_hook(|| CopyValue::new(NoteAges::default()));
    let mut counting = use_hook(|| CopyValue::new(None::<Task>));
    let counts = use_memo(move || (phone.is_in_front)() && !passing(phone).is_empty());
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
    let state = phone.state.read();
    let passing = state.ui.errors.iter();
    let passing = passing.filter(|note| note.kind.goes_by_itself());
    passing.map(|note| note.id).collect()
}

#[cfg(test)]
mod tests {
    use cockpit_app::state::note_ages::NOTE_LIFE;

    use super::*;
    use crate::demo;
    use crate::phone::testing;

    fn page() -> Element {
        rsx! {
            Notes {}
        }
    }

    fn texts(phone: Phone) -> Vec<String> {
        let state = phone.state.peek();
        let texts = state.ui.errors.iter().map(|note| note.text.clone());
        texts.collect()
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

        testing::run_for(&mut dom, NOTE_LIFE - TICK * 2).await;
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
}
