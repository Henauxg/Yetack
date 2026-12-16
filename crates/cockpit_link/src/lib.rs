//! Keeps the apps' shared state in step with the daemons: each machine's session, the requests the
//! app makes and those the answers lead to. Each app gives what only it does through a [`Shell`]:
//! its notifications, its terminals, where it shows a machine's load, and when a session stops
//! for it.

mod link;
mod message;
mod serve;
mod shell;
mod sign_in;
mod sign_in_listener;

pub use link::{Link, Router, change, refuse};
pub use message::{LinkMessage, ToLink};
pub use serve::{Ended, serve};
pub use shell::{Shell, TerminalOutput};
pub use sign_in::drive_sign_ins;
