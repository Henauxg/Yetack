//! The loop every engine binary runs: it reads utterances from stdin and reports their text.

use std::sync::mpsc::{self, Receiver};
use std::time::Instant;

use anyhow::Result;

use crate::protocol::{self, Event, Frame, Ready, SAMPLE_RATE};
use crate::{ms, usage};

/// The audio of one utterance as it arrives, and where its text goes.
pub trait Utterance {
    /// All the audio that arrived since the last call, waiting for some. `None` once the
    /// utterance ends.
    fn audio(&mut self) -> Option<Vec<f32>>;
    /// The utterance's whole text so far.
    fn text(&mut self, text: &str);
}

pub trait Engine {
    /// Transcribes one utterance and returns its final text.
    fn run(&mut self, utterance: &mut dyn Utterance) -> Result<String>;
}

/// An engine that transcribes a whole clip at once.
pub trait Offline {
    fn transcribe(&mut self, pcm: &[f32]) -> Result<String>;
}

/// Makes live text with an offline engine: it transcribes the whole utterance again once `step`
/// new samples have arrived. Without `live`, it transcribes only at the end.
pub struct Rerun<O> {
    pub inner: O,
    pub step: usize,
    pub live: bool,
}

impl<O: Offline> Engine for Rerun<O> {
    fn run(&mut self, utterance: &mut dyn Utterance) -> Result<String> {
        let mut pcm = Vec::new();
        let mut done = 0;
        let mut last = String::new();
        while let Some(more) = utterance.audio() {
            pcm.extend_from_slice(&more);
            if self.live && pcm.len() - done >= self.step {
                done = pcm.len();
                let text = self.inner.transcribe(&pcm)?;
                if text != last {
                    utterance.text(&text);
                    last = text;
                }
            }
        }
        if pcm.is_empty() {
            return Ok(String::new());
        }
        if done == pcm.len() {
            return Ok(last);
        }
        self.inner.transcribe(&pcm)
    }
}

/// Says whether a frame of audio holds speech.
pub trait Speech {
    fn frame_len(&self) -> usize;
    fn is_speech(&mut self, frame: &[f32]) -> Result<bool>;
    /// Forgets the last utterance.
    fn reset(&mut self) {}
}

/// Speech by level: a 20 ms frame louder than a tenth of the loudest one so far.
#[derive(Default)]
pub struct Level {
    loudest: f32,
}

impl Speech for Level {
    fn frame_len(&self) -> usize {
        SAMPLE_RATE as usize / 50
    }

    fn is_speech(&mut self, frame: &[f32]) -> Result<bool> {
        let rms = (frame.iter().map(|s| s * s).sum::<f32>() / frame.len().max(1) as f32).sqrt();
        self.loudest = self.loudest.max(rms);
        Ok(rms >= (self.loudest * 0.1).max(0.003))
    }

    fn reset(&mut self) {
        self.loudest = 0.0;
    }
}

/// Finds the pauses in an utterance, a frame at a time.
pub struct Pauses<'a> {
    speech: &'a mut dyn Speech,
    frame: Vec<f32>,
    /// Samples of quiet since the last frame of speech.
    pub quiet: usize,
    /// The current segment has a frame of speech.
    pub voiced: bool,
}

impl<'a> Pauses<'a> {
    pub fn new(speech: &'a mut dyn Speech) -> Self {
        speech.reset();
        Self { speech, frame: Vec::new(), quiet: 0, voiced: false }
    }

    /// Takes one sample, and says whether it completed a frame.
    pub fn push(&mut self, sample: f32) -> Result<bool> {
        self.frame.push(sample);
        if self.frame.len() < self.speech.frame_len() {
            return Ok(false);
        }
        if self.speech.is_speech(&self.frame)? {
            self.quiet = 0;
            self.voiced = true;
        } else {
            self.quiet += self.frame.len();
        }
        self.frame.clear();
        Ok(true)
    }

    /// Starts a new segment.
    pub fn cut(&mut self) {
        self.voiced = false;
        self.quiet = 0;
    }
}

