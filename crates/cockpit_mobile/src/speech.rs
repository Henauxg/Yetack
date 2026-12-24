//! What the app and the phone's speech recognizer say to each other, through `ui/dictation.js`
//! and `android/Speech.kt`, and which recognizer a dictation takes.

use serde::{Deserialize, Serialize};

/// Which of the phone's recognizers listens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Engine {
    /// The one that keeps the voice on the phone.
    OnDevice,
    /// The phone's speech service, which may send the voice to its maker's servers.
    Service,
}

/// What the page's script does. Field names are serde's names for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToSpeech {
    /// Closes the keyboard, says what the field `id` names holds around its caret, then what the
    /// phone recognizes.
    Begin {
        session: u32,
        id: String,
        service: bool,
    },
    /// Says what the phone recognizes. `service`: the speech service may be asked for its
    /// languages.
    Support { service: bool },
    Listen {
        session: u32,
        engine: Engine,
        language: String,
    },
    /// Ends the listening. The last words still come.
    Stop,
    /// Ends it at once.
    Cancel,
    /// Has Android download the language.
    Download { language: String },
    /// Opens Android's page on the app, which holds its permissions.
    Settings,
}

/// What the page's script says.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FromSpeech {
    /// Whether the phone has a recognizer at all.
    Available {
        recognizes: bool,
    },
    /// The field's text on each side of its caret. `None` for a field that is gone.
    Opened {
        session: u32,
        text: Option<(String, String)>,
    },
    Support(Support),
    /// The microphone listens.
    Ready {
        session: u32,
    },
    /// The words since the last `Settled`, which may still change.
    Words {
        session: u32,
        text: String,
    },
    /// Those words, as they stay.
    Settled {
        session: u32,
        text: String,
    },
    /// The listening ended, by itself or after `Stop`.
    Ended {
        session: u32,
    },
    Failed {
        session: u32,
        problem: SpeechProblem,
    },
    /// The language is on the phone.
    Downloaded {
        language: String,
    },
    DownloadFailed {
        language: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpeechProblem {
    /// The app may not use the microphone.
    Refused,
    /// The speech service needs a network, or its server failed.
    Network,
    /// Another app holds the recognizer.
    Busy,
    /// The microphone gives no sound.
    Audio,
    Language,
    Other,
}

/// A language the phone names, with its English names.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct SpeechLanguage {
    /// `fr-FR`.
    pub tag: String,
    /// `French`.
    pub name: String,
    /// `France`, or empty.
    pub region: String,
}

/// What the phone recognizes.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct Support {
    /// The language of the phone's own menus.
    pub phone_language: SpeechLanguage,
    /// The phone recognizes speech by itself.
    pub on_device: bool,
    /// It has a speech service.
    pub service: bool,
    /// The lists below hold the languages it recognizes by itself. Before Android 13, or when its
    /// recognizer does not say, they are empty and this is false.
    pub is_listed: bool,
    pub installed: Vec<SpeechLanguage>,
    /// On their way to the phone.
    pub pending: Vec<SpeechLanguage>,
    /// What it can download.
    pub downloadable: Vec<SpeechLanguage>,
    /// What the speech service recognizes, when it was asked.
    pub online: Vec<SpeechLanguage>,
}

/// What a dictation does with what the phone recognizes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    Listen {
        engine: Engine,
        language: String,
    },
    Download(SpeechLanguage),
    /// The language is on its way to the phone.
    Wait(SpeechLanguage),
    /// Only the speech service recognizes it, and the user has not agreed to it.
    AskForService {
        lacks: Lacks,
    },
    Unavailable {
        lacks: Lacks,
    },
}

/// What the phone does not recognize by itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lacks {
    Speech,
    /// Its name, or its tag when the phone gives no name.
    Language(String),
}

/// The language's own part of a tag. Android's recognizers call Mandarin `cmn`, and its menus `zh`.
fn primary(tag: &str) -> String {
    let primary = tag.split('-').next().unwrap_or_default();
    match primary.to_ascii_lowercase().as_str() {
        "zh" => "cmn".to_owned(),
        primary => primary.to_owned(),
    }
}

fn region(tag: &str) -> Option<&str> {
    tag.split('-').skip(1).last()
}

