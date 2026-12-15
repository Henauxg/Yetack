//! transcribe.cpp's shared library: its version, and the modules beside it.

use std::path::Path;
use std::sync::OnceLock;

use transcribe_cpp::BackendMask;

use crate::processor::Processor;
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

/// The modules registered in this process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Modules {
    CpuOnly,
    /// The CPU's and the GPU's, where this build has a GPU module and the computer a driver for
    /// it.
    WithGpu,
}

/// Registers the modules that sit beside the library: the CPU modules, from which it picks the
/// best one this CPU runs, and the GPU's unless `processor` is the CPU. ggml keeps them for the
/// whole process, so this runs once, before the first model loads, and the first call decides.
/// Leaving the GPU's out keeps its driver out of the process, which a broken driver needs.
pub(crate) fn init_backends(processor: Processor) -> Result<Modules, VoiceError> {
    static DONE: OnceLock<Result<Modules, String>> = OnceLock::new();
    DONE.get_or_init(|| {
        let (mask, modules) = match processor {
            Processor::Cpu => (BackendMask::CPU, Modules::CpuOnly),
            Processor::Gpu => (BackendMask::ALL, Modules::WithGpu),
        };
        transcribe_cpp::init_backends_with(None::<&Path>, mask)
            .map(|()| modules)
            .map_err(|error| error.to_string())
    })
    .clone()
    .map_err(VoiceError::Backends)
}
