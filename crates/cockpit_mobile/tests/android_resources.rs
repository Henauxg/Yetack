//! The resources that contrib/android/build-apk.sh puts in the APK over dx's own.

const STRINGS: &str = include_str!("../android/res/values/strings.xml");

#[test]
fn the_launcher_names_the_app_yetack() {
    assert!(
        STRINGS.contains(r#"<string name="app_name">Yetack</string>"#),
        "{STRINGS}"
    );
}
