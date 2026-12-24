//! The names that the page's script and the Android code share, which no compiler checks.

const SPEECH: &str = include_str!("../android/Speech.kt");
const ACTIVITY: &str = include_str!("../android/MainActivity.kt");
const SCRIPT: &str = include_str!("../src/ui/dictation.js");

/// The names after each `prefix` in `text`.
fn names_after<'a>(text: &'a str, prefix: &str) -> Vec<&'a str> {
    text.split(prefix)
        .skip(1)
        .map(|rest| {
            let end = rest.find(|c: char| !c.is_ascii_alphanumeric());
            &rest[..end.unwrap_or(rest.len())]
        })
        .collect()
}

#[test]
fn the_script_calls_only_what_the_recognizer_offers() {
    // A checkout on Windows may end its lines with "\r\n".
    let speech = SPEECH.replace('\r', "");
    let offered = names_after(&speech, "@JavascriptInterface\n    fun ");
    let called: Vec<&str> = [
        names_after(SCRIPT, "speech."),
        names_after(SCRIPT, "speech?."),
    ]
    .concat();

    assert!(called.len() > 6, "{called:?}");
    for name in called {
        assert!(offered.contains(&name), "{name} is not in {offered:?}");
    }
}

#[test]
fn both_sides_name_the_same_objects_of_the_page() {
    assert!(ACTIVITY.contains("addJavascriptInterface(it, \"yetackSpeech\")"));
    assert!(SCRIPT.contains("window.yetackSpeech;"));
    assert!(SPEECH.contains("window.yetackHeard?.("));
    assert!(SCRIPT.contains("window.yetackHeard = "));
}
