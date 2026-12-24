//! Dictation's task, in a build with the `voice` feature: it owns the worker and the models'
//! download.

use std::fmt::Display;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use cockpit_app::state::{AppState, Drafts, actions, speech_hints};
use cockpit_protocol::{AgentId, ItemId, PromptDelivery};
use cockpit_voice::{
    Event, GpuMarker, Language, LiveRefresh, Microphones, Missing, NoGpu, Processor,
    RecordingOptions, Runs, SpeechModel, Voice, VoiceError,
};
use dioxus::prelude::*;
use tokio::sync::mpsc::{self, UnboundedReceiver as Receiver};

use crate::bridge::{self, COMPOSER_ID, Focus};
use crate::connection::Cockpit;
use crate::ui::{COMMENT_FIELD_ID, answer_field_id, prompt_field_id};
use crate::voice_desk::VoiceCommand;
use crate::voice_hints;
use crate::voice_models::{self, DownloadNews};
use crate::voice_prefs::{
    DictationModel, LiveTextRefresh, SpeechProcessor, VoicePrefs, WhisperLanguage,
};
use crate::voice_state::{
    self, CpuBecause, Destination, Dictation, DownloadFrom, Field, Finished, GpuMissing, Landing,
    LiveWords, MicMissing, MicrophoneList, ModelStatus, RunsExpected, RunsKnown, RunsOn,
    Unavailable, VoiceCard, VoiceState, WorkerOrder,
};

/// Tries to delete the models this many times, while the worker lets go of them.
const REMOVE_TRIES: u32 = 20;
const REMOVE_WAIT: Duration = Duration::from_millis(100);

pub fn initial_state(chosen: DictationModel) -> VoiceState {
    let folder = voice_models::folder();
    let (model, others_on_disk) = on_disk(folder.as_deref(), chosen);
    VoiceState {
        dictation: dictation(folder.is_some()),
        model,
        others_on_disk,
        ..VoiceState::default()
    }
}

/// Whether this computer can dictate. The speech library loads here, and nothing calls into it
/// unless it loads: on Windows a call into a DLL that does not load ends the process.
fn dictation(has_folder: bool) -> Dictation {
    let unavailable = if !cockpit_voice::supported() {
        Unavailable::Processor
    } else if !has_folder {
        Unavailable::NoFolder
    } else {
        match load_library() {
            Ok(()) => return Dictation::Available,
            Err(why) => why,
        }
    };
    tracing::warn!("dictation is off: {unavailable}");
    Dictation::Unavailable(unavailable)
}

fn load_library() -> Result<(), Unavailable> {
    #[cfg(windows)]
    {
        use crate::speech_library::SpeechLibraryError;

        let place = crate::speech_library::load().map_err(|error| match error {
            SpeechLibraryError::Missing => Unavailable::LibraryMissing(error.to_string()),
            other => Unavailable::Library(other.to_string()),
        })?;
        tracing::info!("dictation: loaded {place}");
    }
    cockpit_voice::check_library().map_err(|error| Unavailable::Library(error.to_string()))
}

/// Whether the model `chosen` is in `folder`, and which other models are.
fn on_disk(folder: Option<&Path>, chosen: DictationModel) -> (ModelStatus, Vec<DictationModel>) {
    use strum::VariantArray;

    let present = |model| {
        folder
            .is_some_and(|folder| voice_models::present(folder, voice_models::speech_model(model)))
    };
    let status = if present(chosen) {
        ModelStatus::Ready
    } else {
        ModelStatus::Missing
    };
    let others = DictationModel::VARIANTS
        .iter()
        .copied()
        .filter(|&model| model != chosen && present(model))
        .collect();
    (status, others)
}

/// The task's own state.
struct Desk {
    cockpit: Cockpit,
    state: Signal<VoiceState>,
    level: Signal<f32>,
    folder: Option<PathBuf>,
    gpu_marker: Option<GpuMarker>,
    voice: Option<Voice>,
    /// The current recording's number: the events of an earlier one are dropped.
    recording: u32,
    events: mpsc::UnboundedSender<(u32, Event)>,
    /// What the current recording asked for.
    asked: Option<(DictationModel, SpeechProcessor)>,
    /// The number of the last request to keep the model loaded: the events of an earlier one are
    /// dropped.
    keep: u32,
    /// What the model kept loaded is for, while it is kept.
    kept_for: Option<(DictationModel, SpeechProcessor)>,
    kept_events: mpsc::UnboundedSender<(u32, Event)>,
    /// Where the worker's answers go, when asked where the model would run.
    probed: mpsc::UnboundedSender<(SpeechProcessor, Result<Runs, VoiceError>)>,
    /// The running download's news. Dropping it cancels the download.
    news: Option<Receiver<DownloadNews>>,
    /// Where the microphones go once listed.
    listed: mpsc::UnboundedSender<Result<Microphones, VoiceError>>,
}

