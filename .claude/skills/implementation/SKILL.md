---
name: implementation
description: Implement a plan the user already agreed to, from the discussion or a written document, following the project's whole workflow. Create the branch, write the code and tests, run the checks, have new agents review the result with the review, review-standard and review-documentation skills, and fix what they find. Then ask the user to approve the merge, or with the `auto` argument merge, push and clean up if no decision is left. Ends with a small status table. Use when the user says to implement, build or go ahead with an agreed plan. Do not use for a plan that is still being discussed.
license: MIT, in LICENSE.txt
---

# Implement an agreed plan

This skill implements a plan that the user agreed to, has the result reviewed with
`/review`, `/review-standard` and `/review-documentation`, and merges it. It stops
when the user has a decision to make.

## Arguments

`/implementation [auto] [plan]`

- `auto`: merge, push and clean up without asking, if all the conditions of step 6
  are met. Only the user can give this argument, so never add it yourself. It
  applies to this plan only.
- `plan`: the path of a document, or a description of the part of the discussion to
  implement. If it is missing, use the last plan that the user agreed to in the
  conversation.

## The scripts

Five scripts do the mechanical steps. They require Deno 2.9 or later. Run each one with
`deno run -A --no-config <path of the script>`. The commands below leave out this part.
`<skills>` is the folder that contains this skill's folder, usually `.claude/skills`.

`<skills>/implementation-status/implementation_status.ts` records the progress of
the work. Run it from the plan's worktree. `/implementation-status` can then show
the progress, even in a later conversation:

```sh
implementation_status.ts start "<the plan, in a few words>"  # once its branch exists
implementation_status.ts set implement waiting "1 of 4 points"  # after each point
implementation_status.ts set implement done "4 of 4 points"
implementation_status.ts run checks -- just check  # runs it, and records how it went
implementation_status.ts set review waiting "pass 1 is running"  # when it starts
implementation_status.ts set review waiting "pass 1: 3 bugs fixed, pass 2 is running"
implementation_status.ts set review done "3 bugs fixed"
implementation_status.ts set review-standard done "nothing to fix"
implementation_status.ts set review-documentation done "2 sentences fixed"
implementation_status.ts set merge waiting "waits for your answer"
```

- Record each review with `set <step> waiting "<pass>"` when it starts. Record it again
  after each pass, once the fixes of that pass are committed. Do the same for any other
  step that takes a long time, such as building the plan or running long checks. The
  table shows a step as "not recorded" until you do.
- Record a step as `done` when it is finished and its work is committed. If the code
  changes afterwards, the script asks for the checks and the reviews again. The fixes
  of a later review do not make it ask for an earlier one. If you change the code
  after a review for another reason, run that review again before you record a later
  one, because the script cannot tell such a change from the later review's fixes.
- Run the checks with `run`, so that the table shows the results. If the change needs
  several commands, give them to `just` together, as in step 4. Use `set checks done`
  only for a known failure (step 5), such as
  `implementation_status.ts set checks done "1 known failure: <test>"`, to record
  checks that already passed without `run`, or to end a failure that you recorded by
  hand, once every check passes. `merge_loop.ts` does not run the checks again on that
  code.
- A failure recorded with `set checks failed` stays until the code changes, until every
  check passes in `merge_loop.ts`, or until you record the checks as `done`. A command
  that passes with `run` does not end it, even `just check`.
- The states are `done`, `waiting`, `failed`, and `skip` for a step that does not
  apply. Use `waiting` for a step that is running, and `waiting` or `failed` for a
  step that is only partly done.
- Add a separate step for each missing point of the plan, and for any other
  important step, such as testing the change in the app.
- The script tracks the merge, the push and CI automatically.

The other scripts are `merge_loop.ts` and `merge.ts` (step 6) and `repeat_test.ts`
(step 5) in `<skills>/implementation/`, and `<skills>/review/scope.ts`, which
`/review` uses. Run a script with `--help` to see its arguments.

## 1. Read how the project works

Read `docs/standards/develop.md`, which contains the rules for every change, and
the project's `AGENTS.md`, `CLAUDE.md` or `CONTRIBUTING.md`. If they conflict with
this skill, follow them.

Unless they say otherwise, name the branch `feat/<topic>`, `fix/<topic>` or
`docs/<topic>`. Create it from `origin`, because the local default branch may be
out of date:

```sh
git fetch origin
git worktree add --no-track -b <branch> ../<project>-<topic> origin/main
```

## 2. Decide what to build

1. Write the plan as a short numbered list. It must be possible to check each point
   at the end. Show the list to the user and start without waiting for an answer.
2. Include only what the user agreed to. If you proposed an idea and the user did
   not respond to it, leave it out of the plan and say so.
