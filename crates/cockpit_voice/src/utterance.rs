use std::time::{Duration, Instant};

use crate::live_text::LiveText;
use crate::pauses::Pauses;
use crate::voice::LiveRefresh;
use crate::voice_error::VoiceError;
use crate::{SAMPLE_RATE, fillers, samples};

/// Turns a segment of speech into text.
pub(crate) trait Transcribe {
    fn transcribe(&mut self, pcm: &[f32]) -> Result<String, VoiceError>;

    /// The most audio to transcribe again with a new segment, in samples. With 0, each segment is
    /// transcribed alone. It can change between two runs.
    fn longest_passage(&self) -> usize;

    /// Whether `text` is as long as the model can write in one run, so its end may be missing.
    fn cut_short(&self, text: &str) -> bool;
}

/// Says whether a segment holds speech at all.
pub(crate) trait SpeechCheck {
    fn has_speech(&mut self, pcm: &[f32]) -> Result<bool, VoiceError>;
}

/// The quiet that ends a segment.
const PAUSE: usize = samples(400);
/// The shortest segment worth cutting.
const MIN_SEGMENT: usize = samples(1000);
/// The quiet a segment keeps before its first loud frame, where speech can start softly. More
/// would only make each transcription of the segment slower.
const QUIET_BEFORE: usize = samples(400);
/// A segment this long without a pause, as in steady noise, is cut anyway: each live text
/// transcribes the whole segment again.
const LONGEST: usize = samples(20_000);
/// The frame the pauses measure.
const FRAME: usize = samples(20);
/// The live text's quickest refresh.
const FASTEST: usize = samples(500);
/// The live text's slowest refresh.
const SLOWEST: usize = samples(2000);
/// A refresh waits this many times as long as the last one took, so the model computes at most
/// 40% of the time.
const PACE: f64 = 2.5;

/// One recording's speech, cut into segments at its pauses. Each finished segment is transcribed
/// together with the ones before it, up to the model's [`Transcribe::longest_passage`]. The words
/// before a hesitation then come out right once the user goes on. The live text comes from
/// transcribing the passage again, as often as the computer allows. When the recording ends, only
/// the passage is left.
pub(crate) struct Utterance<'models, M, C> {
    model: &'models mut M,
    check: &'models mut C,
    refresh: LiveRefresh,
    /// The text that no longer changes.
    said: String,
    /// The audio since `said`: the finished segments, then the current one.
    passage: Vec<f32>,
    /// Where the current segment starts in `passage`.
    segment_start: usize,
    /// The text of the passage's finished segments.
    finished: String,
    pauses: Pauses,
    /// The passage's length at its last refresh.
    refreshed_at: usize,
    step: usize,
}

impl<'models, M: Transcribe, C: SpeechCheck> Utterance<'models, M, C> {
    pub(crate) fn new(model: &'models mut M, check: &'models mut C, refresh: LiveRefresh) -> Self {
        let step = match refresh {
            LiveRefresh::EverySecond => samples(1000),
            LiveRefresh::Auto | LiveRefresh::Off => FASTEST,
        };
        Self {
            model,
            check,
            refresh,
            said: String::new(),
            passage: Vec::new(),
            segment_start: 0,
            finished: String::new(),
            pauses: Pauses::new(),
            refreshed_at: 0,
            step,
        }
    }

    /// Takes the next audio, and returns the text when it changed.
    pub(crate) fn feed(&mut self, pcm: &[f32]) -> Result<Option<LiveText>, VoiceError> {
        if self.push(pcm)? {
            return Ok(Some(self.live_text(&self.finished)));
        }
        let due = self.passage.len().saturating_sub(self.refreshed_at) >= self.step;
        if self.refresh == LiveRefresh::Off || !self.pauses.voiced() || !due {
            return Ok(None);
        }
        self.refreshed_at = self.passage.len();
        let started = Instant::now();
        let text = self.text_up_to(self.passage.len())?;
        self.adapt(started.elapsed());
        let hearing = text.as_deref().unwrap_or(&self.finished);
        Ok(Some(self.live_text(hearing)))
    }

