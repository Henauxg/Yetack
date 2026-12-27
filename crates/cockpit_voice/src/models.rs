use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use transcribe_cpp::{
    Backend, Device, DeviceType, Feature, Model, ModelOptions, RunExtension, RunOptions, Session,
    SessionOptions, VadOptions, VadSession, WhisperRunOptions,
};

use crate::catalog::{SILERO, SpeechModel};
use crate::gpu_marker::GpuMarker;
use crate::library::{self, Modules};
use crate::passage_limit::PassageLimit;
use crate::processor::{self, NoGpu, Processor, Runs};
use crate::samples;
use crate::utterance::{SpeechCheck, Transcribe};
use crate::voice::Language;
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
    /// The warm-up's steps still to run on the GPU, after a probe that found the driver's cache
    /// empty.
    warm_up_left: usize,
    /// In place during each warm-up step, which compiles code the GPU has not run yet.
    marker: GpuMarker,
    /// The model's file and its session's options, to load it on the CPU if a warm-up step fails
    /// on the GPU.
    file: PathBuf,
    options: SessionOptions,
}

/// The model that writes the text.
pub(crate) struct Speech {
    session: Session,
    model: SpeechModel,
    /// Whether the model takes a vocabulary: the Parakeet models with a transducer head, and
    /// Whisper.
    vocabulary: bool,
    /// What each run asks.
    run: RunOptions,
    passage_limit: PassageLimit,
}

/// Silero, which tells speech from other sounds. It always runs on the CPU, where it is small
/// and fast.
pub(crate) struct SpeechDetector {
    session: VadSession,
}

/// How far the warm-up is: `done` steps of `of`, the probe included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WarmUpSteps {
    pub(crate) done: usize,
    pub(crate) of: usize,
}

/// The silence a model runs first on the GPU after loading, timed. A model that fails there runs
/// on the CPU instead.
const PROBE_MS: u32 = 500;
/// A probe slower than this found the driver's cache empty, as after an install or a driver
/// update: 1.5 to 2.2 s against under 40 ms on an RTX 4070.
const COLD_PROBE: Duration = Duration::from_millis(300);
/// The silences the warm-up runs after a cold probe, in ms. The driver compiles more pipelines
/// each time a segment grows past one of these lengths, so running each once compiles them all
/// before the first words (docs/voice/investigation.md, "The GPU's first runs").
const LADDER_MS: [u32; 6] = [1000, 2000, 2500, 4000, 8000, 16_000];
/// The memory a GPU must have free to take the speech model: the Parakeet models use 0.7 GB of it,
/// and Whisper turbo 1.02 GB.
pub const GPU_MEMORY: u64 = 1_500_000_000;

/// transcribe.cpp stops a Whisper run after 256 tokens, without an error, so a text this long may
/// lack its end. The margin is there because tokenizing a text again can give fewer tokens.
const WHISPER_NEAR_LIMIT_TOKENS: usize = 240;

impl Models {
    /// Loads the models, with `marker` in place while the GPU may run.
    pub(crate) fn load(
        folder: &Path,
        model: SpeechModel,
        processor: Processor,
        threads: usize,
        marker: &GpuMarker,
    ) -> Result<Self, VoiceError> {
        match processor {
            Processor::Gpu => {
                marker.around(|| Self::load_now(folder, model, processor, threads, marker))
            }
            Processor::Cpu => Self::load_now(folder, model, processor, threads, marker),
        }
    }

