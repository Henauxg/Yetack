#!/bin/sh
# Builds the mobile app's debug APK on GitHub, from the current branch as it is pushed, and signs
# it with this computer's debug key: target/android/yetack-<version>-<commit>-<ABI>.apk.
#
#   just mobile-apk-github                     an arm64 phone's
#   just mobile-apk-github arm64-v8a x86_64    with the emulator's too
#
# The key stays here. GitHub signs with a key of its own, new at each run, and Android updates an
# installed app only when the key stays the same.
#
# Needs gh, logged in to GitHub, java, and the Android SDK's build-tools;34.0.0 in ANDROID_HOME.
# The key is the one that the Android tools made at this computer's first build.
set -eu

workflow=mobile-apk.yml
abis=${*:-arm64-v8a}
cd "$(dirname "$0")/../.."
out=${CARGO_TARGET_DIR:-target}/android
key=${ANDROID_USER_HOME:-$HOME/.android}/debug.keystore
signer=${ANDROID_HOME:-}/build-tools/34.0.0/lib/apksigner.jar

fail() {
    echo "github-apk: $1" >&2
    exit 1
}
for abi in $abis; do
    case "$abi" in
        arm64-v8a | x86_64) ;;
        *) fail "unknown ABI $abi: arm64-v8a or x86_64" ;;
    esac
done
command -v gh >/dev/null || fail "gh, GitHub's command line, is needed"
command -v java >/dev/null || fail "java is needed"
[ -f "$signer" ] || fail "set ANDROID_HOME to an Android SDK with build-tools;34.0.0"
# A new key would be of no use: it could not update the app that a phone has.
[ -f "$key" ] || fail "no debug key in $key"

branch=$(git symbolic-ref --quiet --short HEAD) || fail "check out a branch: GitHub builds one"
commit=$(git rev-parse HEAD)
pushed=$(git ls-remote origin "refs/heads/$branch" | cut -f 1)
[ "$pushed" = "$commit" ] || fail "push $branch first: GitHub builds what it has"
[ -z "$(git status --porcelain)" ] || echo "github-apk: the APK leaves out your uncommitted changes" >&2

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
# dash, which is sh on Debian and Ubuntu, skips the EXIT trap when a signal ends the script.
trap 'exit 130' INT
trap 'exit 143' TERM HUP

url=$(gh workflow run "$workflow" --ref "$branch" -f abis="$abis" | grep -o 'https://.*/runs/[0-9]*') ||
    fail "GitHub started no build, or gh is too old to say which"
echo "GitHub builds it, in several minutes: $url"
run=${url##*/}
gh run watch "$run" --interval 20 --exit-status >/dev/null || fail "the build failed, or gh lost sight of it: $url"
built=$(gh run view "$run" --json headSha --jq .headSha)
[ "$built" = "$commit" ] || fail "$branch moved: GitHub built $built"
gh run download "$run" --name mobile-apk --dir "$work"

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml)
apk=$out/yetack-$version-$(git rev-parse --short "$commit")-$(echo "$abis" | tr ' ' -).apk
mkdir -p "$out"
# `android` is the password of every debug key.
java -jar "$signer" sign --ks "$key" --ks-key-alias androiddebugkey --ks-pass pass:android \
    --v4-signing-enabled false --out "$work/signed.apk" "$work/yetack-mobile-debug.apk"
java -jar "$signer" verify "$work/signed.apk"
mv "$work/signed.apk" "$apk"
echo "$apk"
