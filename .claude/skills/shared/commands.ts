/** What the skills' scripts share: how they run git and other programs, and how they stop. */

import { existsSync } from "node:fs";

const SECONDS = 60;

/** A commit's whole hash. */
export type Commit = string & { readonly commit: unique symbol };
/** A local branch's name, such as `feat/x`. */
export type Branch = string & { readonly branch: unique symbol };

/** A reason to stop, in words for whoever ran the script. */
export class Stop extends Error {
  override name = "Stop";
}

export interface Options {
  readonly cwd?: string;
  readonly stdin?: string;
  readonly seconds?: number;
}

type Command = readonly [string, ...string[]];

const EXCLUSIVE = true;

type Ran =
  | {
    readonly kind: "ended";
    readonly code: number;
    readonly output: string;
    readonly errors: string;
  }
  | { readonly kind: "not installed" }
  | { readonly kind: "too slow"; readonly seconds: number };

export function isMissing(error: unknown): boolean {
  return error instanceof Deno.errors.NotFound;
}

/** The text, with any mark at its start, which `TextDecoder` drops by default. */
export function decode(bytes: Uint8Array): string {
  return new TextDecoder("utf-8", { ignoreBOM: true }).decode(bytes);
}

/** The programs that did not end yet. The listener that ends them needs it. */
const running = new Set<Deno.ChildProcess>();

/** Ends them when the script is ended, so that a push does not go on without it. */
function endRunning(): void {
  for (const child of running) {
    try {
      child.kill();
    } catch {
      // Catch every error, because this program has ended and the others must still be ended.
    }
  }
}

async function run([name, ...args]: Command, options: Options): Promise<Ran> {
  const { cwd, stdin, seconds = SECONDS } = options;
  // Deno gives the same error for a folder that is missing as for a program that is.
  if (cwd !== undefined) await Deno.stat(cwd);
  const limit = AbortSignal.timeout(seconds * 1000);
  let child: Deno.ChildProcess;
  try {
    child = new Deno.Command(name, {
      args,
      ...(cwd === undefined ? {} : { cwd }),
      env: { GIT_TERMINAL_PROMPT: "0" },
      stdin: stdin === undefined ? "inherit" : "piped",
      stdout: "piped",
      stderr: "piped",
      signal: limit,
    }).spawn();
  } catch (error) {
    if (isMissing(error)) return { kind: "not installed" };
    throw error;
  }
  // The same listener again changes nothing.
  addEventListener("unload", endRunning);
  running.add(child);
  let done: Ended | null;
  try {
    const written = stdin === undefined ? undefined : write(child.stdin, stdin);
    [done] = await Promise.all([outputOf(child, limit), written]);
  } finally {
    running.delete(child);
  }
  if (done === null || (limit.aborted && !done.status.success)) {
    return { kind: "too slow", seconds };
  }
  return {
    kind: "ended",
    code: done.status.code,
    output: decode(done.stdout).trim(),
    errors: decode(done.stderr).trim(),
  };
}

interface Ended {
  readonly status: Deno.CommandStatus;
  readonly stdout: Uint8Array;
  readonly stderr: Uint8Array;
}

/**
 * What the program printed, or `null` if the limit came before the end of its output. A program that
 * it started, such as git's for a remote, can outlive it and keep its output open, and
 * `child.output()` waits for that one.
 */
async function outputOf(child: Deno.ChildProcess, limit: AbortSignal): Promise<Ended | null> {
  const read = async (
    stream: ReadableStream<Uint8Array<ArrayBuffer>>,
  ): Promise<Uint8Array | null> => {
    const chunks: Uint8Array<ArrayBuffer>[] = [];
    try {
      const into = new WritableStream<Uint8Array<ArrayBuffer>>({
        write: (chunk) => void chunks.push(chunk),
      });
      await stream.pipeTo(into, { signal: limit });
    } catch (error) {
      if (limit.aborted) return null;
      throw error;
    }
    return new Blob(chunks).bytes();
  };
  const [stdout, stderr] = await Promise.all([read(child.stdout), read(child.stderr)]);
  const status = await child.status;
  return stdout === null || stderr === null ? null : { status, stdout, stderr };
}

async function write(stream: WritableStream<Uint8Array>, text: string): Promise<void> {
  const writer = stream.getWriter();
  try {
    await writer.write(new TextEncoder().encode(text));
    await writer.close();
  } catch (error) {
    // The program may end before it read everything. Its exit code tells whether that is a failure.
    if (!(error instanceof Deno.errors.BrokenPipe)) throw error;
  }
}