pub async fn run(
    cockpit: Cockpit,
    state: Signal<VoiceState>,
    level: Signal<f32>,
    mut commands: UnboundedReceiver<VoiceCommand>,
) {
    use futures_util::StreamExt;

    let (events, mut heard) = mpsc::unbounded_channel();
    let (kept_events, mut kept_heard) = mpsc::unbounded_channel();
    let (probed, mut probes) = mpsc::unbounded_channel();
    let (listed, mut lists) = mpsc::unbounded_channel();
    let mut desk = Desk {
        cockpit,
        state,
        level,
        folder: voice_models::folder(),
        gpu_marker: voice_models::gpu_marker(),
        voice: None,
        recording: 0,
        events,
        asked: None,
        keep: 0,
        kept_for: None,
        kept_events,
        probed,
        news: None,
        listed,
    };
    desk.after_a_gpu_crash();
    desk.look_for_gpu_if_needed();
    desk.keep_if_wanted();
    loop {
        tokio::select! {
            command = commands.next() => {
                let Some(command) = command else {
                    return;
                };
                desk.command(command).await;
            }
            Some((recording, event)) = heard.recv() => {
                if recording == desk.recording {
                    desk.event(event);
                }
            }
            Some((keep, event)) = kept_heard.recv() => {
                if keep == desk.keep {
                    desk.kept_event(event);
                }
            }
            Some((processor, expected)) = probes.recv() => desk.probed(processor, expected),
            Some(news) = next_news(&mut desk.news) => desk.download_news(news),
            Some(list) = lists.recv() => desk.listed(list),
        }
    }
}

async fn next_news(news: &mut Option<Receiver<DownloadNews>>) -> Option<DownloadNews> {
    match news {
        Some(news) => news.recv().await,
        None => std::future::pending().await,
    }
}

impl Desk {
    async fn command(&mut self, command: VoiceCommand) {
        let now = Instant::now();
        let order = match command {
            VoiceCommand::Press(field) => {
                let target = self.target(field);
                if self.refused_without_gpu(target) {
                    WorkerOrder::Nothing
                } else {
                    self.state.write().press(target, now)
                }
            }
            VoiceCommand::Click(field) => {
                let target = self.target(field);
                if self.refused_without_gpu(target) {
                    WorkerOrder::Nothing
                } else {
                    self.state.write().click(target, now)
                }
            }
            VoiceCommand::Release => self.state.write().release(now),
            VoiceCommand::Blur => self.state.write().blur(),
            VoiceCommand::Cancel => self.state.write().cancel(),
            VoiceCommand::Stop => self.state.write().stop(),
            VoiceCommand::FieldChanged => self.state.write().fields_changed(
                &self.cockpit.state.peek(),
                &self.cockpit.drafts.peek(),
                self.cockpit.desktop.peek().dialog.is_some(),
            ),
            VoiceCommand::Download(from) => {
                self.start_download(from);
                WorkerOrder::Nothing
            }
            // A click on Cancel can come in after the download's end.
            VoiceCommand::CancelDownload => {
                if self.news.take().is_some() {
                    self.state.write().model = ModelStatus::Missing;
                }
                WorkerOrder::Nothing
            }
            VoiceCommand::RemoveModel(model) => {
                self.remove_model(voice_models::speech_model(model)).await;
                WorkerOrder::Nothing
            }
            // A download of the model chosen before stops: its progress would show in the place
            // of this model's.
            VoiceCommand::ModelChanged => {
                self.news = None;
                self.state.write().model_changed();
                self.look_at_disk();
                self.keep_if_wanted();
                WorkerOrder::Nothing
            }
            VoiceCommand::CloseCard => {
                self.state.write().card = None;
                WorkerOrder::Nothing
            }
            // A missing library loaded nothing, so it loads now as it would have at the start.
            VoiceCommand::LookForLibrary => {
                let missing = matches!(
                    self.state.peek().dictation,
                    Dictation::Unavailable(Unavailable::LibraryMissing(_))
                );
                if missing {
                    let dictation = dictation(self.folder.is_some());
                    self.state.write().dictation = dictation;
                    self.keep_if_wanted();
                }
                WorkerOrder::Nothing
            }
            VoiceCommand::UpdatePlaced => {
                if self.state.write().update_placed() {
                    tracing::info!("dictation is off until the app restarts after its update");
                    self.keep_if_wanted();
                }
                WorkerOrder::Nothing
            }
            VoiceCommand::LookForGpu => {
                self.probe();
                WorkerOrder::Nothing
            }
            VoiceCommand::ProcessorChanged => {
                if self.cockpit.desktop.peek().prefs.voice.processor == SpeechProcessor::Gpu {
                    self.state.write().gpu_turned_off = false;
                }
                self.probe();
                self.keep_if_wanted();
                WorkerOrder::Nothing
            }
            VoiceCommand::KeepReadyChanged => {
                self.keep_if_wanted();
                WorkerOrder::Nothing
            }
            VoiceCommand::ListMicrophones => {
                let listed = self.listed.clone();
                tokio::task::spawn_blocking(move || {
                    // The window may have closed meanwhile.
                    let _ = listed.send(cockpit_voice::microphones());
                });
                WorkerOrder::Nothing
            }
        };
        if let Err(error) = self.order(order) {
            // The next recording starts another worker.
            if matches!(error, VoiceError::WorkerGone) {
                self.voice = None;
            }
            self.state.write().failed(sentence(&error));
        }
    }

