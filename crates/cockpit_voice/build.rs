//! Passes on the folders of transcribe.cpp's shared library to the app's build script, as
//! `DEP_COCKPIT_VOICE_LIB_DIR` and `DEP_COCKPIT_VOICE_RUNTIME_DIR`: a dependency's metadata
//! reaches only the crate right above it. It also leads this crate's tests and examples to the
//! library, since what transcribe-cpp-sys links reaches only its own binaries: a run path on
//! Unix, and on Windows a link path, which cargo puts on `PATH` for `cargo test` and `cargo run`.
//! transcribe-cpp-sys copies the DLLs beside the test programs only in cargo's old build folder
//! layout.

use std::path::Path;

const LIB_DIR_VAR: &str = "DEP_TRANSCRIBE_CPP_LIB_DIR";
const RUNTIME_DIR_VAR: &str = "DEP_TRANSCRIBE_CPP_RUNTIME_DIR";

fn main() {
    println!("cargo:rerun-if-env-changed={LIB_DIR_VAR}");
    println!("cargo:rerun-if-env-changed={RUNTIME_DIR_VAR}");
    let windows = std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows");
    if let Some(runtime_dir) = std::env::var_os(RUNTIME_DIR_VAR) {
        let runtime_dir = Path::new(&runtime_dir).display();
        println!("cargo:runtime_dir={runtime_dir}");
        if windows {
            println!("cargo:rustc-link-search=native={runtime_dir}");
        }
    }
    let Some(lib_dir) = std::env::var_os(LIB_DIR_VAR) else {
        return;
    };
    let lib_dir = Path::new(&lib_dir).display();
    println!("cargo:lib_dir={lib_dir}");
    if !windows {
        println!("cargo:rustc-link-arg=-Wl,-rpath,{lib_dir}");
    }
}
