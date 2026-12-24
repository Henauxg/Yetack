//! What both apps' pages draw terminals with: ghostty-web, and the page scripts' shared parts.
//! Each app joins [`SCREEN_SCRIPT`] in front of its own script, which has its layout and its
//! input.

/// ghostty-web 0.4.0, an ES module that holds its WebAssembly inline. See
/// `assets/ghostty-web/README.md`.
pub const GHOSTTY_WEB: &str = include_str!("../assets/ghostty-web/ghostty-web.js");

/// Takes the hyperlinks out of a terminal's output, writes and replays output, pastes, finds web
/// addresses, and draws only what changed. The script joined after it defines `send`.
pub const SCREEN_SCRIPT: &str = concat!(
    include_str!("terminal_page/osc8_filter.js"),
    include_str!("terminal_page/terminal_screen.js")
);

/// How long a terminal's box stays the same size before the terminal fits it, in milliseconds:
/// past the opening animation of what holds it.
pub const FIT_SETTLE_MS: u32 = 180;