    /// Where a press or a click in `field` would write.
    fn target(&self, field: Field) -> Option<Destination> {
        voice_state::target(
            field,
            &self.cockpit.state.peek(),
            &self.cockpit.drafts.peek(),
        )
    }

    fn order(&mut self, order: WorkerOrder) -> Result<(), VoiceError> {
        match order {
            WorkerOrder::Start => {
                self.recording = self.recording.wrapping_add(1);
                self.level.set(0.0);
                let events = self.events.clone();
                let recording = self.recording;
                let (options, asked) = {
                    let desktop = self.cockpit.desktop.peek();
                    let prefs = &desktop.prefs.voice;
                    let refresh = match prefs.live {
                        LiveTextRefresh::Auto => LiveRefresh::Auto,
                        LiveTextRefresh::EverySecond => LiveRefresh::EverySecond,
                        LiveTextRefresh::Off => LiveRefresh::Off,
                    };
                    let options = RecordingOptions {
                        refresh,
                        microphone: prefs.microphone.clone(),
                        model: voice_models::speech_model(prefs.model),
                        language: match prefs.whisper_language {
                            WhisperLanguage::English => Language::English,
                            WhisperLanguage::Detect => Language::Detect,
                        },
                        hints: Vec::new(),
                        processor: processor(prefs.processor),
                    };
                    (options, (prefs.model, prefs.processor))
                };
                self.asked = Some(asked);
                let to = self.state.peek().writing().and_then(Destination::agent);
                let mut options = options;
                if let Some(agent) = to {
                    options.hints = self.hints_of(agent);
                    // Asked again for the next dictation, since the file may change.
                    self.cockpit.change(|state| {
                        speech_hints::ask_again(state, agent);
                        Vec::new()
                    });
                }
                self.state.write().hints_given = options.hints.len();
                self.worker()?.start(options, move |event| {
                    // The task ends with the window: the last events have no one to go to.
                    let _ = events.send((recording, event));
                })
            }
            WorkerOrder::Stop => self.voice.as_ref().map_or(Ok(()), Voice::stop),
            WorkerOrder::Cancel => {
                self.recording = self.recording.wrapping_add(1);
                self.voice.as_ref().map_or(Ok(()), Voice::cancel)
            }
            WorkerOrder::Nothing => Ok(()),
        }
    }

    fn event(&mut self, event: Event) {
        match event {
            Event::Listening => self.state.write().listening = true,
            Event::Level(level) => self.level.set(level),
            Event::Runs(runs) => {
                tracing::info!("dictation: the speech model runs {runs}");
                if let Some((model, processor)) = self.asked {
                    self.state.write().loaded_on = Some(RunsKnown {
                        model,
                        processor,
                        on: runs_on(runs),
                    });
                }
            }
            Event::Preparing { done, of } => self.state.write().prepared(done, of),
            Event::Live(text) => self.state.write().heard(LiveWords {
                said: text.said,
                hearing: text.hearing,
            }),
            Event::Fallback {
                chosen,
                using,
                missing,
            } => {
                let missing = match missing {
                    Missing::AtStart => MicMissing::AtStart,
                    Missing::MidWay => MicMissing::MidWay,
                };
                self.state.write().fell_back(chosen, using, missing);
            }
            Event::Finishing | Event::Cancelled => {}
            Event::Done(text) => {
                let finished = self.state.write().done();
                if let Some(finished) = finished {
                    insert(self.cockpit, finished, &text);
                    if let Some(agent) = finished.to.agent() {
                        self.offer_hints(agent);
                    }
                }
            }
            Event::Failed(error) => {
                let mut state = self.state.write();
                if matches!(error, VoiceError::MissingModel(_)) {
                    state.model = ModelStatus::Missing;
                }
                state.failed(sentence(&error));
                if let VoiceError::NeedsGpu(why) = error {
                    remember_refusal(&mut state, self.asked, why.as_ref());
                    if let Some(missing) = refused_for(why) {
                        state.card = Some(VoiceCard::NeedsGpu(missing));
                    }
                }
            }
        }
    }

    /// An event of the model kept loaded: where it runs, or why it did not load. The strip shows
    /// nothing of it, since no one dictates.
    fn kept_event(&mut self, event: Event) {
        match event {
            Event::Runs(runs) => {
                tracing::info!("dictation: the speech model kept ready runs {runs}");
                if let Some((model, processor)) = self.kept_for {
                    self.state.write().loaded_on = Some(RunsKnown {
                        model,
                        processor,
                        on: runs_on(runs),
                    });
                }
            }
            Event::Failed(error) => {
                if matches!(error, VoiceError::MissingModel(_)) {
                    self.state.write().model = ModelStatus::Missing;
                }
                if let VoiceError::NeedsGpu(why) = &error {
                    remember_refusal(&mut self.state.write(), self.kept_for, why.as_ref());
                }
                tracing::warn!("dictation: the speech model to keep ready did not load: {error}");
            }
            Event::Listening
            | Event::Level(_)
            | Event::Preparing { .. }
            | Event::Live(_)
            | Event::Fallback { .. }
            | Event::Finishing
            | Event::Done(_)
            | Event::Cancelled => {}
        }
    }

