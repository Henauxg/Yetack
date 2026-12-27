//! The daemon that the update and install tests copy: the built one, stripped of its debug info,
//! which is a large part of a debug build. Each test copies the daemon several times.

use std::fs;
use std::path::Path;
use std::process::{self, Command};

/// The path of a copy of the built daemon without its debug info, made for the test binary named
/// `test`, or the built daemon's when `objcopy` is missing or fails.
pub fn path(test: &str) -> String {
    let built = env!("CARGO_BIN_EXE_yetack");
    let stripped = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("yetack-stripped-{test}"));
    // Another run of the same tests may strip at the same time: each writes a file of its own,
    // then moves it in place.
    let own = stripped.with_extension(process::id().to_string());
    let made = Command::new("objcopy")
        .arg("--strip-debug")
        .arg(built)
        .arg(&own)
        .status()
        .is_ok_and(|status| status.success())
        && fs::rename(&own, &stripped).is_ok();
    if made {
        stripped.to_string_lossy().into_owned()
    } else {
        // A failed strip may leave its file: the tests then run with the built daemon, slower.
        let _ = fs::remove_file(&own);
        built.to_owned()
    }
}
