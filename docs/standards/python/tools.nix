# The ruff and ty of `uv.lock`, for a project's Nix shell. `../just/README.md` says how to add them.
# SPDX-License-Identifier: MIT
{ pkgs }:
let
  inherit (pkgs) lib;
  inherit (pkgs.stdenv.hostPlatform) system;

  # NixOS cannot start the usual Linux programs of PyPI. Those for musl are static, and start anywhere.
  platforms = {
    x86_64-linux = "musllinux_[0-9_]+_x86_64";
    aarch64-linux = "musllinux_[0-9_]+_aarch64";
    x86_64-darwin = "macosx_[0-9_]+_x86_64";
    aarch64-darwin = "macosx_[0-9_]+_arm64";
  };
  platform = platforms.${system} or (throw "python-tools: no ruff and ty for ${system}");

  lock = builtins.fromTOML (builtins.readFile ./uv.lock);
  wheelOf =
    name:
    let
      package = lib.findFirst (one: one.name == name) (throw "uv.lock has no ${name}") lock.package;
      fits = one: builtins.match ".*-${platform}\\.whl" one.url != null;
      wheel = lib.findFirst fits (throw "uv.lock has no ${name} for ${system}") package.wheels;
    in
    pkgs.fetchurl {
      inherit (wheel) url;
      sha256 = lib.removePrefix "sha256:" wheel.hash;
    };
in
pkgs.runCommand "python-tools" { nativeBuildInputs = [ pkgs.unzip ]; } ''
  mkdir -p $out/bin
  for wheel in ${wheelOf "ruff"} ${wheelOf "ty"}; do
    unzip -q -j "$wheel" '*.data/scripts/*' -d $out/bin
  done
  chmod +x $out/bin/*
''
