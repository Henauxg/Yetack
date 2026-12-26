#!/bin/sh
# Builds the mobile app's debug APK, for arm64 phones and the x86_64 emulator, in
# target/android/yetack-mobile-debug.apk.
#
#   just mobile-apk                  both
#   just mobile-apk arm64-v8a        the phone's alone
#
# Needs dx 0.7.10 (cargo install dioxus-cli --locked --version 0.7.10), a JDK of 17 or newer, the
# Android SDK with platforms;android-34 and build-tools;34.0.0, the NDK r29, and the Rust targets
# aarch64-linux-android and x86_64-linux-android. ANDROID_HOME, ANDROID_NDK_HOME and JAVA_HOME say
# where they are, and DX names dx when it is not on PATH. The first build downloads Gradle and the
# Android plugin.
set -eu

package=cockpit_mobile
dx=${DX:-dx}
abis=${*:-arm64-v8a x86_64}
cd "$(dirname "$0")/../.."
root=$PWD
target=${CARGO_TARGET_DIR:-$root/target}
out=$target/android

fail() {
    echo "build-apk: $1" >&2
    exit 1
}
triple() {
    case "$1" in
        arm64-v8a) echo aarch64-linux-android ;;
        x86_64) echo x86_64-linux-android ;;
        *) fail "unknown ABI $1: arm64-v8a or x86_64" ;;
    esac
}
for abi in $abis; do
    triple "$abi" >/dev/null
done
"$dx" --version | grep -q ' 0\.7\.10' || fail "dx 0.7.10 is needed, as Cargo.lock's dioxus"
[ -d "${ANDROID_HOME:-}" ] || fail "set ANDROID_HOME to the Android SDK"
[ -d "${ANDROID_NDK_HOME:-}" ] || fail "set ANDROID_NDK_HOME to the NDK"
[ -d "${JAVA_HOME:-}" ] || fail "set JAVA_HOME to a JDK"
# Symbols of the app's own code: the whole debug info takes hundreds of megabytes.
export CARGO_PROFILE_ANDROID_DEV_DEBUG="${CARGO_PROFILE_ANDROID_DEV_DEBUG:-line-tables-only}"

# wry writes the web view's classes, and adds to each the text its variable holds.
for extension in "$root/crates/$package/android/extensions/"*.kt; do
    class=$(basename "$extension" .kt | tr '[:lower:]' '[:upper:]')
    text=$(cat "$extension")
    export "WRY_${class}_CLASS_EXTENSION=$text"
done

libs=$(mktemp -d)
trap 'rm -rf "$libs"' EXIT
# dash, which is sh on Debian and Ubuntu, skips the EXIT trap when a signal ends the script.
trap 'exit 130' INT
trap 'exit 143' TERM HUP

project=$target/dx/yetack-mobile/debug/android/app
classes=kotlin/dev/dioxus/main
for abi in $abis; do
    # dx assembles an APK of its own, from a manifest that names the app's resources. It keeps
    # files it did not write, and writes its own over those of the same name.
    mkdir -p "$project/app/src/main/res" "$project/app/src/main/$classes"
    cp -R "$root/crates/$package/android/res/." "$project/app/src/main/res/"
    # dx takes MainActivity.kt alone.
    cp "$root/crates/$package/android/AppLock.kt" "$root/crates/$package/android/Speech.kt" \
        "$project/app/src/main/$classes/"
    "$dx" build --android --target "$(triple "$abi")" --package "$package" --features app \
        --cargo-args=--locked
    [ -f "$project/app/src/main/jniLibs/$abi/libmain.so" ] || fail "dx built no $abi library"
    mkdir -p "$libs/$abi"
    cp "$project/app/src/main/jniLibs/$abi/"*.so "$libs/$abi/"
done

# The APK again, with every library and the app's own resources.
rm -rf "$project/app/src/main/jniLibs"
cp -R "$libs" "$project/app/src/main/jniLibs"
cp -R "$root/crates/$package/android/res/." "$project/app/src/main/res/"
(cd "$project" && sh ./gradlew -q assembleDebug)
mkdir -p "$out"
cp "$project/app/build/outputs/apk/debug/app-debug.apk" "$out/yetack-mobile-debug.apk"
echo "$out/yetack-mobile-debug.apk"
