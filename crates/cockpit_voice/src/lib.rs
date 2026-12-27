//! Dictation: records the microphone and turns speech into text on this computer.
//!
//! [`Voice`] owns a worker thread, which loads the speech models on the first recording and
//! drops them after a while unused, unless [`Voice::keep_loaded`] loads them at once and keeps
//! them. [`Voice::start`] records until [`Voice::stop`] or [`Voice::cancel`], and reports the
//! level and the text as [`Event`]s.
//!
//! On a GPU, the driver compiles the model's code the first time, which takes seconds. The
//! worker then warms the model up on silences of several lengths before the first words.
//!
//! The speech is cut at its pauses. Each finished segment is transcribed while the user goes on.
//! Where that is fast enough, it is transcribed together with the last seconds before it. When the
//! recording stops, only that audio is left. Silero checks each segment and skips the ones without
//! speech, and the text drops filler words (um, uh). The investigation behind these choices is in
//! docs/voice/investigation.md.

mod catalog;
mod fillers;
mod gpu_marker;
mod level_control;
mod library;
mod live_text;
mod microphone;
mod models;
mod passage_limit;
mod pauses;
mod processor;
mod resampler;
mod utterance;
mod voice;
mod voice_error;

pub use catalog::{ModelFile, SILERO, SpeechModel};
pub use gpu_marker::GpuMarker;
pub use library::check_library;
pub use live_text::LiveText;
pub use microphone::{Microphones, microphones};
pub use models::GPU_MEMORY;
pub use processor::{NoGpu, Processor, Runs, gpu_built};
pub use voice::{Event, Language, LiveRefresh, Missing, RecordingOptions, Voice, supported};
pub use voice_error::VoiceError;

/// The rate of the audio the models take.
const SAMPLE_RATE: u32 = 16_000;

/// Samples in `ms` milliseconds of audio at [`SAMPLE_RATE`].
const fn samples(ms: u32) -> usize {
    (SAMPLE_RATE / 1000 * ms) as usize
}
