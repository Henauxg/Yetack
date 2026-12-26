---
name: review-documentation
description: Review documentation for accuracy and clear writing, for a pull request, a branch, the working tree or a path. Checks that READMEs, guides, specs and other Markdown pages match the code, and that they follow the project's writing guideline. With the `fix` argument, correct the errors and the wording, in passes, and keep the meaning of everything that is correct. Use when asked to review or proofread documentation, check whether it is up to date, rewrite it in plainer language, or remove wording that sounds AI-generated. For code and its comments, use the review and review-standard skills.
license: MIT, in LICENSE.txt
---

# Review documentation

This skill checks that documentation is correct and easy to understand. With `fix`, it
also corrects the pages.

The rules are in `writing.md`. Use the project's copy, usually
`docs/standards/writing.md`. If the project has none, use the file that comes with this
skill, at `../../standards/writing.md` relative to the skill's folder.

## Arguments

`/review-documentation [fix] [target]`

- `fix`: correct the pages, in several passes (see below). Without it, only report.
- `target`: what to review:
  - nothing: the changes of the current branch. This includes the commits since it left
    the default branch, uncommitted changes and untracked files;
  - a pull request number or URL: its changes compared to its base;
  - a branch or a commit range: `main..feature`;
  - a path (a file or a directory): all of its pages, including unchanged text.

## What to review

- Review Markdown files and other pages of documentation. Skip license files, generated
  files, and the files copied from dev-standards, which
  `docs/standards/dev-standards.json` lists. Do not review code comments.
- When you review changes, judge the wording of the changed sentences only. Also look for
  statements elsewhere in the documentation that the change makes wrong. A change to the
  code can do this too.
- In a page that quotes another source, such as a license or a specification, do not
  change the quotation.

## 1. Collect the pages

`scope.py`, in the folder of the `review` skill next to this one, lists the changed files
and the command that shows their changes. Run it with `python3` (or `python`, depending on
your system) and the target. Omit the target to review the current branch. For a
path, the script lists every file in it. Keep only the documentation.

When you review changes, search the rest of the documentation for the names of the
commands, options, files and steps that changed. The pages that mention them may now
be outdated.

Read `writing.md`, then read each page completely.

## 2. Check that the pages are correct

Compare each statement with the code. Check at least:

- commands, options and recipes: they exist and do what the page says. Run a command if it
  is safe and fast, for example with `--help`;
- paths, links and anchors: the target exists;
- names, default values, limits and version numbers: they match the code;
- behavior: the code does what the page describes;
- instructions: the steps are complete, and a new reader can follow them in this order;
- contradictions between two pages.

If the code and the page disagree, find out which one is right from the specs, the tests
and the commit messages. If you cannot tell, report the finding as one that needs a
decision.

A spec, a design document or a plan can describe something that is not built yet. Do not
change it to match the code, and do not report what is only missing from the code. If the
code does something different from what the page says, report a finding that needs a
decision.

## 3. Check the writing

Go through the rules of `writing.md` one at a time, and compare each page with them. Report
a sentence only if you can name the rule it breaks and write a better version. Do not
report a sentence because you would have written it differently.

## 4. Report

Write one entry per finding, grouped by file. In each file, list the factual errors
first:

```
docs/setup.md:14  wrong
  The page says that the server listens on port 8080. The default is 3000
  (`crates/server/src/config.rs`).
  Fix: "The server listens on port 3000."

docs/setup.md:31  writing.md, "Sentences"
  "Not needed on Linux, nor in a container."
  Fix: "You can skip this step on Linux and in a container."
```

If the same problem occurs many times in a page, write one entry with two or three examples
and the number of occurrences. At the end, list separately the findings that need a
decision (see below).

If you find nothing, say so, and still list the pages you read and what you checked.

## Fix mode

Before the first fix, save a copy of each page outside the repository, because the pages
may already have uncommitted changes. With `fix`, repeat these steps:

1. **Review** the current state of the target (steps 2 and 3).
2. **Stop** if this pass finds nothing to fix.
3. **Fix** each finding that does not need a decision. Keep the meaning of every sentence
   that is correct: requirements, conditions, exceptions and numbers must stay the same, and
   words such as "must", "should" and "may" must keep the same strength. Do not rewrite
   sentences that already follow the rules.
4. **Compare** each page with its saved copy, one sentence at a time:
   - no rule, condition or exception is missing, added or changed, except where you
     corrected an error;
   - code blocks, commands, paths and options are the same, except where you corrected an
     error;
   - links and anchors still work, including links from other pages to a renamed heading.
5. **Continue** with the next pass, which also reviews the fixes.

Stop after five passes, or if a finding comes back after a fix. Then run the project's
checks for its documentation, if it has any. Report what remains and why. Do not commit,
because the caller decides when to do that.

## Findings that need a decision

Report these without fixing them:

- the page and the code disagree, and it is not clear which one is right;
- a sentence can be understood in two ways, and the code does not show which one is meant;
- a page should be deleted, split or merged with another one;
- several pages explain the same fact, and one of the explanations should be removed;
- a term that is used across the project should be renamed.

At the end, ask the user about each one, and give your recommendation.

## Final report in fix mode

- the factual errors that you corrected: file and line, and what was wrong;
- a summary of the changes in wording, with a few examples of the text before and after;
- what remains, and why;
- the commands you ran and their results.
