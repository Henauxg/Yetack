//! The words of the `yetack` command line that the app knows too.

/// The command line's program, which the app also runs over SSH and names on its screens.
pub const PROGRAM: &str = "yetack";
/// The `yetack` subcommand that runs the daemon behind its socket.
pub const SERVE_SUBCOMMAND: &str = "serve";
/// The end of what `yetack bridge` says when no daemon listens on its socket, which the app looks
/// for to offer a start of the daemon.
pub const NOT_SERVING_HINT: &str = "is `yetack serve` running?";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bridges_hint_names_the_command_that_runs_the_daemon() {
        assert!(NOT_SERVING_HINT.contains(&format!("`{PROGRAM} {SERVE_SUBCOMMAND}`")));
    }
}
