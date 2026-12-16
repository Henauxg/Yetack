//! The notes an action leaves, such as why a message was not sent, over every screen until the
//! user closes them.

use std::collections::BTreeSet;

use cockpit_app::state::NoteKind;
use dioxus::prelude::*;

use super::icons::{Icon, IconKind};
use super::presence::EXIT;
use crate::phone::Phone;

#[component]
pub fn Notes() -> Element {
    let phone: Phone = use_context();
    // The notes closed a moment ago, which play their exit before the state lets them go.
    let mut leaving = use_signal(BTreeSet::<u32>::new);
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
                                onclick: move |_| {
                                    leaving.write().insert(id);
                                    spawn(async move {
                                        tokio::time::sleep(EXIT).await;
                                        phone.update(|state, _| state.ui.dismiss(id));
                                        leaving.write().remove(&id);
                                    });
                                },
                                Icon { kind: IconKind::Close, size: 16 }
                            }
                        }
                    }
                }
            }
        }
    }
}
