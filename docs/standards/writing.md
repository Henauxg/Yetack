# Writing documentation

These rules apply to every page of documentation: READMEs, guides, design documents, specs and skills. The sections "Words" and "Sentences" also apply to code comments, commit messages, pull requests and the messages that a program prints. [rust/documentation.md](rust/documentation.md) has more rules for the doc comments of Rust code.

The goal is that a reader who is new to the project understands each sentence the first time.

## Content

- Start a page with what it is about. Say who needs it if that is not obvious. Leave out introductions that only announce what follows, and summaries that repeat it.
- Write what the reader needs to know or do. Leave out what they can easily see in the code. Keep the page as short as its content allows.
- Explain each fact in one place, and link to it from the other pages. A page that is read alone, such as a skill, can repeat what it needs.
- Describe the current state. The history belongs in the commit messages. This does not apply to a changelog, a decision record, a spec, a design document or a plan.
- Give the reason for a rule that a reader could question. One short sentence is usually enough.
- Check every command, option, path and name against the code before you write it.
- Describe behavior, and refer to files and modules. Mention a type, a function or a constant of the project's code only if the reader needs to find it, because no tool reports a name that is out of date.

## Words

- **Use the usual technical term.** Do not replace it with a paraphrase, even to sound simpler. Write "immutable", "string", "timeout" or "keyword-only" if that is what you mean.
- **Use common words.** Write "use" instead of "leverage".
- **Use the same word for the same part of the project** on every page. If something is called a "worktree" once, do not call it a "folder" or a "copy" later.
- **Do not invent terms.** If you need a term that the reader may not know, explain it the first time you use it.
- **Do not use metaphors**, such as "code smell", "seam", "lens", "lives in" or "load-bearing". Say what happens.
- **Use verbs that describe the action.** A script "prints", "deletes" or "returns". It does not "know", "want" or "promise".
- **Leave out words that add no information**, such as "simply", "just", "robust", "seamless", "powerful" and "crucial".

## Sentences

- Write complete sentences with a subject and a verb. In a list or a table, short fragments are fine if they all have the same form.
- If the reader needs to know who or what acts, name it: "The script deletes the branch" instead of "The branch is deleted".
- Express one idea per sentence. Do not add a second idea after a dash, a semicolon or ", and so does".
- Give instructions in the imperative: "Run the tests before you commit".
- Put the condition first if the reader must know it before they act: "If the build fails, run it again without `-q`". A short condition, or one with "only if", can follow the instruction.
- State a reason with "because", and a purpose with "to" or "so that".
- Say what to do. Add what not to do only if the reader is likely to do it. Avoid the pattern "It is X, not Y".
- Do not write slogans or build up to a surprise. A sentence that sounds clever is usually harder to understand.
- Do not use em-dashes.

| Rule | Avoid | Write |
| --- | --- | --- |
| Usual technical term | A value among a few is an `Enum`, not a `str`. | Use an `Enum` instead of a `str` for a value from a fixed set. |
| No metaphors | A finding is a concrete consequence, not a smell. | A finding must have a specific consequence. |
| Complete sentences | Not after each change, nor before each commit. | You do not need to build the APK after each change or before each commit. |
| One idea per sentence | Style is out of scope: `/review-standard` checks it. | This skill does not check style. Use `/review-standard` for that. |
| Name what acts | When it stops, nothing was merged. | If the script stops, it has not merged anything. |

## Structure

- **Choose headings that describe the content**, so that a reader can find a topic from the headings alone. Write "Pass booleans by name" instead of "Yes or no goes by name".
- **Choose the format that fits the content:** a numbered list for steps, a bullet list for independent items, a table to compare items by the same properties, and paragraphs for an explanation.
- **Give an example** if a rule or a command is hard to describe. Put commands and code in code blocks that the reader can copy.
- **Split a long list item** into sub-items or a paragraph of its own.

## When you edit a page

- Follow the existing structure and terms of the page, unless they are what you want to change.
- If you only want to improve the wording, keep the meaning. Requirements, conditions, exceptions and numbers must stay the same. Words such as "must", "should" and "may" must keep the same strength.
- If you rename a heading, update the links to it.
- Read the page again from the start, as a new reader would. Rewrite each sentence that you have to read twice.
