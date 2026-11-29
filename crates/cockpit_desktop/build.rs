//! Links the app to dictation's shared library, transcribe.cpp, with the `voice` feature.
//!
//! - On Windows the binary loads transcribe.dll at its first call into it (`/DELAYLOAD`), so it
//!   starts without the DLL. The app loads the DLL from its own folder before that call
//!   (`speech_library`), and turns dictation off when it does not load. The tests load it from
//!   the build's folder of the library, `SPEECH_LIBRARY_DIR`, since cargo's build folder layout
//!   decides whether a copy sits beside them.
//! - On Unix the binary and its tests get a run path to the library's folder in the build, which
//!   the packages replace with their own (contrib/release/build.sh, flake.nix).

use std::path::Path;

const LIB_DIR_VAR: &str = "DEP_COCKPIT_VOICE_LIB_DIR";
const RUNTIME_DIR_VAR: &str = "DEP_COCKPIT_VOICE_RUNTIME_DIR";

fn main() {
    println!("cargo:rerun-if-env-changed={LIB_DIR_VAR}");
    println!("cargo:rerun-if-env-changed={RUNTIME_DIR_VAR}");
    if std::env::var_os("CARGO_FEATURE_VOICE").is_none() {
        return;
    }
    let target = |name: &str| std::env::var(name).unwrap_or_default();
    if target("CARGO_CFG_TARGET_OS") == "windows" {
        if target("CARGO_CFG_TARGET_ENV") == "msvc" {
            println!("cargo:rustc-link-arg-bin=yetack-desktop=/DELAYLOAD:transcribe.dll");
            println!("cargo:rustc-link-arg-bin=yetack-desktop=delayimp.lib");
        }
        if let Some(runtime_dir) = std::env::var_os(RUNTIME_DIR_VAR) {
            let runtime_dir = Path::new(&runtime_dir).display();
            println!("cargo:rustc-env=SPEECH_LIBRARY_DIR={runtime_dir}");
        }
    } else if let Some(lib_dir) = std::env::var_os(LIB_DIR_VAR) {
        let lib_dir = Path::new(&lib_dir).display();
        println!("cargo:rustc-link-arg=-Wl,-rpath,{lib_dir}");
    }
}
