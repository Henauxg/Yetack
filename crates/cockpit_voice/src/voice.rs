use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use crate::SAMPLE_RATE;
use crate::catalog::SpeechModel;
use crate::gpu_marker::GpuMarker;
use crate::level_control::LevelControl;
use crate::live_text::LiveText;
use crate::microphone::{self, Block, Level, Microphone};
use crate::models::{self, Models, WarmUpSteps};
use crate::processor::{Processor, Runs};
use crate::resampler::Resampler;
use crate::utterance::Utterance;
use crate::voice_error::VoiceError;

/// How often the live text comes up to date.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LiveRefresh {
    /// As often as the computer allows: every half second on a fast one, every second or two on a
    /// slower one.
    #[default]
    Auto,
    EverySecond,
    /// Only at each pause.
    Off,
}

/// The language Whisper turbo writes. The Parakeet models do without: unified EN knows English
/// alone, and Ultra picks the language of each segment.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Language {
    #[default]
    English,
    /// Whisper picks the language of each segment.
    Detect,
}

/// What a recording asks for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecordingOptions {
    pub refresh: LiveRefresh,
    /// The microphone by its name. `None`, or a name not connected, records from the system
    /// default.
    pub microphone: Option<String>,
    pub model: SpeechModel,
    pub processor: Processor,
    pub language: Language,
    /// The project's names, which the model favors as it decodes: its speech hints.
    pub hints: Vec<String>,
}

/// When the microphone chosen for a recording went missing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Missing {
    /// It was not connected when the recording started.
    AtStart,
    /// It was disconnected during the recording.
    MidWay,
}

/// What a recording reports, in this order: `Listening` once the microphone opens, levels and
/// live text while it records, then `Finishing` once stopped, then `Done`. A microphone that
/// stops ends the recording the same way, and `Failed` follows its `Done`, unless another
/// microphone takes over. Otherwise `Cancelled` or `Failed` can come at any point.
#[derive(Debug)]
pub enum Event {
    /// The microphone is open, and the words count from now on. A recording asked for while the
    /// worker loads or warms up a model kept loaded waits for that step to end.
    Listening,
    /// The microphone's level: the RMS of the last few dozen milliseconds, from 0 to 1.
    Level(f32),
    Live(LiveText),
    /// Where the speech model runs. It comes once in a recording, once the models have loaded,
    /// and again if a warm-up step fails on the GPU and the model moves to the CPU.
    Runs(Runs),
    /// The model warms up on the GPU, whose driver compiles its code once after an install or a
    /// driver update: `done` steps of `of`. It comes after `Runs` and before the first live
    /// text, and `done` reaches `of` once the warm-up is over.
    Preparing {
        done: usize,
        of: usize,
    },
    /// The microphone chosen is missing, so the recording uses the system default, `using`. It
    /// comes once in a recording.
    Fallback {
        chosen: String,
        using: Option<String>,
        missing: Missing,
    },
    /// The recording is stopping, and the last words are on their way.
    Finishing,
    /// The final text, maybe empty.
    Done(String),
    Cancelled,
    Failed(VoiceError),
}

/// Whether this computer can run the speech model fast enough to dictate. On x86_64 the library
/// runs the CPU module of the highest level this CPU has, and the modules below Haswell's are too
/// slow. Haswell's takes AVX2, FMA, F16C and BMI2, plus BMI1, LZCNT, MOVBE and POPCNT, which
/// clang's `/arch:AVX2` adds. Intel's CPUs have them since 2013 and AMD's since 2015.
pub fn supported() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        std::arch::is_x86_feature_detected!("avx2")
            && std::arch::is_x86_feature_detected!("fma")
            && std::arch::is_x86_feature_detected!("f16c")
            && std::arch::is_x86_feature_detected!("bmi1")
            && std::arch::is_x86_feature_detected!("bmi2")
            && std::arch::is_x86_feature_detected!("lzcnt")
            && std::arch::is_x86_feature_detected!("movbe")
            && std::arch::is_x86_feature_detected!("popcnt")
    }
    #[cfg(target_arch = "aarch64")]
    {
        true
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        false
    }
}

/// The models stay loaded this long after a recording, so the next one starts at once.
const KEEP_LOADED: Duration = Duration::from_secs(600);
/// The recording goes on this long after the stop, so its last syllable is not cut.
const TAIL: Duration = Duration::from_millis(200);
/// How often the worker takes the microphone's audio.
const TICK: Duration = Duration::from_millis(30);
/// The worker's threads for the speech model. More adds little and takes cores from the agents'
/// builds.
const MAX_THREADS: usize = 4;