/// The language `tag` names, else the one closest to it: of the same region, then of any.
fn closest<'a>(languages: &'a [SpeechLanguage], tag: &str) -> Option<&'a SpeechLanguage> {
    let same_language = || {
        languages
            .iter()
            .filter(|language| primary(&language.tag) == primary(tag))
    };
    languages
        .iter()
        .find(|language| language.tag.eq_ignore_ascii_case(tag))
        .or_else(|| same_language().find(|language| region(&language.tag) == region(tag)))
        .or_else(|| same_language().next())
}

impl Support {
    /// How to recognize `chosen`, or the phone's language.
    pub fn plan(&self, chosen: Option<&str>, service_allowed: bool) -> Plan {
        let wanted = chosen.unwrap_or(&self.phone_language.tag);
        let lacks = if self.on_device {
            if !self.is_listed {
                return Plan::Listen {
                    engine: Engine::OnDevice,
                    language: wanted.to_owned(),
                };
            }
            // A language picked from the menu is not replaced by another region's.
            let exact = |languages: &[SpeechLanguage]| {
                let picked = chosen?;
                languages
                    .iter()
                    .find(|language| language.tag == picked)
                    .cloned()
            };
            if let Some(language) = exact(&self.pending) {
                return Plan::Wait(language);
            }
            if let Some(language) = exact(&self.downloadable) {
                return Plan::Download(language);
            }
            if let Some(language) = closest(&self.installed, wanted) {
                return Plan::Listen {
                    engine: Engine::OnDevice,
                    language: language.tag.clone(),
                };
            }
            if let Some(language) = closest(&self.pending, wanted) {
                return Plan::Wait(language.clone());
            }
            if let Some(language) = closest(&self.downloadable, wanted) {
                return Plan::Download(language.clone());
            }
            Lacks::Language(self.name_of(wanted))
        } else {
            Lacks::Speech
        };
        match (self.service, service_allowed) {
            (true, true) => Plan::Listen {
                engine: Engine::Service,
                language: wanted.to_owned(),
            },
            (true, false) => Plan::AskForService { lacks },
            (false, _) => Plan::Unavailable { lacks },
        }
    }

    /// The English name of the language `tag` names, else the tag.
    pub fn name_of(&self, tag: &str) -> String {
        let known = [&self.phone_language]
            .into_iter()
            .chain(&self.installed)
            .chain(&self.pending)
            .chain(&self.downloadable)
            .chain(&self.online)
            .find(|language| language.tag == tag && !language.name.is_empty());
        known.map_or_else(|| tag.to_owned(), |language| language.name.clone())
    }

    /// The languages to choose from, by name.
    pub fn choices(&self) -> Vec<LanguageChoice> {
        let lists = [
            (&self.installed, Presence::Here),
            (&self.pending, Presence::Downloading),
            (&self.downloadable, Presence::Downloadable),
            (&self.online, Presence::Here),
        ];
        let mut listed: Vec<(&SpeechLanguage, Presence)> = Vec::new();
        for (languages, presence) in lists {
            for language in languages {
                if !listed.iter().any(|(known, _)| known.tag == language.tag) {
                    listed.push((language, presence));
                }
            }
        }
        let is_shared = |name: &str| {
            let same = listed.iter().filter(|(language, _)| language.name == name);
            same.count() > 1
        };
        let mut choices: Vec<LanguageChoice> = listed
            .iter()
            .map(|(language, presence)| LanguageChoice {
                tag: language.tag.clone(),
                name: match (language.name.as_str(), language.region.as_str()) {
                    ("", _) => language.tag.clone(),
                    (name, region) if !region.is_empty() && is_shared(name) => {
                        format!("{name} ({region})")
                    }
                    (name, _) => name.to_owned(),
                },
                presence: *presence,
            })
            .collect();
        choices.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.tag.cmp(&b.tag)));
        choices
    }
}

/// Whether the phone holds a language.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presence {
    Here,
    Downloading,
    Downloadable,
}