    fn load_now(
        folder: &Path,
        model: SpeechModel,
        processor: Processor,
        threads: usize,
        marker: &GpuMarker,
    ) -> Result<Self, VoiceError> {
        // Before the library starts: with the CPU asked for, it would register the CPU's modules
        // alone, which keeps the GPU out until the app restarts.
        if model.needs_gpu() && processor == Processor::Cpu {
            return Err(VoiceError::NeedsGpu(None));
        }
        transcribe_cpp::disable_logging();
        let modules = library::init_backends(processor)?;
        let file = present(folder, model.file().name)?;
        let silero_file = present(folder, SILERO.name)?;
        let options = SessionOptions {
            n_threads: i32::try_from(threads).unwrap_or(4),
            ..Default::default()
        };
        let mut warm_up_left = 0;
        let choice = choose(processor, modules, processor::gpu_built(), vulkan(modules));
        if model.needs_gpu() {
            match &choice {
                Choice::Gpu(_) => {}
                Choice::Cpu => return Err(VoiceError::NeedsGpu(None)),
                Choice::CpuInstead(why) => return Err(VoiceError::NeedsGpu(Some(why.clone()))),
            }
        }
        let (speech, runs) = match choice {
            Choice::Cpu => (Speech::on_cpu(&file, &options, model)?, Runs::Cpu),
            Choice::CpuInstead(why) => (
                Speech::on_cpu(&file, &options, model)?,
                Runs::CpuInstead(why),
            ),
            Choice::Gpu(device) => {
                let gpu = gpu_name(&device);
                match Speech::on_gpu(&file, device, &options, model) {
                    Ok((speech, probe)) => {
                        tracing::info!("the speech model's first run on {gpu} took {probe:?}");
                        warm_up_left = steps_after(probe);
                        (speech, Runs::Gpu(gpu))
                    }
                    Err(error) => {
                        tracing::warn!("the speech model failed on {gpu}: {error}");
                        let why = NoGpu::Failed {
                            gpu,
                            error: error.to_string(),
                        };
                        if model.needs_gpu() {
                            return Err(VoiceError::NeedsGpu(Some(why)));
                        }
                        (
                            Speech::on_cpu(&file, &options, model)?,
                            Runs::CpuInstead(why),
                        )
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
            warm_up_left,
            marker: marker.clone(),
            file,
            options,
        })
    }

    /// How far the warm-up is, while it has steps left.
    pub(crate) fn warming(&self) -> Option<WarmUpSteps> {
        let of = LADDER_MS.len() + 1;
        (self.warm_up_left > 0).then(|| WarmUpSteps {
            done: of - self.warm_up_left,
            of,
        })
    }

    /// Runs the warm-up's next step. A step that fails on the GPU moves the model to the CPU, as a
    /// load that fails there does.
    pub(crate) fn warm_up_step(&mut self) -> Result<(), VoiceError> {
        let Some(&ms) = LADDER_MS.get(LADDER_MS.len() - self.warm_up_left) else {
            return Ok(());
        };
        self.warm_up_left -= 1;
        let speech = &mut self.speech;
        let warmed = self
            .marker
            .around(|| speech.transcribe(&vec![0.0; samples(ms)]));
        let Err(error) = warmed else {
            if self.warm_up_left == 0 {
                tracing::info!("the speech model warmed up, and runs {}", self.runs);
            }
            return Ok(());
        };
        let Runs::Gpu(gpu) = &self.runs else {
            return Err(error);
        };
        tracing::warn!("the speech model failed on {gpu}: {error}");
        let why = NoGpu::Failed {
            gpu: gpu.clone(),
            error: error.to_string(),
        };
        self.warm_up_left = 0;
        if self.model.needs_gpu() {
            return Err(VoiceError::NeedsGpu(Some(why)));
        }
        self.speech = Speech::on_cpu(&self.file, &self.options, self.model)?;
        self.runs = Runs::CpuInstead(why);
        Ok(())
    }
}

/// Where the speech model would run on `processor`, without loading it. The CPU leaves the
/// library alone: registering only its modules now would keep the GPU out until the app
/// restarts.
pub(crate) fn expected(processor: Processor, marker: &GpuMarker) -> Result<Runs, VoiceError> {
    if processor == Processor::Cpu {
        return Ok(Runs::Cpu);
    }
    transcribe_cpp::disable_logging();
    // Registering the GPU's module loads its driver.
    marker.around(|| {
        let modules = library::init_backends(processor)?;
        Ok(
            match choose(processor, modules, processor::gpu_built(), vulkan(modules)) {
                Choice::Cpu => Runs::Cpu,
                Choice::Gpu(device) => Runs::Gpu(gpu_name(&device)),
                Choice::CpuInstead(why) => Runs::CpuInstead(why),
            },
        )
    })
}

/// The devices Vulkan lists, when its module is registered.
fn vulkan(modules: Modules) -> impl Iterator<Item = Listed<Device>> {
    let devices = match modules {
        Modules::WithGpu => transcribe_cpp::devices(),
        Modules::CpuOnly => Vec::new(),
    };
    devices
        .into_iter()
        .filter(|device| device.kind == "vulkan")
        .map(|device| Listed {
            device_type: device.device_type,
            memory_free: device.memory_free,
            name: gpu_name(&device),
            device,
        })
}

/// The warm-up's steps left after a probe that took `probe`: the whole ladder on a cold driver
/// cache, none on a warm one.
fn steps_after(probe: Duration) -> usize {
    if probe > COLD_PROBE {
        LADDER_MS.len()
    } else {
        0
    }
}

/// Where the speech model loads.
#[derive(Debug, PartialEq, Eq)]
enum Choice<G> {
    Cpu,
    Gpu(G),
    CpuInstead(NoGpu),
}

/// A device that Vulkan lists, as [`choose`] weighs it.
struct Listed<D> {
    device_type: DeviceType,
    /// In bytes.
    memory_free: u64,
    name: String,
    device: D,
}

/// The GPU among `listed` that the speech model loads on, or why it loads on the CPU. `built`
/// says whether this build has the GPU's module.
fn choose<D>(
    processor: Processor,
    modules: Modules,
    built: bool,
    listed: impl IntoIterator<Item = Listed<D>>,
) -> Choice<D> {
    match processor {
        Processor::Cpu => Choice::Cpu,
        Processor::Gpu if !built => Choice::CpuInstead(NoGpu::NotBuilt),
        Processor::Gpu if modules == Modules::CpuOnly => Choice::CpuInstead(NoGpu::Restart),
        Processor::Gpu => {
            let mut why = NoGpu::NoneFound;
            for gpu in listed {
                if gpu.device_type != DeviceType::Gpu {
                    continue;
                }
                if gpu.memory_free >= GPU_MEMORY {
                    return Choice::Gpu(gpu.device);
                }
                if why == NoGpu::NoneFound {
                    why = NoGpu::LowMemory {
                        gpu: gpu.name,
                        free: gpu.memory_free,
                    };
                }
            }
            Choice::CpuInstead(why)
        }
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
    fn load(
        file: &Path,
        options: &ModelOptions,
        session: &SessionOptions,
        model: SpeechModel,
        passage_limit: PassageLimit,
    ) -> Result<Self, VoiceError> {
        let loaded = Model::load_with(file, options)?;
        let vocabulary = loaded.supports(Feature::Vocabulary);
        Ok(Self {
            session: loaded.session_with(session)?,
            model,
            vocabulary,
            run: run_options(model, vocabulary, &[], Language::default()),
            passage_limit,
        })
    }

    fn on_cpu(
        file: &Path,
        session: &SessionOptions,
        model: SpeechModel,
    ) -> Result<Self, VoiceError> {
        Self::load(file, &cpu(), session, model, PassageLimit::on_cpu())
    }

    /// Loads the model on `gpu`, runs the probe, and returns the model with the probe's time.
    fn on_gpu(
        file: &Path,
        gpu: Device,
        session: &SessionOptions,
        model: SpeechModel,
    ) -> Result<(Self, Duration), VoiceError> {
        let options = ModelOptions {
            backend: Backend::Vulkan,
            device: Some(gpu),
            ..Default::default()
        };
        let mut speech = Self::load(file, &options, session, model, PassageLimit::on_gpu(model))?;
        let started = Instant::now();
        speech.transcribe(&vec![0.0; samples(PROBE_MS)])?;
        Ok((speech, started.elapsed()))
    }
}

impl Speech {
    /// What the next runs ask: the project's hints, and the language Whisper writes.
    pub(crate) fn prepare(&mut self, hints: &[String], language: Language) {
        self.run = run_options(self.model, self.vocabulary, hints, language);
    }
}

/// The options of each run of `model`: the hints as its vocabulary when it takes one, and for
/// Whisper, its language and a single decode. Whisper's fallback to higher temperatures decodes
/// short segments with hints up to 6 times, so a final text takes seconds
/// (docs/voice/investigation.md, "The GPU for the app's models, hints and languages").
fn run_options(
    model: SpeechModel,
    vocabulary: bool,
    hints: &[String],
    language: Language,
) -> RunOptions {
    let mut run = RunOptions::default();
    if vocabulary {
        run.vocabulary = hints.to_vec();
    }
    // Parakeet Ultra ignores a language, so a word can still come out in another one. Parakeet
    // unified EN knows only English.
    if model == SpeechModel::WhisperTurbo {
        run.language = match language {
            Language::English => Some("en".to_owned()),
            Language::Detect => None,
        };
        run.family = Some(RunExtension::Whisper(WhisperRunOptions {
            temperature_inc: Some(0.0),
            ..Default::default()
        }));
    }
    run
}

impl Transcribe for Speech {
    fn transcribe(&mut self, pcm: &[f32]) -> Result<String, VoiceError> {
        let started = Instant::now();
        let text = self.session.run(pcm, &self.run)?.text;
        self.passage_limit.timed(pcm.len(), started.elapsed());
        Ok(text)
    }

    fn longest_passage(&self) -> usize {
        self.passage_limit.limit()
    }

    fn cut_short(&self, text: &str) -> bool {
        self.model == SpeechModel::WhisperTurbo
            && self
                .session
                .model()
                .tokenize(text)
                .is_ok_and(|tokens| tokens.len() >= WHISPER_NEAR_LIMIT_TOKENS)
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

    /// A device with `free_mb` megabytes free, which its name stands for.
    fn listed(device_type: DeviceType, free_mb: u64, name: &'static str) -> Listed<&'static str> {
        Listed {
            device_type,
            memory_free: free_mb * 1_000_000,
            name: name.to_owned(),
            device: name,
        }
    }

    fn gpus() -> [Listed<&'static str>; 3] {
        [
            listed(DeviceType::Igpu, 8_000, "laptop graphics"),
            listed(DeviceType::Gpu, 8_000, "first card"),
            listed(DeviceType::Gpu, 8_000, "second card"),
        ]
    }

    #[test]
    fn the_model_takes_the_first_dedicated_gpu() {
        let chosen = choose(Processor::Gpu, Modules::WithGpu, true, gpus());

        assert_eq!(chosen, Choice::Gpu("first card"));
    }

    #[test]
    fn a_gpu_short_of_memory_gives_way_to_the_next() {
        let chosen = choose(
            Processor::Gpu,
            Modules::WithGpu,
            true,
            [
                listed(DeviceType::Gpu, 1_400, "first card"),
                listed(DeviceType::Gpu, 1_500, "second card"),
            ],
        );

        assert_eq!(chosen, Choice::Gpu("second card"));
    }

    #[test]
    fn gpus_short_of_memory_leave_the_model_on_the_cpu() {
        let chosen = choose(
            Processor::Gpu,
            Modules::WithGpu,
            true,
            [
                listed(DeviceType::Igpu, 8_000, "laptop graphics"),
                listed(DeviceType::Gpu, 900, "first card"),
                listed(DeviceType::Gpu, 0, "second card"),
            ],
        );

        let short = NoGpu::LowMemory {
            gpu: "first card".to_owned(),
            free: 900_000_000,
        };
        assert_eq!(chosen, Choice::CpuInstead(short));
    }

    #[test]
    fn integrated_graphics_alone_leave_the_model_on_the_cpu() {
        let chosen = choose(
            Processor::Gpu,
            Modules::WithGpu,
            true,
            [
                listed(DeviceType::Igpu, 8_000, "laptop graphics"),
                listed(DeviceType::Cpu, 8_000, "cpu"),
            ],
        );

        assert_eq!(chosen, Choice::CpuInstead(NoGpu::NoneFound));
    }

    #[test]
    fn only_a_probe_slowed_by_the_driver_runs_the_ladder() {
        assert_eq!(steps_after(Duration::from_millis(37)), 0);
        assert_eq!(steps_after(Duration::from_millis(1565)), LADDER_MS.len());
    }

    #[test]
    fn the_hints_go_to_a_model_that_takes_a_vocabulary() {
        let hints = vec!["tokio".to_owned(), "cockpit_daemon".to_owned()];

        let parakeet = run_options(
            SpeechModel::Ultra,
            /* vocabulary */ true,
            &hints,
            Language::English,
        );
        let without = run_options(
            SpeechModel::UnifiedEn,
            /* vocabulary */ false,
            &hints,
            Language::English,
        );

        assert_eq!(parakeet.vocabulary, hints);
        assert_eq!(parakeet.language, None, "Ultra picks the language itself");
        assert!(parakeet.family.is_none());
        assert!(without.vocabulary.is_empty());
    }

    #[test]
    fn whisper_writes_the_language_asked_and_decodes_once() {
        let vocabulary = true;
        let english = run_options(
            SpeechModel::WhisperTurbo,
            vocabulary,
            &[],
            Language::English,
        );
        let detect = run_options(SpeechModel::WhisperTurbo, vocabulary, &[], Language::Detect);

        assert_eq!(english.language.as_deref(), Some("en"));
        assert_eq!(detect.language, None);
        assert!(matches!(
            english.family,
            Some(RunExtension::Whisper(WhisperRunOptions {
                temperature_inc: Some(0.0),
                ..
            }))
        ));
    }

    #[test]
    fn a_model_that_needs_a_gpu_with_the_cpu_asked_for_leaves_the_library_alone() {
        let folder = tempfile::tempdir().unwrap();
        let marker = GpuMarker::new(folder.path().join("gpu-first-run"));

        let loaded = Models::load(
            folder.path(),
            SpeechModel::WhisperTurbo,
            Processor::Cpu,
            1,
            &marker,
        );

        assert!(
            matches!(loaded, Err(VoiceError::NeedsGpu(None))),
            "the refusal comes before the library starts, which would fail or find no model here"
        );
    }

    #[test]
    fn the_cpu_asked_for_takes_no_gpu() {
        let chosen = choose(Processor::Cpu, Modules::WithGpu, true, gpus());

        assert_eq!(chosen, Choice::Cpu);
    }

    #[test]
    fn the_gpu_asked_for_says_why_the_cpu_runs_instead() {
        let not_built = choose(Processor::Gpu, Modules::WithGpu, false, gpus());
        let left_out = choose(Processor::Gpu, Modules::CpuOnly, true, gpus());

        assert_eq!(not_built, Choice::CpuInstead(NoGpu::NotBuilt));
        assert_eq!(left_out, Choice::CpuInstead(NoGpu::Restart));
    }
}
