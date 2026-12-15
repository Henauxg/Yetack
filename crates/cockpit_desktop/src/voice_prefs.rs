//! Dictation's settings, which the desktop's preferences keep.

use serde::de::IgnoredAny;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use strum::{EnumString, IntoStaticStr, VariantArray};

/// Dictation's settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VoicePrefs {
    /// Off hides the mic button and frees the talk key.
    pub enabled: bool,
    pub after: AfterDictation,
    pub live: LiveTextRefresh,
    /// The language picks the speech model.
    pub language: DictationLanguage,
    pub processor: SpeechProcessor,
    /// The speech model loads when the app starts, and stays loaded, so that a dictation starts
    /// at once. Off, it loads at the first dictation and unloads after a while without one.
    pub keep_ready: bool,
    /// The microphone, by the name the system gives it. `None` records from the system default.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_name"
    )]
    pub microphone: Option<String>,
}

impl Default for VoicePrefs {
    fn default() -> Self {
        Self {
            enabled: true,
            after: AfterDictation::default(),
            live: LiveTextRefresh::default(),
            language: DictationLanguage::default(),
            processor: SpeechProcessor::default(),
            keep_ready: false,
            microphone: None,
        }
    }
}

/// A name, or `None` for a value of another kind, from another version of the app, so that the
/// rest of the file still reads.
fn lenient_name<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Read {
        Name(String),
        Other(IgnoredAny),
    }
    Ok(match Read::deserialize(deserializer)? {
        Read::Name(name) => Some(name),
        Read::Other(_) => None,
    })
}

/// What happens to the text once dictation stops.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, EnumString, IntoStaticStr, VariantArray,
)]
#[strum(serialize_all = "snake_case")]
pub enum AfterDictation {
    /// It goes in the message at the cursor, and waits there to be sent.
    #[default]
    Insert,
    /// It goes at the end of the message, and the message is sent.
    InsertAndSend,
}

impl Serialize for AfterDictation {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.into())
    }
}

/// A word this version does not know, from another version of the app, reads as the default.
impl<'de> Deserialize<'de> for AfterDictation {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let word = String::deserialize(deserializer)?;
        Ok(word.parse().unwrap_or_default())
    }
}

/// The language the user dictates in, which picks the speech model.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, EnumString, IntoStaticStr, VariantArray,
)]
#[strum(serialize_all = "snake_case")]
pub enum DictationLanguage {
    /// Parakeet unified EN, which knows only English and so never switches to another language.
    #[default]
    English,
    /// Parakeet Ultra, which picks the language of each segment among 25.
    Multilingual,
}

impl Serialize for DictationLanguage {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.into())
    }
}

/// A word this version does not know, from another version of the app, reads as the default.
impl<'de> Deserialize<'de> for DictationLanguage {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let word = String::deserialize(deserializer)?;
        Ok(word.parse().unwrap_or_default())
    }
}

/// What the speech model runs on.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, EnumString, IntoStaticStr, VariantArray,
)]
#[strum(serialize_all = "snake_case")]
pub enum SpeechProcessor {
    /// A dedicated GPU when this computer has one, and the CPU otherwise.
    #[default]
    Gpu,
    Cpu,
}

impl Serialize for SpeechProcessor {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.into())
    }
}

/// A word this version does not know, from another version of the app, reads as the default.
impl<'de> Deserialize<'de> for SpeechProcessor {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let word = String::deserialize(deserializer)?;
        Ok(word.parse().unwrap_or_default())
    }
}

/// How often the text under the user's voice comes up to date while they talk.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, EnumString, IntoStaticStr, VariantArray,
)]
#[strum(serialize_all = "snake_case")]
pub enum LiveTextRefresh {
    /// As often as the computer allows.
    #[default]
    Auto,
    EverySecond,
    /// Only at each pause.
    Off,
}

impl Serialize for LiveTextRefresh {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.into())
    }
}

/// A word this version does not know, from another version of the app, reads as the default.
impl<'de> Deserialize<'de> for LiveTextRefresh {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let word = String::deserialize(deserializer)?;
        Ok(word.parse().unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop_state::DesktopPrefs;

    #[test]
    fn the_dictation_words_are_pinned_and_an_unknown_one_reads_as_the_default() {
        let afters: Vec<&str> = AfterDictation::VARIANTS
            .iter()
            .map(|&after| after.into())
            .collect();
        let lives: Vec<&str> = LiveTextRefresh::VARIANTS
            .iter()
            .map(|&live| live.into())
            .collect();
        let languages: Vec<&str> = DictationLanguage::VARIANTS
            .iter()
            .map(|&language| language.into())
            .collect();
        let processors: Vec<&str> = SpeechProcessor::VARIANTS
            .iter()
            .map(|&processor| processor.into())
            .collect();
        let unknown: DesktopPrefs = serde_json::from_str(
            r#"{"voice": {"after": "copy", "live": "always", "language": "klingon", "processor": "npu"}}"#,
        )
        .unwrap();

        assert_eq!(afters, ["insert", "insert_and_send"]);
        assert_eq!(lives, ["auto", "every_second", "off"]);
        assert_eq!(languages, ["english", "multilingual"]);
        assert_eq!(processors, ["gpu", "cpu"]);
        assert_eq!(unknown.voice.after, AfterDictation::Insert);
        assert_eq!(unknown.voice.live, LiveTextRefresh::Auto);
        assert_eq!(unknown.voice.language, DictationLanguage::English);
        assert_eq!(unknown.voice.processor, SpeechProcessor::Gpu);
    }

    #[test]
    fn a_microphone_of_another_kind_reads_as_the_system_default() {
        let odd: DesktopPrefs = serde_json::from_str(
            r#"{"voice": {"microphone": {"id": 3}, "after": "insert_and_send"}}"#,
        )
        .unwrap();
        let none: DesktopPrefs =
            serde_json::from_str(r#"{"voice": {"microphone": null}}"#).unwrap();
        let unset = serde_json::to_value(VoicePrefs::default()).unwrap();

        assert_eq!(odd.voice.microphone, None);
        assert_eq!(odd.voice.after, AfterDictation::InsertAndSend);
        assert_eq!(none.voice.microphone, None);
        assert_eq!(unset.get("microphone"), None);
    }
}
