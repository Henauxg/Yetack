"""Downloads Microsoft's onnxruntime wheel from PyPI, checks its SHA-256, and copies out the DLLs.

python -I get_onnx_runtime.py <version> <folder for the wheel> <folder for the DLLs>
"""

import hashlib
import http.client
import json
import sys
import urllib.request
import zipfile
from dataclasses import dataclass
from pathlib import Path

WHEEL_END = "cp313-cp313-win_amd64.whl"
SECONDS = 60


class DownloadError(Exception):
    """A reason to stop, for the user."""


@dataclass(frozen=True)
class Wheel:
    filename: str
    url: str
    sha256: str


def wheel_from(about: object) -> Wheel:
    match about:
        case {
            "filename": str(filename),
            "url": str(url),
            "digests": {"sha256": str(sha256)},
        }:
            return Wheel(filename, url, sha256)
        case _:
            raise DownloadError(f"PyPI describes a file that cannot be read: {about}")


def list_wheels(version: str) -> tuple[Wheel, ...]:
    address = f"https://pypi.org/pypi/onnxruntime/{version}/json"
    with urllib.request.urlopen(address, timeout=SECONDS) as response:
        about: object = json.load(response)
    match about:
        case {"urls": list(files)}:
            return tuple(wheel_from(file) for file in files)
        case _:
            raise DownloadError(f"PyPI lists no files for onnxruntime {version}")


def find_wheel(version: str) -> Wheel:
    for wheel in list_wheels(version):
        if wheel.filename.endswith(WHEEL_END):
            return wheel
    raise DownloadError(f"onnxruntime {version} has no wheel that ends with {WHEEL_END}")


def download(wheel: Wheel, path: Path) -> None:
    if not wheel.url.startswith("https://"):
        raise DownloadError(f"PyPI gives an address that is not https: {wheel.url}")
    with urllib.request.urlopen(  # ruff: ignore[suspicious-url-open-usage] https, checked above
        wheel.url, timeout=SECONDS
    ) as response:
        path.write_bytes(response.read())


def check(wheel: Wheel, path: Path) -> None:
    digest = hashlib.sha256(path.read_bytes()).hexdigest()
    if digest != wheel.sha256:
        raise DownloadError(f"{path} has the SHA-256 {digest}, and PyPI says {wheel.sha256}")
    print("wheel", wheel.filename, "sha256 ok", digest)


def copy_dlls(path: Path, folder: Path) -> None:
    with zipfile.ZipFile(path) as wheel:
        for name in wheel.namelist():
            if name.startswith("onnxruntime/capi/") and name.endswith(".dll"):
                target = folder / Path(name).name
                target.write_bytes(wheel.read(name))
                print("dll", target.name, target.stat().st_size)


def get_runtime(version: str, wheel_folder: Path, dll_folder: Path) -> None:
    wheel_folder.mkdir(parents=True, exist_ok=True)
    dll_folder.mkdir(parents=True, exist_ok=True)
    wheel = find_wheel(version)
    path = wheel_folder / wheel.filename
    if not path.exists():
        download(wheel, path)
    check(wheel, path)
    copy_dlls(path, dll_folder)


def main() -> int:
    match sys.argv[1:]:
        case [version, wheel_folder, dll_folder]:
            pass
        case _:
            print(__doc__, file=sys.stderr)
            return 2
    try:
        get_runtime(version, Path(wheel_folder), Path(dll_folder))
    except (DownloadError, OSError, http.client.HTTPException, json.JSONDecodeError) as error:
        print(f"onnxruntime: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
