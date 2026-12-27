//! Adds to a recording the pauses of a speaker who thinks while talking.

use bench_core::protocol::SAMPLE_RATE;

/// 10 ms: a pause starts at the quietest frame near a word's end.
const FRAME: usize = SAMPLE_RATE as usize / 100;
/// The length of the room noise that a pause repeats: 150 ms.
const NOISE_FRAMES: usize = 15;
/// How far from a word's end its pause may start: the aligner gives times in steps of 80 ms.
const REACH_FRAMES: usize = 8;

/// Adds a pause of 0.5 to 1.2 s after every 2 to 4 words, filled with the recording's own room
/// noise, and moves the word ends with the audio. The same `seed` gives the same pauses.
pub fn add_pauses(pcm: &[f32], word_ends_ms: &mut [f64], seed: u64) -> Vec<f32> {
    let levels: Vec<f32> = pcm
        .as_chunks::<FRAME>()
        .0
        .iter()
        .map(|frame| frame.iter().map(|sample| sample * sample).sum())
        .collect();
    let noise = room_noise(pcm, &levels);
    if noise.is_empty() {
        return pcm.to_vec();
    }
    let mut random = Random(seed);
    let mut out = Vec::with_capacity(pcm.len() * 2);
    let mut copied = 0;
    let mut added = 0;
    let mut next = random.between(2, 4) - 1;
    for index in 0..word_ends_ms.len() {
        let end = (word_ends_ms[index] * f64::from(SAMPLE_RATE) / 1000.0) as usize;
        word_ends_ms[index] += to_ms(added);
        if index != next || index + 1 == word_ends_ms.len() {
            continue;
        }
        next += random.between(2, 4);
        let first = (end / FRAME).saturating_sub(REACH_FRAMES).max(copied / FRAME + 1);
        let last = (end / FRAME + REACH_FRAMES + 1).min(levels.len());
        let Some(cut) = (first..last).min_by(|&a, &b| levels[a].total_cmp(&levels[b])) else {
            continue;
        };
        out.extend_from_slice(&pcm[copied..cut * FRAME]);
        copied = cut * FRAME;
        let pause = random.between(500, 1200) * SAMPLE_RATE as usize / 1000;
        out.extend(noise.iter().cycle().take(pause));
        added += pause;
    }
    out.extend_from_slice(&pcm[copied..]);
    out
}

/// The recording's quietest 150 ms, then the same backwards, so that it repeats without clicks.
fn room_noise(pcm: &[f32], levels: &[f32]) -> Vec<f32> {
    let quietest = levels
        .windows(NOISE_FRAMES)
        .map(|window| window.iter().sum::<f32>())
        .enumerate()
        .min_by(|a, b| a.1.total_cmp(&b.1));
    let Some((frame, _)) = quietest else {
        return Vec::new();
    };
    let noise = &pcm[frame * FRAME..(frame + NOISE_FRAMES) * FRAME];
    noise.iter().chain(noise.iter().rev()).copied().collect()
}

pub fn to_ms(samples: usize) -> f64 {
    samples as f64 * 1000.0 / f64::from(SAMPLE_RATE)
}

/// SplitMix64, so that the bench needs no random number crate.
struct Random(u64);

impl Random {
    fn between(&mut self, least: usize, most: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^= z >> 31;
        least + (z % (most - least + 1) as u64) as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ten words of 300 ms, 100 ms of quiet after each.
    fn ten_words() -> (Vec<f32>, Vec<f64>) {
        let mut pcm = Vec::new();
        let mut ends = Vec::new();
        for _ in 0..10 {
            pcm.extend(std::iter::repeat_n(0.5, FRAME * 30));
            ends.push(to_ms(pcm.len()));
            pcm.extend(std::iter::repeat_n(0.001, FRAME * 10));
        }
        pcm.extend(std::iter::repeat_n(0.001, FRAME * 20));
        (pcm, ends)
    }

    #[test]
    fn pauses_split_no_word_and_move_the_word_ends() {
        let (pcm, mut ends) = ten_words();
        let before = ends.clone();

        let paused = add_pauses(&pcm, &mut ends, 1);

        let loud = |pcm: &[f32]| pcm.iter().filter(|&&sample| sample == 0.5).count();
        assert_eq!(loud(&paused), loud(&pcm));
        let added = to_ms(paused.len() - pcm.len());
        assert!((1000.0..=6000.0).contains(&added), "{added} ms");
        assert_eq!(ends[0], before[0]);
        assert_eq!(ends[9] - before[9], added);
        for end in ends {
            let at = (end * f64::from(SAMPLE_RATE) / 1000.0) as usize;
            assert_eq!((paused[at - 1], paused[at]), (0.5, 0.001));
        }
    }

    #[test]
    fn a_seed_gives_the_same_pauses_each_time() {
        let (pcm, ends) = ten_words();
        let with = |seed| add_pauses(&pcm, &mut ends.clone(), seed);

        assert_eq!(with(3), with(3));
        assert_ne!(with(3), with(4));
    }
}
