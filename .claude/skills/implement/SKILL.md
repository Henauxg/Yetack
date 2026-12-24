---
name: implement
description: Build a plan the user already agreed to, from the discussion or a written document, and take it through the project's whole flow. Branch, code and tests, checks, the review and review-standard skills with fix, then stop for the user's approval, or with the `auto` argument merge, push and clean up when nothing is left to decide. Ends with a small status table. Use when the user says to implement, build or go ahead with an agreed plan. Not for a plan still being discussed.
license: MIT, in LICENSE.txt
---

# Implement an agreed plan

This skill takes a plan from agreed to merged: it builds it, has `/review` and
`/review-standard` check it, and stops where the user has something to decide.

## Arguments

`/implement [auto] [plan]`

- `auto`: merge, push and clean up without asking, when every condition of
  step 6 holds. Only the user gives it: never add it yourself. It covers this
  plan alone.
- `plan`: a document's path, or words that say which part of the discussion to
  build. Without it, the plan is what the user last agreed to in the
  conversation.

## Keep the status

`/implement-status` shows where the work stands, also in a later conversation,
from what you record with the script in its folder,
`.claude/skills/implement-status/status.py` in most projects. Run it with
`python3`, or `python` where that is the name, from the plan's worktree:

```sh
python3 <script> start "<the plan, in a few words>"   # once its branch exists
python3 <script> set implement done "4 of 4 points"
python3 <script> set checks done "2 known failures"
python3 <script> set review done "3 bugs fixed"
python3 <script> set review-style done "nothing to fix"
python3 <script> set merge waiting "waits for your answer"
python3 <script> set merge done --branch <branch> --commit <the merge's hash>
```

- Record a step when it ends, once its work is committed: the script asks for
  the checks and the reviews again when the code changes after them.
- The states are `done`, `waiting` and `failed`, and `skip` for a step that does
  not apply. A step that is partly done is `waiting` or `failed`, never `done`.
- Each point of the plan that is missing is a step of its own, under its own
  name, and so is another step that matters, such as a trial in the app.
- The script follows the push and CI by itself.

## 1. Read how the project works

Its `AGENTS.md`, `CLAUDE.md` or `CONTRIBUTING.md` says how to branch, check,
commit and merge. Those rules come before the ones below, which fill in what
the project does not say:

- one branch per plan, from an up to date default branch, in its own worktree
  when other sessions may use the checkout;
- the checks are those its CI runs, as far as this machine can;
- a merge takes the form the history shows: a pull request, a squash or a
  merge commit.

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
its last commit: a result from before the reviews' fixes does not count. A
failure counts as known only when it also happens on the default branch.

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

Remove only the branch and the worktree of this plan, once the merge is pushed
and nothing in them is uncommitted. Never force-push.

After a push, follow CI to its end. If this change made it fail, fix that
through the same steps, on a new branch: `auto` still covers it. If the cause
is elsewhere, report it and ask.

## 7. Report

End every run with this, whether it merged, waits or failed. When CI still
runs, report then, and again once it ends.

First what the user needs to know, in a few lines: what they can do now that
they could not before, what the reviews found that mattered, what was not
checked, and the questions left, each with your recommendation.

Then what `/implement-status` shows: its table, and its line about a newer
version of the skills when there is one.

A question for the user comes last, under the table.
