//! Passes on the folders of transcribe.cpp's shared library to the app's build script, as
//! `DEP_COCKPIT_VOICE_LIB_DIR` and `DEP_COCKPIT_VOICE_RUNTIME_DIR`: a dependency's metadata
//! reaches only the crate right above it. On Unix it also gives this crate's tests and examples a
//! run path to the library, since the one transcribe-cpp-sys sets reaches only its own binaries.
//! On Windows, `cargo test` and `cargo run` find the DLLs on `PATH`, where cargo puts the link
//! path transcribe-cpp-sys gives.

use std::path::Path;

const LIB_DIR_VAR: &str = "DEP_TRANSCRIBE_CPP_LIB_DIR";
const RUNTIME_DIR_VAR: &str = "DEP_TRANSCRIBE_CPP_RUNTIME_DIR";

fn main() {
    println!("cargo:rerun-if-env-changed={LIB_DIR_VAR}");
    println!("cargo:rerun-if-env-changed={RUNTIME_DIR_VAR}");
    let windows = std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows");
    if let Some(runtime_dir) = std::env::var_os(RUNTIME_DIR_VAR) {
        println!("cargo:runtime_dir={}", Path::new(&runtime_dir).display());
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