/// Says whether a whole segment holds speech, checked once when the segment ends.
pub trait Gate {
    fn has_speech(&mut self, segment: &[f32]) -> Result<bool>;
}

/// Cuts the utterance at pauses. Live text comes from transcribing the audio since the last
/// settled text again every `step` samples. With a `passage` of 0, each finished segment is
/// transcribed once and settled. With a longer one, a finished segment is transcribed together
/// with the segments before it, until their audio is longer than `passage`: their text then
/// settles.
pub struct Segmented<O> {
    pub inner: O,
    pub speech: Box<dyn Speech>,
    /// Skips the finished segments it finds no speech in.
    pub gate: Option<Box<dyn Gate>>,
    pub step: usize,
    /// Samples of quiet that end a segment.
    pub pause: usize,
    /// The shortest segment worth cutting.
    pub min_segment: usize,
    /// The most samples transcribed again with a new segment.
    pub passage: usize,
}

impl<O: Offline> Engine for Segmented<O> {
    fn run(&mut self, utterance: &mut dyn Utterance) -> Result<String> {
        let mut pauses = Pauses::new(self.speech.as_mut());
        let mut passage = Passage::default();
        let mut live_at = 0usize;
        while let Some(pcm) = utterance.audio() {
            let mut cut = false;
            for &sample in &pcm {
                passage.audio.push(sample);
                if !pauses.push(sample)? {
                    continue;
                }
                if passage.segment_start > 0 && passage.audio.len() > self.passage {
                    live_at = live_at.saturating_sub(passage.segment_start);
                    passage.settle();
                }
                if pauses.voiced
                    && pauses.quiet >= self.pause
                    && passage.audio.len() - passage.segment_start >= self.min_segment
                {
                    passage.finish_segment(&mut self.inner, &mut self.gate)?;
                    pauses.cut();
                    live_at = passage.audio.len();
                    cut = true;
                }
            }
            if cut {
                utterance.text(&passage.text());
            } else if pauses.voiced && passage.audio.len() - live_at >= self.step {
                live_at = passage.audio.len();
                let mut shown = passage.settled.clone();
                let live = passage.transcribe(&mut self.inner)?;
                join(&mut shown, live.as_deref().unwrap_or(&passage.finished));
                utterance.text(&shown);
            }
        }
        if pauses.voiced {
            passage.finish_segment(&mut self.inner, &mut self.gate)?;
        }
        Ok(passage.text())
    }
}

/// The audio since the last settled text.
#[derive(Default)]
struct Passage {
    settled: String,
    audio: Vec<f32>,
    /// Where the current segment starts in `audio`.
    segment_start: usize,
    /// The text of the segments before it.
    finished: String,
}

impl Passage {
    fn finish_segment(
        &mut self,
        model: &mut impl Offline,
        gate: &mut Option<Box<dyn Gate>>,
    ) -> Result<()> {
        if !passes(gate, &self.audio[self.segment_start..])? {
            self.audio.truncate(self.segment_start);
            return Ok(());
        }
        let mut text = self.transcribe(model)?;
        if text.is_none() && self.segment_start > 0 {
            self.settle();
            text = self.transcribe(model)?;
        }
        self.finished = text.unwrap_or_default();
        self.segment_start = self.audio.len();
        Ok(())
    }

    /// The passage's text, or `None` when it cannot be right. The rules are the app's
    /// (`crates/cockpit_voice/src/utterance.rs`), without the check on the model's longest text.
    fn transcribe(&self, model: &mut impl Offline) -> Result<Option<String>> {
        let text = model.transcribe(&self.audio)?;
        let (before, now) = (words(&self.finished), words(&text));
        let added_audio = self.audio.len() - if before == 0 { 0 } else { self.segment_start };
        let fits = now.saturating_sub(before) <= most_words(added_audio);
        let kept = letters(&text) * 2 >= letters(&self.finished);
        Ok((fits && kept && !text.is_empty()).then_some(text))
    }

    /// Keeps the text of the finished segments, and drops their audio.
    fn settle(&mut self) {
        join(&mut self.settled, &self.finished);
        self.finished.clear();
        self.audio.drain(..self.segment_start);
        self.segment_start = 0;
    }

