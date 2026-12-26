//! The names that the page's script, the Android code and the app share for the lock, which no
//! compiler checks.

const LOCK: &str = include_str!("../android/AppLock.kt");
const ACTIVITY: &str = include_str!("../android/MainActivity.kt");
const SCRIPT: &str = include_str!("../src/ui/lock.js");
const DEMO_SCRIPT: &str = include_str!("../src/ui/lock_demo.js");
const PLATFORM: &str = include_str!("../src/platform/android.rs");
const APK_BUILD: &str = include_str!("../../../contrib/android/build-apk.sh");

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
fn the_script_calls_only_what_the_lock_offers() {
    // A checkout on Windows may end its lines with "\r\n".
    let lock = LOCK.replace('\r', "");
    let offered = names_after(&lock, "@JavascriptInterface\n    fun ");
    let called = names_after(SCRIPT, "lock?.");

    assert_eq!(called.len(), 4, "{called:?}");
    for name in called {
        assert!(offered.contains(&name), "{name} is not in {offered:?}");
        assert!(DEMO_SCRIPT.contains(&format!("  {name}: ")), "{name}");
    }
}

#[test]
fn both_sides_name_the_same_objects_of_the_page() {
    assert!(ACTIVITY.contains("addJavascriptInterface(it, \"yetackLock\")"));
    assert!(SCRIPT.contains("window.yetackLock;"));
    assert!(LOCK.contains("window.yetackLockSaid?.("));
    assert!(SCRIPT.contains("window.yetackLockSaid = "));
}

/// The page may draw a return to the app only after the next one.
#[test]
fn the_cover_goes_for_the_last_return_alone() {
    assert!(LOCK.contains(".put(\"number\", returns)"));
    assert!(SCRIPT.contains("lock?.uncover(command.number)"));
    assert!(LOCK.contains("fun uncover(number: Int)"));
    assert!(LOCK.contains("isStarted && number == returns"));
}

#[test]
fn the_app_reads_whether_the_phone_has_a_pin_under_the_name_the_activity_sets() {
    assert!(ACTIVITY.contains("Os.setenv(\"YETACK_HAS_PIN\""));
    assert!(PLATFORM.contains("\"YETACK_HAS_PIN\""));
}

#[test]
fn the_apk_gets_the_lock() {
    assert!(APK_BUILD.contains("/android/AppLock.kt"));
}