3. Ask before starting only if there is no agreed plan, or if it can be understood
   in two ways that lead to different work. If the project requires the user to
   choose something first, such as a mockup, stop at that step, even with `auto`.

## 3. Build

Work on a new branch, or on the existing branch of this plan. Commit each point
when it is finished, so that no work is lost if you are interrupted.

If you find that a point is wrong, or that it needs a design change that is not in
the plan, do not make that decision yourself. Finish the points that do not depend
on it, then ask the user and give your recommendation. A design change is a change
that other work depends on: a public API, a format or a protocol, what a user sees,
a new dependency that `develop.md` tells you to ask about, or the way the code is
divided into parts.

Do not merge the default branch into the plan's branch during the work, unless the branch
needs something from it. `merge_loop.ts` does it just before the merge (step 6).

If possible, try the change in the running program in addition to the tests.

## 4. Review

When the plan is built, run every check, including other tests that the change needs, such
as interface tests. Use one command, the same that you will give to `--check` in step 6.
For example, in a project that has the recipe `test-window`:

```sh
implementation_status.ts run checks -- just check test-window
```

When everything passes, run these reviews:

1. `/review`.
2. `/review-standard`, if the change has Rust, Python, TypeScript or JavaScript code.
   Start it after you commit the fixes from the first review.
3. `/review-documentation`, if the change adds or edits documentation, or changes
   something that the documentation describes, such as a command, an option or a
   default value. Start it last, because the fixes of the other reviews can also
   change the docs.

Use a new agent for each review, and run them one after the other. A new agent has
not seen the work, so it can find mistakes that the session that wrote the code
misses.

1. **Start the agent**, and record that the review is running. Give the agent the
   path of the skill to follow, the branch's worktree, and the plan as the intent.
   Tell it to report without fixing: it must not change anything in the worktree, it
   must use a copy for its experiments, and it must include its questions and any
   missing tools in the report. Tell it which choices the user made. Do not give your
   own opinion of the code or say where you expect a bug.
2. **Check each finding** against the code. Fix the valid ones as described in the
   skill's fix mode, and add a test for each bug. For the others, write down why
   you reject them. If a finding needs a decision, ask the user. After the fixes, run
   only the tests of the changed crates or modules and the interface tests of the
   changed screens, even if the fix mode asks for more. Run them directly, without
   `implementation_status.ts run checks`, because the table would then show the checks
   as done. Because the code changed, `merge_loop.ts` runs every check before the merge.
3. **Commit, record the pass, and send the fixes back** to the same agent, with your
   reasons for the findings you rejected. The agent checks the fixes and looks for new
   problems that they cause. If that agent is no longer available, start a new one and
   also give it the earlier findings and your reasons.
4. **Stop** after a pass without any valid finding, or after five passes. Record the
   review as `done` only if its last pass had no valid finding. Otherwise, record it as
   `failed`, and say in the note what remains or that the last fix was not reviewed.
   Report each finding you rejected, with the reason (step 7).

Do a review yourself, with its `fix` argument, if the session cannot start an agent,
or if the part of the change that it covers is only a few lines with an obvious
effect.

If the change has no code, skip the first two reviews. Record `review` and
`review-standard` with `skip` if you do not run them.

Sort the problems that remain after the reviews:

- **Blocks the merge:** a bug in this change that is not fixed, or a design decision
  that this change makes or depends on.
- **Does not block the merge:** a bug that existed before, or a possible later
  improvement. Report it, but fix it only if the user asks.

## 5. Check the final state

`merge_loop.ts` merges the default branch into the branch and runs the checks (step 6), so
do not run them before you ask the user about the merge. If the code changed since every
check passed, for example because of the review fixes, the script runs all of them. Until
then, the table shows that the checks must run again. If only the default branch changed,
the script runs the fewer checks that `docs/standards/just/README.md` describes.

If you use `merge.ts`, or if another person merges the branch, merge the default branch
into the branch and run every check yourself before you ask.

A failure is a known failure only if it also happens on the default branch.

If a Rust test seems flaky, run
`repeat_test.ts <crate> <test's whole name> --main`. It runs the test many times,
alone and alongside other tests, on this branch and on the default branch.

## 6. Merge or ask

Without `auto`, stop here and ask the user whether to merge. If the code changed since
every check last ran, say that they run again before the merge.

With `auto`, merge, push, and remove the branch and its worktree, but only if all
these conditions are met:

- every point of the plan is built;
- the last pass of each review had no valid finding;
- no problem that blocks the merge remains;
- the project's rules allow this user to decide on the merge.

If a condition is not met, tell the user which one, and ask as you would without
`auto`.

If all the conditions are met, run `merge_loop.ts` as described below. If a check then
fails, follow the steps for a script that stops. They also apply with `auto`.

