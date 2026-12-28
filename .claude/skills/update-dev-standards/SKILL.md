---
name: update-dev-standards
description: Update a project's copy of dev-standards, which is the shared standards in docs/standards and the skills in .claude/skills. Starts one agent that copies the new version on a branch, adapts the project to it, runs the checks, merges and pushes, then reports what changed. Use when the user asks to update the standards or the shared skills of a project. Do not use only because a script says that a newer version exists. To change the standards themselves, edit the dev-standards repository instead.
license: MIT, in LICENSE.txt
---

# Update dev-standards in a project

This skill has an agent update the project's copy of
[dev-standards](https://github.com/Henauxg/dev-standards) and merge the result. The
agent follows the `implementation` skill, with the differences described in step 2.

## Arguments

`/update-dev-standards [ref]`

- `ref`: the tag, branch or full commit hash to copy. If it is missing, copy `main`.

The user's request for this update counts as `/implementation auto`: the agent merges
and pushes without asking if no decision is left. If the user wants to approve the
merge first, the agent stops before it.

## 1. Start an agent

If you were started to follow step 2, go there directly.

Start one new agent for the whole update, in the background if the session can. The
output of the update and the checks then stays out of this conversation. Give the
agent:

- the path of this file, and the instruction to follow step 2;
- the path of the project's main checkout;
- the `ref`, if there is one;
- the user's request in their own words. Say that it includes the merge and the push,
  or that the user wants to approve the merge first.

Do not work on the update while the agent runs. When it finishes:

- Show its report to the user.
- If the report has a question, ask the user, then send the answer to the same agent.
- If CI is still running, watch it in the background if the session can. If it fails,
  send the failure to the same agent.

If the session cannot start an agent, follow step 2 yourself.

## 2. Update the project

Follow the `implementation` skill from its step 1, with `auto` unless the user wants to
approve the merge. The plan is "Update dev-standards".

If you were started as an agent, you cannot ask the user. Finish what does not depend
on the answer, then end your report with the question and your recommendation.

These are the differences from the `implementation` skill:

1. **Create the branch** `docs/update-dev-standards` and its worktree. If the branch
   already exists, another session may be updating the project, or an earlier update
   may have stopped. Do not change the branch. Report its last commit, its uncommitted
   files and what `/implementation-status docs/update-dev-standards` shows. Recommend
   continuing it or removing it, and stop.
2. **Copy the new version.** In the worktree, run this command. A tag, a branch or a full
   commit hash can follow it.

   ```sh
   deno run -A --no-config --lock=docs/standards/deno.lock --frozen docs/standards/update.ts
   ```

   - If the script says that the copy is already the same, remove the worktree and the
     branch. Report that, with any other line that the script printed, and stop.
   - If the script fails, remove the worktree and the branch, report its message, and
     stop.
   - If it fails because the project changed its copies, also report what the project
     changed. `git diff <hash> HEAD:<file>` shows it, where `<hash>` is the second value
     of the file's entry in `docs/standards/dev-standards.json`. Recommend either making
     the change in dev-standards or dropping it. Pass `--force` only if the user agrees
     to drop the changes, because it deletes them.
3. **Commit the copy** without any other change, so that the project's own changes are
   easy to review. Then run the same command again, because the new version of the
   script can copy or ask for something that the old one did not. If it copies more
   files, commit them and run it again, until it says that the copy is already the same.
   Record the start of the plan with `implementation_status.ts` only now, because an
   update that copies nothing has no progress to show. If the update changed the
   `implementation` skill, read the worktree's copy of it, and use the worktree's copy
   of its scripts from now on. Still run `merge_loop.ts` from the main checkout.
4. **Adapt the project.** Read the diff of the copied files, except for generated files
   such as `uv.lock` and `dev-standards.json`. Then:
   - Do what the script asks for.
   - If the update renames or removes a recipe, a file or a heading, or changes a tool
     that the project must install, correct what the project says about it, for example
     in its `AGENTS.md`, `justfile`, CI and docs.
   - If a new rule conflicts with one of the project's own rules, change neither, and ask
     about it in the report. This does not block the merge, because the project's rules
     take precedence.
   - Do not search the existing code for violations of a new rule that no tool checks.
     List the rule in the report.
5. **Run the checks**, and fix what the new version reports in the project's code. Do
   not turn off a lint to make a check pass.
6. **Review only the project's own changes.** The copied files were already reviewed in
   dev-standards. Leave out `docs/standards/dev-standards.json`, the files that it lists,
   and the copies that the update deleted. Tell any reviewer you start to do the same.
   Record a review with `skip` if it has nothing to cover.
7. **Merge** with a message that says what the update changes for the project, without a
   list of the copied files. Pass it with `-F <file>` even if the branch has only one
   commit, and keep that file outside the worktree. Wait until `merge_loop.ts` ends
   before you write the report, because the report ends your run.

Add this to the report of the `implementation` skill, before its table:

- the version that was copied, and the commit of the merge;
- what works differently now for the people and the agents of this project, such as a new
  rule, a new recipe or a tool to install;
- what you changed in the project's own files, and whether a new agent reviewed it;
- that the sessions already running follow the old rules until they read the files
  again.
