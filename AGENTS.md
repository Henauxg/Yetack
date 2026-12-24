# Yetack

Yetack runs Claude Code agents on a server and lets you steer them from a desktop app.
Read [README.md](README.md) for what it does and [docs/architecture.md](docs/architecture.md) for how the code is split and why, before changing anything.
[docs/development.md](docs/development.md) says how to build and check the app on each platform, and [docs/todos.md](docs/todos.md) lists what is open.

## How to develop

Several agent sessions work on this repository at once, so each task gets its own worktree and branch.
`/implement` takes a plan the user agreed to through these steps.

1. Create a worktree for the task: `git worktree add ../yetack-<topic> -b <branch> main`, where `<branch>` is `feat/<topic>`, `fix/<topic>` or `docs/<topic>`.
   Its first build takes a few minutes, because it has its own `target/` folder.
2. For a new screen or a large change to the interface, make an HTML mockup first: one self-contained file that reuses the app's style sheet, with screenshots.
   `just mockup-stylesheet` prints the desktop's and `just mockup-stylesheet mobile` the phone's, each followed by `contrib/mockup.css`: without that file, the scroll wheel does nothing in a mockup.
   Commit it on the branch in `docs/mockups/<topic>/`, with whatever generates it, and push the branch then and after each round, so that a lost computer loses no mockup.
   A mockup's names, paths and text are made up, as in test fixtures: a pushed branch is public.
   Send it to the user, and build only once they have picked one.
3. Build the feature or the fix in the worktree. Run `just fmt` and `just check-fast` in the dev shell, then commit on the branch.
   `just check-fast` leaves out the docs' build, and dictation, whose C++ build takes minutes: run `just check` instead for a change to dictation.
   Each bug fix comes with a test that failed before the fix.
4. Run `/review fix`, then `/review-standard fix`, and commit their fixes on the branch.
   Both reviews cover the whole branch, which is the skills' default target: give them no commit or range.
   When a change touches both the daemon and the desktop app, run `/review fix` in two agents at once, one per side, each over the whole branch.
   If the task grows after a review, run step 4 again.
5. If `main` has moved on, merge it into the branch and run the tests there.
6. Once the user agrees, or without asking under `/implement auto` when its conditions hold, delete `docs/mockups/<topic>/` in a last commit on the branch, so that `main` never holds it. The branch's history keeps it until step 8.
   Then squash-merge the branch from the main checkout: `git merge --squash <branch>`, then commit.
   The commit's subject says what the change does, and its body lists the main points.
7. Fetch `origin`, check that `main` is up to date with `origin/main`, and push `main`.
   Never force-push, and push no tag unless the user asks for a release.
8. Remove the worktree and the branch: `git worktree remove ../yetack-<topic>`, `git branch -D <branch>`, then `git push origin --delete <branch>` if it was pushed.
   The `-D` is needed because git does not count a squashed branch as merged.

Steps 6 to 8 are the maintainer's. Working for a contributor, stop after step 5 and open a pull request, as [CONTRIBUTING.md](CONTRIBUTING.md) says.

The main checkout stays on a clean `main`. Use it only to merge finished branches and to push.

## Rules

- The user decides and agents propose. Ask before a design change, a protocol change, or anything outside the request, and give your recommendation first.
- The desktop app's interface follows [crates/cockpit_desktop/AGENTS.md](crates/cockpit_desktop/AGENTS.md): feedback on every control, and animated changes of size, place and presence.
- Rust code follows [docs/standards/rust/](docs/standards/rust/README.md).
  Every crate is application code.
- Three skills review a change: `/review` looks for bugs, `/review-standard` checks the coding standard, and `/review-architecture` checks a crate's design.
  The trust model they review against is in docs/architecture.md, "Security".
- `/implement` builds an agreed plan and has the first two review it.
  With `auto`, it merges and pushes too when nothing is left to decide.
  `/implement-status` shows how far it got.
- The skills are in `.claude/skills/<name>/SKILL.md`. An agent without skills reads that file and follows it: `/review fix` means the `review` skill with the argument `fix`.
- `docs/standards/` and these five skills are copies from [dev-standards](https://github.com/Henauxg/dev-standards).
  Make a change there first, then copy it here with `just update-standard`, which takes a tag, a branch or a full commit hash too.
  `/implement-status` says when a newer version waits.
- A commit message has a plain English subject in the imperative and a short body, with no `Co-Authored-By` or other trailer.
- A code comment says only what the code cannot show.
- The docs name files and modules, and describe behaviour. They name a type or a function only where a reader has to find it, never a field or a constant: those get renamed, and nothing catches the doc that names them. `just check-docs` checks that the files the docs name exist.
- Nothing private goes in this repository: no host names, user names, home paths, emails, tokens, or captured agent output.
  Test fixtures are written by hand with made-up paths, ids and text.
- A prompt never goes to `claude` as a command-line argument: other users of the machine can read arguments.
