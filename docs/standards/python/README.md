# Python coding standard

These ten rules apply to all Python code. `just check-python` runs the tools, and `/review-standard` checks what the tools cannot. The table shows how each rule is checked.

| Rule | Checked by |
| --- | --- |
| [1. Enable every rule of ruff and ty](#1-enable-every-rule-of-ruff-and-ty) | tools; review for the reasons, and for ignores that cover more than one line |
| [2. Annotate all types](#2-annotate-all-types) | tools; review for values from `json` and `argparse` |
| [3. Use dataclasses for structured data](#3-use-dataclasses-for-structured-data) | review |
| [4. Make invalid states unrepresentable](#4-make-invalid-states-unrepresentable) | review; `ty` for missing cases |
| [5. Do not hide errors](#5-do-not-hide-errors) | tools; review for long `try` blocks, `contextlib.suppress`, and errors converted to `None` |
| [6. Do not use `assert` outside tests](#6-do-not-use-assert-outside-tests) | tools |
| [7. Avoid shared mutable state](#7-avoid-shared-mutable-state) | review; `ruff` for `global` and mutable defaults |
| [8. Pass booleans by name](#8-pass-booleans-by-name) | tools for `True` and `False`; review for other values |
| [9. Handle files and commands safely](#9-handle-files-and-commands-safely) | tools; review for timeouts, commands passed as a single string, and paths stored as `str` |
| [10. Write scripts without dependencies](#10-write-scripts-without-dependencies) | review |

Before you write a new script or tool in Python, read the [rule on when to use Python](../develop.md#commands). It asks for TypeScript when possible.

## 1. Enable every rule of ruff and ty

`ruff` formats and lints the code, and `ty` checks the types. All their stable rules are enabled as errors, except those that [ruff.toml](ruff.toml) and [ty.toml](ty.toml) disable with a reason.

Fix the code if you can, and ignore a rule only if you cannot. An ignore comment must apply to a single line, name the rule and give a reason. Do not ignore a rule for a range of lines or a whole file. For `ty`, use the same format with `ty: ignore`:

```python
import scope  # ruff: ignore[module-import-not-at-top-of-file] the path is set above
```

## 2. Annotate all types

- Annotate every parameter and return value, including the element types of a `list` or a `dict`.
- Do not use `Any`. Use `object` for a value of unknown type, because `ty` then requires a check before the value is used.
- Do not use `cast`, because the type checker trusts it without any verification.
- `argparse` returns untyped values. Pass each one to a function with annotated parameters.

Do not repeat in a docstring what the name and the types already say.

## 3. Use dataclasses for structured data

Use a frozen dataclass to group related values. Do not use a `dict` with a fixed set of keys, or a tuple where each position has a meaning. Use a `dict` only when the keys are not known until the program runs.

A tuple is acceptable in two cases: a function that returns two values and whose name describes both, and the rows of a table that a loop unpacks immediately.

The fields must be immutable too: use a `tuple`, a `frozenset` or a `Mapping` instead of a `list`, a `set` or a `dict`.

Convert JSON, command output and saved files to such a type as soon as you read them. Convert them back to a `dict` only when you write them:

```python
@dataclass(frozen=True)
class Package:
    name: str
    folder: Path


def package_from(about: object) -> Package:
    match about:
        case {"name": str(name), "manifest_path": str(manifest)}:
            return Package(name, Path(manifest).parent)
        case _:
            raise Stop(f"a package that cannot be read: {about}")
```

## 4. Make invalid states unrepresentable

- Use an `Enum` instead of a `str` for a value from a fixed set.
- If each case has different data, use a union of dataclasses instead of one class with optional fields. If several values are always present or absent together, group them in their own dataclass, and store it in a single optional field.
- Handle the cases with `match` instead of a chain of `if`, so that `ty` reports any case that is not handled. End with `case _: assert_never(value)`, which also raises an error at runtime.
- Use a `NewType` for ids, such as a commit hash, so that `ty` reports any other string used in their place.

## 5. Do not hide errors

- Catch the specific exception that you expect. Use `except Exception` only at the top level of a program that must keep running, such as a server.
- Put only the lines that can raise the exception in the `try` block.
- When you raise a new exception from an `except` block, use `raise ... from` to keep the original one.
- If a function returns `None` on error, document it. The caller must handle `None` differently from an empty result.
- Code in a `finally` block must not raise an exception that hides the original one.

## 6. Do not use `assert` outside tests

`python -O` removes `assert` statements. Raise an exception instead.

## 7. Avoid shared mutable state

- Define only constants at module level: a `tuple`, a `frozenset`, or a dictionary annotated as `Mapping`. Pass a function what it needs as parameters, and return its results.
- Importing a module must have no side effects. Start the work of a script in `main()`. There is one exception: a script that is run by its path may first add the folders of its modules to `sys.path`.
- Do not use a mutable default value such as `[]`. Use `None` or a tuple.

## 8. Pass booleans by name

Declare `bool` parameters as keyword-only, after `*`, so that calls are readable: `merge(branch, unfinished=True)`. Also pass the `bool` fields of a dataclass by name.

## 9. Handle files and commands safely

- Use `Path` for paths instead of `str`. A path printed by git may stay a string until the program opens the file.
- Pass `encoding="utf-8"` when you read or write text, because Windows uses a different default.
- Pass a command as a list of arguments, and never run it through a shell. Always set `check=` and `timeout`. If a command has no timeout, explain why in a comment.

## 10. Write scripts without dependencies

A script uses only the standard library, so that it runs without installing anything. The only exception is a library that exists only for Python: pin its version. The tests of a script use `unittest`. An application may use packages, including `pytest`, if their versions are pinned.

`ruff` and `ty` are development tools. [uv.lock](uv.lock) pins their versions and hashes, and `just check-python` installs them with uv. A project's Nix shell can get the same versions from [tools.nix](tools.nix), as [the page on the recipes](../just/README.md#python-code) says.
