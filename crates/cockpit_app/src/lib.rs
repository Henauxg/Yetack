//! The app's state and logic, shared by the desktop and mobile apps: the state and the pure
//! functions that change it, the servers it keeps and the preferences, and what turns the daemon's
//! data into what a window shows. Nothing here draws.

pub mod daemon_label;
pub mod format;
pub mod keymap;
pub mod machine;
pub mod machine_config;
pub mod path_style;
pub mod perf;
pub mod prefs;
pub mod render;
#[cfg(feature = "sample")]
pub mod sample;
pub mod state;
pub mod terminal_page;
pub mod version_order;
