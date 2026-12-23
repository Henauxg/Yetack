//! The app's one tooltip, in place of the system's: it shows the `title` of the element under the
//! pointer, in the app's look. Each sentence takes its own line, and the first is bold when more
//! follow.
//!
//! The script blanks the `title` while the pointer is on its element, so the system draws no
//! tooltip of its own, and puts it back when the pointer leaves. Watching the attribute meanwhile
//! keeps a change from the app: a new text shows at once, and a removed or blank one stays so. A
//! blank `title` shows nothing and hides the titles around it, as the system's tooltip does.

use dioxus::prelude::*;

/// Installs the script once per window. Its listeners outlive the hook.
pub fn use_tooltips() {
    use_hook(|| {
        // Nothing comes back: the script answers no message.
        let _ = document::eval(SCRIPT);
    });
}

/// Delays and margins in milliseconds and pixels. `SHOW_DELAY` is about the system's. Within
/// `CHAIN_MS` of a hidden tooltip, the next one shows at once, as the pointer runs along a toolbar,
/// except on the file tree's rows.
/// A shown tooltip checks every `GONE_CHECK_MS` that its element is still in the page: removing it
/// under a still pointer sends no pointer event.
const SCRIPT: &str = include_str!("tooltip.js");
