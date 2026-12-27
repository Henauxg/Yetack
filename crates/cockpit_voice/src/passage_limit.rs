use std::time::Duration;

use crate::catalog::SpeechModel;
use crate::samples;

/// How much audio a model transcribes again with each new segment. A model guesses the few words
/// between two hesitations when it hears them alone. The limits come from the bench
/// (docs/voice/investigation.md, "Speech with hesitations").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PassageLimit {
    /// On a GPU, where every pass is fast.
    Fixed(usize),
    /// On the CPU: [`ON_CPU`] while a pass over it takes at most [`LONGEST_PASS`], else nothing.
    IfFast {
        /// How long a pass over [`ON_CPU`] takes, estimated from the last passes.
        full_pass: Option<Duration>,
    },
}

/// Whisper computes windows of 30 s, and this stays within one.
const WHISPER: usize = samples(25_000);
const PARAKEET: usize = samples(15_000);
const ON_CPU: usize = samples(10_000);
/// The final text waits for a pass, so a longer one would delay it too much.
const LONGEST_PASS: Duration = Duration::from_secs(1);
/// A pass also has a fixed cost, so a shorter one counts as this long.
const SHORTEST: usize = samples(2000);

impl PassageLimit {
    pub(crate) fn on_gpu(model: SpeechModel) -> Self {
        Self::Fixed(match model {
            SpeechModel::WhisperTurbo => WHISPER,
            SpeechModel::UnifiedEn | SpeechModel::Ultra => PARAKEET,
        })
    }

    pub(crate) fn on_cpu() -> Self {
        Self::IfFast { full_pass: None }
    }

    /// The most audio to transcribe again, in samples.
    pub(crate) fn limit(self) -> usize {
        match self {
            Self::Fixed(limit) => limit,
            Self::IfFast { full_pass } if full_pass.is_some_and(|pass| pass <= LONGEST_PASS) => {
                ON_CPU
            }
            Self::IfFast { .. } => 0,
        }
    }

    /// Takes the time of a pass over `audio` samples. It counts for half of the estimate, so one
    /// slow pass on a busy computer weighs less with each pass after it.
    pub(crate) fn timed(&mut self, audio: usize, took: Duration) {
        let Self::IfFast { full_pass } = self else {
            return;
        };
        let estimate = took.mul_f64(ON_CPU as f64 / audio.max(SHORTEST) as f64);
        *full_pass = Some(full_pass.map_or(estimate, |before| (before + estimate) / 2));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(passes: &[(u32, u64)]) -> usize {
        let mut limit = PassageLimit::on_cpu();
        for &(audio_ms, took_ms) in passes {
            limit.timed(samples(audio_ms), Duration::from_millis(took_ms));
        }
        limit.limit()
    }

    #[test]
    fn a_fast_cpu_transcribes_ten_seconds_again_and_a_slow_one_nothing() {
        // The bench's times on four performance cores, then on four efficiency cores.
        assert_eq!(after(&[(2000, 160)]), samples(10_000));
        assert_eq!(after(&[(5000, 320)]), samples(10_000));
        assert_eq!(after(&[(2000, 540)]), 0);
        assert_eq!(after(&[(5000, 1530)]), 0);
    }

    #[test]
    fn a_short_pass_does_not_make_a_fast_cpu_look_slow() {
        assert_eq!(after(&[(500, 80)]), samples(10_000));
    }

    #[test]
    fn a_cpu_not_timed_yet_transcribes_nothing_again() {
        assert_eq!(after(&[]), 0);
    }

    #[test]
    fn a_cpu_that_gets_busy_stops_and_starts_again_once_free() {
        let busy = [(5000, 320), (5000, 1500)];
        assert_eq!(after(&busy), 0);
        assert_eq!(
            after(&[busy[0], busy[1], (5000, 320), (5000, 320)]),
            samples(10_000)
        );
    }

    #[test]
    fn a_gpu_keeps_its_limit_whatever_a_pass_takes() {
        let mut whisper = PassageLimit::on_gpu(SpeechModel::WhisperTurbo);
        whisper.timed(samples(1000), Duration::from_secs(3));

        assert_eq!(whisper.limit(), samples(25_000));
        assert_eq!(
            PassageLimit::on_gpu(SpeechModel::Ultra).limit(),
            samples(15_000)
        );
    }
}