    fn probed(&mut self, processor: SpeechProcessor, expected: Result<Runs, VoiceError>) {
        let on = match expected {
            Ok(runs) => runs_on(runs),
            Err(error) => {
                tracing::warn!("dictation: cannot tell where the speech model would run: {error}");
                RunsOn::Unknown(sentence(&error))
            }
        };
        found(&mut self.state.write(), RunsExpected { processor, on });
    }

    /// The terms of `agent`'s speech hints, as the daemon last found them.
    fn hints_of(&self, agent: AgentId) -> Vec<String> {
        let state = self.cockpit.state.peek();
        speech_hints::hints(&state, agent)
            .and_then(|hints| hints.file.as_ref())
            .map(|file| file.terms.clone())
            .unwrap_or_default()
    }

    /// After a dictation into `agent`, on screen, whose folder has no speech hints, the card offers
    /// to have the agent write them.
    fn offer_hints(&mut self, agent: AgentId) {
        let offer = {
            let state = self.cockpit.state.peek();
            let folder = state
                .agents
                .get(&agent)
                .filter(|_| state.ui.selected == Some(agent))
                .map(|entry| entry.summary.folder.clone());
            let file = speech_hints::hints(&state, agent)
                .filter(|hints| hints.file.is_none())
                .map(|hints| voice_hints::new_file(&hints.folder));
            folder.zip(file)
        };
        if let Some((folder, file)) = offer {
            self.state.write().offer_hints(agent, folder, file);
        }
    }

    /// Whether the model chosen needs a GPU that, as the Voice tab shows, none can be: the card
    /// then says so in place of a recording into `target`.
    fn refused_without_gpu(&mut self, target: Option<Destination>) -> bool {
        let (model, processor) = {
            let desktop = self.cockpit.desktop.peek();
            (desktop.prefs.voice.model, desktop.prefs.voice.processor)
        };
        if !voice_models::speech_model(model).needs_gpu() {
            return false;
        }
        let missing = self.state.peek().gpu_missing(model, processor);
        missing.is_some_and(|missing| self.state.write().refuse_without_gpu(target, missing))
    }

    /// The worker, started now unless it runs.
    fn worker(&mut self) -> Result<&Voice, VoiceError> {
        match &mut self.voice {
            Some(voice) => Ok(voice),
            unspawned @ None => {
                let (Some(folder), Some(marker)) = (self.folder.clone(), self.gpu_marker.clone())
                else {
                    return Err(VoiceError::WorkerGone);
                };
                Ok(unspawned.insert(Voice::spawn(folder, marker)?))
            }
        }
    }

    /// The last run of the app ended while the GPU ran code for the first time, as a broken
    /// driver ends it: the switch turns the GPU off, and the Voice tab says why.
    fn after_a_gpu_crash(&mut self) {
        let Some(marker) = self.gpu_marker.as_ref().filter(|marker| marker.left()) else {
            return;
        };
        tracing::warn!(
            "dictation: the app stopped while the GPU started last time, so the GPU is off"
        );
        marker.remove();
        self.cockpit
            .change_desktop(|desktop| desktop.prefs.voice.processor = SpeechProcessor::Cpu);
        self.state.write().gpu_turned_off = true;
    }

    /// Asks at the app's start where the models would run, when [`looks_for_gpu_at_start`] says
    /// so, as the Voice tab does at each opening. A dictation then shows the card at once when no
    /// GPU can run the model. It loads no model.
    fn look_for_gpu_if_needed(&mut self) {
        let needed = looks_for_gpu_at_start(&self.cockpit.desktop.peek().prefs.voice);
        if needed {
            self.probe();
        }
    }

    /// Asks the worker where the model would run on the processor chosen, for the Voice tab.
    fn probe(&mut self) {
        if !self.state.peek().available() {
            return;
        }
        let chosen = self.cockpit.desktop.peek().prefs.voice.processor;
        let probed = self.probed.clone();
        let asked = self.worker().and_then(|voice| {
            voice.probe(processor(chosen), move |expected| {
                // The task ends with the window: the answer has no one to go to.
                let _ = probed.send((chosen, expected));
            })
        });
        self.worker_answered(asked);
    }

    /// Keeps the model chosen loaded while Settings asks for it and the model can load, and lets
    /// it unload after a while unused otherwise.
    fn keep_if_wanted(&mut self) {
        let (wanted, model, chosen) = {
            let desktop = self.cockpit.desktop.peek();
            let prefs = &desktop.prefs.voice;
            (
                prefs.enabled && prefs.keep_ready,
                prefs.model,
                prefs.processor,
            )
        };
        let can = {
            let state = self.state.peek();
            state.available() && state.model == ModelStatus::Ready
        };
        self.keep = self.keep.wrapping_add(1);
        let asked = if wanted && can {
            self.kept_for = Some((model, chosen));
            let events = self.kept_events.clone();
            let keep = self.keep;
            self.worker().and_then(|voice| {
                voice.keep_loaded(
                    voice_models::speech_model(model),
                    processor(chosen),
                    move |event| {
                        // The task ends with the window: the events have no one to go to.
                        let _ = events.send((keep, event));
                    },
                )
            })
        } else {
            self.kept_for = None;
            self.voice.as_ref().map_or(Ok(()), Voice::let_go)
        };
        self.worker_answered(asked);
    }