/// Both the worker and the microphone's audio thread report events.
type Events = Arc<dyn Fn(Event) + Send + Sync>;

enum Command {
    Start {
        options: RecordingOptions,
        events: Events,
    },
    /// The user stopped at this instant: the worker may hear of it later.
    Stop(Instant),
    Cancel,
    /// Loads the models now and keeps them loaded, or with `None`, lets them unload after a while
    /// unused again.
    Keep(Option<Kept>),
    Probe {
        processor: Processor,
        reply: Box<dyn FnOnce(Result<Runs, VoiceError>) + Send>,
    },
}

/// The models to keep loaded, and where their loading's events go.
struct Kept {
    model: SpeechModel,
    processor: Processor,
    events: Events,
}

/// Dictation's worker thread. One recording runs at a time. Dropping this ends the worker once
/// its recording is over.
pub struct Voice {
    commands: Sender<Command>,
}

impl Voice {
    /// Starts the worker, which reads the models from `models` at the first recording, and keeps
    /// `gpu_marker` in place while the GPU runs code for the first time.
    pub fn spawn(models: PathBuf, gpu_marker: GpuMarker) -> Result<Self, VoiceError> {
        let (commands, receiver) = mpsc::channel();
        let files = Files { models, gpu_marker };
        thread::Builder::new()
            .name("voice".to_owned())
            .spawn(move || work(&files, &receiver))
            .map_err(|_| VoiceError::WorkerGone)?;
        Ok(Self { commands })
    }

    /// Starts recording, unless a recording runs. Its events go to `events`, from the worker and
    /// from the audio thread.
    pub fn start(
        &self,
        options: RecordingOptions,
        events: impl Fn(Event) + Send + Sync + 'static,
    ) -> Result<(), VoiceError> {
        self.send(Command::Start {
            options,
            events: Arc::new(events),
        })
    }

    /// Stops recording: the last words, then the final text.
    pub fn stop(&self) -> Result<(), VoiceError> {
        self.send(Command::Stop(Instant::now()))
    }

    /// Stops recording and drops its text.
    pub fn cancel(&self) -> Result<(), VoiceError> {
        self.send(Command::Cancel)
    }

    /// Loads `model` on `processor` now, warms it up, and keeps it loaded until
    /// [`Voice::let_go`], so that a recording starts at once. The loading reports `Runs`,
    /// `Preparing` and `Failed` to `events`. A recording asked for meanwhile pauses the warm-up,
    /// and finishes it itself.
    pub fn keep_loaded(
        &self,
        model: SpeechModel,
        processor: Processor,
        events: impl Fn(Event) + Send + Sync + 'static,
    ) -> Result<(), VoiceError> {
        self.send(Command::Keep(Some(Kept {
            model,
            processor,
            events: Arc::new(events),
        })))
    }

    /// Lets the models unload after a while unused again.
    pub fn let_go(&self) -> Result<(), VoiceError> {
        self.send(Command::Keep(None))
    }

    /// Says through `reply` where the speech model would run on `processor`, without loading it.
    /// It answers during a recording too.
    pub fn probe(
        &self,
        processor: Processor,
        reply: impl FnOnce(Result<Runs, VoiceError>) + Send + 'static,
    ) -> Result<(), VoiceError> {
        self.send(Command::Probe {
            processor,
            reply: Box::new(reply),
        })
    }

    fn send(&self, command: Command) -> Result<(), VoiceError> {
        self.commands
            .send(command)
            .map_err(|_| VoiceError::WorkerGone)
    }
}

/// Where the worker reads the models, and the file it keeps while the GPU runs code for the first
/// time.
struct Files {
    models: PathBuf,
    gpu_marker: GpuMarker,
}

