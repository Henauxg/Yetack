# The recipes for Python code. The README.md beside this file says how to use them.
# SPDX-License-Identifier: MIT

python := if os() == "windows" { "python" } else { "python3" }

# The files or folders to check.
python_code := "."

# More arguments for ty, such as `--extra-search-path scripts/shared` for a folder that the code adds to its path.
ty_args := ""

python_standard := source_directory() / "../python"
python_tools := if os() == "windows" { ".python-tools/Scripts" } else { ".python-tools/bin" }

ruff_settings := python_standard / "ruff.toml"
ty_settings := python_standard / "ty.toml"

# Installs the pinned versions of ruff and ty for this checkout.
[private]
python-tools:
    @{{ python }} -B '{{ python_standard / "tools.py" }}'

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
