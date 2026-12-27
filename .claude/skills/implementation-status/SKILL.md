---
name: implementation-status
description: Show the progress of the work done with the implementation skill, as a small table with one row per step (built, checks, reviews, merge, CI) marked done, waiting or failed. Shows the plans of this session, or every plan under way in the project with the `all` argument. Records the steps that the session forgot to record, but does not change any code. Use when the user asks how an implementation is going, what is left before it is merged, or for its status table, and at the end of every run of the implementation skill.
allowed-tools: Bash(python3 *implementation-status/implementation_status.py*), Bash(python *implementation-status/implementation_status.py*), Bash(git branch --show-current)
license: MIT, in LICENSE.txt
---

# Show the status of an implementation

`implementation_status.py`, in this skill's folder, prints the table. It uses what
`/implementation` recorded, and the current state of git and CI. It requires
Python 3.11 or later, and `gh` to read the CI results. Run it from the project with
`python3`, or with `python` if that is the command's name on your system.

## Arguments

`/implementation-status [all | plan]`

- `all`: show every plan under way in the project, including those of other sessions.
  If there is none, the script shows the last one that ended.
- `plan`: show only this plan. The user can give its branch or describe it.
- Without an argument, show the plans that this session works on, including those
  that it gave to another agent. Leave out a plan that ended if you already reported it
  and the session has another plan to show. A plan ended if it is merged and pushed, and
  its CI passed or the project has no CI.

## 1. Find the branches

A plan is recorded under the name of its branch. List the branches of the plans to
show.

If the user described a plan, run `implementation_status.py show` to find its branch,
which is in the title of its table.

If you do not know the branches of this session, for example in a new conversation or
because the earlier messages were summarized, use the branch of the worktree that you
are in. `git branch --show-current` prints it.

## 2. Record what is missing

The script can only show what was recorded, so correct the record before you show the
table. Do this only for the plans that this session works on, because you cannot know
what other sessions did. If you do not know what happened to a plan, skip this step for
it.

1. Run the script with the branches of these plans:

   ```sh
   implementation_status.py show feat/check-files
   ```

2. Compare each row with what happened in this conversation.
3. Record each step that is missing or out of date, from the plan's worktree or with
   `--branch`:

   ```sh
   implementation_status.py set review waiting "pass 2 is running" --branch feat/check-files
   implementation_status.py set review done "3 bugs fixed" --branch feat/check-files --commit 1a2b3c4
   ```

- Record the checks as `done` only if every check passed, except for known failures that
  the note names. Record a review as `done` only if its last pass had no valid finding.
  If a step is running or partly done, use `waiting`. Use `failed` for checks that
  failed, and for a review that stopped although its last pass had a valid finding. If
  you are not sure, leave the row as it is.
- If the branch has new commits since the step finished, use `--commit` to give the last
  commit that the step covered. Without it, the script assumes that the step covered
  the new commits too.
- Do not record CI, because the script gets it from `gh`. The scripts that merge a
  branch also record the merge. If the plan was merged in another way, record it with
  `implementation_status.py set merge done --branch <branch> --commit <commit>`, where
  `<commit>` is the commit on the default branch. If the plan's branch is gone, do this
  before you record the other steps, because the script then uses this commit for them.
- If a plan of this session is not recorded, record it with
  `implementation_status.py start "<the plan, in a few words>" --branch <branch>`, then
  record its steps. Do not use `start` for a plan that is under way, because it erases the
  steps that are recorded. If the record is that of an older plan, which was merged from a
  branch of the same name, do use `start`.
- Leave a review that is "accepted by the user" as it is. The user accepted its open
  findings, and `merge_loop.py` recorded that.

## 3. Show the table

Run the script again after your last change to the record, and show its output:

| To show | Command |
| --- | --- |
| The plans of this session, or the plan that the user named | `implementation_status.py show <branch> [<branch> ...]` |
| Every plan under way, for `all` | `implementation_status.py show` |

- Show the tables and the lines around them without changes. Do not add corrections
  under them. If a row is wrong, go back to step 2.
- If you used the branch of the worktree and it has no plan, or no branch is checked
  out, run `show` without a branch, and say that you show every plan under way
  because you do not know which one belongs to this session.
- If something is waiting for the user, add one line under the output that says what
  it is.
- Do not run checks or reviews, fix code, commit or merge.

✅ means done successfully. ⏳ means running, waiting or not recorded. ❌ means failed.

If a plan of this conversation is not recorded and `start` fails because its branch is
gone, create the same table from the conversation, with these rows: Implement, Checks,
Review, Review standard, Review documentation (only if the documentation was reviewed),
Merge and CI. Describe each step in a few words. If nothing shows that a step was done,
mark it ⏳ with "not known". If nothing is recorded and there is no implementation in
the conversation either, say so in one line.