fn work(files: &Files, commands: &Receiver<Command>) {
    let mut models: Option<Models> = None;
    // Where the warm-up of the models kept loaded reports, while they are kept.
    let mut kept: Option<Events> = None;
    // Where a warm-up reports while no model is kept, as after a cancelled recording: no one.
    let unheard: Events = Arc::new(|_| {});
    // A command that came during a warm-up and paused it.
    let mut waiting: Option<Command> = None;
    loop {
        if waiting.is_none() {
            let events = kept.as_ref().unwrap_or(&unheard);
            waiting = warm_up_between(&mut models, events, commands);
        }
        let next = match waiting.take() {
            Some(command) => Ok(command),
            None if kept.is_some() => commands.recv().map_err(|_| RecvTimeoutError::Disconnected),
            None => commands.recv_timeout(KEEP_LOADED),
        };
        let command = match next {
            Ok(command) => command,
            Err(RecvTimeoutError::Timeout) => {
                models = None;
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => return,
        };
        match command {
            Command::Start { options, events } => {
                let recording = Recording {
                    refresh: options.refresh,
                    microphone: options.microphone.as_deref(),
                    model: options.model,
                    processor: options.processor,
                    language: options.language,
                    hints: &options.hints,
                    events: &events,
                };
                let mut later = None;
                let recorded = record(files, &mut models, &recording, commands, &mut later);
                waiting = later;
                if let Err(error) = recorded {
                    // A model that failed, as on a GPU that stopped answering, loads again at the
                    // next recording.
                    if matches!(error, VoiceError::Model(_) | VoiceError::NeedsGpu(_)) {
                        models = None;
                    }
                    events(Event::Failed(error));
                }
            }
            Command::Keep(Some(Kept {
                model,
                processor,
                events,
            })) => {
                match loaded(files, &mut models, model, processor) {
                    Ok(loaded) => events(Event::Runs(loaded.runs.clone())),
                    Err(error) => events(Event::Failed(error)),
                }
                kept = Some(events);
            }
            Command::Keep(None) => kept = None,
            Command::Probe { processor, reply } => {
                reply(models::expected(processor, &files.gpu_marker));
            }
            Command::Stop(_) | Command::Cancel => {}
        }
    }
}

/// The models of `model` on `processor`, loaded now unless they are. Another model than the one
/// loaded takes its place, and so does the same model on another processor.
fn loaded<'m>(
    files: &Files,
    models: &'m mut Option<Models>,
    model: SpeechModel,
    processor: Processor,
) -> Result<&'m mut Models, VoiceError> {
    if models
        .as_ref()
        .is_some_and(|loaded| loaded.model != model || loaded.processor != processor)
    {
        *models = None;
    }
    match models {
        Some(models) => Ok(models),
        unloaded @ None => {
            let threads = thread::available_parallelism().map_or(MAX_THREADS, |n| n.get());
            Ok(unloaded.insert(Models::load(
                &files.models,
                model,
                processor,
                threads.min(MAX_THREADS),
                &files.gpu_marker,
            )?))
        }
    }
}

/// Warms up the models loaded, between recordings, until a command comes, and returns that
/// command: the rest of the warm-up waits for it, and a recording finishes it.
fn warm_up_between(
    models: &mut Option<Models>,
    events: &Events,
    commands: &Receiver<Command>,
) -> Option<Command> {
    let loaded = models.as_mut()?;
    let mut waiting = None;
    // A `Voice` dropped, as before its model is deleted, stops the warm-up at once, and the next
    // receive ends the worker.
    let warmed = warm_up(loaded, events, || match commands.try_recv() {
        Ok(command) => {
            waiting = Some(command);
            true
        }
        Err(TryRecvError::Disconnected) => true,
        Err(TryRecvError::Empty) => false,
    });
    if let Err(error) = warmed {
        *models = None;
        events(Event::Failed(error));
    }
    waiting
}

/// Runs the warm-up's steps left, unless `stop` asks before a step. It reports each step, and
/// where the model runs if a step moved it to the CPU.
fn warm_up(
    models: &mut Models,
    events: &Events,
    mut stop: impl FnMut() -> bool,
) -> Result<(), VoiceError> {
    while let Some(WarmUpSteps { done, of }) = models.warming() {
        if stop() {
            return Ok(());
        }
        events(Event::Preparing { done, of });
        let before = models.runs.clone();
        models.warm_up_step()?;
        if models.runs != before {
            events(Event::Runs(models.runs.clone()));
        }
        if models.warming().is_none() {
            events(Event::Preparing { done: of, of });
        }
    }
    Ok(())
}

/// What a recording asked for.
struct Recording<'a> {
    refresh: LiveRefresh,
    /// The microphone chosen, by name.
    microphone: Option<&'a str>,
    model: SpeechModel,
    processor: Processor,
    language: Language,
    hints: &'a [String],
    events: &'a Events,
}

/// A microphone and the resampling of its audio. Each microphone has its own, since its rate may
/// differ from the last one's.
struct Input {
    microphone: Microphone,
    blocks: Receiver<Block>,
    resampler: Resampler,
}

impl Input {
    fn open(chosen: Option<&str>, level: &Level) -> Result<Self, VoiceError> {
        let (audio, blocks) = mpsc::channel();
        let microphone = Microphone::open(chosen, audio, Arc::clone(level))?;
        let resampler = Resampler::new(microphone.rate(), SAMPLE_RATE);
        Ok(Self {
            microphone,
            blocks,
            resampler,
        })
    }