    /// A worker that is gone gives way to a new one at the next request.
    fn worker_answered(&mut self, asked: Result<(), VoiceError>) {
        if let Err(error) = asked {
            tracing::warn!("dictation: {error}");
            if matches!(error, VoiceError::WorkerGone) {
                self.voice = None;
            }
        }
    }

    fn listed(&mut self, list: Result<Microphones, VoiceError>) {
        match list {
            Ok(Microphones { default, names }) => {
                self.state.write().microphones = Some(MicrophoneList { default, names });
            }
            Err(error) => tracing::warn!("cannot list the microphones: {error}"),
        }
    }

    /// The model chosen in Settings.
    fn chosen(&self) -> DictationModel {
        self.cockpit.desktop.peek().prefs.voice.model
    }

    /// Reads again which models are on this computer.
    fn look_at_disk(&mut self) {
        let (model, others_on_disk) = on_disk(self.folder.as_deref(), self.chosen());
        let mut state = self.state.write();
        // A running download says how far the model is.
        if self.news.is_none() {
            state.model = model;
        }
        state.others_on_disk = others_on_disk;
    }

    fn start_download(&mut self, from: DownloadFrom) {
        if self.news.is_some() {
            return;
        }
        let Some(folder) = self.folder.clone() else {
            return;
        };
        let model = voice_models::speech_model(self.chosen());
        let (news, heard) = mpsc::unbounded_channel();
        self.news = Some(heard);
        self.state
            .write()
            .download_started(from, voice_models::total_size(model));
        tokio::task::spawn_blocking(move || {
            let result = voice_models::download(&folder, model, &news);
            // A cancelled download has no one to tell.
            let _ = news.send(DownloadNews::Done(result));
        });
    }

    fn download_news(&mut self, news: DownloadNews) {
        match news {
            DownloadNews::Progress(done) => self.state.write().download_progress(done),
            DownloadNews::Done(result) => {
                self.news = None;
                let chosen = self.chosen();
                download_finished(
                    &mut self.state.write(),
                    self.folder.as_deref(),
                    chosen,
                    result,
                );
                self.keep_if_wanted();
            }
        }
    }

    /// Ends the worker first: on Windows, a file it maps cannot be deleted.
    async fn remove_model(&mut self, model: SpeechModel) {
        self.state.write().cancel();
        self.voice = None;
        let Some(folder) = self.folder.clone() else {
            return;
        };
        let removed = tokio::task::spawn_blocking(move || remove_when_free(&folder, model)).await;
        self.look_at_disk();
        let mut state = self.state.write();
        match removed {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                state.card = Some(VoiceCard::Failed(format!(
                    "Could not delete the speech model: {error}"
                )));
            }
            Err(error) => state.card = Some(VoiceCard::Failed(error.to_string())),
        }
        drop(state);
        self.keep_if_wanted();
    }
}

fn processor(chosen: SpeechProcessor) -> Processor {
    match chosen {
        SpeechProcessor::Gpu => Processor::Gpu,
        SpeechProcessor::Cpu => Processor::Cpu,
    }
}

/// Where the model runs, as the Voice tab shows it.
fn runs_on(runs: Runs) -> RunsOn {
    match runs {
        Runs::Cpu => RunsOn::Cpu,
        Runs::Gpu(name) => RunsOn::Gpu(name),
        Runs::CpuInstead(why) => RunsOn::CpuInstead(match why {
            NoGpu::NotBuilt => CpuBecause::NotBuilt,
            NoGpu::NoneFound => CpuBecause::NoneFound,
            NoGpu::LowMemory { gpu, free } => CpuBecause::LowMemory {
                gpu,
                free,
                needs: cockpit_voice::GPU_MEMORY,
            },
            NoGpu::Restart => CpuBecause::Restart,
            NoGpu::Failed { gpu, error } => CpuBecause::Failed { gpu, error },
        }),
    }
}

/// Remembers that the worker refused the model `asked` for on its processor, since no GPU can run
/// it, for the reason `why`. "Runs on" and the next dictation then say so without asking the
/// worker again. `why` is `None` with the GPU off, which the switch already shows.
fn remember_refusal(
    state: &mut VoiceState,
    asked: Option<(DictationModel, SpeechProcessor)>,
    why: Option<&NoGpu>,
) {
    if let (Some((model, processor)), Some(why)) = (asked, why) {
        state.loaded_on = Some(RunsKnown {
            model,
            processor,
            on: runs_on(Runs::CpuInstead(why.clone())),
        });
    }
}

/// The worker found where models would run, `expected`, without loading one. A GPU found there
/// takes the place of a refusal remembered on the same processor, whose memory may have freed
/// since: the next dictation asks the worker again.
fn found(state: &mut VoiceState, expected: RunsExpected) {
    let refused = state.loaded_on.as_ref().is_some_and(|known| {
        known.processor == expected.processor
            && voice_models::speech_model(known.model).needs_gpu()
            && GpuMissing::of(&known.on).is_some()
    });
    if refused && matches!(expected.on, RunsOn::Gpu(_)) {
        state.loaded_on = None;
    }
    state.expected_on = Some(expected);
}

