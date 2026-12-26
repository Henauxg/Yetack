---
name: review-architecture
description: Evaluate a crate's architecture in depth, after many changes have been added to it. Checks whether the structure still fits what the crate does, what uses it and what is planned next. Covers boundaries and dependencies, responsibilities, duplication, the data model, completeness, errors, state, performance, testability, readiness for the next step, and size. Confirms findings by running the code where possible, ranks them, proposes a plan, and discusses it with the user before anything changes. Use when asked for an architecture review, a deeper crate evaluation, or "did we get the architecture wrong". For bugs, use the review skill. For style, use the review-standard skill.
license: MIT, in LICENSE.txt
---

# Review a crate's architecture

This skill checks whether the structure of a whole crate still fits its purpose. Use it
after many changes: each one may have been reasonable, but together they can leave the
crate with a poor structure. The skill does not change any code. It produces a ranked
report and a plan that the user agrees to.

Bugs are out of scope (use `/review`), and so is the coding standard (use
`/review-standard`). Report a bug or a violation only if it has a structural cause, for
example a check that is written twice and gives different results.

## Arguments

`/review-architecture [path] [focus]`

- `path`: the crate to review, such as `crates/parser`. If it is missing, ask the user.
- `focus`: any other text describes what the user is most concerned about. Start with
  that, then cover the rest.

## 1. Read the purpose of the crate

Before reading the code, read the documents that say what it must do and what is planned:

- the specs it implements, often in `docs/`;
- its design and progress notes, and the notes left for the next session;
- the project's `AGENTS.md` or `CLAUDE.md`;
- the coding standard's `organization.md`, which says what a module should contain
  (`/review-standard` says where to find the standard).

Write a few lines that describe the crate's input, its output, what uses the output
(another crate, a binary, a user, the network), and the next large planned step. Judge
the structure against this description.

## 2. Read the code

- Read the committed code again, even if you wrote it in this session. If another session
  may be editing the working tree, first extract `HEAD` to the scratchpad:

  ```sh
  git archive HEAD <path> | tar -x -C <scratchpad>/review
  ```

- This step reads a lot of code. Run steps 2 to 5 in one subagent with a new context, give
  it these steps, and keep only its report.
- Before judging the crate, make an overview of it:
  - its stages or layers, and the data that each one passes to the next;
  - its public API and the code that calls it;
  - which module imports which (`grep -rn "use crate::"`), and any import that goes
    against the order of the stages;
  - the size of each file (`wc -l`), and the largest functions.

## 3. Check each topic

Check the whole crate for each topic below. Look for specific examples, and note the file
and line. The examples in parentheses come from past reviews. If a topic does not apply,
such as concurrency in a crate without threads, skip it and say so.

1. **Boundaries and dependencies.** Do the modules form layers, and do all imports follow
   the order of the layers? Look for cycles, an early stage that imports a later one,
   internals that are accessible through the public API, and external crates that are too
   large for what they are used for.
2. **Responsibilities.** Is there a written rule that says where each kind of logic
   belongs, and does the code follow it? Look for logic in the wrong layer, modules with
   unrelated responsibilities, and helpers that belong in a shared lower layer.
   (Validation in the parser; no written rule at all.)
3. **Duplication.** Is a lookup, rule, index or conversion written more than once? Compare
   the copies, because they often already differ. (A reference resolved in three places;
   field indexes built eight times.)
4. **The data model.** Do the types fit the domain and the code that uses them? Look for:
   - a central model that allows states that the domain forbids, so that checks for them
     are spread across the crate (`/review-standard` covers the invalid states of a single
     type);
   - enums with variants for unrelated purposes, and flags that switch a mode;
   - placeholder values used instead of a missing value;
   - items identified by position where the users of the crate need stable ids;
   - raw input stored where a resolved value is needed;
   - types from an earlier stage that appear in the output.
5. **Completeness.** Does every kind of input reach the code that handles it? List the
   kinds that the crate accepts and trace each one. Cases can be missed when two lists must
   be kept in sync, or when a `_` arm silently accepts a kind that was added later. (A kind
   of input that was accepted without any check.)
6. **One input, several contexts.** If something is computed once per context (per caller,
   per subject, per kind), is each result kept, and is each finding reported only once?
7. **Errors and reporting.** Is every failure handled in the same way, with the same
   wording, and reported to someone who can act on it? Look for errors that are ignored,
   reported twice, or worded differently for the same cause.
8. **State and ownership.** Where is the mutable state, what changes it, and in what order?
   Look for shared state passed through many layers, caches that can become outdated, and
   clones or reference counting used because no owner is clearly defined.
9. **Performance.** Does the structure itself limit the amount of work, or does the code
   rely on separate fixes for each problematic input? Look for indexes rebuilt on each use,
   work repeated for each context, and quadratic loops on realistic input sizes. Prefer
   indexes that are built once with the data, and counters that a test can compare for
   inputs of size n and 2n.
10. **Testability.** Do the tests verify the rules that the crate must follow, and can you
    test a part without the whole crate? Look for rules without a test, tests that only
    check that the code runs, and parts that a test cannot isolate.
11. **The next step.** Take the next planned step, or the next likely feature, and work out
    how it would fit in the current structure. What would it have to change, work around or
    duplicate? If the step breaks an assumption that the whole crate relies on, report that
    as a finding.
12. **Size and names.** Which files and functions are much larger than the others, and how
    could they be split? Do the names of modules and types still match the concepts that the
    crate uses?

Also list the parts that work well, so that the fixes do not change them.

## 4. Confirm each finding

A finding must have a specific consequence. For each one:

1. Try to disprove it. Look for a check elsewhere, a caller that never passes that input,
   or a type that makes it impossible. If you find one, drop the finding.
2. If it is easy, demonstrate it by running the code. Use a test or the crate's
   command-line tool with the smallest input that is wrongly accepted, is reported twice or
   takes quadratic time. Keep these inputs in the scratchpad and name them in the report.
3. Mark it **confirmed** if you demonstrated it by running the code, or **read** if you
   only read the code.

## 5. Report

List the findings, starting with the one that is most valuable to fix. For each one, give:

- the problem, in one or two sentences, with file and line;
- its specific consequence: the input and the wrong result, the repeated work, or the copy
  that differs;
- the evidence: confirmed (with the input) or read;
- the fix, and its size: small, medium or large;
- when to fix it: now, before a planned step (name it), the next time someone changes that
  part, or not at all.

Then add a "Fine as is" section with the parts that work well, and a proposed plan. In the
plan, list the fixes in the order to make them. If a fix depends on another one, list
the other one first.

Use plain language, so that the user can make decisions from the report.

## 6. Discuss, then record the plan

- Do not change any code during the review.
- Give the report to the user. Then ask about each fix that needs a decision, one at a time,
  and start with your recommendation. Explain any term that the user asks about, such as
  "work counter".
- Record what the user approves in a place where the next session will find it, such as the
  project's to-do list or handoff notes. Include the approved fixes in order, and the
  findings left for later. Commit that note.
- Treat each approved fix as a separate task, verified and committed separately. When you
  split a large file, only move code in that commit, and check it by comparing the tokens of
  the old file with those of the new files.
