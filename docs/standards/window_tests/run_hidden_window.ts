/**
 * Runs a command without showing its windows.
 *
 *     deno run -A --no-config run_hidden_window.ts <program> [arguments]
 *
 * On Windows, the command gets a desktop of its own, where its windows are not on the user's screen
 * and cannot take the keyboard. All the programs it started end with it, and when this script or
 * the program that started this script ends. `SHOW_WINDOW=1` runs the command on the user's
 * desktop. Programs that the command leaves behind then keep running.
 *
 * It needs every permission, because Deno limits neither the command nor the calls to Windows.
 *
 * SPDX-License-Identifier: MIT
 */

import { accessSync, constants } from "node:fs";
import { basename, delimiter, extname, join, resolve } from "node:path";
import { inspect } from "node:util";

const ON_WINDOWS = Deno.build.os === "windows";
const SECONDS_AFTER_CTRL_C = 5;
const CODE_AFTER_CTRL_C = 130;
const CHANGED_BY_CMD = /["%&|<>^)\r\n]/;
const DEFAULT_EXTENSIONS = ".COM;.EXE;.BAT;.CMD;.VBS;.JS;.WS;.MSC";

/** A reason not to run the command, in words for whoever ran the script. */
class LaunchError extends Error {
  override name = "LaunchError";
}

/** What the system answered when it could not do what the command needs. */
class SystemError extends Error {
  override name = "SystemError";
}

interface Command {
  /** The absolute path of the program. */
  readonly program: string;
  readonly words: readonly string[];
}

/** Resolves when the command had its time to clean up after Ctrl+C, or at a second Ctrl+C. */
function timeIsUp(): Promise<"time is up"> {
  const { promise, resolve: end } = Promise.withResolvers<"time is up">();
  let pressed = false;
  Deno.addSignalListener("SIGINT", () => {
    if (pressed) end("time is up");
    pressed = true;
    setTimeout(() => end("time is up"), SECONDS_AFTER_CTRL_C * 1000);
  });
  return promise;
}

// Windows

const GENERIC_ALL = 0x10000000;
const SYNCHRONIZE = 0x00100000;
const PROCESS_QUERY_LIMITED_INFORMATION = 0x1000;
const PROCESS_BASIC_INFORMATION = 0;
const STATUS_INVALID_CID = 0xC000000B; // No process has this id.
const HANDLE_FLAG_INHERIT = 0x1;
const INHERIT_HANDLES = 1;
const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION = 9;
const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE = 0x2000;
const STARTF_USESTDHANDLES = 0x100;
const STANDARD_HANDLES = [-10, -11, -12] as const;
const INFINITE = 0xFFFFFFFF;
const WAIT_FAILED = 0xFFFFFFFF;
const FORMAT_MESSAGE_FROM_SYSTEM = 0x1000;
const FORMAT_MESSAGE_IGNORE_INSERTS = 0x200;
const LONGEST_PATH = 32768;
const LITTLE_ENDIAN = true;

// A handle is a `usize`, which Deno gives as a `bigint`, so that a structure can hold it.
const KERNEL32 = {
  AssignProcessToJobObject: { parameters: ["usize", "usize"], result: "i32" },
  CreateJobObjectW: { parameters: ["pointer", "pointer"], result: "usize" },
  CreateProcessW: {
    parameters: [
      "pointer", // The program, or null to take it from the line.
      "buffer", // The line.
      "pointer",
      "pointer",
      "i32", // Whether the process inherits handles.
      "u32",
      "pointer",
      "pointer",
      "buffer", // STARTUPINFOW
      "buffer", // PROCESS_INFORMATION
    ],
    result: "i32",
  },
  FormatMessageW: {
    parameters: ["u32", "pointer", "u32", "u32", "buffer", "u32", "pointer"],
    result: "u32",
  },
  GetCommandLineW: { parameters: [], result: "pointer" },
  GetCurrentProcess: { parameters: [], result: "usize" },
  GetExitCodeProcess: { parameters: ["usize", "buffer"], result: "i32" },
  GetLastError: { parameters: [], result: "u32" },
  GetStdHandle: { parameters: ["i32"], result: "usize" },
  QueryFullProcessImageNameW: { parameters: ["usize", "u32", "buffer", "buffer"], result: "i32" },
  SetHandleInformation: { parameters: ["usize", "u32", "u32"], result: "i32" },
  SetInformationJobObject: { parameters: ["usize", "u32", "buffer", "u32"], result: "i32" },
  TerminateProcess: { parameters: ["usize", "u32"], result: "i32" },
  WaitForSingleObject: { parameters: ["usize", "u32"], result: "u32", nonblocking: true },
} as const;
const USER32 = {
  CreateDesktopW: {
    parameters: ["buffer", "pointer", "pointer", "u32", "u32", "pointer"],
    result: "usize",
  },
} as const;
// These return their error, unlike `OpenProcess`, whose error the script would have to ask for.
const NTDLL = {
  NtOpenProcess: { parameters: ["buffer", "u32", "buffer", "buffer"], result: "u32" },
  NtQueryInformationProcess: {
    parameters: ["usize", "u32", "buffer", "u32", "pointer"],
    result: "u32",
  },
} as const;
const SHELL32 = {
  CommandLineToArgvW: { parameters: ["pointer", "buffer"], result: "pointer" },
} as const;

type Kernel32 = Deno.DynamicLibrary<typeof KERNEL32>["symbols"];
type Handle = bigint;

/** The text as Windows takes it: UTF-16 that ends with a zero. */
function wide(text: string): Uint16Array<ArrayBuffer> {
  const units = new Uint16Array(text.length + 1);
  for (let index = 0; index < text.length; index++) units[index] = text.charCodeAt(index);
  return units;
}

/**
 * The result of a Windows function that returns zero when it fails. Call it at once with that
 * result: any other call in between can replace the error that Windows keeps for the thread.
 */
function check<Result extends number | bigint>(kernel32: Kernel32, result: Result): Result {
  if (result) return result;
  const code = kernel32.GetLastError();
  const text = new Uint16Array(1024);
  const flags = FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS;
  const length = kernel32.FormatMessageW(flags, null, code, 0, text, text.length, null);
  const message = String.fromCharCode(...text.subarray(0, length)).trim();
  throw new SystemError(`[WinError ${code}] ${message}`);
}

/**
 * Puts this process in a job, which the programs it starts join. Windows ends them when this
 * process ends in any way, because that closes the only handle of the job.
 */
function endProgramsWithThisOne(kernel32: Kernel32): void {
  const job = check(kernel32, kernel32.CreateJobObjectW(null, null));
  // JOBOBJECT_EXTENDED_LIMIT_INFORMATION, 144 bytes: LimitFlags at 16.
  const limits = new DataView(new ArrayBuffer(144));
  limits.setUint32(16, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, LITTLE_ENDIAN);
  const kind = JOB_OBJECT_EXTENDED_LIMIT_INFORMATION;
  check(kernel32, kernel32.SetInformationJobObject(job, kind, limits, limits.byteLength));
  check(kernel32, kernel32.AssignProcessToJobObject(job, kernel32.GetCurrentProcess()));
}

/**
 * The command as Windows takes it. The program always has quotes, because cmd.exe also splits a
 * path without a space, such as one with a `&`.
 */
function windowsLine({ program, words }: Command): string {
  return [`"${program}"`, ...words.map(quoted)].join(" ");
}

/** The word as the C runtime of a program reads it back. */
function quoted(word: string): string {
  const escaped = word.replace(/(\\*)"/g, '$1$1\\"');
  return word === "" || /[ \t]/.test(word) ? `"${escaped.replace(/\\+$/, "$&$&")}"` : escaped;
}

/**
 * The command's process, which shares the input and output of this one. Without the name of a
 * desktop, it gets the desktop of this one.
 */
function start(kernel32: Kernel32, command: Command, desktop: string | null): Handle {
  // STARTUPINFOW, 104 bytes: cb at 0, lpDesktop at 16, dwFlags at 60, and the handles of the
  // input, the output and the errors at 80, 88 and 96. The desktop's name comes after, in the same
  // buffer, because the garbage collector does not see an address.
  const size = 104;
  const name = wide(desktop ?? "");
  const startup = new DataView(new ArrayBuffer(size + name.byteLength));
  startup.setUint32(0, size, LITTLE_ENDIAN);
  if (desktop !== null) {
    new Uint16Array(startup.buffer, size).set(name);
    const address = Deno.UnsafePointer.value(Deno.UnsafePointer.of(startup));
    startup.setBigUint64(16, address + BigInt(size), LITTLE_ENDIAN);
  }
  startup.setUint32(60, STARTF_USESTDHANDLES, LITTLE_ENDIAN);
  // Unchecked, because a process may have no input or output.
  for (const [index, which] of STANDARD_HANDLES.entries()) {
    const handle = kernel32.GetStdHandle(which);
    kernel32.SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT);
    startup.setBigUint64(80 + 8 * index, handle, LITTLE_ENDIAN);
  }
  // PROCESS_INFORMATION, 24 bytes: hProcess at 0.
  const started = new DataView(new ArrayBuffer(24));
  const line = wide(windowsLine(command));
  check(
    kernel32,
    kernel32.CreateProcessW(
      null,
      line,
      null,
      null,
      INHERIT_HANDLES,
      0,
      null,
      null,
      startup,
      started,
    ),
  );
  return started.getBigUint64(0, LITTLE_ENDIAN);
}

/** The programs whose end must also end the hidden ones. */
function programsToEndWith(kernel32: Kernel32): readonly Handle[] {
  const ntdll = Deno.dlopen("ntdll", NTDLL).symbols;

  /** The process, or `null` when Windows does not let this one wait for it. */
  const running = (id: bigint): Handle | null => {
    const found = new DataView(new ArrayBuffer(8));
    const access = SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION;
    // OBJECT_ATTRIBUTES, 48 bytes: Length at 0.
    const attributes = new DataView(new ArrayBuffer(48));
    attributes.setUint32(0, attributes.byteLength, LITTLE_ENDIAN);
    // CLIENT_ID, 16 bytes: the process at 0, the thread at 8.
    const status = ntdll.NtOpenProcess(found, access, attributes, new BigUint64Array([id, 0n]));
    if (status === STATUS_INVALID_CID) {
      throw new LaunchError("the program that started this script has ended");
    }
    return status === 0 ? found.getBigUint64(0, LITTLE_ENDIAN) : null;
  };

  const parent = running(BigInt(Deno.ppid));
  if (parent === null) return [];
  if (!startsDeno(kernel32, parent)) return [parent];
  // PROCESS_BASIC_INFORMATION, 48 bytes: InheritedFromUniqueProcessId at 40.
  const about = new DataView(new ArrayBuffer(48));
  const kind = PROCESS_BASIC_INFORMATION;
  if (ntdll.NtQueryInformationProcess(parent, kind, about, about.byteLength, null) !== 0) {
    return [parent]; // Better than not to run the command.
  }
  const starter = running(about.getBigUint64(40, LITTLE_ENDIAN));
  return starter === null ? [parent] : [parent, starter];
}

/**
 * Whether the process is a launcher that a package manager, such as Chocolatey or Scoop, installs
 * under the name `deno.exe`. It starts the real Deno, and does not end with the program that
 * started it.
 */
function startsDeno(kernel32: Kernel32, process: Handle): boolean {
  const text = new Uint16Array(LONGEST_PATH);
  const length = new Uint32Array([text.length]);
  if (kernel32.QueryFullProcessImageNameW(process, 0, text, length) === 0) return false;
  const path = String.fromCharCode(...text.subarray(0, length[0]));
  return basename(path).toLowerCase() === "deno.exe" && real(path) !== real(Deno.execPath());
}

/**
 * The path without links, because winget starts Deno through one. Returns the path unchanged if
 * Windows cannot resolve it.
 */
function real(path: string): string {
  try {
    return Deno.realPathSync(path);
  } catch {
    return path;
  }
}

async function runOnWindows(
  command: Command,
  { hidden }: { readonly hidden: boolean },
): Promise<number> {
  const kernel32 = Deno.dlopen("kernel32", KERNEL32).symbols;
  const interrupted = timeIsUp();
  let desktop: string | null = null;
  let starters: readonly Handle[] = [];
  if (hidden) {
    desktop = `run-hidden-window-${Deno.pid}`;
    const { CreateDesktopW } = Deno.dlopen("user32", USER32).symbols;
    check(kernel32, CreateDesktopW(wide(desktop), null, null, 0, GENERIC_ALL, null));
    endProgramsWithThisOne(kernel32);
    // Cargo would start the sccache server, and Windows would end it with the command. Other
    // sessions use that server.
    if (!Deno.env.has("RUSTC_WRAPPER")) Deno.env.set("RUSTC_WRAPPER", "");
    starters = programsToEndWith(kernel32);
  }
  const process = start(kernel32, command, desktop);
  const ends = [process, ...starters].map((one) => kernel32.WaitForSingleObject(one, INFINITE));
  const first = await Promise.race([...ends, interrupted]);
  if (first === "time is up") {
    // The job ends a hidden command.
    if (!hidden) kernel32.TerminateProcess(process, 1);
    return CODE_AFTER_CTRL_C;
  }
  if (first === WAIT_FAILED) throw new SystemError("Windows does not let the script wait for it");
  const code = new DataView(new ArrayBuffer(4));
  check(kernel32, kernel32.GetExitCodeProcess(process, code));
  return code.getUint32(0, LITTLE_ENDIAN);
}

/** The script's arguments. Deno replaces what is not valid Unicode in them, so ask Windows. */
function wordsOnWindows(): readonly string[] {
  if (!Deno.args.some((word) => word.includes("\uFFFD"))) return Deno.args;
  const { GetCommandLineW } = Deno.dlopen("kernel32", KERNEL32).symbols;
  const { CommandLineToArgvW } = Deno.dlopen("shell32", SHELL32).symbols;
  const count = new DataView(new ArrayBuffer(4));
  const list = CommandLineToArgvW(GetCommandLineW(), count);
  if (list === null) return Deno.args;
  const words = Array.from({ length: count.getInt32(0, LITTLE_ENDIAN) }, (_, index) => {
    const word = new Deno.UnsafePointerView(list).getPointer(8 * index);
    return word === null ? "" : textAt(word);
  });
  return words.slice(-Deno.args.length); // Those of Deno itself come before.
}

function textAt(address: Deno.PointerObject): string {
  const view = new Deno.UnsafePointerView(address);
  let text = "";
  for (let at = 0;; at += 2) {
    const unit = view.getUint16(at);
    if (unit === 0) return text;
    text += String.fromCharCode(unit);
  }
}

// Other systems

async function runShown({ program, words }: Command): Promise<number> {
  const changed = words.find((word) => word.includes("\uFFFD"));
  if (changed !== undefined) {
    throw new LaunchError(
      `Deno may have changed ${inspect(changed, { breakLength: Infinity })}, because it replaces ` +
        "what is not valid Unicode in an argument with U+FFFD",
    );
  }
  const interrupted = timeIsUp();
  let child: Deno.ChildProcess;
  try {
    child = new Deno.Command(program, {
      args: [...words],
      stdin: "inherit",
      stdout: "inherit",
      stderr: "inherit",
    }).spawn();
  } catch (error) {
    // Catch every error, because each system has its own for a program that it cannot run.
    throw new SystemError(error instanceof Error ? error.message : String(error), { cause: error });
  }
  // No timeout: only the caller knows how long the command takes.
  const first = await Promise.race([child.status, interrupted]);
  // For a signal that ended the command, the code is the one that a shell gives.
  if (first !== "time is up") return first.code;
  child.kill("SIGKILL");
  await child.status;
  return CODE_AFTER_CTRL_C;
}

// The command

/** The file that the system would run for this name or path. */
function find(name: string): string | null {
  if (basename(name) !== name) return withExtension(name);
  const path = Deno.env.get("PATH");
  if (!path) return null;
  const folders = path.split(delimiter);
  if (ON_WINDOWS && !Deno.env.has("NoDefaultCurrentDirectoryInExePath")) folders.unshift(".");
  for (const folder of folders) {
    const found = withExtension(join(folder, name));
    if (found !== null) return found;
  }
  return null;
}

function withExtension(path: string): string | null {
  if (!ON_WINDOWS) return isProgram(path) ? path : null;
  const extensions = (Deno.env.get("PATHEXT") || DEFAULT_EXTENSIONS).split(delimiter)
    .filter(Boolean);
  const hasOne = extensions.some((one) => path.toLowerCase().endsWith(one.toLowerCase()));
  const files = extensions.map((one) => path + one);
  return (hasOne ? [path, ...files] : files).find(isProgram) ?? null;
}

function isProgram(path: string): boolean {
  try {
    accessSync(path, constants.X_OK);
  } catch {
    // Every error here means that the file cannot be run.
    return false;
  }
  try {
    return !Deno.statSync(path).isDirectory;
  } catch {
    return true; // Windows runs the alias of an app, such as `winget.exe`, but does not open it.
  }
}

async function run([name, ...words]: readonly string[]): Promise<number> {
  if (name === undefined) throw new LaunchError("give the command to run");
  const found = find(name);
  if (found === null) throw new LaunchError(`cannot find ${name}`);
  const program = resolve(found);
  if ([".bat", ".cmd"].includes(extname(program).toLowerCase())) {
    const changed = words.find((word) => CHANGED_BY_CMD.test(word));
    if (changed !== undefined) {
      throw new LaunchError(
        `${basename(program)} runs in cmd.exe, which would change ` +
          `${inspect(changed, { breakLength: Infinity })}. ` +
          "Run the program that it starts, such as `deno run <script>`",
      );
    }
  }
  const command = { program, words };
  const shown = Deno.env.get("SHOW_WINDOW") === "1";
  try {
    if (ON_WINDOWS) return await runOnWindows(command, { hidden: !shown });
    if (shown) return await runShown(command);
  } catch (error) {
    if (!(error instanceof SystemError)) throw error;
    throw new LaunchError(`cannot run ${name}: ${error.message}`, { cause: error });
  }
  throw new LaunchError(
    `cannot hide the windows of ${name} on this system yet. ` +
      "Ask the user before you show them with SHOW_WINDOW=1",
  );
}

async function main(): Promise<number> {
  try {
    return await run(ON_WINDOWS ? wordsOnWindows() : Deno.args);
  } catch (error) {
    if (!(error instanceof LaunchError)) throw error;
    // Half of a surrogate pair cannot be printed.
    const message = error.message.replace(
      /\p{Surrogate}/gu,
      (half) => `\\u${half.charCodeAt(0).toString(16)}`,
    );
    console.error(`run_hidden_window: ${message}`);
    return 1;
  }
}

// `Deno.exitCode` would wait for the programs that the script still waits for.
if (import.meta.main) Deno.exit(await main());