    fn text(&self) -> String {
        let mut text = self.settled.clone();
        join(&mut text, &self.finished);
        text
    }
}

/// Whether a finished segment goes to the model: always without a gate.
pub fn passes(gate: &mut Option<Box<dyn Gate>>, segment: &[f32]) -> Result<bool> {
    match gate {
        Some(gate) => gate.has_speech(segment),
        None => Ok(true),
    }
}

/// The segment's text, or nothing when it has more words than the audio can hold: a model
/// with hints writes them out when it hears no speech, and Whisper can repeat one without spaces
/// ("7.7.7.7").
pub fn checked(model: &mut impl Offline, segment: &[f32]) -> Result<String> {
    let text = model.transcribe(segment)?;
    Ok(if words(&text) > most_words(segment.len()) { String::new() } else { text })
}

/// The most words that this many samples of speech can hold.
fn most_words(samples: usize) -> usize {
    3 + samples * 6 / SAMPLE_RATE as usize
}

/// Counts the words. A space or any punctuation but an apostrophe ends a word.
fn words(text: &str) -> usize {
    text.split(|c: char| !c.is_alphanumeric() && c != '\'' && c != '\u{2019}')
        .filter(|word| !word.is_empty())
        .count()
}

fn letters(text: &str) -> usize {
    text.chars().filter(|c| c.is_alphanumeric()).count()
}

/// Appends `text` after a space.
pub fn join(to: &mut String, text: &str) {
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    if !to.is_empty() {
        to.push(' ');
    }
    to.push_str(text);
}

/// Announces the loaded engine, then transcribes utterances until the driver quits.
pub fn serve(mut ready: Ready, load_started: Instant, engine: &mut dyn Engine) -> Result<()> {
    ready.load_ms = ms(load_started.elapsed());
    ready.usage = usage::now();
    protocol::emit(&Event::Ready(ready));

    // A thread drains stdin, so the driver's writes never block while the engine computes.
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        loop {
            match protocol::read_frame(&mut stdin) {
                Ok(Some(frame)) => {
                    if sender.send(frame).is_err() {
                        break;
                    }
                }
                Ok(None) | Err(_) => {
                    let _ = sender.send(Frame::Quit);
                    break;
                }
            }
        }
    });

    let mut pipe = Pipe {
        receiver,
        held: None,
        input: 0,
        quit: false,
        mark: Instant::now(),
    };
    loop {
        match pipe.next_frame() {
            Frame::Quit => return Ok(()),
            frame => pipe.held = Some(frame),
        }
        pipe.input = 0;
        pipe.mark = Instant::now();
        let result = engine.run(&mut pipe);
        let compute_ms = ms(pipe.mark.elapsed());
        match result {
            Ok(text) => protocol::emit(&Event::Final {
                text: text.trim().to_owned(),
                input_ms: pipe.input_ms(),
                compute_ms,
                usage: usage::now(),
            }),
            Err(error) => protocol::emit(&Event::Error {
                message: format!("{error:#}"),
            }),
        }
        if pipe.quit {
            return Ok(());
        }
    }
}

struct Pipe {
    receiver: Receiver<Frame>,
    held: Option<Frame>,
    input: usize,
    quit: bool,
    /// When the last audio was handed out, or when the utterance ended.
    mark: Instant,
}

impl Pipe {
    fn next_frame(&mut self) -> Frame {
        self.held
            .take()
            .unwrap_or_else(|| self.receiver.recv().unwrap_or(Frame::Quit))
    }

    fn input_ms(&self) -> f64 {
        self.input as f64 * 1000.0 / f64::from(protocol::SAMPLE_RATE)
    }
}

