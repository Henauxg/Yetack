---
name: implementation
description: Build a plan the user already agreed to, from the discussion or a written document, and take it through the project's whole flow. Branch, code and tests, checks, the review and review-standard skills with fix, then stop for the user's approval, or with the `auto` argument merge, push and clean up when nothing is left to decide. Ends with a small status table. Use when the user says to implement, build or go ahead with an agreed plan. Not for a plan still being discussed.
license: MIT, in LICENSE.txt
---

# Implement an agreed plan

This skill takes a plan from agreed to merged: it builds it, has `/review` and
`/review-standard` check it, and stops where the user has something to decide.

## Arguments

`/implementation [auto] [plan]`

- `auto`: merge, push and clean up without asking, when every condition of
  step 6 holds. Only the user gives it: never add it yourself. It covers this
  plan alone.
- `plan`: a document's path, or words that say which part of the discussion to
  build. Without it, the plan is what the user last agreed to in the
  conversation.

## The scripts

Five scripts do the steps that need no judgment. They need Python 3.11 or later:
run them with `python3`, or `python` where that is the name. `<skills>` is the
folder that holds this skill's folder, `.claude/skills` in most projects.

`<skills>/implementation-status/implementation_status.py` records where the work
stands, from the plan's worktree, for `/implementation-status` to show, in a
later conversation too:

```sh
implementation_status.py start "<the plan, in a few words>"  # once its branch exists
implementation_status.py set implement done "4 of 4 points"
implementation_status.py run checks -- just check  # runs it, and records how it went
implementation_status.py set review done "3 bugs fixed"
implementation_status.py set review-style done "nothing to fix"
implementation_status.py set merge waiting "waits for your answer"
```

- Record a step when it ends, once its work is committed: the script asks for
  the checks and the reviews again when the code changes after them.
- Run the checks through `run`, each command in a run of its own, so that the
  table shows what happened. Set `checks` by hand only for a failure that is
  known (step 5):
  `implementation_status.py set checks done "1 known failure: <test>"`.
- The states are `done`, `waiting` and `failed`, and `skip` for a step that does
  not apply. A step that is partly done is `waiting` or `failed`, never `done`.
- Each point of the plan that is missing is a step of its own, under its own
  name, and so is another step that matters, such as a trial in the app.
- It follows the merge, the push and CI by itself.

The others are `merge_loop.py` and `merge.py` (step 6) and `repeat_test.py`
(step 5), in `<skills>/implementation/`, and `<skills>/review/scope.py`, which
`/review` uses. Each one's `--help` says what it takes.

## 1. Read how the project works

Read `docs/standards/develop.md`, the rules for every change, and the project's
`AGENTS.md`, `CLAUDE.md` or `CONTRIBUTING.md`, which come before this skill.

Unless they say otherwise, name the plan's branch `feat/<topic>`, `fix/<topic>` or
`docs/<topic>`, and start it from `origin`, since the local default branch can be
behind:

```sh
git fetch origin
git worktree add --no-track -b <branch> ../<project>-<topic> origin/main
```

## 2. Settle what to build

1. Write the plan as a short numbered list of points, each one something that
   can be checked at the end. Show it, then start: it asks for no answer.
2. Take only what the user agreed to. An idea you proposed and they did not
   answer is not in the plan: name it as left out.
3. Ask before you start only when there is no agreed plan, or when two
   readings of it lead to different work. A step where the project has the
   user choose first, such as a mockup, stops there, with `auto` too.

## 3. Build

Work on a new branch, or on the one this plan already has. Commit as points
are finished, so that a stop loses nothing.

When the code shows that a point is wrong, or needs a design change the plan
does not have, do not decide it alone. Finish the points that do not depend on
it, and bring the question with your recommendation. A design change is one
that others build on: a public API, a format or a protocol, what a user sees,
a new dependency, or how the parts are split.

Try the change in the running program when there is a way to, not only in
tests.

## 4. Review

Once the plan is built and its checks pass:

1. `/review fix`.
2. `/review-standard fix`, once the first one's fixes are committed, when the
   change has Rust code.

A change without code, such as docs, has neither: read it again in full
against the plan instead.

Read what the reviews changed before you accept it. Sort what they leave open:

- **Blocks the merge:** a bug of this change that is not fixed, or a design
  decision this change makes or depends on.
- **Does not block:** a pre-existing bug, or an improvement for later. Report
  it, and do not fix it unasked.

## 5. Check the final state

Bring the branch up to date with the default branch, then run every check on
its last commit: a result from before the reviews' fixes does not count. With
`auto`, or once the user agreed to the merge, `merge_loop.py` does both (step 6).
A failure counts as known only when it also happens on the default branch.

For a Rust test that seems to fail at random,
`repeat_test.py <crate> <test's whole name> --main` runs it many times, alone and
beside others, here and on the default branch.

## 6. Merge, or wait

Without `auto`, stop here and ask to merge.

With `auto`, merge, push and remove the work branch and its worktree, but only
when all of this holds:

- every point of the plan is built;
- each review ended with a pass that found nothing more to fix;
- nothing that blocks the merge is open;
- every check passes, known failures aside;
- the project's rules leave the merge to this user.

If one does not hold, stop and ask as without `auto`, and say which one.

Merge with `merge_loop.py <branch>`, from the main checkout. It brings the
default branch in, runs the checks that are needed, and merges: it squash-merges,
pushes, records the merge, and removes the branch and its worktree. It starts
again when the default branch moved meanwhile.

- Run it in the background: it can take as long as the checks do, and those of
  the merges before it. One runs at a time in a repository, whichever session
  started it. The others wait, and say for which branch and process. If that one
  hangs, tell the user: do not end a merge that you did not start.
- Name the project's command for every check with `--check` when it is not
  `just check`, and give the message with `-F <file>` when the branch has several
  commits.
- When it stops, nothing was merged. Fix the conflict or the failure it names,
  commit, and run it again: it then runs every check. If the default branch kept
  moving, tell the user.
- `merge.py <branch>` merges without running a check. It is for a branch whose
  checks have a known failure, where the loop would stop. Pass it `--unfinished`
  only when the user agreed to merge without the steps it names.
- The branch's worktree goes with the merge, and what git ignores in it too. When
  worktrees share a build folder, such as one `CARGO_TARGET_DIR`, keep it outside
  all of them.

A plan with a pull request is merged the same way, not with GitHub's button or
`gh pr merge`: then close the pull request with a comment that names the commit,
and delete its branch on `origin`. When the project says to merge in another way,
follow the project instead.

Remove only the branch and the worktree of this plan, once the merge is pushed
and nothing in them is uncommitted.

Never sit waiting for CI, before the merge or after it: the checks that ran here
are what a merge needs. After the push, watch CI in the background when the
session can, report (step 7), and go on with what comes next. If CI then fails
because of this change, fix that through the same steps, on a new branch: `auto`
still covers it. If the cause is elsewhere, report it and ask.

## 7. Report

End every run with this, whether it merged, waits or failed. CI may still run
then: its row says so. Speak of it again only when it fails, or when the user
asks.

First what the user needs to know, in a few lines: what they can do now that
they could not before, what the reviews found that mattered, what was not
checked, and the questions left, each with your recommendation. Say which tests
ran only on an earlier default branch, as the table's Checks row shows.

Then what `/implementation-status` shows: its table, and its line about a newer
version of the skills when there is one.

A question for the user comes last, under the table.