/// Whether the app looks for a GPU at its start: dictation is on, the model chosen runs only on a
/// GPU, and the switch turns the GPU on.
fn looks_for_gpu_at_start(prefs: &VoicePrefs) -> bool {
    prefs.enabled
        && prefs.processor == SpeechProcessor::Gpu
        && voice_models::speech_model(prefs.model).needs_gpu()
}

/// Why the worker refused a model that runs only on a GPU, as the card says it. `why` is `None`
/// when the switch in Settings keeps the GPU off.
fn refused_for(why: Option<NoGpu>) -> Option<GpuMissing> {
    match why {
        None => Some(GpuMissing::Off),
        Some(why) => GpuMissing::of(&runs_on(Runs::CpuInstead(why))),
    }
}

/// The download of `chosen`, the model chosen, ended. The Silero it brought in may complete
/// other models.
fn download_finished(
    state: &mut VoiceState,
    folder: Option<&Path>,
    chosen: DictationModel,
    result: Result<(), String>,
) {
    state.download_ended(result);
    let (_, others_on_disk) = on_disk(folder, chosen);
    state.others_on_disk = others_on_disk;
}

fn remove_when_free(folder: &Path, model: SpeechModel) -> io::Result<()> {
    let mut tries = 0;
    loop {
        match voice_models::remove(folder, model) {
            Err(_) if tries < REMOVE_TRIES => {
                tries += 1;
                std::thread::sleep(REMOVE_WAIT);
            }
            result => return result,
        }
    }
}

/// The text goes in the field it was dictated into, as [`voice_state::landing`] decides: at the
/// cursor when that field shows, at its end otherwise, or at the message's end and sent. A field
/// gone with its agent or its dialog drops it.
fn insert(cockpit: Cockpit, finished: Finished, text: &str) {
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    let Some(landing) = voice_state::landing(
        finished,
        cockpit.desktop.peek().prefs.voice.after,
        &cockpit.state.peek(),
        &cockpit.drafts.peek(),
        cockpit.desktop.peek().dialog.is_some(),
    ) else {
        return;
    };
    // A field under a dialog takes the text and leaves the dialog the focus.
    let shows_dialog =
        cockpit.state.peek().ui.dialog.is_some() || cockpit.desktop.peek().dialog.is_some();
    let focus = if !shows_dialog {
        Focus::Take
    } else {
        Focus::Leave
    };
    match landing {
        Landing::MessageCaret => bridge::insert_at_caret(COMPOSER_ID, text, focus),
        Landing::CommentCaret => bridge::insert_at_caret(COMMENT_FIELD_ID, text, focus),
        Landing::AnswerCaret { agent, item, asked } => {
            bridge::insert_at_caret(&answer_field_id(agent, item, asked), text, focus);
        }
        Landing::PromptCaret(field) => {
            bridge::insert_at_caret(&prompt_field_id(field), text, Focus::Take);
        }
        Landing::MessageEnd(agent) => cockpit.with_drafts(|_, drafts| append(drafts, agent, text)),
        Landing::CommentEnd => cockpit.with_drafts(|_, drafts| append_to_comment(drafts, text)),
        Landing::AnswerEnd { agent, item, asked } => cockpit.with_drafts(|state, drafts| {
            append_to_answer(state, drafts, agent, item, asked, text);
        }),
        Landing::PromptEnd(field) => cockpit.with_drafts(|_, drafts| {
            append_to(&mut drafts.prompt_mut(field).text, text);
        }),
        Landing::MessageEndAndSend(agent) => cockpit.change_with_drafts(|state, drafts| {
            append(drafts, agent, text);
            actions::send_prompt(state, drafts, agent, None, PromptDelivery::Steer)
        }),
    }
}

/// Adds `text` at the end of `field`, a space apart from a word.
fn append_to(field: &mut String, text: &str) {
    if !field.is_empty() && !field.ends_with(char::is_whitespace) {
        field.push(' ');
    }
    field.push_str(text);
}

fn append(drafts: &mut Drafts, agent: AgentId, text: &str) {
    append_to(&mut drafts.draft_mut(agent).text, text);
    drafts.draft_written(agent);
}

/// Adds `text` at the end of the open comment, whose field shows it when it opens again.
fn append_to_comment(drafts: &mut Drafts, text: &str) {
    if let Some(editor) = &mut drafts.quote_editor {
        append_to(&mut editor.text, text);
    }
}

/// Adds `text` at the end of the "Other" answer to question `asked` of the agent's question
/// `item`, as typing does: on a single-choice question it replaces the pick. The card shows it
/// when the agent comes on screen.
fn append_to_answer(
    state: &AppState,
    drafts: &mut Drafts,
    agent: AgentId,
    item: ItemId,
    asked: usize,
    text: &str,
) {
    let Some(question) = state
        .agents
        .get(&agent)
        .and_then(|entry| actions::waiting_question(entry, item))
    else {
        return;
    };
    let mut other = drafts
        .questions
        .get(&question.pending)
        .and_then(|draft| draft.other.get(asked))
        .cloned()
        .unwrap_or_default();
    append_to(&mut other, text);
    actions::set_other_answer(drafts, question, asked, other);
}

