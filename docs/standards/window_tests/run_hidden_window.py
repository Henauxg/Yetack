"""Runs a command without showing its windows: `run_hidden_window.py <program> [arguments]`.

On Windows, the command gets a desktop of its own, where its windows are not on the user's screen
and cannot take the keyboard. All the programs it started end with it, and when this script or the
program that started this script ends. `SHOW_WINDOW=1` runs the command on the user's desktop.
Programs that the command leaves behind then keep running.
SPDX-License-Identifier: MIT
"""

import io
import os
import shutil
import subprocess
import sys
import time
from collections.abc import Callable
from pathlib import Path

# Python raises KeyboardInterrupt only between two waits.
WAIT_SECONDS = 0.2
SECONDS_AFTER_CTRL_C = 5
CHANGED_BY_CMD = frozenset('"%&|<>^)\r\n')


class LaunchError(Exception):
    """A reason not to run the command, in words for whoever ran the script."""


def windows_line(command: list[str]) -> str:
    """The command as Windows takes it. `list2cmdline` quotes only a path with a space, and cmd.exe
    splits others too, such as one with a `&`.
    """
    return f'"{command[0]}" {subprocess.list2cmdline(command[1:])}'


def wait_until(ended: Callable[[float], bool]) -> None:
    """Calls this function, which waits for some seconds, until it returns true. After Ctrl+C, the
    command has some time to clean up.
    """
    last: float | None = None
    while last is None or time.monotonic() < last:
        try:
            if ended(WAIT_SECONDS):
                return
        except KeyboardInterrupt:
            if last is not None:
                raise
            last = time.monotonic() + SECONDS_AFTER_CTRL_C
    raise KeyboardInterrupt


if sys.platform == "win32":
    import ctypes
    from ctypes import wintypes

    GENERIC_ALL = 0x10000000
    SYNCHRONIZE = 0x00100000
    PROCESS_QUERY_LIMITED_INFORMATION = 0x1000
    ERROR_INVALID_PARAMETER = 87
    HANDLE_FLAG_INHERIT = 0x1
    INHERIT_HANDLES = 1
    JOB_OBJECT_EXTENDED_LIMIT_INFORMATION = 9
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE = 0x2000
    STARTF_USESTDHANDLES = 0x100
    STANDARD_HANDLES = (-10, -11, -12)
    WAIT_TIMEOUT = 0x102
    WAIT_FAILED = 0xFFFFFFFF

    class StartupInfo(ctypes.Structure):
        _fields_ = (
            ("size", wintypes.DWORD),
            ("reserved", wintypes.LPWSTR),
            ("desktop", wintypes.LPWSTR),
            ("title", wintypes.LPWSTR),
            ("position_and_size", wintypes.DWORD * 7),
            ("flags", wintypes.DWORD),
            ("show", wintypes.WORD),
            ("reserved_size", wintypes.WORD),
            ("reserved_bytes", wintypes.LPVOID),
            ("standard_handles", wintypes.HANDLE * 3),
        )

    class ProcessInformation(ctypes.Structure):
        _fields_ = (
            ("process", wintypes.HANDLE),
            ("thread", wintypes.HANDLE),
            ("process_id", wintypes.DWORD),
            ("thread_id", wintypes.DWORD),
        )

    class JobLimits(ctypes.Structure):
        _fields_ = (
            ("times", wintypes.LARGE_INTEGER * 2),
            ("flags", wintypes.DWORD),
            ("working_set", ctypes.c_size_t * 2),
            ("active_processes", wintypes.DWORD),
            ("affinity", ctypes.c_size_t),
            ("priority", wintypes.DWORD),
            ("scheduling", wintypes.DWORD),
            ("io_counters", ctypes.c_ulonglong * 6),
            ("memory", ctypes.c_size_t * 4),
        )

    class ProcessBasicInformation(ctypes.Structure):
        _fields_ = (
            ("exit_status", ctypes.c_void_p),
            ("environment", ctypes.c_void_p),
            ("affinity", ctypes.c_size_t),
            ("priority", ctypes.c_void_p),
            ("id", ctypes.c_size_t),
            ("parent_id", ctypes.c_size_t),
        )

    def check(result: int | None) -> int:
        """The result of a Windows function that returns zero when it fails."""
        if result is None or result == 0:
            raise ctypes.WinError(ctypes.get_last_error())
        return result

    def end_programs_with_this_one(kernel32: ctypes.WinDLL) -> None:
        """Puts this process in a job, which the programs it starts join. Windows ends them when
        this process ends in any way, because that closes the only handle of the job.
        """
        job = wintypes.HANDLE(check(kernel32.CreateJobObjectW(None, None)))
        limits = JobLimits(flags=JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)
        kind = JOB_OBJECT_EXTENDED_LIMIT_INFORMATION
        size = ctypes.sizeof(limits)
        check(kernel32.SetInformationJobObject(job, kind, ctypes.byref(limits), size))
        this_process = wintypes.HANDLE(kernel32.GetCurrentProcess())
        check(kernel32.AssignProcessToJobObject(job, this_process))

    def start(kernel32: ctypes.WinDLL, command: list[str], desktop: str) -> wintypes.HANDLE:
        """The command's process, which shares the input and output of this one."""
        startup = StartupInfo(desktop=desktop, flags=STARTF_USESTDHANDLES)
        startup.size = ctypes.sizeof(startup)
        # Unchecked, because a process may have no input or output.
        for index, name in enumerate(STANDARD_HANDLES):
            handle = kernel32.GetStdHandle(name)
            inherit = HANDLE_FLAG_INHERIT
            kernel32.SetHandleInformation(wintypes.HANDLE(handle), inherit, inherit)
            startup.standard_handles[index] = handle
        line = ctypes.create_unicode_buffer(windows_line(command))
        started = ProcessInformation()
        check(
            kernel32.CreateProcessW(
                None,  # The program is the first word of the line.
                line,
                None,
                None,
                INHERIT_HANDLES,
                0,
                None,
                None,
                ctypes.byref(startup),
                ctypes.byref(started),
            )
        )
        return wintypes.HANDLE(started.process)

    def running(kernel32: ctypes.WinDLL, process_id: int) -> wintypes.HANDLE | None:
        """The process, or `None` when Windows does not let this one wait for it."""
        access = SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION
        handle = kernel32.OpenProcess(access, 0, process_id)
        if handle is None and ctypes.get_last_error() == ERROR_INVALID_PARAMETER:
            raise LaunchError("the program that started this script has ended")
        return None if handle is None else wintypes.HANDLE(handle)

    def programs_to_end_with(kernel32: ctypes.WinDLL) -> list[wintypes.HANDLE]:
        """The programs whose end must also end the hidden ones."""
        parent = running(kernel32, os.getppid())
        if parent is None:
            return []
        if sys.prefix == sys.base_prefix:
            return [parent]
        # In a virtual environment, the parent is a `python.exe` that started the real one, and does
        # not end with the program that started it.
        about = ProcessBasicInformation()
        query = ctypes.WinDLL("ntdll").NtQueryInformationProcess
        if query(parent, 0, ctypes.byref(about), ctypes.sizeof(about), None) != 0:
            return [parent]  # Better than not to run the command.
        starter = running(kernel32, about.parent_id)
        return [parent] if starter is None else [parent, starter]

    def run_hidden(command: list[str]) -> int:
        kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
        user32 = ctypes.WinDLL("user32", use_last_error=True)
        for function in (
            user32.CreateDesktopW,
            kernel32.CreateJobObjectW,
            kernel32.GetCurrentProcess,
            kernel32.GetStdHandle,
            kernel32.OpenProcess,
        ):
            function.restype = wintypes.HANDLE
        kernel32.WaitForMultipleObjects.restype = wintypes.DWORD

        desktop = f"run-hidden-window-{os.getpid()}"
        check(user32.CreateDesktopW(desktop, None, None, 0, GENERIC_ALL, None))
        end_programs_with_this_one(kernel32)
        if "RUSTC_WRAPPER" not in os.environ:
            # Cargo would start the sccache server, and Windows would end it with the command. Other
            # sessions use that server. Python cannot set an empty value on Windows.
            check(kernel32.SetEnvironmentVariableW("RUSTC_WRAPPER", ""))
        starters = programs_to_end_with(kernel32)
        process = start(kernel32, command, desktop)
        ends = (wintypes.HANDLE * (1 + len(starters)))(process, *starters)

        def ended(seconds: float) -> bool:
            milliseconds = int(seconds * 1000)
            result = kernel32.WaitForMultipleObjects(len(ends), ends, 0, milliseconds)
            if result == WAIT_FAILED:
                raise ctypes.WinError(ctypes.get_last_error())
            return bool(result != WAIT_TIMEOUT)

        wait_until(ended)
        code = ctypes.c_int()
        check(kernel32.GetExitCodeProcess(process, ctypes.byref(code)))
        return code.value


