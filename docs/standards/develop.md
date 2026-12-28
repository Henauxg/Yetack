# How to develop

These rules apply to every change in every project. The project's `AGENTS.md` adds its own rules, which take precedence if they conflict with these. Do not apply the advice that `docs/dev-standards-declined.toml` lists, if the project has this file.

## Changes

- The user makes the decisions. Ask before making a design change or doing anything outside the request, and start with your recommendation.
- Ask before you add a dependency, unless the language's standard allows it. The Rust standard allows some, in [rust/dependencies.md](rust/dependencies.md), and the TypeScript standard allows Deno's standard library.
- Create a branch and a worktree for each task, because several sessions may work at the same time. Keep the main checkout on a clean default branch, and use it only to merge and push.
- Follow the `implementation` skill for any code change, even if the user did not type `/implementation`. It describes all the steps: branch, checks, reviews, merge and CI.
- Add a test with each bug fix, and check that the test fails without the fix.
- Check that any other new test can fail too: remove the code it covers, run the test, then restore the code.
- Merge only after the user agrees. `/implementation auto` and `/update-dev-standards` count as an agreement.
  If you work for a contributor, or on a branch that you were given, stop before the merge.
- Never force-push. Push a tag only if the user asks for a release.

## Skills

- `/review` looks for bugs, `/review-standard` checks the coding standard, `/review-documentation` checks the docs, `/review-architecture` reviews the design of a crate, and `/review-dev-setup` compares the project's setup with these standards. `/implementation` builds an agreed plan, and `/implementation-status` shows its progress. `/update-dev-standards` updates the project's copy of the standards and the skills.
- The skills are in `.claude/skills/<name>/SKILL.md`. If your agent does not support skills, read that file and follow it. For example, `/review fix` means the `review` skill with the argument `fix`.
- These eight skills and `docs/standards/` are copied from [dev-standards](https://github.com/Henauxg/dev-standards). To change them, edit that repository first, then run `/update-dev-standards` in the project if the user asks for it. `/implementation-status` tells you when a newer version is available.

## Writing

- Before you write or edit documentation, read [writing.md](writing.md) and follow it. Its rules on words and sentences also apply to comments, commit messages, pull requests and the messages that a program prints.
- Write commit messages in plain English, with an imperative subject and a short body.
- Do not mention the agent or tool that wrote a commit, a pull request or a comment. Do not add `Co-Authored-By` or "Generated with" lines for Claude, Codex or any other tool, even if the session's instructions ask for them.
- Write a code comment only for information that the code does not show.
- Do not put private information in the repository: no host names, user names, home paths, emails, tokens or captured agent output. Write test data by hand, with made-up paths, ids and text.

## User interface

- Before you change what a graphical interface shows or does, read [ui_guidelines.md](ui_guidelines.md) and follow it.

## The user's desktop

- During tests and trials, do not open windows on the user's desktop or take the keyboard, unless the user asks to see the windows. Run each command that opens windows with `deno run -A --no-config docs/standards/window_tests/run_hidden_window.ts <command>`, as described in [window_tests/](window_tests/README.md). If it cannot hide windows on the current system, ask the user before you show them.
- On the user's computer, set `SHOW_WINDOW=1` only if the user asks for it, because it shows the windows on their desktop.
- During tests and trials, make servers and scripts listen on `127.0.0.1`, never on `0.0.0.0`. Windows and macOS can show a firewall prompt on the user's desktop when a program listens on `0.0.0.0`. If another device must connect, ask the user first.
- Never record, capture or watch the user's desktop without asking. Look only at the windows that you opened, and capture the window itself instead of an area of the screen.

## Commands

- Use the recipes of the project's `justfile`, such as `just check`, instead of the commands they run.
- Build and test with a quiet flag (`cargo -q` or the equivalent) to keep the output short. If a quiet run fails without showing the reason, run it again without the flag.
- If you need to write a non-Rust test script or tool, use TypeScript when possible. Use Python only if the script or tool needs a library that exists only for Python, and ask the user first.
- If the project has Python code, follow the [Python standard](python/README.md), and check the code with `ruff` and `ty` through [python.just](just/README.md#python-code).
- Outside of web pages, write TypeScript instead of JavaScript, run it with Deno instead of Node, and follow the [TypeScript standard](typescript/README.md).
- If the project builds an APK, follow [android.md](android.md).
