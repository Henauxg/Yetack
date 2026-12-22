//! The notes at the foot of the sidebar: errors, what an action did, and the closes that can be
//! undone. They take no room when there is none.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use cockpit_app::state::notes::{self, Note, NoteAction};
use cockpit_app::state::{NoteKind, actions, reopen_files};
use dioxus::prelude::*;

use crate::bridge;
use crate::connection::Cockpit;
use crate::ui::icons::{Icon, IconKind};
use crate::ui::presence::{EXIT, use_presence};

/// How long a note stays that is no error: the style sheet's `--note-life`, which its bar lasts.
const NOTE_LIFE: Duration = Duration::from_secs(8);
/// How often the notes' time is counted.
const TICK: Duration = Duration::from_millis(100);
/// The notes shown while the older ones are folded.
const MAX_UNFOLDED: usize = 2;

/// How long each note that goes by itself has been there. The time stops while the pointer is on
/// the notes.
#[derive(Debug, Default)]
struct Ages(BTreeMap<u32, Duration>);

impl Ages {
    /// Adds `elapsed` to the age of each of `notes`, and returns those whose time is over.
    fn grow(&mut self, notes: &[Note], elapsed: Duration) -> Vec<u32> {
        let mut ages = BTreeMap::new();
        let mut over = Vec::new();
        for note in notes.iter().filter(|note| goes_by_itself(note)) {
            let age = self.of(note.id).saturating_add(elapsed);
            if age >= NOTE_LIFE {
                over.push(note.id);
            }
            ages.insert(note.id, age);
        }
        self.0 = ages;
        over
    }

    fn of(&self, id: u32) -> Duration {
        self.0.get(&id).copied().unwrap_or_default()
    }
}

fn goes_by_itself(note: &Note) -> bool {
    note.kind == NoteKind::Info
}

/// A note on screen.
#[derive(Debug, Clone, PartialEq)]
struct Drawn {
    note: Note,
    /// It is gone from the list: it plays its exit animation.
    leaving: bool,
}

/// The rows to draw once the list holds `listed`: those, and the ones of `drawn` that leave.
fn follow(drawn: &[Drawn], listed: &[Note]) -> Vec<Drawn> {
    let gone = drawn
        .iter()
        .filter(|row| listed.iter().all(|note| note.id != row.note.id))
        .map(|row| Drawn {
            leaving: true,
            ..row.clone()
        });
    let mut rows: Vec<Drawn> = listed
        .iter()
        .map(|note| Drawn {
            note: note.clone(),
            leaving: false,
        })
        .chain(gone)
        .collect();
    rows.sort_by_key(|row| row.note.id);
    rows
}

/// What the line over the notes says while it folds `older` ones.
fn folded_text(older: &[Note]) -> String {
    let failed = older
        .iter()
        .filter(|note| note.kind == NoteKind::Error)
        .count();
    match failed {
        0 => format!("{} more", older.len()),
        _ if failed == older.len() => format!("{failed} more failed"),
        _ => format!("{} more, {failed} failed", older.len()),
    }
}

#[component]
pub fn Notes() -> Element {
    let cockpit: Cockpit = use_context();
    let listed = use_memo(move || notes::listed(&cockpit.state.read().ui));
    let mut hovered = use_hook(|| CopyValue::new(false));
    let ages = use_hook(|| CopyValue::new(Ages::default()));
    use_future(move || async move {
        let mut ages = ages;
        let mut last = Instant::now();
        loop {
            tokio::time::sleep(TICK).await;
            let elapsed = last.elapsed();
            last = Instant::now();
            let notes = listed.peek().clone();
            if notes.is_empty() {
                // The notes may have gone from under the pointer, which then never leaves them.
                hovered.set(false);
            }
            let grown = if hovered() { Duration::ZERO } else { elapsed };
            let over = ages.with_mut(|ages| ages.grow(&notes, grown));
            if !over.is_empty() {
                cockpit.update(|state| {
                    for id in over {
                        notes::dismiss(&mut state.ui, id);
                    }
                });
            }
        }
    });

    let mut unfolded = use_signal(|| false);
    let all = listed();
    let (older, newest) = all.split_at(all.len().saturating_sub(MAX_UNFOLDED));
    // Folded again for the next time there are many.
    use_effect(move || {
        if listed.read().len() <= MAX_UNFOLDED && *unfolded.peek() {
            unfolded.set(false);
        }
    });
    let more = use_presence((!older.is_empty()).then(|| {
        if unfolded() {
            "Show fewer".to_owned()
        } else {
            folded_text(older)
        }
    }));
    let shown = if unfolded() { &all } else { newest };

    let mut drawn = use_hook(|| CopyValue::new(Vec::<Drawn>::new()));
    let mut ended = use_signal(|| 0_u32);
    let _ended = ended();
    let rows = follow(&drawn.peek(), shown);
    let left: Vec<u32> = rows
        .iter()
        .filter(|row| row.leaving && !drawn.peek().contains(row))
        .map(|row| row.note.id)
        .collect();
    if !left.is_empty() {
        spawn(async move {
            tokio::time::sleep(EXIT).await;
            drawn.with_mut(|rows| rows.retain(|row| !row.leaving || !left.contains(&row.note.id)));
            ended.with_mut(|count| *count = count.wrapping_add(1));
        });
    }
    drawn.set(rows.clone());

    rsx! {
        div { class: "foot-notes", aria_live: "polite",
            onmouseenter: move |_| hovered.set(true),
            onmouseleave: move |_| hovered.set(false),
            if let Some(more) = more {
                div { class: if more.leaving { "release-note-fold leaving" } else { "release-note-fold" },
                    inert: more.leaving.then_some(true),
                    div { class: "release-note-clip",
                        button {
                            class: "foot-notes-more",
                            aria_expanded: unfolded(),
                            onclick: move |_| unfolded.toggle(),
                            "{more.value}"
                        }
                    }
                }
            }
            for row in rows {
                NoteRow {
                    key: "{row.note.id}",
                    age: ages.peek().of(row.note.id),
                    note: row.note,
                    leaving: row.leaving,
                }
            }
        }
    }
}

