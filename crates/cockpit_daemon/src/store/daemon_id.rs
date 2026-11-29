use std::collections::hash_map::RandomState;
use std::io;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use cockpit_protocol::DaemonId;

use crate::store::atomic_file;

/// How many hexadecimal digits an id has: 128 bits.
const ID_DIGITS: usize = 32;

/// The id saved at `path`. A missing, unreadable or malformed file gets a new id, saved in its
/// place. When the save fails, the id lasts until the daemon stops.
pub(crate) fn load_or_make_daemon_id(path: &Path) -> DaemonId {
    match std::fs::read(path) {
        Ok(bytes) => match std::str::from_utf8(&bytes).ok().and_then(parse) {
            Some(id) => return id,
            None => {
                tracing::warn!(path = %path.display(), "the daemon's id is malformed: making a new one")
            }
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => {
            tracing::warn!(%error, path = %path.display(), "cannot read the daemon's id: making a new one");
        }
    }
    let id = random_id();
    let line = format!("{}\n", id.as_str());
    if let Err(error) = atomic_file::write_atomic(path, line.as_bytes()) {
        tracing::warn!(%error, path = %path.display(), "cannot save the daemon's id: the next start makes another");
    }
    id
}

fn parse(text: &str) -> Option<DaemonId> {
    let id = text.trim_end();
    let digits = id
        .bytes()
        .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
    (id.len() == ID_DIGITS && digits).then(|| DaemonId::new(id.to_owned()))
}

fn random_id() -> DaemonId {
    DaemonId::new(format!("{:016x}{:016x}", random_half(0), random_half(1)))
}

/// 64 random bits. Each `RandomState` has keys of its own, which the standard library seeds from
/// the system's randomness.
fn random_half(salt: u8) -> u64 {
    use std::hash::{BuildHasher, Hasher};

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u128(now);
    hasher.write_u32(std::process::id());
    hasher.write_u8(salt);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::StateDir;

    fn id_of(state_dir: &Path) -> DaemonId {
        let state = StateDir::create(state_dir).unwrap();
        load_or_make_daemon_id(&state.daemon_id_file())
    }

    #[test]
    fn a_state_folder_keeps_its_id_and_another_folder_has_its_own() {
        let temp = tempfile::tempdir().unwrap();

        let first = id_of(&temp.path().join("server"));
        let again = id_of(&temp.path().join("server"));
        let other = id_of(&temp.path().join("laptop"));

        assert_eq!(first, again);
        assert_ne!(first, other);
        assert_eq!(parse(first.as_str()), Some(first.clone()), "{first:?}");
    }

    #[test]
    fn a_malformed_id_is_replaced_by_a_new_one_that_stays() {
        let temp = tempfile::tempdir().unwrap();
        let state = StateDir::create(temp.path()).unwrap();
        let path = state.daemon_id_file();
        std::fs::write(&path, "0F1E2D3C4B5A69788796A5B4C3D2E1F0\n").unwrap();

        let made = load_or_make_daemon_id(&path);
        let kept = load_or_make_daemon_id(&path);

        assert_ne!(made.as_str(), "0f1e2d3c4b5a69788796a5b4c3d2e1f0");
        assert_eq!(parse(made.as_str()), Some(made.clone()), "{made:?}");
        assert_eq!(kept, made);
    }

    #[test]
    fn only_32_lowercase_hexadecimal_digits_make_an_id() {
        assert_eq!(
            parse("0f1e2d3c4b5a69788796a5b4c3d2e1f0\n"),
            Some(DaemonId::new("0f1e2d3c4b5a69788796a5b4c3d2e1f0".to_owned()))
        );
        assert_eq!(parse("0f1e2d3c4b5a69788796a5b4c3d2e1f"), None);
        assert_eq!(parse("0f1e2d3c4b5a69788796a5b4c3d2e1f00"), None);
        assert_eq!(parse("0f1e2d3c4b5a69788796a5b4c3d2e1g0"), None);
        assert_eq!(parse(" 0f1e2d3c4b5a69788796a5b4c3d2e1f0"), None);
        assert_eq!(parse(""), None);
    }
}
