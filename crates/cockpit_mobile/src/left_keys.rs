//! The entries of a list that left it, which stay drawn in their places while they leave.

/// How many keys that left a list stay in it, each to leave in its place.
const LEFT_KEPT: usize = 8;

/// The keys of a list to draw: `now`, with those `drawn` before that left, in their places. Each is
/// drawn by a component that plays its exit.
pub fn keep_left<K: Clone + PartialEq>(drawn: &[K], now: &[K]) -> Vec<K> {
    let left = drawn.iter().filter(|key| !now.contains(key)).count();
    let mut forgotten = left.saturating_sub(LEFT_KEPT);
    let mut keys = now.to_vec();
    let mut at = 0;
    for key in drawn {
        if !now.contains(key) {
            if forgotten > 0 {
                forgotten -= 1;
                continue;
            }
            keys.insert(at.min(keys.len()), key.clone());
        }
        at += 1;
    }
    keys
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_that_left_a_list_stays_in_its_place() {
        assert_eq!(keep_left(&[1, 2, 3], &[1, 3]), [1, 2, 3]);
        assert_eq!(keep_left(&[1, 2], &[3]), [1, 2, 3]);
    }

    #[test]
    fn only_the_last_keys_that_left_a_list_stay() {
        let drawn: Vec<u32> = (1..=20).collect();

        assert_eq!(keep_left(&drawn, &[]), (13..=20).collect::<Vec<u32>>());
        assert_eq!(keep_left(&drawn, &[20]), (12..=20).collect::<Vec<u32>>());
    }
}
