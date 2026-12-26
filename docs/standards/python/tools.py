"""Installs the versions of ruff and ty that `requirements.txt` names, in `.python-tools` of the
folder it runs in. It does nothing when they are there already. SPDX-License-Identifier: MIT
"""

import os
import subprocess
import sys
from pathlib import Path

REQUIREMENTS = Path(__file__).with_name("requirements.txt")
FOLDER = Path(".python-tools")
PYTHON = FOLDER / ("Scripts/python.exe" if os.name == "nt" else "bin/python")
SECONDS = 300


def main() -> int:
    installed = FOLDER / "installed.txt"
    wanted = REQUIREMENTS.read_text(encoding="utf-8")
    # Another system's Python can share the folder, as in WSL.
    if PYTHON.exists() and installed.exists() and installed.read_text(encoding="utf-8") == wanted:
        return 0
    print(f"Installing {', '.join(wanted.split())} in {FOLDER}")
    pip = ("-m", "pip", "install", "-q", "--disable-pip-version-check", "-r", str(REQUIREMENTS))
    try:
        try:
            # `--clear` leaves what cannot be removed, such as a link that WSL made, for Windows.
            subprocess.run(
                [sys.executable, "-m", "venv", "--clear", str(FOLDER)], check=True, timeout=SECONDS
            )
        finally:
            # Also after a failure, so that git ignores what it leaves.
            FOLDER.mkdir(exist_ok=True)
            (FOLDER / ".gitignore").write_text("*\n", encoding="utf-8")
        subprocess.run([str(PYTHON), *pip], check=True, timeout=SECONDS)
    except (OSError, subprocess.SubprocessError) as error:
        print(f"python tools: {error}", file=sys.stderr)
        return 1
    # Last, so that an installation that stopped halfway starts again.
    installed.write_text(wanted, encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
