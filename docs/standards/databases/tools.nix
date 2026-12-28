# The sqlfluff of `uv.lock`, for a project's Nix shell. `sqlx.md` says how to add it.
# SPDX-License-Identifier: MIT
{ pkgs }:
let
  inherit (pkgs) lib;
  inherit (pkgs.stdenv.hostPlatform) system;

  # Python loads the compiled parts of the libraries, so they must be for the same C library.
  platforms = {
    x86_64-linux = "manylinux.*_x86_64";
    aarch64-linux = "manylinux.*_aarch64";
    x86_64-darwin = "macosx_[0-9_]+_x86_64";
    aarch64-darwin = "macosx_[0-9_]+_arm64";
  };
  platform = platforms.${system} or (throw "sql-tools: no sqlfluff for ${system}");
  version = "cp" + lib.replaceStrings [ "." ] [ "" ] pkgs.python3.pythonVersion;

  lock = builtins.fromTOML (builtins.readFile ./uv.lock);
  packages = builtins.filter (one: one ? wheels) lock.package;
  wheelOf =
    package:
    let
      find = tags: lib.findFirst (one: builtins.match ".*-${tags}\\.whl" one.url != null) null package.wheels;
      any = find "none-any";
      compiled = find "${version}-${version}-${platform}";
      wheel =
        if any != null then
          any
        else if compiled != null then
          compiled
        else
          throw "uv.lock has no ${package.name} for ${version} on ${system}";
    in
    pkgs.fetchurl {
      inherit (wheel) url;
      sha256 = lib.removePrefix "sha256:" wheel.hash;
    };
in
pkgs.runCommand "sql-tools"
  {
    nativeBuildInputs = [
      pkgs.makeWrapper
      pkgs.unzip
    ];
  }
  ''
    mkdir -p $out/lib
    for wheel in ${toString (map wheelOf packages)}; do
      unzip -q "$wheel" -d $out/lib
    done
    # With `-P`, Python does not take a module from the folder that it runs in.
    makeWrapper ${pkgs.python3}/bin/python3 $out/bin/sqlfluff \
      --set PYTHONPATH $out/lib --add-flags "-P -m sqlfluff"
  ''
