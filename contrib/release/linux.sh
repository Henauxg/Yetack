#!/bin/sh
# Builds the Linux release files of HEAD into dist/, in the release container: `just release` and
# the Release workflow run it from the repository's root. It needs Docker.
set -eu

dist="$PWD/dist"
# Docker Desktop takes a Windows path, and Git Bash would rewrite the container's paths.
if command -v cygpath >/dev/null; then
    export MSYS_NO_PATHCONV=1
    dist=$(cygpath -m "$dist")
fi
mkdir -p dist
docker build -q -t yetack-release contrib/release >/dev/null
# Git for Windows writes CRLF line ends into an archive, as it does on checkout. The packages
# need LF. tar -m dates every file now: with the commit's dates, cargo would reuse the cached
# builds of a later commit.
git -c core.autocrlf=false -c core.eol=lf archive --format=tar HEAD | docker run --rm -i \
    -e YETACK_SOURCE_COMMIT="$(git rev-parse HEAD)" -e OWNER="$(id -u):$(id -g)" \
    -v "$dist:/out" \
    -v yetack-release-registry:/opt/cargo/registry \
    -v yetack-release-target-24.04:/src/target \
    yetack-release sh -c 'tar -xm && exec sh contrib/release/build.sh'
