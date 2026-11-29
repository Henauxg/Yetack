//! transcribe.cpp's shared library: its version, and the CPU modules beside it.

use std::sync::OnceLock;

use crate::voice_error::VoiceError;

/// Checks that the speech library is the version this crate is built for, whose calls it makes.
/// A program that delay-loads the library loads it first: a call into a library that does not
/// load ends the process.
pub fn check_library() -> Result<(), VoiceError> {
    let loaded = transcribe_cpp::version();
    let built = transcribe_cpp::compiled_version();
    if loaded == built {
        Ok(())
    } else {
        Err(VoiceError::LibraryVersion { loaded, built })
    }
}

/// Registers the CPU modules that sit beside the library, from which it picks the best one this
/// CPU runs. ggml keeps them for the whole process, so this runs once, before the first model
/// loads.
pub(crate) fn init_backends() -> Result<(), VoiceError> {
    static DONE: OnceLock<Result<(), String>> = OnceLock::new();
    DONE.get_or_init(|| transcribe_cpp::init_backends_default().map_err(|error| error.to_string()))
        .clone()
        .map_err(VoiceError::Backends)
}
