use std::path::{Path, PathBuf};

use transcribe_cpp::{
    Backend, Device, DeviceType, Model, ModelOptions, RunOptions, Session, SessionOptions,
    VadOptions, VadSession,
};

use crate::catalog::{SILERO, SpeechModel};
use crate::library::{self, Modules};
use crate::processor::{self, NoGpu, Processor, Runs};
use crate::samples;
use crate::utterance::{SpeechCheck, Transcribe};
use crate::voice_error::VoiceError;

/// The speech models, loaded. The weights are memory-mapped from their files, or copied to the
/// GPU.
pub(crate) struct Models {
    /// The model `speech` runs.
    pub(crate) model: SpeechModel,
    /// What the recording that loaded them asked for.
    pub(crate) processor: Processor,
    pub(crate) runs: Runs,
    pub(crate) speech: Speech,
    pub(crate) detector: SpeechDetector,
}

/// The model that writes the text.
pub(crate) struct Speech {
    session: Session,
}

/// Silero, which tells speech from other sounds. It always runs on the CPU, where it is small
/// and fast.
pub(crate) struct SpeechDetector {
    session: VadSession,
}

/// The audio a model runs once on the GPU after loading: a model that fails there then runs on
/// the CPU, and the driver compiles its pipelines before the first words.
const WARM_UP: usize = samples(1000);

impl Models {
    pub(crate) fn load(
        folder: &Path,
        model: SpeechModel,
        processor: Processor,
        threads: usize,
    ) -> Result<Self, VoiceError> {
        transcribe_cpp::disable_logging();
        let modules = library::init_backends(processor)?;
        let file = present(folder, model.file().name)?;
        let silero_file = present(folder, SILERO.name)?;
        let options = SessionOptions {
            n_threads: i32::try_from(threads).unwrap_or(4),
            ..Default::default()
        };
        let devices = match modules {
            Modules::WithGpu => transcribe_cpp::devices(),
            Modules::CpuOnly => Vec::new(),
        };
        let vulkan = devices
            .into_iter()
            .filter(|device| device.kind == "vulkan")
            .map(|device| (device.device_type, device));
        let (speech, runs) = match choose(processor, modules, processor::gpu_built(), vulkan) {
            Choice::Cpu => (Speech::on_cpu(&file, &options)?, Runs::Cpu),
            Choice::CpuInstead(why) => (Speech::on_cpu(&file, &options)?, Runs::CpuInstead(why)),
            Choice::Gpu(device) => {
                let gpu = gpu_name(&device);
                match Speech::on_gpu(&file, device, &options) {
                    Ok(speech) => (speech, Runs::Gpu(gpu)),
                    Err(error) => {
                        tracing::warn!("the speech model failed on {gpu}: {error}");
                        let why = NoGpu::Failed {
                            gpu,
                            error: error.to_string(),
                        };
                        (Speech::on_cpu(&file, &options)?, Runs::CpuInstead(why))
                    }
                }
            }
        };
        let silero = Model::load_with(silero_file, &cpu())?;
        Ok(Self {
            model,
            processor,
            runs,
            speech,
            detector: SpeechDetector {
                session: silero.vad_session()?,
            },
        })
    }
}

/// Where the speech model loads.
#[derive(Debug, PartialEq, Eq)]
enum Choice<G> {
    Cpu,
    Gpu(G),
    CpuInstead(NoGpu),
}

/// The GPU among `gpus` that the speech model loads on, or why it loads on the CPU. `built` says
/// whether this build has the GPU's module.
fn choose<G>(
    processor: Processor,
    modules: Modules,
    built: bool,
    gpus: impl IntoIterator<Item = (DeviceType, G)>,
) -> Choice<G> {
    match processor {
        Processor::Cpu => Choice::Cpu,
        Processor::Gpu if !built => Choice::CpuInstead(NoGpu::NotBuilt),
        Processor::Gpu if modules == Modules::CpuOnly => Choice::CpuInstead(NoGpu::Restart),
        Processor::Gpu => gpus
            .into_iter()
            .find(|(kind, _)| *kind == DeviceType::Gpu)
            .map_or(Choice::CpuInstead(NoGpu::NoneFound), |(_, gpu)| {
                Choice::Gpu(gpu)
            }),
    }
}

/// The GPU's name for the user, such as "NVIDIA GeForce RTX 4070".
fn gpu_name(device: &Device) -> String {
    if device.description.trim().is_empty() {
        device.name.clone()
    } else {
        device.description.trim().to_owned()
    }
}

fn cpu() -> ModelOptions {
    ModelOptions {
        backend: Backend::Cpu,
        ..Default::default()
    }
}

fn present(folder: &Path, name: &str) -> Result<PathBuf, VoiceError> {
    let path = folder.join(name);
    if path.is_file() {
        Ok(path)
    } else {
        Err(VoiceError::MissingModel(path))
    }
}

impl Speech {
    fn on_cpu(file: &Path, session: &SessionOptions) -> Result<Self, VoiceError> {
        Ok(Self {
            session: Model::load_with(file, &cpu())?.session_with(session)?,
        })
    }

    fn on_gpu(file: &Path, gpu: Device, session: &SessionOptions) -> Result<Self, VoiceError> {
        let options = ModelOptions {
            backend: Backend::Vulkan,
            device: Some(gpu),
            ..Default::default()
        };
        let mut speech = Self {
            session: Model::load_with(file, &options)?.session_with(session)?,
        };
        speech.transcribe(&[0.0; WARM_UP])?;
        Ok(speech)
    }
}

impl Transcribe for Speech {
    fn transcribe(&mut self, pcm: &[f32]) -> Result<String, VoiceError> {
        // Parakeet Ultra ignores a language hint, so a word can still come out in another one.
        // Parakeet unified EN knows only English.
        Ok(self.session.run(pcm, &RunOptions::default())?.text)
    }
}

impl SpeechCheck for SpeechDetector {
    fn has_speech(&mut self, pcm: &[f32]) -> Result<bool, VoiceError> {
        Ok(!self
            .session
            .run(pcm, &VadOptions::default())?
            .segments
            .is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GPUS: [(DeviceType, &str); 3] = [
        (DeviceType::Igpu, "laptop graphics"),
        (DeviceType::Gpu, "first card"),
        (DeviceType::Gpu, "second card"),
    ];

    #[test]
    fn the_model_takes_the_first_dedicated_gpu() {
        let chosen = choose(Processor::Gpu, Modules::WithGpu, true, GPUS);

        assert_eq!(chosen, Choice::Gpu("first card"));
    }

    #[test]
    fn integrated_graphics_alone_leave_the_model_on_the_cpu() {
        let chosen = choose(
            Processor::Gpu,
            Modules::WithGpu,
            true,
            [
                (DeviceType::Igpu, "laptop graphics"),
                (DeviceType::Cpu, "cpu"),
            ],
        );

        assert_eq!(chosen, Choice::CpuInstead(NoGpu::NoneFound));
    }

    #[test]
    fn the_cpu_asked_for_takes_no_gpu() {
        let chosen = choose(Processor::Cpu, Modules::WithGpu, true, GPUS);

        assert_eq!(chosen, Choice::Cpu);
    }

    #[test]
    fn the_gpu_asked_for_says_why_the_cpu_runs_instead() {
        let not_built = choose(Processor::Gpu, Modules::WithGpu, false, GPUS);
        let left_out = choose(Processor::Gpu, Modules::CpuOnly, true, GPUS);

        assert_eq!(not_built, Choice::CpuInstead(NoGpu::NotBuilt));
        assert_eq!(left_out, Choice::CpuInstead(NoGpu::Restart));
    }
}