If a review is recorded as `failed`, say in the question what remains: each open finding,
or the fix that was not reviewed. If the user accepts it, pass `--accept` with `review`,
`review-standard` or `review-documentation` to `merge_loop.ts`:
`merge_loop.ts <branch> --accept review`.

- Only the user can accept findings. `auto` does not accept any, and an earlier agreement
  does not cover findings that the user has not seen.
- Before you ask, make sure that the note of the review says what remains, because the
  table then shows it. For example, `implementation_status.ts set review failed "1 low
  finding: typo in the help text"` becomes "accepted by the user: 1 low finding: typo in
  the help text".
- The script accepts only the review that you name. Every other step must be done. To
  accept several reviews, repeat `--accept`.
- If you change the code afterwards, run the review again, and ask the user about any
  finding that it leaves open.

Run `merge_loop.ts <branch>` from the main checkout. It merges the default branch
into the branch and runs the necessary checks. Then it squash-merges the branch,
pushes, records the merge, and removes the branch and its worktree. If the default
branch changes in the meantime, it starts again.

- Run it in the background, because it can take as long as the checks, plus the time
  of any merges queued before it. Only one merge runs at a time in a repository, for
  all sessions. The others wait, and print the branch and the process that they are
  waiting for. If that process hangs, tell the user. Do not stop a merge that you
  did not start.
- `--check` gives the command that runs every check. Without it, the script runs
  `just check`. If the project has other tests that this change needs, such as interface
  tests, include them: `--check "just check test-window"`. The script does not use a
  shell, so do not write `&&`.
- If the branch has several commits, pass the commit message with `-F <file>`.
- If the script stops, nothing was merged. If it stopped because the default branch kept
  changing, tell the user. If it reports a conflict or a failed check:
  1. Fix it in the branch's worktree, with a test if it is a bug, and commit. For a
     conflict, merge the default branch into the branch there and resolve it.
  2. Send the fix to the agent of each review that you ran, in the order of step 4, and
     record each review again. The script stops if the code changed after a review.
  3. Run the script again, with `-F` if the branch now has several commits. It then runs
     every check.

  If it stops for another reason, correct what its message names and run it again. If the
  message is about commits or files in the main checkout that are not yours, do not change
  them, and tell the user.

  The user's agreement to the merge stays valid if the fix changes nothing that the user
  decided or that a user of the program sees. Otherwise, ask again. If the same test,
  lint or other check fails three times, stop and ask the user. In the report, say what
  failed and how you fixed it.
- `merge.ts <branch>` merges without running any checks. Use it only for a branch with
  a known failure. `merge_loop.ts` can merge such a branch only if you recorded the
  failure with `set checks done` and the code has not changed since. If the default
  branch has changed, `merge_loop.ts` runs every check again and stops at the failure.
- If some steps are not done, `merge.ts` lists them. Pass `--unfinished` only if the
  user agreed to merge without them. Run `merge.ts` in the background too, because it can
  take several minutes to remove a large worktree.
- The merge deletes the branch's worktree, including the files that git ignores. If
  several worktrees share a build folder, for example through `CARGO_TARGET_DIR`,
  keep that folder outside all of them.
- Uncommitted files in the worktree or in a submodule normally stop the script before the
  merge. After the merge, the script checks the worktree again. It keeps the worktree and
  prints what it found in these cases:
  - there are uncommitted files that are new, or that git's settings hid before the merge;
  - a submodule has commits or stashes that are not on its remote, or that may not be
    there because git cannot read the remote.

  Commit and push that work, or ask the user whether to delete it. Once the work is pushed,
  or the user agreed to delete it, remove the worktree with
  `git worktree remove --force <folder>` and the branch with `git branch -D <branch>`.

If the plan has a pull request, merge it in the same way instead of using GitHub's
button or `gh pr merge`. Then close the pull request with a comment that gives the
commit, and delete its branch on `origin`. If the project requires another way to
merge, follow the project.

Remove only this plan's branch and worktree, after the merge is pushed, and only if
they have no uncommitted changes.

Do not wait for CI before or after the merge. The checks that you ran locally are
enough to merge. After the push, watch CI in the background if the session can,
write the report (step 7), and continue with the next task. If CI fails because of
this change, fix it on a new branch with the same steps. `auto` still applies to
that fix. If the failure has another cause, report it and ask the user.

## 7. Report

End every run with this report, whether the plan is merged, waiting or failed. If CI
is still running, the table shows it. Mention CI again only if it fails or if the
user asks.

Start with a few lines on what the user needs to know: what they can do now that
they could not do before, the important problems that the reviews found, what was not
checked, and the remaining questions, each with your recommendation. If the Checks
row of the table says that some tests only ran on an earlier default branch, say
which ones.

Then follow `/implementation-status` without an argument, and show its output: the
table and the lines under it.

If you have a question for the user, put it last, under the table.