/// The error as the card shows it: a sentence.
fn sentence(error: &impl Display) -> String {
    let text = error.to_string();
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return text;
    };
    let rest = chars.as_str();
    let stop = if rest.ends_with(voice_state::SENTENCE_ENDS) {
        ""
    } else {
        "."
    };
    format!("{}{rest}{stop}", first.to_uppercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_goes_at_the_end_of_the_draft_a_space_apart() {
        let agent = AgentId::new(2);
        let mut drafts = Drafts::default();
        drafts.draft_mut(agent).text = "Run the tests".to_owned();

        append(&mut drafts, agent, "and commit");
        let once = drafts.composer_writes(agent);
        drafts.draft_mut(agent).text.push('\n');
        append(&mut drafts, agent, "Then push.");
        append(&mut drafts, AgentId::new(3), "Hello");

        assert_eq!(
            drafts.draft(agent).map(|draft| draft.text.as_str()),
            Some("Run the tests and commit\nThen push.")
        );
        assert_eq!(drafts.composer_writes(agent), once + 1);
        assert_eq!(
            drafts
                .draft(AgentId::new(3))
                .map(|draft| draft.text.as_str()),
            Some("Hello")
        );
    }

    #[test]
    fn a_comment_out_of_sight_takes_the_text_at_its_end() {
        use cockpit_app::state::Utf16Offset;
        use cockpit_app::state::quotes::{self, Passage, QuoteAnchor, QuotePlace};
        use cockpit_protocol::ItemId;

        let agent = AgentId::new(2);
        let mut drafts = Drafts::default();
        append_to_comment(&mut drafts, "Nothing is open");
        let passage = Passage {
            anchor: QuotePlace::Chat(QuoteAnchor {
                item: ItemId::new(1),
                start: Utf16Offset::new(0),
                end: Utf16Offset::new(5),
            }),
            raw: "lexer".to_owned(),
            text: "lexer".to_owned(),
            code: false,
        };
        quotes::start(&mut drafts, agent, passage);
        quotes::type_comment(&mut drafts, "Count from 1".to_owned());

        append_to_comment(&mut drafts, "in the lexer.");

        assert_eq!(
            drafts
                .quote_editor
                .as_ref()
                .map(|editor| editor.text.as_str()),
            Some("Count from 1 in the lexer.")
        );
        assert_eq!(drafts.draft(agent), None);
    }

    #[test]
    fn an_answer_out_of_sight_takes_the_text_at_its_end_in_place_of_the_pick() {
        use cockpit_app::state::{state_with, summary};
        use cockpit_protocol::{
            AgentStatus, AnswerState, AskedQuestion, Decline, FreeText, ItemBody, PendingId,
            Question, QuestionOption, Requirement, Selection, TranscriptItem,
        };

        let agent = AgentId::new(2);
        let item = ItemId::new(9);
        let mut state = state_with(vec![summary(2, AgentStatus::NeedsYou)]);
        let question = Question {
            pending: PendingId::new("request-9".to_owned()),
            questions: vec![AskedQuestion {
                header: String::new(),
                text: "The fixtures?".to_owned(),
                options: vec![QuestionOption {
                    label: "Keep".to_owned(),
                    description: String::new(),
                }],
                selection: Selection::Single,
                requirement: Requirement::Required,
                free_text: FreeText::Accepted,
                default_answer: None,
            }],
            answer: AnswerState::Waiting,
            decline: Decline::Unavailable,
        };
        if let Some(entry) = state.agents.get_mut(&agent) {
            entry.transcript.append(TranscriptItem {
                id: item,
                parent: None,
                body: ItemBody::Question(question.clone()),
            });
        }
        let mut drafts = Drafts::default();
        actions::pick_option(&mut drafts, &question, 0, 0);

        append_to_answer(&state, &mut drafts, agent, item, 0, "Move them");
        append_to_answer(&state, &mut drafts, agent, item, 0, "to tests/data.");
        // A question that does not wait takes nothing.
        append_to_answer(&state, &mut drafts, agent, ItemId::new(8), 0, "Lost");

        let draft = drafts.questions.get(&question.pending);
        assert_eq!(
            draft
                .and_then(|draft| draft.other.first())
                .map(String::as_str),
            Some("Move them to tests/data.")
        );
        assert_eq!(
            draft
                .and_then(|draft| draft.picks.first())
                .map(|picks| picks.len()),
            Some(0),
            "the text replaces the pick of a single-choice question"
        );
    }

    #[test]
    fn a_download_that_brings_silero_in_shows_the_other_model_whole() {
        use crate::voice_state::DownloadFrom;

        let folder = tempfile::tempdir().unwrap();
        let mut state = VoiceState::default();
        state.download_started(DownloadFrom::Settings, 10);
        // Parakeet Ultra lacks only Silero, which the English download brings in.
        voice_models::tests::whole_files(folder.path(), SpeechModel::Ultra);
        voice_models::tests::whole_files(folder.path(), SpeechModel::UnifiedEn);

        download_finished(
            &mut state,
            Some(folder.path()),
            DictationModel::ParakeetUnifiedEn,
            Ok(()),
        );

        assert_eq!(
            (state.model, state.others_on_disk),
            (ModelStatus::Ready, vec![DictationModel::ParakeetUltra])
        );
    }

    #[test]
    fn a_gpu_short_of_memory_says_what_the_model_needs() {
        let short = Runs::CpuInstead(NoGpu::LowMemory {
            gpu: "Example GPU 7000".to_owned(),
            free: 900_000_000,
        });

        assert_eq!(
            runs_on(short),
            RunsOn::CpuInstead(CpuBecause::LowMemory {
                gpu: "Example GPU 7000".to_owned(),
                free: 900_000_000,
                needs: cockpit_voice::GPU_MEMORY,
            })
        );
    }

    #[test]
    fn whisper_refused_by_the_worker_says_why_on_the_card() {
        let none = refused_for(Some(NoGpu::NoneFound));

        assert_eq!(refused_for(None), Some(GpuMissing::Off));
        assert_eq!(
            none,
            Some(GpuMissing::Elsewhere(
                "No dedicated GPU was found on this computer.".to_owned()
            ))
        );
    }

    #[test]
    fn a_refusal_for_want_of_a_gpu_is_remembered_for_the_next_dictation() {
        let whisper = DictationModel::WhisperTurbo;
        let mut state = VoiceState::default();
        let mut off = VoiceState::default();

        remember_refusal(
            &mut state,
            Some((whisper, SpeechProcessor::Gpu)),
            Some(&NoGpu::NoneFound),
        );
        remember_refusal(&mut off, Some((whisper, SpeechProcessor::Cpu)), None);

        assert_eq!(
            state.gpu_missing(whisper, SpeechProcessor::Gpu),
            Some(GpuMissing::Elsewhere(
                "No dedicated GPU was found on this computer.".to_owned()
            ))
        );
        assert_eq!(off.loaded_on, None, "the switch says it already");
    }

    /// Whisper refused while another program held the GPU's memory: once the tab finds the GPU
    /// free again, the next dictation asks the worker again.
    #[test]
    fn a_gpu_found_again_takes_the_place_of_a_refusal() {
        let whisper = DictationModel::WhisperTurbo;
        let gpu = RunsExpected {
            processor: SpeechProcessor::Gpu,
            on: RunsOn::Gpu("Example GPU 7000".to_owned()),
        };
        let short = NoGpu::LowMemory {
            gpu: "Example GPU 7000".to_owned(),
            free: 900_000_000,
        };
        let mut state = VoiceState::default();
        remember_refusal(
            &mut state,
            Some((whisper, SpeechProcessor::Gpu)),
            Some(&short),
        );

        found(
            &mut state,
            RunsExpected {
                processor: SpeechProcessor::Cpu,
                on: RunsOn::Cpu,
            },
        );
        let after_the_cpu = state.gpu_missing(whisper, SpeechProcessor::Gpu);
        found(&mut state, gpu.clone());

        assert!(
            after_the_cpu.is_some(),
            "an answer for the CPU says nothing of the GPU"
        );
        assert_eq!(state.gpu_missing(whisper, SpeechProcessor::Gpu), None);

        let english = DictationModel::ParakeetUnifiedEn;
        let on_the_cpu = runs_on(Runs::CpuInstead(short));
        let mut parakeet = VoiceState {
            loaded_on: Some(RunsKnown {
                model: english,
                processor: SpeechProcessor::Gpu,
                on: on_the_cpu.clone(),
            }),
            ..VoiceState::default()
        };
        found(&mut parakeet, gpu);
        assert_eq!(
            parakeet.runs_on(english, SpeechProcessor::Gpu),
            Some(&on_the_cpu),
            "a model loaded on the CPU instead still runs there"
        );
    }

    #[test]
    fn the_start_looks_for_a_gpu_only_for_a_dictation_that_needs_one() {
        let whisper = VoicePrefs {
            model: DictationModel::WhisperTurbo,
            processor: SpeechProcessor::Gpu,
            ..VoicePrefs::default()
        };

        assert!(looks_for_gpu_at_start(&whisper));
        assert!(
            !looks_for_gpu_at_start(&VoicePrefs {
                enabled: false,
                ..whisper.clone()
            }),
            "dictation is off in Settings"
        );
        assert!(!looks_for_gpu_at_start(&VoicePrefs {
            processor: SpeechProcessor::Cpu,
            ..whisper.clone()
        }));
        assert!(!looks_for_gpu_at_start(&VoicePrefs {
            model: DictationModel::ParakeetUltra,
            ..whisper
        }));
    }

    #[test]
    fn an_error_reads_as_a_sentence() {
        assert_eq!(
            sentence(&VoiceError::NoMicrophone),
            "This computer has no microphone."
        );
        assert_eq!(
            sentence(&"the microphone stopped: the device is gone."),
            "The microphone stopped: the device is gone."
        );
    }
}
