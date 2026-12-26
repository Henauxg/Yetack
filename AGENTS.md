# Yetack

Before anything else, read @docs/standards/develop.md and follow it.

Yetack runs Claude Code agents on a server and lets you steer them from a desktop app.
Read [README.md](README.md) for what it does and [docs/architecture.md](docs/architecture.md) for how the code is split and why, before changing anything.
[docs/development.md](docs/development.md) says how to build and check the app on each platform, and [docs/todos.md](docs/todos.md) lists what is open.

## How to develop

The steps are those of the `implementation` skill, with these of the project's own:

- For a new screen or a large change to the interface, make an HTML mockup before the code: one self-contained file that reuses the app's style sheet, with screenshots.
  `just mockup-stylesheet` prints the desktop's and `just mockup-stylesheet mobile` the phone's, each followed by `contrib/mockup.css`: without that file, the scroll wheel does nothing in a mockup.
  Commit it on the branch in `docs/mockups/<topic>/`, with whatever generates it, and push the branch then and after each round, so that a lost computer loses no mockup.
  A mockup's names, paths and text are made up, as in test fixtures: a pushed branch is public.
  Send it to the user, and build only once they have picked one.
  Delete `docs/mockups/<topic>/` in the branch's last commit before the merge, so that `main` never holds it.
- Run `just fmt` and `just check-fast` in the dev shell before a commit.
  `just check-fast` leaves out the docs' build, and dictation, whose C++ build takes minutes: run `just check` instead for a change to dictation.
  So merge with `merge_loop.py <branch> --check "just check-fast"`, but for a change to dictation.
- When a change touches both the daemon and the desktop app, run `/review fix` in two agents at once, one per side, each over the whole branch.
- The merge is the maintainer's. Working for a contributor, stop before it and open a pull request, as [CONTRIBUTING.md](CONTRIBUTING.md) says.

## Rules

- The desktop and the phone have the same features and share as much code as they can.
  A screen's state, words and logic go in `cockpit_app`. Each app keeps its layout, and what only its device can do.
  A feature that one app leaves out needs a reason, such as what the device or the screen allows. If it only comes later, add it to [docs/todos.md](docs/todos.md).
- A protocol change is a design change: ask first.
- The desktop app's interface follows [crates/cockpit_desktop/AGENTS.md](crates/cockpit_desktop/AGENTS.md): feedback on every control, and animated changes of size, place and presence.
- Rust code follows [docs/standards/rust/](docs/standards/rust/README.md).
  Every crate is application code.
- Python code follows [docs/standards/python/](docs/standards/python/README.md).
- The trust model that the reviews check against is in docs/architecture.md, "Security".
- `just check-docs` checks that the files the docs name exist.
- A prompt never goes to `claude` as a command-line argument: other users of the machine can read arguments.
