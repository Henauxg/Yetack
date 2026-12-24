use std::path::PathBuf;

use cockpit_protocol::{MAX_FIRST_PROMPT_CHARS, PastSession, ProfileId, SessionId, Timestamp};

use crate::sessions;

/// The most sessions the daemon keeps of a program's list.
pub(super) const MAX_LISTED: usize = 2_000;

/// A session a program keeps, as far as the program tells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct KeptSession {
    pub(super) id: SessionId,
    pub(super) folder: PathBuf,
    pub(super) title: Option<String>,
    pub(super) first_prompt: Option<String>,
    pub(super) last_activity: Option<Timestamp>,
}

impl KeptSession {
    fn into_past(self, profile: ProfileId) -> PastSession {
        let one_line =
            |text: String| Some(sessions::one_line(&text)).filter(|text| !text.is_empty());
        let first_prompt = self.first_prompt.and_then(one_line);
        let title = self.title.and_then(one_line);
        PastSession {
            id: self.id,
            title: title.as_ref().or(first_prompt.as_ref()).map_or_else(
                || cockpit_protocol::default_title(None, &self.folder),
                |title| sessions::shorten(title),
            ),
            folder: self.folder,
            last_activity: self.last_activity.unwrap_or(Timestamp::from_unix_millis(0)),
            turns: 0,
            first_prompt: first_prompt.map(|prompt| sessions::cut(&prompt, MAX_FIRST_PROMPT_CHARS)),
            profile,
        }
    }
}

/// The sessions of one program's list as the clients know them, newest first. The folder of one may
/// be none of this machine's.
pub(super) fn past_sessions(
    listed: impl IntoIterator<Item = KeptSession>,
    profile: ProfileId,
) -> Vec<PastSession> {
    let mut sessions: Vec<PastSession> = listed
        .into_iter()
        .map(|session| session.into_past(profile))
        .collect();
    sessions.sort_by(|left, right| {
        (right.last_activity, &right.id).cmp(&(left.last_activity, &left.id))
    });
    sessions
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept(id: &str, last_activity: Option<u64>) -> KeptSession {
        KeptSession {
            id: SessionId::new(id.to_owned()),
            folder: PathBuf::from(if cfg!(windows) {
                r"C:\srv\shop"
            } else {
                "/srv/shop"
            }),
            title: None,
            first_prompt: None,
            last_activity: last_activity.map(Timestamp::from_unix_millis),
        }
    }

    fn past(session: KeptSession) -> PastSession {
        session.into_past(ProfileId::new(1))
    }

    #[test]
    fn a_session_shows_its_name_else_its_first_prompt_else_its_folder() {
        let bare = past(kept("s1", None));
        let prompted = past(KeptSession {
            title: Some("  ".to_owned()),
            first_prompt: Some(" Fix\nthe cart ".to_owned()),
            ..kept("s1", Some(1_000))
        });
        let named = past(KeptSession {
            title: Some("The\ncart".to_owned()),
            first_prompt: Some("x".repeat(MAX_FIRST_PROMPT_CHARS + 1)),
            ..kept("s1", None)
        });

        assert_eq!((bare.title.as_str(), bare.first_prompt), ("shop", None));
        assert_eq!(bare.last_activity.unix_millis(), 0);
        assert_eq!(prompted.title, "Fix the cart");
        assert_eq!(prompted.first_prompt.as_deref(), Some("Fix the cart"));
        assert_eq!(prompted.last_activity.unix_millis(), 1_000);
        assert_eq!(named.title, "The cart");
        let first_prompt = named.first_prompt.unwrap();
        assert_eq!(first_prompt.chars().count(), MAX_FIRST_PROMPT_CHARS);
    }

    #[test]
    fn the_newest_session_comes_first() {
        let listed = [
            kept("old", Some(1_000)),
            kept("new", Some(3_000)),
            kept("never", None),
        ];

        let sessions = past_sessions(listed, ProfileId::new(1));

        let ids: Vec<&str> = sessions.iter().map(|session| session.id.as_str()).collect();
        assert_eq!(ids, ["new", "old", "never"]);
    }
}
