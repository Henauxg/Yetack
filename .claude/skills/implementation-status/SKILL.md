---
name: implementation-status
description: Show where the work of the implementation skill stands, as a small table with one row per step (built, checks, reviews, merge, CI) marked done, waiting or failed. Changes no code. Use when the user asks how an implementation is going, what is left before it is merged, or for its status table, and at the end of every run of the implementation skill.
allowed-tools: Bash(python3 *implementation-status/implementation_status.py*), Bash(python *implementation-status/implementation_status.py*)
license: MIT, in LICENSE.txt
---

# Show where an implementation stands

`implementation_status.py`, in this skill's folder, draws the table from what `/implementation`
recorded, and from what git and CI say now. It needs Python 3.11 or later, and
`gh` for CI. This is what it shows:

!`python3 "${CLAUDE_SKILL_DIR}/implementation_status.py" || python "${CLAUDE_SKILL_DIR}/implementation_status.py"`

If a command stands there instead of its output, run it yourself, from the
project, with this skill's folder in place of the variable.

- Give the table as it is, and the lines under it, without checking them again.
  Leave out the plans the user did not ask about, when they named one.
- Add one line under it only when something waits for the user: what it is.
- Run no check or review, fix nothing, and neither commit nor merge.

✅ is done, and it succeeded. ⏳ is running, waiting or not started. ❌ failed.

When no implementation is recorded and this conversation holds one all the
same, draw the same table from the conversation: Implement, Checks, Review,
Review style, Merge and CI, with a few words each. A step that nothing shows was
done is ⏳, "not known", never ✅. When there is none, say so in one line.