def run_shown(command: list[str]) -> int:
    # No timeout: only the caller knows how long the command takes.
    with subprocess.Popen(windows_line(command) if os.name == "nt" else command) as process:

        def ended(seconds: float) -> bool:
            try:
                process.wait(seconds)
            except subprocess.TimeoutExpired:
                return False
            return True

        try:
            wait_until(ended)
        except KeyboardInterrupt:
            process.kill()
            raise
    code = process.wait()
    # A signal that ended the command, as a shell reports it.
    return code if code >= 0 else 128 - code


def run(command: list[str]) -> int:
    if not command:
        raise LaunchError("give the command to run")
    name, *words = command
    # Python 3.11 does not add the extension to a path.
    found = shutil.which(name) or shutil.which(f"{name}.exe")
    if found is None:
        raise LaunchError(f"cannot find {name}")
    program = Path(found).absolute()
    if program.suffix.lower() in {".bat", ".cmd"}:
        for word in words:
            if not CHANGED_BY_CMD.isdisjoint(word):
                raise LaunchError(
                    f"{program.name} runs in cmd.exe, which would change {word!r}. "
                    "Run the program that it starts, such as `node <script>`"
                )
    command = [str(program), *words]
    try:
        if os.environ.get("SHOW_WINDOW") == "1":
            return run_shown(command)
        if sys.platform != "win32":
            raise LaunchError(
                f"cannot hide the windows of {name} on this system yet. "
                "Ask the user before you show them with SHOW_WINDOW=1"
            )
        return run_hidden(command)
    except OSError as error:
        raise LaunchError(f"cannot run {name}: {error}") from error


def main() -> int:
    if isinstance(sys.stderr, io.TextIOWrapper):
        # The messages of Windows are in the user's language.
        sys.stderr.reconfigure(encoding="utf-8", errors="backslashreplace")
    try:
        return run(sys.argv[1:])
    except LaunchError as error:
        print(f"run_hidden_window: {error}", file=sys.stderr)
        return 1
    except KeyboardInterrupt:
        return 130


if __name__ == "__main__":
    sys.exit(main())
