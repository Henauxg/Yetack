//! The rows of a list that changes while it shows: each unfolds as it comes, and folds away in its
//! place as it leaves.

use dioxus::prelude::*;

use crate::left_keys::keep_left;

/// The keys of a list's rows to draw, those that left included, and whether the list is drawn for
/// the first time: its rows then show at once.
pub fn use_rows<K: Clone + PartialEq + 'static>(now: &[K]) -> (Vec<K>, bool) {
    let mut drawn = use_hook(|| CopyValue::new(None::<Vec<K>>));
    let first = drawn.peek().is_none();
    let keys = keep_left(drawn.peek().as_deref().unwrap_or_default(), now);
    drawn.set(Some(keys.clone()));
    (keys, first)
}