/// `age` counts when the row comes on screen: its bar starts from there.
#[component]
fn NoteRow(note: Note, leaving: bool, age: Duration) -> Element {
    let cockpit: Cockpit = use_context();
    let started = use_hook(|| age.as_millis());
    let mut open = use_signal(|| false);
    let id = note.id;
    let error = note.kind == NoteKind::Error;
    let class = match (error, open()) {
        (true, true) => "release-note foot-note failed open",
        (true, false) => "release-note foot-note failed",
        (false, _) => "release-note foot-note",
    };
    let copied = note.text.clone();
    rsx! {
        div {
            class: if leaving { "release-note-fold leaving" } else { "release-note-fold" },
            inert: leaving.then_some(true),
            div { class: "release-note-clip",
                div { class,
                    span { class: "release-dot", aria_hidden: true }
                    if error {
                        button {
                            class: "foot-note-text",
                            title: if open() { "Show less" } else { "{note.text}" },
                            aria_expanded: open(),
                            onclick: move |_| open.toggle(),
                            "{note.text}"
                        }
                    } else {
                        span { class: "foot-note-text", title: "{note.text}", "{note.text}" }
                    }
                    if let Some(action) = note.action {
                        button {
                            class: "link-button",
                            onclick: move |_| match action {
                                NoteAction::UndoClose => cockpit.change(actions::undo_close),
                                NoteAction::ReopenFiles => cockpit.update(reopen_files::undo),
                            },
                            "Undo"
                        }
                    }
                    if open() {
                        button {
                            class: "link-button",
                            onclick: move |_| bridge::copy_to_clipboard(copied.clone()),
                            "Copy"
                        }
                    }
                    button {
                        class: "icon-button tiny release-note-close",
                        title: "Dismiss",
                        aria_label: "Dismiss",
                        onclick: move |_| cockpit.update(|state| notes::dismiss(&mut state.ui, id)),
                        Icon { kind: IconKind::Close, size: 12 }
                    }
                    if goes_by_itself(&note) {
                        span { class: "foot-note-time", aria_hidden: true, style: "animation-delay: -{started}ms" }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::STYLESHEET;

    fn note(id: u32, kind: NoteKind) -> Note {
        Note {
            id,
            text: format!("note {id}"),
            kind,
            action: None,
        }
    }

    #[test]
    fn a_note_goes_once_its_time_is_over_and_an_error_stays() {
        let notes = [note(1, NoteKind::Error), note(2, NoteKind::Info)];
        let mut ages = Ages::default();

        let early = ages.grow(&notes, NOTE_LIFE - TICK);
        let paused = ages.grow(&notes, Duration::ZERO);
        let late = ages.grow(&notes, TICK);
        ages.grow(&notes[..1], TICK);

        assert!(early.is_empty());
        assert!(paused.is_empty());
        assert_eq!(late, [2]);
        assert!(ages.0.is_empty(), "a note that went is forgotten");
    }

    #[test]
    fn a_note_that_goes_keeps_its_place_as_it_leaves() {
        let notes = [1, 2, 3].map(|id| note(id, NoteKind::Info));
        let drawn = follow(&[], &notes);

        let rows = follow(&drawn, &[notes[0].clone(), notes[2].clone()]);

        let ids: Vec<(u32, bool)> = rows.iter().map(|row| (row.note.id, row.leaving)).collect();
        assert_eq!(ids, [(1, false), (2, true), (3, false)]);
    }

    #[test]
    fn the_folded_line_counts_the_errors_apart() {
        let info = note(1, NoteKind::Info);
        let error = note(2, NoteKind::Error);

        assert_eq!(folded_text(std::slice::from_ref(&info)), "1 more");
        assert_eq!(folded_text(std::slice::from_ref(&error)), "1 more failed");
        assert_eq!(folded_text(&[info, error]), "2 more, 1 failed");
    }

    #[test]
    fn the_bar_lasts_as_long_as_its_note() {
        let token = format!("--note-life: {}s;", NOTE_LIFE.as_secs());

        assert!(STYLESHEET.contains(&token));
    }
}