/// A language's row in the menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanguageChoice {
    pub tag: String,
    /// `French`, or `French (Canada)` beside another French.
    pub name: String,
    pub presence: Presence,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn language(tag: &str, name: &str, region: &str) -> SpeechLanguage {
        SpeechLanguage {
            tag: tag.to_owned(),
            name: name.to_owned(),
            region: region.to_owned(),
        }
    }

    fn english() -> SpeechLanguage {
        language("en-US", "English", "United States")
    }

    fn french() -> SpeechLanguage {
        language("fr-FR", "French", "France")
    }

    /// A phone in Belgian French that recognizes English by itself, and can download French.
    fn phone() -> Support {
        Support {
            phone_language: language("fr-BE", "French", "Belgium"),
            on_device: true,
            service: true,
            is_listed: true,
            installed: vec![english()],
            downloadable: vec![french()],
            ..Support::default()
        }
    }

    fn listens(engine: Engine, language: &str) -> Plan {
        Plan::Listen {
            engine,
            language: language.to_owned(),
        }
    }

    #[test]
    fn the_phone_recognizes_an_installed_language_by_itself() {
        let on_device = |tag| listens(Engine::OnDevice, tag);

        assert_eq!(phone().plan(Some("en-US"), false), on_device("en-US"));
        assert_eq!(phone().plan(Some("en-GB"), true), on_device("en-US"));
        let with_french = Support {
            installed: vec![english(), french()],
            ..phone()
        };
        assert_eq!(with_french.plan(None, true), on_device("fr-FR"));
    }

    #[test]
    fn a_language_the_phone_can_hold_is_downloaded_and_never_sent() {
        assert_eq!(phone().plan(None, true), Plan::Download(french()));
        let on_its_way = Support {
            pending: vec![french()],
            ..phone()
        };
        assert_eq!(on_its_way.plan(None, true), Plan::Wait(french()));
    }

    #[test]
    fn a_region_picked_from_the_menu_is_not_replaced_by_an_installed_one() {
        let british = language("en-GB", "English", "United Kingdom");
        let support = Support {
            downloadable: vec![british.clone()],
            ..phone()
        };

        assert_eq!(support.plan(Some("en-GB"), false), Plan::Download(british));
    }

    #[test]
    fn the_service_listens_only_once_the_user_agreed() {
        let old = Support {
            on_device: false,
            is_listed: false,
            ..phone()
        };
        let ask = Plan::AskForService {
            lacks: Lacks::Speech,
        };

        assert_eq!(old.plan(None, false), ask);
        assert_eq!(old.plan(None, true), listens(Engine::Service, "fr-BE"));
        assert_eq!(
            phone().plan(Some("br-FR"), false),
            Plan::AskForService {
                lacks: Lacks::Language("br-FR".to_owned())
            }
        );
    }

    #[test]
    fn a_phone_with_nothing_for_a_language_says_so() {
        let alone = Support {
            service: false,
            installed: vec![english()],
            downloadable: Vec::new(),
            ..phone()
        };

        assert_eq!(
            alone.plan(None, true),
            Plan::Unavailable {
                lacks: Lacks::Language("French".to_owned())
            }
        );
    }

    #[test]
    fn a_recognizer_that_lists_nothing_is_tried() {
        let silent = Support {
            is_listed: false,
            installed: Vec::new(),
            downloadable: Vec::new(),
            ..phone()
        };

        assert_eq!(silent.plan(None, false), listens(Engine::OnDevice, "fr-BE"));
    }

    #[test]
    fn the_closest_language_is_of_the_same_region() {
        let chinese = [
            language("cmn-Hans-CN", "Chinese", "China"),
            language("cmn-Hant-TW", "Chinese", "Taiwan"),
        ];
        let tag = |wanted| closest(&chinese, wanted).map(|found| found.tag.as_str());

        assert_eq!(tag("zh-TW"), Some("cmn-Hant-TW"));
        assert_eq!(tag("zh-SG"), Some("cmn-Hans-CN"));
        assert_eq!(tag("CMN-hans-cn"), Some("cmn-Hans-CN"));
        assert_eq!(tag("yue-HK"), None);
    }

    #[test]
    fn a_region_shows_only_beside_the_same_language() {
        let support = Support {
            installed: vec![english(), language("de-DE", "German", "Germany")],
            pending: vec![language("fr-CA", "French", "Canada")],
            downloadable: vec![french(), english()],
            online: vec![language("br-FR", "", "")],
            ..Support::default()
        };

        let shown: Vec<(String, Presence)> = support
            .choices()
            .into_iter()
            .map(|choice| (choice.name, choice.presence))
            .collect();

        assert_eq!(
            shown,
            [
                ("English".to_owned(), Presence::Here),
                ("French (Canada)".to_owned(), Presence::Downloading),
                ("French (France)".to_owned(), Presence::Downloadable),
                ("German".to_owned(), Presence::Here),
                ("br-FR".to_owned(), Presence::Here),
            ]
        );
    }

    /// `ui/dictation.js` and `android/Speech.kt` read these names.
    #[test]
    fn the_names_the_script_reads_are_pinned() {
        let begin = ToSpeech::Begin {
            session: 3,
            id: "composer-1".to_owned(),
            service: false,
        };
        let listen = ToSpeech::Listen {
            session: 3,
            engine: Engine::OnDevice,
            language: "fr-FR".to_owned(),
        };
        let download = ToSpeech::Download {
            language: "fr-FR".to_owned(),
        };

        assert_eq!(
            [
                serde_json::to_value(begin).unwrap(),
                serde_json::to_value(ToSpeech::Support { service: true }).unwrap(),
                serde_json::to_value(listen).unwrap(),
                serde_json::to_value(ToSpeech::Stop).unwrap(),
                serde_json::to_value(ToSpeech::Cancel).unwrap(),
                serde_json::to_value(download).unwrap(),
                serde_json::to_value(ToSpeech::Settings).unwrap(),
                serde_json::to_value(Engine::Service).unwrap(),
            ],
            [
                json!({ "type": "begin", "session": 3, "id": "composer-1", "service": false }),
                json!({ "type": "support", "service": true }),
                json!({
                    "type": "listen", "session": 3, "engine": "on_device", "language": "fr-FR",
                }),
                json!({ "type": "stop" }),
                json!({ "type": "cancel" }),
                json!({ "type": "download", "language": "fr-FR" }),
                json!({ "type": "settings" }),
                json!("service"),
            ]
        );
    }

    /// `ui/dictation.js` and `android/Speech.kt` write these names.
    #[test]
    fn the_names_the_script_writes_are_pinned() {
        let read = |event| serde_json::from_value::<FromSpeech>(event).unwrap();
        let named = json!({ "tag": "fr-FR", "name": "French", "region": "France" });

        assert_eq!(
            read(json!({ "type": "opened", "session": 3, "text": ["Now ", ""] })),
            FromSpeech::Opened {
                session: 3,
                text: Some(("Now ".to_owned(), String::new())),
            }
        );
        assert_eq!(
            read(json!({ "type": "opened", "session": 3, "text": null })),
            FromSpeech::Opened {
                session: 3,
                text: None,
            }
        );
        assert_eq!(
            read(json!({
                "type": "support",
                "phone_language": named,
                "on_device": true,
                "service": true,
                "is_listed": true,
                "installed": [named],
                "pending": [],
                "downloadable": [],
                "online": [],
            })),
            FromSpeech::Support(Support {
                phone_language: french(),
                on_device: true,
                service: true,
                is_listed: true,
                installed: vec![french()],
                ..Support::default()
            })
        );
        for (name, problem) in [
            ("refused", SpeechProblem::Refused),
            ("network", SpeechProblem::Network),
            ("busy", SpeechProblem::Busy),
            ("audio", SpeechProblem::Audio),
            ("language", SpeechProblem::Language),
            ("other", SpeechProblem::Other),
        ] {
            assert_eq!(
                read(json!({ "type": "failed", "session": 3, "problem": name })),
                FromSpeech::Failed {
                    session: 3,
                    problem,
                }
            );
        }
        for (event, expected) in [
            (
                json!({ "type": "available", "recognizes": true }),
                FromSpeech::Available { recognizes: true },
            ),
            (
                json!({ "type": "ready", "session": 3 }),
                FromSpeech::Ready { session: 3 },
            ),
            (
                json!({ "type": "words", "session": 3, "text": "run it" }),
                FromSpeech::Words {
                    session: 3,
                    text: "run it".to_owned(),
                },
            ),
            (
                json!({ "type": "settled", "session": 3, "text": "Run it." }),
                FromSpeech::Settled {
                    session: 3,
                    text: "Run it.".to_owned(),
                },
            ),
            (
                json!({ "type": "ended", "session": 3 }),
                FromSpeech::Ended { session: 3 },
            ),
            (
                json!({ "type": "downloaded", "language": "French" }),
                FromSpeech::Downloaded {
                    language: "French".to_owned(),
                },
            ),
            (
                json!({ "type": "download_failed", "language": "French" }),
                FromSpeech::DownloadFailed {
                    language: "French".to_owned(),
                },
            ),
        ] {
            assert_eq!(read(event), expected);
        }
    }
}
