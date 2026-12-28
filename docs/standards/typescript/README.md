# TypeScript standard

These thirteen rules apply to scripts, command-line programs and tests. The code of a web page or of an app's web view can be JavaScript, and is not covered. `just check-ts` runs the tools, and `/review-standard` checks what the tools cannot. The table shows how each rule is checked.

| Rule | Checked by |
| --- | --- |
| [1. Use Deno, not Node](#1-use-deno-not-node) | review; tools for Node's global names |
| [2. Write TypeScript, not JavaScript](#2-write-typescript-not-javascript) | review |
| [3. Format, lint and check with Deno](#3-format-lint-and-check-with-deno) | tools; review for the reasons of ignored rules, and for ignores that cover a whole file |
| [4. Describe the data with types](#4-describe-the-data-with-types) | tools for `any`, `!` and most return types; review for the rest |
| [5. Make invalid states unrepresentable](#5-make-invalid-states-unrepresentable) | review; tools for missing cases |
| [6. Do not hide errors](#6-do-not-hide-errors) | review; tools for empty blocks, and for `throw` in a `finally` block |
| [7. Wait for every promise](#7-wait-for-every-promise) | review |
| [8. Avoid shared mutable state](#8-avoid-shared-mutable-state) | review |
| [9. Pass booleans by name](#9-pass-booleans-by-name) | tools for `true` and `false`; review for other values |
| [10. Give only the permissions that a program needs](#10-give-only-the-permissions-that-a-program-needs) | review |
| [11. Avoid packages, and pin those you use](#11-avoid-packages-and-pin-those-you-use) | tools for the lock file and for addresses in imports; review for the rest |
| [12. Start other programs safely](#12-start-other-programs-safely) | review |
| [13. Write tests with `Deno.test`](#13-write-tests-with-denotest) | review |

## 1. Use Deno, not Node

Run the code with Deno. Node's modules are part of Deno, with the `node:` prefix, but Deno ignores some of their options without an error, such as `maxRetries` of `rm`.

## 2. Write TypeScript, not JavaScript

By default, Deno does not check the types of `.js` and `.mjs` files.

## 3. Format, lint and check with Deno

Import the [shared recipes](../just/README.md#typescript-code), and add a `deno.json` at the project's root:

```json
{
  "exclude": ["target", ".claude", "docs/standards", "web"],
  "fmt": { "include": ["**/*.ts"], "lineWidth": 100 },
  "compilerOptions": {
    "exactOptionalPropertyTypes": true,
    "noFallthroughCasesInSwitch": true,
    "noImplicitReturns": true,
    "noUncheckedIndexedAccess": true,
    "noUnusedLocals": true,
    "noUnusedParameters": true
  }
}
```

- Under `exclude`, list build folders, folders that contain other worktrees, the files copied from dev-standards, and the code of web pages, here `web`. `deno check` also reads the files that git ignores, and `deno lint` also reads `.js` files.
- Keep `include`. Without it, Deno also formats Markdown, JSON, HTML and CSS files.
- Keep all the `compilerOptions`. `deno.json` cannot take them from another file, so `just check-ts` fails if one is missing. It also fails if `strict` is off. Deno turns `strict` on by default.
- With `noUncheckedIndexedAccess`, the type of `list[0]` includes `undefined`, so the code must handle an empty list. TypeScript does not report an `undefined` in a template string. Check such a value before you put it in one.
- `just check-ts` uses the lint rules that Deno recommends and those in [lint_rules.txt](lint_rules.txt).
- Fix the code if you can, and ignore a lint rule only if you cannot. An ignore comment must apply to a single line, name the rule and give a reason: `// deno-lint-ignore no-explicit-any -- <reason>`. To turn a rule off in the whole project, rename `deno.json` to `deno.jsonc`, list the rule under `lint.rules.exclude`, and give the reason in a comment there.
- To ignore a type error, write `// @ts-expect-error: <reason>` above the line. Do not use `@ts-ignore`, because TypeScript does not report it when it is no longer needed.
- Add `* text=auto eol=lf` to `.gitattributes`, because `deno fmt --check` refuses Windows line endings.

## 4. Describe the data with types

- Use an `interface` with `readonly` fields for values that belong together. Use a `Map` when the keys are not known until the program runs.
- Do not look up a text that the program reads in an object or a `Record`, because every object also has inherited keys, such as `constructor`. Use a `Map`.
- Use a `Record` when the keys are a union, such as `Record<State, string>`, because TypeScript then reports a missing key.
- Declare the lists, sets and maps that a function only reads as `readonly T[]`, `ReadonlySet` and `ReadonlyMap`.
- Declare the return type of each function that has a name. An arrow function that is passed directly to a call needs none. For arrow functions, the lint rules report a missing type only on those in an `export const`, so check the others yourself.
- Use `unknown` instead of `any` for a value of unknown type, such as the result of `JSON.parse`. Check it and convert it to a type of the program as soon as you read it:

  ```ts
  interface Package {
    readonly name: string;
    readonly folder: string;
  }

  function packageFrom(about: unknown): Package {
    if (
      typeof about === "object" && about !== null &&
      "name" in about && typeof about.name === "string" &&
      "manifest_path" in about && typeof about.manifest_path === "string"
    ) {
      return { name: about.name, folder: dirname(about.manifest_path) };
    }
    throw new Error(`a package that cannot be read: ${JSON.stringify(about)}`);
  }
  ```

- Do not use `as` to give a value a type, because TypeScript trusts it without a check. Three uses are fine: `as const`, `as unknown`, and the creation of an id (rule 5). Any other use needs a comment with the reason.
- A function that returns `value is T` must check every field, because TypeScript trusts it too. `Array.isArray` gives an `any[]`, so declare the result as `readonly unknown[]`, or pass its items to a function that takes `unknown`.

## 5. Make invalid states unrepresentable

- Use a union such as `"done" | "failed"` instead of a `string` for a value from a fixed set. Do not use `enum`, because a union does the same with ordinary strings.
- If each case has different data, use a union of types that share a field such as `kind`, instead of one type with optional fields:

  ```ts
  type Ran =
    | { readonly kind: "ended"; readonly code: number }
    | { readonly kind: "too slow"; readonly seconds: number };
  ```

- Handle the cases with a `switch`, and let TypeScript report a missing one. If every case returns, the function's return type is enough. Otherwise, end with a `default` that TypeScript accepts only if no case is left:

  ```ts
  default:
    throw new Error(`unknown case: ${ran satisfies never}`);
  ```

- Give an id, such as a commit hash, a type of its own, so that TypeScript refuses any other string in its place: `type Commit = string & { readonly kind: "commit" }`. Use `as Commit` only where the id enters the program, for example where you read the output of git. The value must already be a `string`, because `as Commit` also accepts `undefined`.

## 6. Do not hide errors

- Put only the lines that can throw the error in the `try` block. A `return` of the result can stay there. If the result is a promise, write `return await`, because otherwise the `catch` block does not get its error.
- Handle only the error that you expect, and throw every other one again: `if (!(error instanceof Deno.errors.NotFound)) throw error;`. If any error has the same meaning for the program, say so in a comment or in the function's documentation.
- If a `catch` block throws a new error, keep the original one: `throw new Error("...", { cause: error })`.
- If a function returns `null` or `undefined` on error, say so in its documentation. The caller must handle it differently from an empty result.
- Code in a `finally` block must not throw an error that hides the original one. Catch the error there and print it.

## 7. Wait for every promise

Use `await` on each promise, or return it outside of a `try` block. Otherwise the program can end before the work does, and an error in it ends the program at an unrelated place. Neither Deno's lint rules nor the type check find a forgotten `await`.

Use `Promise.all` for work that can run at the same time.

## 8. Avoid shared mutable state

- Define only constants at the top level of a module, and give lists, sets and maps there a read-only type. Pass a function what it needs as parameters, and return its results. Only a value that a listener for a signal or for `unload` needs can change there, with a comment that says so.
- A regular expression with the flag `g` or `y` keeps its position in `lastIndex`. If it is at the top level, set `lastIndex` before the first `exec` or `test` of each search.
- Importing a module must have no side effects. Start the work of a program at the end of its file, with `if (import.meta.main) await main();`. A test file can look for the programs that it needs, to decide which tests to ignore.

## 9. Pass booleans by name

Pass a boolean in an object, so that calls are readable: `merge(branch, { unfinished: true })`. If a function of a library takes a boolean by position, give the value a name first, such as `const LITTLE_ENDIAN = true`.

## 10. Give only the permissions that a program needs

Write the permissions in the recipe that runs the program:

```just
# Writes the report.
report:
    deno run --no-prompt --allow-read --allow-write=target --allow-net=127.0.0.1 scripts/report.ts
```

- Do not use `-A` or `--allow-all`. If a program cannot work without it, give the reason in a comment.
- Limit `--allow-write` to folders and `--allow-net` to hosts. If a test needs the network, give it only `--allow-net=127.0.0.1`.
- Limit `--allow-run` to a list of programs, such as `--allow-run=git`, because Deno does not limit what they do.
- If Deno refuses to start a listed program because `LD_LIBRARY_PATH` is set, pass `env: { LD_LIBRARY_PATH: "" }` to `Deno.Command`. Do not remove the list.
- Add `--no-prompt`. Without it, Deno waits for an answer in a terminal if a permission is missing.

## 11. Avoid packages, and pin those you use

- First use what Deno includes, then its [standard library](https://jsr.io/@std). Ask the user before you add any other package.
- Add a package with `deno add`, such as `deno add jsr:@std/csv`, and commit `deno.lock`. Do not import code from an `https:` address.

## 12. Start other programs safely

- Pass the arguments as a list to `Deno.Command`. Do not use `shell: true` of `node:child_process`, because the shell can split or change the arguments.
- Check the exit code, because `Deno.Command` does not throw an error when the program fails. If the exit code does not matter, give the reason in a comment.
- Set a time limit with `signal: AbortSignal.timeout(...)`. If the program takes longer, `output` returns a result whose `success` is `false`, without an error. If a program has no limit, give the reason in a comment. A program that a test starts needs none if the test runner ends slow tests.
- Use `await` with `output`, because `outputSync` ignores the limit without an error. `output` also waits for the programs that the command started, if they keep its output open. The wait can then last longer than the limit.

## 13. Write tests with `Deno.test`

- Name the files `<name>.test.ts` or `<name>_test.ts`, so that `deno test` finds them.
- `--filter` does not look at the steps of a test, and the command succeeds even if it runs no test. Check the number of tests that ran.