    /// The final text, with the audio left once the recording has ended.
    pub(crate) fn finish(mut self, rest: &[f32]) -> Result<String, VoiceError> {
        self.push(rest)?;
        if self.pauses.voiced() {
            self.finish_segment(self.passage.len())?;
        }
        self.settle();
        Ok(self.said)
    }

    fn live_text(&self, hearing: &str) -> LiveText {
        LiveText {
            said: self.said.clone(),
            hearing: fillers::without_fillers(hearing),
        }
    }

    /// Adds audio to the passage, and says whether a segment finished.
    fn push(&mut self, pcm: &[f32]) -> Result<bool, VoiceError> {
        let mut cut = false;
        for &sample in pcm {
            self.passage.push(sample);
            if !self.pauses.push(sample) {
                continue;
            }
            if self.segment_start > 0 && self.passage.len() > self.model.longest_passage() {
                self.settle();
            }
            let segment = self.passage.len() - self.segment_start;
            if !self.pauses.voiced() {
                let older = segment.saturating_sub(QUIET_BEFORE);
                self.passage
                    .drain(self.segment_start..self.segment_start + older);
            } else if self.pauses.quiet() >= PAUSE && segment >= MIN_SEGMENT {
                self.finish_segment(self.passage.len())?;
                self.pauses.cut();
                cut = true;
            } else if segment >= LONGEST {
                let end = self.segment_start + quietest_end(self.segment());
                self.finish_segment(end)?;
                cut = true;
            }
        }
        Ok(cut)
    }

    fn segment(&self) -> &[f32] {
        self.passage.get(self.segment_start..).unwrap_or_default()
    }

    /// Transcribes the passage up to `end`, where the current segment ends. The audio after it
    /// starts the next segment.
    fn finish_segment(&mut self, end: usize) -> Result<(), VoiceError> {
        let segment = self
            .passage
            .get(self.segment_start..end)
            .unwrap_or_default();
        if segment.is_empty() || !self.check.has_speech(segment)? {
            self.passage.drain(self.segment_start..end);
            self.refreshed_at = self.segment_start;
            return Ok(());
        }
        let mut end = end;
        let mut text = self.text_up_to(end)?;
        if text.is_none() && self.segment_start > 0 {
            end -= self.segment_start;
            self.settle();
            text = self.text_up_to(end)?;
        }
        self.finished = text.unwrap_or_default();
        self.segment_start = end;
        self.refreshed_at = self.segment_start;
        if self.segment_start >= self.model.longest_passage() {
            self.settle();
        }
        Ok(())
    }

    /// The passage's text up to `end`, or `None` when it cannot be right. A model can write words
    /// on audio without speech, repeat one word until it reaches its limit ("7.7.7.7"), or skip
    /// most of a passage.
    fn text_up_to(&mut self, end: usize) -> Result<Option<String>, VoiceError> {
        let audio = self.passage.get(..end).unwrap_or_default();
        let text = self.model.transcribe(audio)?;
        let (before, now) = (words(&self.finished), words(&text));
        // Without a text of the finished segments, their words count as added too.
        let added_audio = if before == 0 {
            end
        } else {
            end - self.segment_start
        };
        let most = 3 + added_audio * 6 / SAMPLE_RATE as usize;
        let fits = now.saturating_sub(before) <= most;
        // Letters, since Chinese and Japanese have no spaces. An earlier text at the model's limit
        // may be one word repeated, so a much shorter one may replace it.
        let kept =
            letters(&text) * 2 >= letters(&self.finished) || self.model.cut_short(&self.finished);
        // A segment alone keeps a text cut short: there is no shorter audio to try.
        let cut_short = self.segment_start > 0 && self.model.cut_short(&text);
        Ok((!text.is_empty() && fits && kept && !cut_short).then_some(text))
    }

    /// Keeps the text of the finished segments as it is, and drops their audio.
    fn settle(&mut self) {
        fillers::push_without_fillers(&mut self.said, &self.finished);
        self.finished.clear();
        self.passage.drain(..self.segment_start);
        self.refreshed_at = self.refreshed_at.saturating_sub(self.segment_start);
        self.segment_start = 0;
    }

