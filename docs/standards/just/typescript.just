# The recipes for TypeScript code. The README.md beside this file says how to use them.
# SPDX-License-Identifier: MIT

# The names in the file, without its comments, as `deno lint` takes them.
deno_lint_rules := replace_regex(trim(replace_regex(read(source_directory() / "../typescript/lint_rules.txt"), '(?m)#.*$', '')), '\s+', ',')

# Without a settings file, Deno formats and checks far more than the scripts.
[private]
needs-deno-settings:
    @{{ if path_exists(justfile_directory() / "deno.json") == "true" { "" } else if path_exists(justfile_directory() / "deno.jsonc") == "true" { "" } else { error("add a deno.json that says which files to check: docs/standards/typescript/README.md shows one") } }}

deno_settings := if path_exists(justfile_directory() / "deno.json") == "true" { "deno.json" } else { "deno.jsonc" }

# Relative to the project's root, because the absolute path can contain an apostrophe, which sh and
# PowerShell escape in different ways.
typescript_standard := trim_start_match(replace(source_directory(), '\', '/'), replace(justfile_directory(), '\', '/') + "/") / "../typescript"

# Fails if the settings lack a compiler option of the standard. `deno check` would skip the file,
# because projects exclude the folder that it is in. Without `--config`, Deno would take the
# settings that are nearest to the file.
[private]
check-deno-options: needs-deno-settings
    deno run --quiet --no-prompt --frozen --config {{ deno_settings }} --check {{ quote(typescript_standard / "compiler_options.ts") }}

# The second `deno lint` checks the rules that the project's settings include, because
# `--rules-include` replaces that list.

# Checks the format, the rules and the types of the TypeScript code.
check-ts: check-deno-options
    deno fmt --quiet --check
    deno lint --quiet --rules-include={{ deno_lint_rules }}
    deno lint --quiet
    deno check --quiet --frozen

# Formats the TypeScript code.
fmt-ts: needs-deno-settings
    deno fmt --quiet
