use std::path::PathBuf;

use cpal::SampleFormat;

use crate::processor::NoGpu;

/// Why dictation could not go on.
#[derive(Debug, thiserror::Error)]
pub enum VoiceError {
    #[error("this computer has no microphone")]
    NoMicrophone,
    #[error("the microphone: {0}")]
    Microphone(#[from] cpal::Error),
    #[error("the microphone stopped: {0}")]
    MicrophoneStopped(cpal::Error),
    #[error("the microphone's sample format, {0:?}, is not supported")]
    SampleFormat(SampleFormat),
    #[error("the speech model {} is missing", .0.display())]
    MissingModel(PathBuf),
    #[error("the speech model: {0}")]
    Model(#[from] transcribe_cpp::Error),
    /// The model runs only on a GPU, and none can run it: `None` when the switch in Settings
    /// keeps the GPU off.
    #[error("{}", needs_gpu(.0.as_ref()))]
    NeedsGpu(Option<NoGpu>),
    #[error("the speech library found no CPU module to run on: {0}")]
    Backends(String),
    #[error("the speech library is version {loaded}, and this app needs {built}")]
    LibraryVersion { loaded: String, built: String },
    #[error("dictation stopped working")]
    WorkerGone,
}

fn needs_gpu(why: Option<&NoGpu>) -> String {
    match why {
        None => "Whisper turbo runs only on a GPU, and the GPU is off in Settings".to_owned(),
        Some(why) => format!("Whisper turbo runs only on a GPU, and {why}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whisper_without_a_gpu_says_why() {
        assert_eq!(
            VoiceError::NeedsGpu(None).to_string(),
            "Whisper turbo runs only on a GPU, and the GPU is off in Settings"
        );
        assert_eq!(
            VoiceError::NeedsGpu(Some(NoGpu::NoneFound)).to_string(),
            "Whisper turbo runs only on a GPU, and no dedicated GPU was found"
        );
    }
}