    /// The audio heard so far, at the models' rate.
    fn take(&mut self) -> Vec<f32> {
        take(&self.blocks, None, &mut self.resampler)
    }

    /// Stops the microphone, and gives its last audio, without what it heard after `end`.
    fn close(self, end: Option<Instant>) -> Vec<f32> {
        let Self {
            microphone,
            blocks,
            mut resampler,
        } = self;
        drop(microphone);
        let mut pcm = take(&blocks, end, &mut resampler);
        resampler.flush(&mut pcm);
        pcm
    }

    /// Tells that the recording uses the system default, when the microphone chosen is missing.
    /// Returns whether it told.
    fn tell_fallback(&self, recording: &Recording<'_>, missing: Missing) -> bool {
        let Some(chosen) = recording
            .microphone
            .filter(|_| self.microphone.instead_of_chosen())
        else {
            return false;
        };
        (recording.events)(Event::Fallback {
            chosen: chosen.to_owned(),
            using: self.microphone.name().map(str::to_owned),
            missing,
        });
        true
    }
}

/// One recording, from the microphone's opening to the final text. The models load after the
/// microphone opens, while its audio waits in the channel, so the first word is kept. A
/// microphone that stops gives way to the one [`Microphone::open`] finds then, as when the user
/// plugs in a headset, and the recording goes on with the same text and level control.
fn record(
    files: &Files,
    models: &mut Option<Models>,
    recording: &Recording<'_>,
    commands: &Receiver<Command>,
    later: &mut Option<Command>,
) -> Result<(), VoiceError> {
    let events = recording.events;
    let level: Level = {
        let events = Arc::clone(events);
        Arc::new(move |level| events(Event::Level(level)))
    };
    let mut input = Input::open(recording.microphone, &level)?;
    events(Event::Listening);
    let mut told = input.tell_fallback(recording, Missing::AtStart);
    let models = loaded(files, models, recording.model, recording.processor)?;
    events(Event::Runs(models.runs.clone()));
    // The audio waits in the channel meanwhile.
    let mut during = DuringWarmUp::default();
    warm_up(models, events, || {
        during.receive(commands, later, &files.gpu_marker)
    })?;
    if during.cancelled {
        events(Event::Cancelled);
        return Ok(());
    }
    models.speech.prepare(recording.hints, recording.language);
    let mut control = LevelControl::new();
    let mut utterance = Utterance::new(&mut models.speech, &mut models.detector, recording.refresh);
    let mut reopens = 0;
    let (end, stopped) = loop {
        let command = match during.stop.take() {
            Some(at) => Ok(Command::Stop(at)),
            None => commands.recv_timeout(TICK),
        };
        match command {
            Ok(Command::Stop(at)) => break (at + TAIL, input.microphone.lost()),
            Ok(Command::Cancel) | Err(RecvTimeoutError::Disconnected) => {
                events(Event::Cancelled);
                return Ok(());
            }
            Ok(other) => set_aside(other, later, &files.gpu_marker),
            Err(RecvTimeoutError::Timeout) => {}
        }
        let mut pcm = match input.microphone.lost() {
            None => input.take(),
            Some(error) if !microphone::reopens_after(&error, reopens) => {
                break (Instant::now(), Some(error));
            }
            Some(error) => match Input::open(recording.microphone, &level) {
                Ok(next) => {
                    tracing::info!(
                        "microphone: {error}, recording from {} now",
                        next.microphone.name().unwrap_or("the system default")
                    );
                    reopens += 1;
                    let last = std::mem::replace(&mut input, next).close(None);
                    told = told || input.tell_fallback(recording, Missing::MidWay);
                    last
                }
                Err(reopening) => {
                    tracing::warn!("microphone: {error}, and no other one opens: {reopening}");
                    break (Instant::now(), Some(error));
                }
            },
        };
        control.apply(&mut pcm);
        if let Some(text) = utterance.feed(&pcm)? {
            events(Event::Live(text));
        }
    };
    events(Event::Finishing);
    // The tail's audio waits in the channel: a live text now would only delay the final one.
    loop {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        match commands.recv_timeout(left) {
            Ok(Command::Cancel) | Err(RecvTimeoutError::Disconnected) => {
                events(Event::Cancelled);
                return Ok(());
            }
            Ok(other) => set_aside(other, later, &files.gpu_marker),
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
    let mut pcm = input.close(Some(end));
    control.apply(&mut pcm);
    events(Event::Done(utterance.finish(&pcm)?));
    if let Some(error) = stopped {
        events(Event::Failed(VoiceError::MicrophoneStopped(error)));
    }
    Ok(())
}

/// The commands that come while a recording's model warms up.
#[derive(Default)]
struct DuringWarmUp {
    /// The first stop: the warm-up goes on, and the recording stops after it.
    stop: Option<Instant>,
    /// A cancel, or the [`Voice`] dropped: the recording ends before the next step, which closes
    /// the microphone.
    cancelled: bool,
}

impl DuringWarmUp {
    /// Receives the commands that wait, and returns whether the warm-up stops.
    fn receive(
        &mut self,
        commands: &Receiver<Command>,
        later: &mut Option<Command>,
        marker: &GpuMarker,
    ) -> bool {
        loop {
            match commands.try_recv() {
                Ok(Command::Stop(at)) => {
                    self.stop.get_or_insert(at);
                }
                Ok(Command::Cancel) | Err(TryRecvError::Disconnected) => {
                    self.cancelled = true;
                    return true;
                }
                Ok(other) => set_aside(other, later, marker),
                Err(TryRecvError::Empty) => return false,
            }
        }
    }
}

/// A command that comes during a recording and is not for it: a probe gets its answer at once,
/// and the last request to keep the models or let them go waits in `later` for the recording's
/// end.
fn set_aside(command: Command, later: &mut Option<Command>, marker: &GpuMarker) {
    match command {
        Command::Probe { processor, reply } => reply(models::expected(processor, marker)),
        keep @ Command::Keep(_) => *later = Some(keep),
        Command::Start { .. } | Command::Stop(_) | Command::Cancel => {}
    }
}

/// Resamples the microphone's blocks so far, except those heard after `end`.
fn take(blocks: &Receiver<Block>, end: Option<Instant>, resampler: &mut Resampler) -> Vec<f32> {
    let mut pcm = Vec::new();
    for block in blocks.try_iter() {
        if end.is_none_or(|end| block.heard <= end) {
            resampler.process(&block.pcm, &mut pcm);
        }
    }
    pcm
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::samples;

    #[test]
    fn the_audio_heard_after_the_tail_is_dropped() {
        let (audio, blocks) = mpsc::channel();
        let now = Instant::now();
        let end = now + Duration::from_millis(10);
        for heard in [now, end, end + Duration::from_millis(10)] {
            let _ = audio.send(Block {
                heard,
                pcm: vec![0.5; samples(10)],
            });
        }
        let mut resampler = Resampler::new(SAMPLE_RATE, SAMPLE_RATE);
        let mut pcm = take(&blocks, Some(end), &mut resampler);
        resampler.flush(&mut pcm);
        let mut alone = Resampler::new(SAMPLE_RATE, SAMPLE_RATE);
        let mut kept = Vec::new();
        alone.process(&vec![0.5; samples(20)], &mut kept);
        alone.flush(&mut kept);
        assert_eq!(pcm, kept);
    }

    #[test]
    fn a_cancel_ends_the_warm_up_of_a_recording_and_a_stop_waits_for_its_end() {
        let (send, commands) = mpsc::channel();
        let (replies, answered) = mpsc::channel();
        let stopped_at = Instant::now();
        let probe = Command::Probe {
            processor: Processor::Cpu,
            reply: Box::new(move |runs| {
                let _ = replies.send(runs.ok());
            }),
        };
        let waiting = [
            Command::Stop(stopped_at),
            probe,
            Command::Keep(None),
            Command::Stop(stopped_at + Duration::from_secs(1)),
        ];
        for command in waiting {
            let _ = send.send(command);
        }
        let mut during = DuringWarmUp::default();
        let mut later = None;
        let folder = tempfile::tempdir().unwrap();
        let marker = GpuMarker::new(folder.path().join("gpu-first-run"));

        assert!(!during.receive(&commands, &mut later, &marker));
        assert_eq!(during.stop, Some(stopped_at));
        assert!(matches!(later, Some(Command::Keep(None))));
        assert_eq!(answered.try_recv().ok().flatten(), Some(Runs::Cpu));

        let _ = send.send(Command::Cancel);
        assert!(during.receive(&commands, &mut later, &marker));
        assert!(during.cancelled);
    }

    #[test]
    fn a_voice_dropped_during_the_warm_up_of_a_recording_ends_it() {
        let (send, commands) = mpsc::channel();
        drop(send);
        let mut during = DuringWarmUp::default();
        let folder = tempfile::tempdir().unwrap();
        let marker = GpuMarker::new(folder.path().join("gpu-first-run"));

        assert!(during.receive(&commands, &mut None, &marker));
        assert!(during.cancelled);
    }
}
