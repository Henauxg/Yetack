//! What the window and the Android app share at their launch.

pub const STYLESHEET: &str = include_str!("style.css");

/// The theme's background, so that nothing flashes white before the page draws.
pub const BACKGROUND: (u8, u8, u8, u8) = (24, 24, 24, 255);

pub fn page_head() -> String {
    format!("<style>{STYLESHEET}</style>")
}