impl Utterance for Pipe {
    fn audio(&mut self) -> Option<Vec<f32>> {
        let mut pcm = match self.next_frame() {
            Frame::Audio(pcm) => pcm,
            Frame::End => {
                self.mark = Instant::now();
                return None;
            }
            Frame::Quit => {
                self.quit = true;
                self.mark = Instant::now();
                return None;
            }
        };
        // An engine that fell behind gets everything that waits, in one piece.
        while let Ok(frame) = self.receiver.try_recv() {
            match frame {
                Frame::Audio(more) => pcm.extend_from_slice(&more),
                other => {
                    self.held = Some(other);
                    break;
                }
            }
        }
        self.input += pcm.len();
        self.mark = Instant::now();
        Some(pcm)
    }

    fn text(&mut self, text: &str) {
        protocol::emit(&Event::Partial {
            text: text.trim().to_owned(),
            input_ms: self.input_ms(),
            compute_ms: ms(self.mark.elapsed()),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Gives its answers in turn, and keeps the length of each audio in ms.
    struct FakeModel {
        answers: Vec<String>,
        heard: Vec<usize>,
    }

    impl Offline for FakeModel {
        fn transcribe(&mut self, pcm: &[f32]) -> Result<String> {
            self.heard.push(pcm.len() * 1000 / SAMPLE_RATE as usize);
            Ok(self.answers.remove(0))
        }
    }

    struct Audio(Vec<Vec<f32>>);

    impl Utterance for Audio {
        fn audio(&mut self) -> Option<Vec<f32>> {
            (!self.0.is_empty()).then(|| self.0.remove(0))
        }

        fn text(&mut self, _: &str) {}
    }

    /// The final text and the audio heard, for segments of `speech_ms`, each before 400 ms of quiet.
    fn run(passage_ms: usize, speech_ms: &[usize], answers: &[&str]) -> (String, Vec<usize>) {
        let samples = |ms: usize| ms * SAMPLE_RATE as usize / 1000;
        let audio = speech_ms
            .iter()
            .flat_map(|&ms| [vec![0.5; samples(ms)], vec![0.0; samples(400)]])
            .collect();
        let answers = answers.iter().map(|&answer| answer.to_owned()).collect();
        let mut engine = Segmented {
            inner: FakeModel { answers, heard: Vec::new() },
            speech: Box::new(Level::default()),
            gate: None,
            step: usize::MAX,
            pause: samples(400),
            min_segment: samples(1000),
            passage: samples(passage_ms),
        };
        let text = engine.run(&mut Audio(audio)).unwrap();
        (text, engine.inner.heard)
    }

    #[test]
    fn a_passage_is_transcribed_again_until_it_is_too_long() {
        let (text, heard) = run(5000, &[2000, 2000, 2000], &["One.", "One two.", "Three."]);
        assert_eq!(text, "One two. Three.");
        assert_eq!(heard, [2400, 4800, 2400]);
    }

    #[test]
    fn without_a_passage_each_segment_is_transcribed_alone() {
        let (text, heard) = run(0, &[2000, 2000], &["One.", "Two."]);
        assert_eq!(text, "One. Two.");
        assert_eq!(heard, [2400, 2400]);
    }

    #[test]
    fn an_empty_text_does_not_replace_the_passage() {
        let (text, heard) = run(25_000, &[2000, 2000], &["One.", "", "Two."]);
        assert_eq!(text, "One. Two.");
        assert_eq!(heard, [2400, 4800, 2400]);
    }

    #[test]
    fn a_text_that_lost_most_words_does_not_replace_the_passage() {
        let (text, _) = run(25_000, &[2000, 2000], &["One two three.", "One.", "Four."]);
        assert_eq!(text, "One two three. Four.");
    }

    #[test]
    fn a_segment_without_a_text_gets_one_from_the_next_pass() {
        let whole = "One two three four five six seven eight nine ten eleven twelve.";
        let (text, _) = run(25_000, &[7000, 1000], &["", whole]);
        assert_eq!(text, whole);
    }

    #[test]
    fn a_word_repeated_without_end_does_not_replace_the_passage() {
        let looped = format!("One {}", "diff.".repeat(80));
        let (text, heard) = run(25_000, &[19_000, 2000], &["One.", &looped, "Two."]);
        assert_eq!(text, "One. Two.");
        assert_eq!(heard, [19_400, 21_800, 2400]);
    }
}