    fn adapt(&mut self, took: Duration) {
        if self.refresh == LiveRefresh::Auto {
            let wanted = (took.as_secs_f64() * PACE * f64::from(SAMPLE_RATE)) as usize;
            self.step = wanted.clamp(FASTEST, SLOWEST);
        }
    }
}

/// Counts the words. A space or any punctuation but an apostrophe ends a word.
fn words(text: &str) -> usize {
    text.split(|c: char| !c.is_alphanumeric() && !matches!(c, '\'' | '\u{2019}'))
        .filter(|word| !word.is_empty())
        .count()
}

fn letters(text: &str) -> usize {
    text.chars().filter(|c| c.is_alphanumeric()).count()
}

/// Where a segment without pauses is cut: after the quietest frame of its second half, so each
/// part is at least half of it.
fn quietest_end(segment: &[f32]) -> usize {
    let start = segment.len() / 2 / FRAME * FRAME;
    let second_half = segment.get(start..).unwrap_or_default();
    let (frames, _) = second_half.as_chunks::<FRAME>();
    let mut quietest = (f32::INFINITY, segment.len());
    for (index, frame) in frames.iter().enumerate() {
        let energy: f32 = frame.iter().map(|sample| sample * sample).sum();
        if energy < quietest.0 {
            quietest = (energy, start + (index + 1) * FRAME);
        }
    }
    quietest.1
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes one word per 300 ms of audio, and keeps the length of each audio it transcribes.
    /// `answers` come first, one per transcription, then `words` for each.
    #[derive(Default)]
    struct FakeModel {
        heard: Vec<usize>,
        answers: Vec<&'static str>,
        words: Option<&'static str>,
        longest_passage: usize,
    }

    impl Transcribe for FakeModel {
        fn transcribe(&mut self, pcm: &[f32]) -> Result<String, VoiceError> {
            let answer = self.answers.get(self.heard.len());
            self.heard.push(pcm.len());
            if let Some(answer) = answer {
                return Ok((*answer).to_owned());
            }
            if let Some(words) = self.words {
                return Ok(words.to_owned());
            }
            let count = (pcm.len() / samples(300)).max(1);
            Ok(vec!["word"; count].join(" "))
        }

        fn longest_passage(&self) -> usize {
            self.longest_passage
        }

        fn cut_short(&self, text: &str) -> bool {
            text.ends_with("CUT")
        }
    }

    /// Hears speech in a segment louder than 0.1 somewhere. Like Silero, it fails on empty audio.
    struct FakeCheck;

    impl SpeechCheck for FakeCheck {
        fn has_speech(&mut self, pcm: &[f32]) -> Result<bool, VoiceError> {
            if pcm.is_empty() {
                return Err(transcribe_cpp::Error::InvalidArgument("no audio".to_owned()).into());
            }
            Ok(pcm.iter().any(|sample| sample.abs() > 0.1))
        }
    }

    fn speech(ms: u32) -> Vec<f32> {
        (0..samples(ms))
            .map(|i| if i % 2 == 0 { 0.5 } else { -0.5 })
            .collect()
    }

    fn quiet(ms: u32) -> Vec<f32> {
        vec![0.0; samples(ms)]
    }

    #[test]
    fn each_pause_settles_a_segment_and_the_end_the_last_one() {
        let (mut model, mut check) = (FakeModel::default(), FakeCheck);
        let mut utterance = Utterance::new(&mut model, &mut check, LiveRefresh::Off);
        assert_eq!(utterance.feed(&speech(1200)).ok(), Some(None));
        let settled = utterance.feed(&quiet(500)).ok().flatten();
        assert_eq!(
            settled.map(|text| text.said),
            Some("word word word word word".to_owned())
        );
        assert_eq!(utterance.feed(&speech(600)).ok(), Some(None));
        assert_eq!(
            utterance.finish(&[]).ok().as_deref(),
            Some("word word word word word word word")
        );
    }

    #[test]
    fn a_short_pause_does_not_cut() {
        let (mut model, mut check) = (FakeModel::default(), FakeCheck);
        let mut utterance = Utterance::new(&mut model, &mut check, LiveRefresh::Off);
        let _ = utterance.feed(&speech(1200));
        assert_eq!(utterance.feed(&quiet(300)).ok(), Some(None));
        let _ = utterance.feed(&speech(600));
        let _ = utterance.finish(&[]);
        assert_eq!(model.heard.len(), 1);
    }

    #[test]
    fn the_live_text_follows_the_current_segment() {
        let (mut model, mut check) = (FakeModel::default(), FakeCheck);
        let mut utterance = Utterance::new(&mut model, &mut check, LiveRefresh::EverySecond);
        assert_eq!(utterance.feed(&speech(900)).ok(), Some(None));
        let live = utterance.feed(&speech(300)).ok().flatten();
        assert_eq!(
            live,
            Some(LiveText {
                said: String::new(),
                hearing: "word word word word".to_owned()
            })
        );
    }

    #[test]
    fn the_last_audio_goes_straight_to_the_final_text() {
        let (mut model, mut check) = (FakeModel::default(), FakeCheck);
        let mut utterance = Utterance::new(&mut model, &mut check, LiveRefresh::EverySecond);
        assert_eq!(utterance.feed(&speech(900)).ok(), Some(None));
        let text = utterance.finish(&speech(300));
        assert_eq!(text.ok().as_deref(), Some("word word word word"));
        assert_eq!(model.heard.len(), 1);
    }

    #[test]
    fn a_long_quiet_between_segments_is_not_kept() {
        let (mut model, mut check) = (FakeModel::default(), FakeCheck);
        let mut utterance = Utterance::new(&mut model, &mut check, LiveRefresh::Off);
        let _ = utterance.feed(&speech(1200));
        let _ = utterance.feed(&quiet(60_000));
        assert_eq!(utterance.passage.len(), samples(400));
    }

    #[test]
    fn a_segment_without_pauses_is_cut_at_its_quietest_frame() {
        let (mut model, mut check) = (FakeModel::default(), FakeCheck);
        let mut utterance = Utterance::new(&mut model, &mut check, LiveRefresh::Off);
        let softer: Vec<f32> = (0..samples(20))
            .map(|i| if i % 2 == 0 { 0.2 } else { -0.2 })
            .collect();
        let _ = utterance.feed(&speech(15_000));
        let _ = utterance.feed(&softer);
        let _ = utterance.feed(&speech(10_000));
        let _ = utterance.finish(&[]);
        assert_eq!(model.heard, [samples(15_020), samples(10_000)]);
    }

    #[test]
    fn a_cut_at_the_last_frame_leaves_nothing_to_settle() {
        let (mut model, mut check) = (FakeModel::default(), FakeCheck);
        let mut utterance = Utterance::new(&mut model, &mut check, LiveRefresh::Off);
        let softer: Vec<f32> = (0..samples(20))
            .map(|i| if i % 2 == 0 { 0.2 } else { -0.2 })
            .collect();
        let _ = utterance.feed(&speech(19_980));
        let _ = utterance.feed(&softer);
        assert!(utterance.passage.is_empty());
        assert!(utterance.finish(&[]).is_ok());
        assert_eq!(model.heard, [samples(20_000)]);
    }

    #[test]
    fn a_segment_without_speech_gives_no_text() {
        let (mut model, mut check) = (FakeModel::default(), FakeCheck);
        let mut utterance = Utterance::new(&mut model, &mut check, LiveRefresh::Off);
        // Loud enough for the pauses, too quiet for the check: a hum, a breath.
        let hum: Vec<f32> = (0..samples(1500))
            .map(|i| if i % 2 == 0 { 0.05 } else { -0.05 })
            .collect();
        let _ = utterance.feed(&hum);
        assert_eq!(utterance.finish(&[]).ok().as_deref(), Some(""));
        assert_eq!(model.heard.len(), 0);
    }

    #[test]
    fn text_too_long_for_its_audio_is_dropped() {
        let mut model = FakeModel {
            words: Some("tokio Dioxus anyhow musl Gentoo Arch serde rustls JSON clippy cargo"),
            ..FakeModel::default()
        };
        let mut check = FakeCheck;
        let mut utterance = Utterance::new(&mut model, &mut check, LiveRefresh::Off);
        let _ = utterance.feed(&speech(1000));
        assert_eq!(utterance.finish(&[]).ok().as_deref(), Some(""));
    }

    #[test]
    fn a_word_repeated_without_spaces_is_dropped() {
        let mut model = FakeModel {
            words: Some("7.7.7.7.7.7.7.7.7.7.7.7"),
            ..FakeModel::default()
        };
        let mut check = FakeCheck;
        let mut utterance = Utterance::new(&mut model, &mut check, LiveRefresh::Off);
        let _ = utterance.feed(&speech(1000));
        assert_eq!(utterance.finish(&[]).ok().as_deref(), Some(""));
    }

    #[test]
    fn a_pause_transcribes_the_passage_again_and_its_text_can_change() {
        let mut model = FakeModel {
            answers: vec!["First, Zen", "First, then show me the diff."],
            longest_passage: samples(15_000),
            ..FakeModel::default()
        };
        let mut check = FakeCheck;
        let mut utterance = Utterance::new(&mut model, &mut check, LiveRefresh::Off);
        let mut first = speech(1200);
        first.extend(quiet(400));
        assert_eq!(
            utterance.feed(&first).ok().flatten(),
            Some(LiveText {
                said: String::new(),
                hearing: "First, Zen".to_owned()
            })
        );
        let _ = utterance.feed(&speech(1200));
        assert_eq!(
            utterance.finish(&[]).ok().as_deref(),
            Some("First, then show me the diff.")
        );
        assert_eq!(model.heard, [samples(1600), samples(2800)]);
    }

    #[test]
    fn a_passage_too_long_settles_its_finished_segments() {
        let mut model = FakeModel {
            answers: vec!["One.", "One two.", "Three."],
            longest_passage: samples(5000),
            ..FakeModel::default()
        };
        let mut check = FakeCheck;
        let mut utterance = Utterance::new(&mut model, &mut check, LiveRefresh::Off);
        for _ in 0..2 {
            let _ = utterance.feed(&speech(2000));
            let _ = utterance.feed(&quiet(400));
        }
        let _ = utterance.feed(&speech(2000));
        assert_eq!(utterance.said, "One two.");
        assert_eq!(
            utterance.finish(&[]).ok().as_deref(),
            Some("One two. Three.")
        );
        assert_eq!(model.heard, [samples(2400), samples(4800), samples(2000)]);
    }

    #[test]
    fn a_passage_whose_text_is_dropped_keeps_the_text_it_had() {
        let mut model = FakeModel {
            answers: vec![
                "Open the file.",
                "7.7.7.7.7.7.7.7.7.7.7.7.7.7.7.7.7.7.7.7.7.7.7.7",
                "Then stop.",
            ],
            longest_passage: samples(15_000),
            ..FakeModel::default()
        };
        let mut check = FakeCheck;
        let mut utterance = Utterance::new(&mut model, &mut check, LiveRefresh::Off);
        let _ = utterance.feed(&speech(1200));
        let _ = utterance.feed(&quiet(400));
        let _ = utterance.feed(&speech(1200));
        assert_eq!(
            utterance.finish(&[]).ok().as_deref(),
            Some("Open the file. Then stop.")
        );
        assert_eq!(model.heard, [samples(1600), samples(2800), samples(1200)]);
    }

    #[test]
    fn a_word_repeated_after_a_long_passage_does_not_replace_its_text() {
        let good = "Open the file and add the port to the settings, then run the tests again.";
        let looped: &'static str =
            Box::leak(format!("Open the file and add {}", "diff.".repeat(80)).into_boxed_str());
        let mut model = FakeModel {
            answers: vec![good, looped, "Then stop.", "Then stop. Now."],
            longest_passage: samples(25_000),
            ..FakeModel::default()
        };
        let mut check = FakeCheck;
        let mut utterance = Utterance::new(&mut model, &mut check, LiveRefresh::Off);
        for ms in [19_000, 2500, 1200] {
            let _ = utterance.feed(&speech(ms));
            let _ = utterance.feed(&quiet(400));
        }
        assert_eq!(
            utterance.finish(&[]).ok(),
            Some(format!("{good} Then stop. Now."))
        );
        assert_eq!(
            model.heard,
            [
                samples(19_400),
                samples(22_300),
                samples(2900),
                samples(4500)
            ]
        );
    }

    #[test]
    fn an_empty_text_does_not_replace_the_passage() {
        let mut model = FakeModel {
            answers: vec!["Open the file.", "", "Then stop."],
            longest_passage: samples(15_000),
            ..FakeModel::default()
        };
        let mut check = FakeCheck;
        let mut utterance = Utterance::new(&mut model, &mut check, LiveRefresh::Off);
        let _ = utterance.feed(&speech(1200));
        let _ = utterance.feed(&quiet(400));
        let _ = utterance.feed(&speech(1200));
        assert_eq!(
            utterance.finish(&[]).ok().as_deref(),
            Some("Open the file. Then stop.")
        );
    }

    #[test]
    fn a_text_that_lost_most_words_does_not_replace_the_passage() {
        let mut model = FakeModel {
            answers: vec!["Open the settings file.", "Open.", "Then stop."],
            longest_passage: samples(15_000),
            ..FakeModel::default()
        };
        let mut check = FakeCheck;
        let mut utterance = Utterance::new(&mut model, &mut check, LiveRefresh::Off);
        let _ = utterance.feed(&speech(1200));
        let _ = utterance.feed(&quiet(400));
        let _ = utterance.feed(&speech(1200));
        assert_eq!(
            utterance.finish(&[]).ok().as_deref(),
            Some("Open the settings file. Then stop.")
        );
    }

    #[test]
    fn a_text_without_spaces_that_loses_its_commas_replaces_the_passage() {
        let mut model = FakeModel {
            answers: vec!["先，然后，给我", "先然后给我看差异"],
            longest_passage: samples(25_000),
            ..FakeModel::default()
        };
        let mut check = FakeCheck;
        let mut utterance = Utterance::new(&mut model, &mut check, LiveRefresh::Off);
        let _ = utterance.feed(&speech(1200));
        let _ = utterance.feed(&quiet(400));
        let _ = utterance.feed(&speech(1200));
        assert_eq!(
            utterance.finish(&[]).ok().as_deref(),
            Some("先然后给我看差异")
        );
    }

    #[test]
    fn a_shorter_text_corrects_a_word_repeated_to_the_limit() {
        let mut model = FakeModel {
            answers: vec!["diff diff diff diff CUT", "Diff it."],
            longest_passage: samples(25_000),
            ..FakeModel::default()
        };
        let mut check = FakeCheck;
        let mut utterance = Utterance::new(&mut model, &mut check, LiveRefresh::Off);
        let _ = utterance.feed(&speech(1200));
        let _ = utterance.feed(&quiet(400));
        let _ = utterance.feed(&speech(1200));
        assert_eq!(utterance.finish(&[]).ok().as_deref(), Some("Diff it."));
    }

    #[test]
    fn a_segment_without_a_text_gets_one_from_the_next_pass() {
        let whole = "Open the settings file and add the new port below the old one, then stop.";
        let mut model = FakeModel {
            answers: vec!["", whole],
            longest_passage: samples(25_000),
            ..FakeModel::default()
        };
        let mut check = FakeCheck;
        let mut utterance = Utterance::new(&mut model, &mut check, LiveRefresh::Off);
        let _ = utterance.feed(&speech(7000));
        let _ = utterance.feed(&quiet(400));
        let _ = utterance.feed(&speech(1000));
        assert_eq!(utterance.finish(&[]).ok().as_deref(), Some(whole));
    }

    #[test]
    fn a_text_cut_short_makes_the_new_segment_go_alone() {
        let mut model = FakeModel {
            answers: vec!["Open the file.", "Open the fileCUT", "Then stop."],
            longest_passage: samples(15_000),
            ..FakeModel::default()
        };
        let mut check = FakeCheck;
        let mut utterance = Utterance::new(&mut model, &mut check, LiveRefresh::Off);
        let _ = utterance.feed(&speech(1200));
        let _ = utterance.feed(&quiet(400));
        let _ = utterance.feed(&speech(1200));
        assert_eq!(
            utterance.finish(&[]).ok().as_deref(),
            Some("Open the file. Then stop.")
        );
    }

    #[test]
    fn a_segment_alone_keeps_a_text_cut_short() {
        let mut model = FakeModel {
            answers: vec!["Open the fileCUT"],
            ..FakeModel::default()
        };
        let mut check = FakeCheck;
        let mut utterance = Utterance::new(&mut model, &mut check, LiveRefresh::Off);
        let _ = utterance.feed(&speech(1200));
        assert_eq!(
            utterance.finish(&[]).ok().as_deref(),
            Some("Open the fileCUT")
        );
    }

    #[test]
    fn the_live_text_keeps_the_finished_words_when_a_pass_is_dropped() {
        let mut model = FakeModel {
            answers: vec!["Open the file.", "7.7.7.7.7.7.7.7.7.7.7.7.7.7.7.7"],
            longest_passage: samples(15_000),
            ..FakeModel::default()
        };
        let mut check = FakeCheck;
        let mut utterance = Utterance::new(&mut model, &mut check, LiveRefresh::EverySecond);
        let mut first = speech(1200);
        first.extend(quiet(400));
        let _ = utterance.feed(&first);
        let live = utterance.feed(&speech(1000)).ok().flatten();
        assert_eq!(
            live.map(|text| text.hearing).as_deref(),
            Some("Open the file.")
        );
    }

    #[test]
    fn the_live_text_goes_on_after_a_passage_settles() {
        let mut model = FakeModel {
            longest_passage: samples(5000),
            ..FakeModel::default()
        };
        let mut check = FakeCheck;
        let mut utterance = Utterance::new(&mut model, &mut check, LiveRefresh::EverySecond);
        let mut first = speech(4000);
        first.extend(quiet(400));
        let _ = utterance.feed(&first);
        // The passage goes over its limit here, and the finished segment settles.
        let _ = utterance.feed(&speech(900));
        let live = utterance.feed(&speech(100)).ok().flatten();
        assert_eq!(
            live.map(|text| text.hearing).as_deref(),
            Some("word word word")
        );
    }

    #[test]
    fn a_long_segment_in_a_passage_is_cut_at_its_own_quietest_frame() {
        let mut model = FakeModel {
            longest_passage: samples(25_000),
            ..FakeModel::default()
        };
        let mut check = FakeCheck;
        let mut utterance = Utterance::new(&mut model, &mut check, LiveRefresh::Off);
        let softer: Vec<f32> = (0..samples(20))
            .map(|i| if i % 2 == 0 { 0.2 } else { -0.2 })
            .collect();
        let _ = utterance.feed(&speech(2000));
        let _ = utterance.feed(&quiet(400));
        let _ = utterance.feed(&speech(15_000));
        let _ = utterance.feed(&softer);
        let _ = utterance.feed(&speech(4980));
        let _ = utterance.finish(&[]);
        assert_eq!(
            model.heard.get(..2),
            Some(&[samples(2400), samples(17_420)][..])
        );
    }

    #[test]
    fn a_limit_that_falls_to_nothing_settles_the_finished_segments() {
        let mut model = FakeModel {
            answers: vec!["One.", "Two."],
            longest_passage: samples(10_000),
            ..FakeModel::default()
        };
        let mut check = FakeCheck;
        let mut utterance = Utterance::new(&mut model, &mut check, LiveRefresh::Off);
        let _ = utterance.feed(&speech(1200));
        let _ = utterance.feed(&quiet(400));
        utterance.model.longest_passage = 0;
        let _ = utterance.feed(&speech(1200));
        assert_eq!(utterance.said, "One.");
        assert_eq!(utterance.finish(&[]).ok().as_deref(), Some("One. Two."));
        assert_eq!(model.heard, [samples(1600), samples(1200)]);
    }

    #[test]
    fn a_segment_without_speech_leaves_the_passage_as_it_was() {
        let mut model = FakeModel {
            answers: vec!["Open the file.", "Open the file. Then stop."],
            longest_passage: samples(15_000),
            ..FakeModel::default()
        };
        let mut check = FakeCheck;
        let mut utterance = Utterance::new(&mut model, &mut check, LiveRefresh::Off);
        let _ = utterance.feed(&speech(1200));
        let _ = utterance.feed(&quiet(400));
        // Loud enough for the pauses, too quiet for the check.
        let hum: Vec<f32> = (0..samples(1500))
            .map(|i| if i % 2 == 0 { 0.08 } else { -0.08 })
            .collect();
        let _ = utterance.feed(&hum);
        let _ = utterance.feed(&quiet(400));
        let _ = utterance.feed(&speech(1200));
        assert_eq!(
            utterance.finish(&[]).ok().as_deref(),
            Some("Open the file. Then stop.")
        );
        assert_eq!(model.heard, [samples(1600), samples(2800)]);
    }

    #[test]
    fn a_filler_after_a_pause_leaves_its_stop_to_the_words_before_the_pause() {
        let mut model = FakeModel {
            answers: vec!["Let me check the parser", "Um."],
            ..FakeModel::default()
        };
        let mut check = FakeCheck;
        let mut utterance = Utterance::new(&mut model, &mut check, LiveRefresh::Off);
        let _ = utterance.feed(&speech(1200));
        let _ = utterance.feed(&quiet(500));
        let _ = utterance.feed(&speech(1200));
        assert_eq!(
            utterance.finish(&[]).ok().as_deref(),
            Some("Let me check the parser.")
        );
    }

    /// The real models on a recording: `VOICE_TEST_MODELS` names the models folder, and
    /// `VOICE_TEST_WAV` a 16 kHz mono 16-bit WAV file. The recording goes in as a microphone
    /// would give it, 30 ms at a time, and the final text is printed. `VOICE_TEST_MODEL=ultra`
    /// takes Parakeet Ultra rather than Parakeet unified EN, and `VOICE_TEST_PROCESSOR=gpu` a
    /// dedicated GPU when there is one.
    #[test]
    #[ignore = "needs the models and a recording"]
    fn transcribes_a_recording() {
        use std::path::Path;

        use crate::catalog::SpeechModel;
        use crate::gpu_marker::GpuMarker;
        use crate::level_control::LevelControl;
        use crate::models::Models;
        use crate::processor::Processor;

        let (Ok(folder), Ok(wav)) = (
            std::env::var("VOICE_TEST_MODELS"),
            std::env::var("VOICE_TEST_WAV"),
        ) else {
            return;
        };
        let bytes = std::fs::read(wav).unwrap_or_default();
        // A plain WAV file's samples start after its 44-byte header.
        let mut pcm: Vec<f32> = bytes
            .get(44..)
            .unwrap_or_default()
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| f32::from(i16::from_le_bytes(*pair)) / 32_768.0)
            .collect();
        LevelControl::new().apply(&mut pcm);
        let model = match std::env::var("VOICE_TEST_MODEL").as_deref() {
            Ok("ultra") => SpeechModel::Ultra,
            Ok("whisper") => SpeechModel::WhisperTurbo,
            Ok(_) | Err(_) => SpeechModel::UnifiedEn,
        };
        let processor = match std::env::var("VOICE_TEST_PROCESSOR").as_deref() {
            Ok("gpu") => Processor::Gpu,
            Ok(_) | Err(_) => Processor::Cpu,
        };
        let marker = GpuMarker::new(std::env::temp_dir().join("voice-test-gpu-first-run"));
        let Ok(mut models) = Models::load(Path::new(&folder), model, processor, 4, &marker) else {
            panic!("the models did not load from {folder}");
        };
        println!("runs {}", models.runs);
        let mut utterance =
            Utterance::new(&mut models.speech, &mut models.detector, LiveRefresh::Auto);
        for block in pcm.chunks(samples(30)) {
            if let Ok(Some(text)) = utterance.feed(block) {
                println!("live: {} | {}", text.said, text.hearing);
            }
        }
        let text = utterance.finish(&[]);
        println!("final: {text:?}");
        assert!(text.is_ok_and(|text| !text.is_empty()));
    }

    #[test]
    fn the_refresh_slows_down_on_a_slow_computer() {
        let (mut model, mut check) = (FakeModel::default(), FakeCheck);
        let mut utterance = Utterance::new(&mut model, &mut check, LiveRefresh::Auto);
        utterance.adapt(Duration::from_millis(100));
        assert_eq!(utterance.step, FASTEST);
        utterance.adapt(Duration::from_millis(400));
        assert_eq!(utterance.step, samples(1000));
        utterance.adapt(Duration::from_secs(3));
        assert_eq!(utterance.step, SLOWEST);
    }
}
