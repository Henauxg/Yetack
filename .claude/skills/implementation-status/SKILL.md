---
name: implementation-status
description: Show the progress of the work done with the implementation skill, as a small table with one row per step (built, checks, reviews, merge, CI) marked done, waiting or failed. Does not change any code. Use when the user asks how an implementation is going, what is left before it is merged, or for its status table, and at the end of every run of the implementation skill.
allowed-tools: Bash(python3 *implementation-status/implementation_status.py*), Bash(python *implementation-status/implementation_status.py*)
license: MIT, in LICENSE.txt
---

# Show the status of an implementation

`implementation_status.py`, in this skill's folder, prints the table. It uses what
`/implementation` recorded, and the current state of git and CI. It requires
Python 3.11 or later, and `gh` to read the CI results. This is its output:

!`python3 "${CLAUDE_SKILL_DIR}/implementation_status.py" || python "${CLAUDE_SKILL_DIR}/implementation_status.py"`

If you see a command above instead of its output, run it yourself from the
project, and replace the variable with the path of this skill's folder.

- Show the table and the lines under it without changes. You do not need to
  verify them. If the user named a plan, leave out the others.
- If something is waiting for the user, add one line under the table that says
  what it is.
- Do not run checks or reviews, fix code, commit or merge.

✅ means done successfully. ⏳ means running, waiting or not started. ❌ means failed.

If no implementation is recorded but there is one in this conversation, create the
same table from the conversation, with these rows: Implement, Checks, Review,
Review standard, Review documentation (only if the documentation was reviewed),
Merge and CI. Describe each step in a few words. If nothing shows that a step was
done, mark it ⏳ with "not known". If there is no implementation in the
conversation either, say so in one line.