/** What the command printed, or `null` when it failed, took too long or is not installed. */
export async function ask(command: Command, options: Options = {}): Promise<string | null> {
  const ran = await run(command, options);
  return ran.kind === "ended" && ran.code === 0 ? ran.output : null;
}

/** What the command printed. Its failure stops the script. */
export async function need(command: Command, options: Options = {}): Promise<string> {
  const ran = await run(command, options);
  const shown = `\`${command.slice(0, 2).join(" ")}\``;
  switch (ran.kind) {
    case "not installed":
      throw new Stop(`${command[0]} is not installed`);
    case "too slow":
      throw new Stop(`${shown} took more than ${ran.seconds.toFixed(0)} seconds`);
    case "ended":
      if (ran.code !== 0) {
        throw new Stop(`${shown} failed: ${ran.errors || ran.output || `exit code ${ran.code}`}`);
      }
      return ran.output;
  }
}

/**
 * Locks the file. Returns `null` if another process has it locked. If the drive has no locks, like
 * some network drives, it prints `without` as a warning and returns the file.
 *
 * Windows lets nobody read a locked file, so lock one that holds nothing. The system frees the lock
 * when the file is closed, also when the process is killed.
 */
export async function lock(path: string, without: string): Promise<Deno.FsFile | null> {
  const file = await Deno.open(path, { create: true, write: true });
  try {
    if (await file.tryLock(EXCLUSIVE)) return file;
  } catch (error) {
    // Catch every error, because each system has its own for a drive without locks.
    console.error(`${without}: ${path} cannot be locked: ${messageOf(error)}`);
    return file;
  }
  file.close();
  return null;
}

/** Whether the value, such as a part of what `JSON.parse` gives, is an object with fields. */
export function isRecord(value: unknown): value is Readonly<Record<string, unknown>> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

export function messageOf(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/** The commit that git finds under the name, or `null` if it finds none or cannot tell. */
export async function commitOf(name: string): Promise<Commit | null> {
  return await ask(["git", "rev-parse", "--verify", "-q", `${name}^{commit}`]) as Commit | null;
}

/** The default branch as git finds it, on the remote when there is one: `origin/main`. */
export async function mainBranch(): Promise<string> {
  const found = await ask(["git", "symbolic-ref", "-q", "--short", "refs/remotes/origin/HEAD"]);
  if (found !== null) return found;
  for (const name of ["origin/main", "origin/master", "main"]) {
    if (await commitOf(name) !== null) return name;
  }
  return "master";
}

/** The name that the default branch has here. */
export function local(main: string): Branch {
  return main.replace(/^origin\//, "") as Branch;
}

/**
 * Whether the history of one commit or branch has the other in it. Also `false` if git cannot tell.
 */
export async function holds(newer: string, older: string): Promise<boolean> {
  return await ask(["git", "merge-base", "--is-ancestor", older, newer]) !== null;
}

/** Where each branch is checked out, the main checkout first. */
export async function worktrees(): Promise<ReadonlyMap<Branch, string>> {
  const found = new Map<Branch, string>();
  const listed = await need(["git", "worktree", "list", "--porcelain"]);
  for (const block of listed.split("\n\n")) {
    const lines = block.split("\n");
    if (lines.some((line) => line.startsWith("prunable"))) continue; // Its folder is gone.
    const branch = lines.find((line) => line.startsWith("branch refs/heads/"));
    if (branch !== undefined) {
      const name = branch.slice("branch refs/heads/".length) as Branch;
      found.set(name, folderIn(block));
    }
  }
  return found;
}

/** The main checkout, which git never removes. */
export async function firstWorktree(): Promise<string> {
  const listed = await need(["git", "worktree", "list", "--porcelain"]);
  return folderIn(listed);
}

/** The folder of the first worktree in the list, which has more lines after it. */
function folderIn(listed: string): string {
  return listed.slice("worktree ".length, listed.indexOf("\n"));
}

export async function uncommitted(folder: string): Promise<readonly string[]> {
  if (!existsSync(folder)) {
    throw new Stop(
      `the folder of the locked worktree ${folder} is gone: bring it back. If you no longer need ` +
        `it, run \`git worktree unlock "${folder}"\`, then \`git worktree prune\``,
    );
  }
  const listed = await need(["git", "status", "--porcelain"], { cwd: folder });
  return listed === "" ? [] : listed.split("\n");
}
