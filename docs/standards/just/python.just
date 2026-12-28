# The recipes for Python code. The README.md beside this file says how to use them.
# SPDX-License-Identifier: MIT

python := if os() == "windows" { "python" } else { "python3" }

# The files or folders to check.
python_code := "."

# More arguments for ty, such as `--extra-search-path scripts/shared` for a folder that the code adds to its path.
ty_args := ""

# Relative to the project's root, because the absolute path can contain an apostrophe, which sh and
# PowerShell escape in different ways.
python_standard := trim_start_match(replace(source_directory(), '\', '/'), replace(justfile_directory(), '\', '/') + "/") / "../python"

# The folder of ruff and ty. A Nix shell names its own in `PYTHON_TOOLS`.
nix_python_tools := env("PYTHON_TOOLS", "")
python_tools := if nix_python_tools != "" { nix_python_tools } else if os() == "windows" { python_env / "Scripts" } else { python_env / "bin" }

# Windows cannot replace an environment that WSL made in the same checkout, so each system has its own.
python_env := ".python-tools" / os()

ruff_settings := python_standard / "ruff.toml"
ty_settings := python_standard / "ty.toml"

# Installs the pinned versions of ruff and ty for this checkout, unless a Nix shell has them.
[private]
python-tools $UV_PROJECT_ENVIRONMENT=(justfile_directory() / python_env):
    @{{ if nix_python_tools == "" { "uv sync -q --frozen --project '" + python_standard + "'" } else { "" } }}

# ty takes the code for one system at a time.

# Checks the format, the rules and the types of the Python code.
check-python: python-tools
    {{ python_tools }}/ruff format -q --check --config '{{ ruff_settings }}' {{ python_code }}
    {{ python_tools }}/ruff check -q --config '{{ ruff_settings }}' {{ python_code }}
    {{ python_tools }}/ty check --config-file '{{ ty_settings }}' --python-platform linux {{ ty_args }} {{ python_code }}
    {{ python_tools }}/ty check --config-file '{{ ty_settings }}' --python-platform darwin {{ ty_args }} {{ python_code }}
    {{ python_tools }}/ty check --config-file '{{ ty_settings }}' --python-platform win32 {{ ty_args }} {{ python_code }}

# Formats the Python code, and sorts its imports.
fmt-python: python-tools
    {{ python_tools }}/ruff check -q --select I --fix --config '{{ ruff_settings }}' {{ python_code }}
    {{ python_tools }}/ruff format -q --config '{{ ruff_settings }}' {{ python_code }}
