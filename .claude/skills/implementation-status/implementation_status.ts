/**
 * Keeps where each implementation stands, and shows it as a table.
 *
 *     implementation_status.ts show [branch ...]          shows the plans of these branches
 *     implementation_status.ts start "<title>"            starts a plan on the current branch
 *     implementation_status.ts run <step> -- <command>    runs a command, and records how it went
 *     implementation_status.ts set <step> <state> [note]  records a step of the current branch's plan
 *
 * Run it with `deno run -A --no-config`. It needs git, and `gh` tells how CI went. It needs every
 * permission, because Deno does not limit the programs that it starts, such as git.
 *
 * Without a branch, `show` shows every plan under way, or the last one that ended. So does the script
 * without arguments. With branches, it also counts the other plans under way.
 *
 * `start` replaces the record of an older plan on the same branch. It also deletes the plans that
 * ended and whose record was last written more than 30 days ago.
 *
 * A state is done, waiting, failed, or skip for a step that does not apply. `--branch` names another
 * branch than the current one. `set merge done --commit <hash>` names the commit that merged the
 * plan.
 *
 * The record is in the repository's git folder. Every worktree shares it, and it is never
 * committed. The branch, the merge and CI are looked up again each time.
 */

// The default export, because the tests replace its `spawn`.
import childProcess, { type ChildProcess } from "node:child_process";
import { once } from "node:events";
import { closeSync, existsSync, openSync } from "node:fs";
import { constants } from "node:os";
import { join } from "node:path";
import process from "node:process";
import { setTimeout as delay } from "node:timers/promises";
import { parseArgs } from "node:util";
import { crc32 } from "node:zlib";

import { onSignals } from "../shared/signals.ts";
import {
  ask,
  type Branch,
  type Commit,
  commitOf,
  decode,
  holds,
  isMissing,
  isRecord,
  local,
  lock,
  mainBranch,
  messageOf,
  Stop,
  uncommitted,
  worktrees,
} from "../shared/commands.ts";

const USAGE = `usage: implementation_status.ts [show [branch ...]]
       implementation_status.ts start <title> [--branch <branch>]
       implementation_status.ts run <step> -- <command>
       implementation_status.ts set <step> <state> [note] [--commit <commit>] [--branch <branch>]

Records the progress of each implementation, and shows it as a table.

  show    show the plans of some branches, or those under way
  start   start a plan on the branch, and erase what was recorded for it
  run     run a step's command, and record how it went
  set     record a step, whose state is done, waiting, failed or skip

  --commit   the commit it ran on (default: the branch's last one)
  --branch   the plan's branch (default: the current one)`;

const STATES = ["done", "waiting", "failed", "skip"] as const;
export type State = typeof STATES[number];

// The table has no row for a step that is skipped.
const ICONS: Readonly<Record<State, string>> = {
  done: "✅",
  waiting: "⏳",
  failed: "❌",
  skip: "",
};
// Only a plan whose documentation was reviewed has this step.
const REVIEW_DOCUMENTATION = "Review documentation";
/** In the order they run. */
export const REVIEWS: readonly string[] = ["Review", "Review standard", REVIEW_DOCUMENTATION];
const CHECKS_AND_REVIEWS: readonly string[] = ["Checks", "Review", "Review standard"];
export const STEPS: readonly string[] = ["Implement", ...CHECKS_AND_REVIEWS, "Merge", "CI"];
const KNOWN_STEPS: ReadonlyMap<string, string> = new Map([
  ...[...STEPS, REVIEW_DOCUMENTATION].map((name) => [name.toLowerCase(), name] as const),
  // A record of an older version can have this name.
  ["review style", "Review standard"],
]);

const SHOWN_LINES = 40;
const END_SECONDS = 10;
// How long a command has to end by itself after Ctrl+C, which the terminal sends to it too.
const INTERRUPT_SECONDS = 0.25;
// How long to wait for the lock on the records. A process holds it only for a moment.
const WAIT_SECONDS = 30;
// How long Windows may refuse a file that another process has open.
const REFUSED_SECONDS = 5;
// How long an ended plan stays recorded.
const KEPT_DAYS = 30;

const onWindows = Deno.build.os === "windows";

// The records

export async function folder(): Promise<string> {
  const found = await ask(["git", "rev-parse", "--path-format=absolute", "--git-common-dir"]);
  if (found === null) throw new Stop("this is no git repository");
  // Every worktree shares this folder, also one whose copy of this script is older: a new name
  // would hide the plans under way.
  return join(found, "implement-status");
}

/** The branch as the start of a file's name. The names on disk must stay the same. */
function quoted(branch: Branch): string {
  return encodeURIComponent(branch).replace(
    /[!'()*]/g,
    (sign) => `%${sign.charCodeAt(0).toString(16).toUpperCase()}`,
  );
}

async function recordPath(branch: Branch): Promise<string> {
  return join(await folder(), `${quoted(branch)}.json`);
}

/** The commands of a step. */
export interface Ran {
  /** Whether each one passed on this code. */
  readonly runs: ReadonlyMap<string, boolean>;
  /** Where each one last passed, on older code too. */
  readonly passed: ReadonlyMap<string, Commit>;
  /** Fewer checks than all of them were enough. */
  readonly limited: boolean;
}

export interface Step {
  readonly state: State;
  readonly note: string;
  /** The commit it was recorded on. */
  readonly commit: Commit;
  /** `null` for a step that was set by hand. */
  readonly ran: Ran | null;
  /**
   * The note of a failure set by hand on this code. Among the commands, only one that covers the
   * whole step ends it.
   */
  readonly failure: string | null;
}

export interface Plan {
  readonly title: string;
  readonly branch: Branch;
  readonly start: Commit;
  readonly changed: string;
  readonly steps: ReadonlyMap<string, Step>;
  readonly ended: boolean;
}

function withStep(plan: Plan, name: string, step: Step): Plan {
  return { ...plan, steps: new Map([...plan.steps, [name, step]]) };
}

function stepFrom(about: unknown): Step {
  if (
    !isRecord(about) || typeof about.state !== "string" || typeof about.note !== "string" ||
    typeof about.commit !== "string"
  ) {
    throw new Error("a step lacks its state, its note or its commit");
  }
  const { note } = about;
  const runs = new Map(
    entries("runs" in about ? about.runs : {}).map(([line, ok]) => [line, booleanFrom(ok)]),
  );
  const passed = new Map(
    entries("passed" in about ? about.passed : {}).map((
      [line, at],
    ) => [line, textFrom(at) as Commit]),
  );
  const limited = booleanFrom("limited" in about ? about.limited : false);
  const state = stateFrom(about.state);
  // An older copy of this script saves no `failure`. A failed step without a failed command was
  // then set by hand.
  const byHand = state === "failed" && [...runs.values()].every(Boolean) ? note : null;
  return {
    state,
    note,
    commit: about.commit as Commit,
    ran: runs.size > 0 ? { runs, passed, limited } : null,
    failure: "failure" in about ? textFrom(about.failure) : byHand,
  };
}

function planFrom(about: unknown): Plan {
  if (
    !isRecord(about) || typeof about.title !== "string" || typeof about.branch !== "string" ||
    typeof about.start !== "string" || typeof about.changed !== "string" || !("steps" in about)
  ) {
    throw new Error("it lacks its title, branch, start, last change or steps");
  }
  return {
    title: about.title,
    branch: about.branch as Branch,
    start: about.start as Commit,
    changed: about.changed,
    steps: new Map(entries(about.steps).map(([name, step]) => [stepName(name), stepFrom(step)])),
    ended: booleanFrom("ended" in about ? about.ended : false),
  };
}

function entries(about: unknown): [string, unknown][] {
  if (!isRecord(about)) throw new Error(`${JSON.stringify(about)} is no object`);
  return Object.entries(about);
}

function booleanFrom(about: unknown): boolean {
  if (typeof about !== "boolean") {
    throw new Error(`${JSON.stringify(about)} is neither true nor false`);
  }
  return about;
}

function textFrom(about: unknown): string {
  if (typeof about !== "string") throw new Error(`${JSON.stringify(about)} is no text`);
  return about;
}

function stateFrom(about: string): State {
  const state = STATES.find((one) => one === about);
  if (state === undefined) throw new Error(`${about} is not done, waiting, failed or skip`);
  return state;
}

function stepRecord({ state, note, commit, ran, failure }: Step): Record<string, unknown> {
  return {
    state,
    note,
    commit,
    // An older copy of this script tells a step set by hand by its lack of `runs`.
    ...(ran === null
      ? {}
      : { runs: Object.fromEntries(ran.runs), passed: Object.fromEntries(ran.passed) }),
    ...(ran?.limited ? { limited: true } : {}),
    ...(failure === null ? {} : { failure }),
  };
}

function planText({ title, branch, start, changed, steps, ended }: Plan): string {
  const records = [...steps].map(([name, step]) => [name, stepRecord(step)] as const);
  const record = {
    title,
    branch,
    start,
    changed,
    steps: Object.fromEntries(records),
    ...(ended ? { ended } : {}),
  };
  return JSON.stringify(record, null, 2);
}

/**
 * Holds the lock on the records until the returned file is closed, so that no other process changes
 * them.
 *
 * Read a record while you hold the lock before you change it. Otherwise you may overwrite what
 * another session just recorded.
 */
async function alone(): Promise<Deno.FsFile> {
  const records = await folder();
  await Deno.mkdir(records, { recursive: true });
  const path = join(records, "records.lock");
  const until = performance.now() + WAIT_SECONDS * 1000;
  for (;;) {
    const file = await lock(path, "Recording without a lock");
    if (file !== null) return file;
    if (performance.now() > until) {
      throw new Stop(`another process keeps ${path} locked: nothing was recorded`);
    }
    await delay(50);
  }
}

/**
 * Tries again for a few seconds while Windows refuses the access.
 *
 * Windows refuses to read a file while it is replaced, and to replace or delete it while it is read.
 */
async function patiently<T>(access: () => Promise<T>): Promise<T> {
  const until = performance.now() + REFUSED_SECONDS * 1000;
  for (;;) {
    try {
      return await access();
    } catch (error) {
      if (!onWindows || !isRefused(error) || performance.now() > until) throw error;
    }
    await delay(20);
  }
}

/** Deno has no class of errors for a file that another process has open, only a code. */
function isRefused(error: unknown): boolean {
  return error instanceof Deno.errors.PermissionDenied || codeOf(error) === "EBUSY";
}

function codeOf(error: unknown): unknown {
  return error instanceof Error && "code" in error ? error.code : undefined;
}

/**
 * The plan in the file, or `null` if there is no file. Throws a `Stop` if the text is not a plan.
 */
async function read(path: string): Promise<Plan | null> {
  let bytes: Uint8Array;
  try {
    bytes = await patiently(() => Deno.readFile(path));
  } catch (error) {
    if (isMissing(error)) return null;
    throw error;
  }
  try {
    const text = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes);
    return planFrom(JSON.parse(text));
  } catch (error) {
    throw new Stop(`${path} holds no plan: ${messageOf(error)}`, { cause: error });
  }
}

/** The branch's plan, or `null` if none is recorded. */
export async function recorded(branch: Branch): Promise<Plan | null> {
  return await read(await recordPath(branch));
}

export async function planOf(branch: Branch): Promise<Plan> {
  const plan = await recorded(branch);
  if (plan === null) {
    throw new Stop(`no plan is recorded for ${branch}: start one, or merge with merge.ts`);
  }
  return plan;
}

/** Call it while you hold the lock of `alone`, and read the plan that you change under that lock. */
async function write(plan: Plan): Promise<void> {
  const path = await recordPath(plan.branch);
  // Another worktree's session may read it meanwhile.
  const written = path.replace(/json$/, `${Deno.pid}.new`);
  await Deno.writeTextFile(written, planText(plan));
  await patiently(() => Deno.rename(written, path));
}

/** The names of the files in the records' folder. */
async function fileNames(): Promise<string[]> {
  try {
    return (await Array.fromAsync(Deno.readDir(await folder()))).map((entry) => entry.name);
  } catch (error) {
    if (isMissing(error)) return [];
    throw error;
  }
}

/** The recorded plans, the last one changed first. */
async function plans(): Promise<Plan[]> {
  const records = await folder();
  const found: Plan[] = [];
  for (const name of await fileNames()) {
    const plan = name.endsWith(".json") ? await read(join(records, name)) : null;
    if (plan !== null) found.push(plan);
  }
  return found.sort((one, other) =>
    one.changed < other.changed ? 1 : one.changed > other.changed ? -1 : 0
  );
}

/** The time as every version of this script writes it, because the records are sorted by it. */
function now(): string {
  const time = Temporal.Now.instant().toString({ smallestUnit: "microsecond" });
  return time.replace("Z", "+00:00");
}

async function newPlan(branch: Branch, title: string): Promise<Plan> {
  const start = await commitOf(`refs/heads/${branch}`);
  if (start === null) throw new Stop(`there is no branch ${branch}`);
  return { title, branch, start, changed: now(), steps: new Map(), ended: false };
}

/** False if the file is gone: an older copy of this script deletes it without the lock. */
async function writtenBefore(path: string, at: number): Promise<boolean> {
  try {
    const { mtime } = await Deno.stat(path);
    return mtime !== null && mtime.getTime() < at;
  } catch (error) {
    if (isMissing(error)) return false;
    throw error;
  }
}

async function remove(path: string): Promise<void> {
  try {
    await patiently(() => Deno.remove(path));
  } catch (error) {
    if (!isMissing(error)) throw error;
  }
}

async function start(branch: Branch, title: string): Promise<void> {
  const oldest = Date.now() - KEPT_DAYS * 24 * 3600 * 1000;
  using _lock = await alone();
  for (const plan of await plans()) {
    const path = await recordPath(plan.branch);
    // The file was written when the plan ended, which can be long after its last step.
    if (!plan.ended || !await writtenBefore(path, oldest)) continue;
    const [first, last] = [`${quoted(plan.branch)}.`, ".log"];
    const logs = (await fileNames()).filter((name) =>
      name.length >= first.length + last.length && name.startsWith(first) && name.endsWith(last)
    );
    for (const file of [path, ...logs.map((name) => join(path, "..", name))]) await remove(file);
  }
  await write(await newPlan(branch, title));
}

function stepName(step: string): string {
  return KNOWN_STEPS.get(step.toLowerCase().replaceAll("-", " ")) ?? step;
}

// The commands

/** Ends a command early once `giveUp`, asked every so many seconds, says so. */
export interface Watch {
  readonly giveUp: () => Promise<boolean>;
  readonly every: number;
}

export interface RunOptions {
  /**
   * With it, the command may end early: the answer is then `null`, and nothing is recorded. The
   * command also runs in a session of its own on Unix, so that its end is also that of what it
   * started. Ctrl+C then does not reach it: pass a `signal`.
   */
  readonly watch?: Watch;
  /** When such a command passes, it also ends a failure set by hand. */
  readonly coversAll?: boolean;
  /**
   * Ends the command once aborted. `runStep` then records nothing, and throws the signal's reason.
   */
  readonly signal?: AbortSignal;
}

interface Running {
  readonly process: ChildProcess;
  /** Whether it leads a session of its own, with all that it started. */
  readonly apart: boolean;
  /** Its exit code, or below zero the number of the signal that ended it. */
  readonly code: Promise<number>;
}

/** The command as one line that a POSIX shell splits into the same arguments. */
export function shellLine(command: readonly string[]): string {
  return command.map((part) =>
    /^[\w@%+=:,./-]+$/.test(part) ? part : `'${part.replaceAll("'", `'"'"'`)}'`
  ).join(" ");
}

/** Starts the command, with both of its outputs in one file. */
async function launch(
  [name, ...args]: readonly [string, ...string[]],
  log: string,
  { apart }: Pick<Running, "apart">,
): Promise<Running> {
  // `Deno.Command` cannot write to a file. Through pipes, the lines of the two outputs would lose
  // their order, and a program that the command leaves behind would keep this script waiting.
  const output = openSync(log, "w");
  let process: ChildProcess;
  try {
    process = childProcess.spawn(name, args, {
      stdio: ["inherit", output, output],
      detached: apart,
    });
  } finally {
    closeSync(output);
  }
  const code = new Promise<number>((resolve) => {
    process.once("exit", (code, signal) => {
      // Deno gives the codes of Windows, such as 0xC0000005, as negative numbers.
      resolve(signal === null ? (code ?? 0) >>> 0 : -constants.signals[signal]);
    });
  });
  try {
    await once(process, "spawn");
  } catch (error) {
    if (codeOf(error) === "ENOENT") {
      throw new Stop(`${name} is not installed`, { cause: error });
    }
    throw error;
  }
  return { process, apart, code };
}

/** What the promise gives, or `null` when that takes more than so many seconds. */
async function within<T>(seconds: number, wanted: Promise<T>): Promise<T | null> {
  const late = Promise.withResolvers<null>();
  const timer = setTimeout(late.resolve, seconds * 1000, null);
  try {
    return await Promise.race([wanted, late.promise]);
  } finally {
    clearTimeout(timer);
  }
}

/** The command's exit code, or `null` once `watch` ended it. */
async function runCommand(
  command: readonly [string, ...string[]],
  log: string,
  { watch, signal }: RunOptions,
): Promise<number | null> {
  signal?.throwIfAborted();
  const running = await launch(command, log, { apart: watch !== undefined && !onWindows });
  try {
    signal?.throwIfAborted();
    const aborted = new Promise<never>((_, reject) => {
      signal?.addEventListener("abort", () => reject(signal.reason), { once: true });
    });
    // No time limit but `watch`: only whoever runs the checks knows how long they take.
    const ended = watch === undefined ? running.code : watched(running, watch);
    return await Promise.race([ended, aborted]);
  } finally {
    if (await within(INTERRUPT_SECONDS, running.code) === null) await endLeft(running, watch);
  }
}

/** Ends the command after an error or an abort. */
async function endLeft(running: Running, watch: Watch | undefined): Promise<void> {
  if (watch === undefined) {
    running.process.kill("SIGKILL");
    return;
  }
  try {
    await end(running);
  } catch (reason) {
    // Catch every error, because one thrown here would hide the first.
    console.error(messageOf(reason));
  }
}

async function watched(running: Running, { giveUp, every }: Watch): Promise<number | null> {
  for (;;) {
    const code = await within(every, running.code);
    if (code !== null) return code;
    if (await giveUp()) {
      await end(running);
      return null;
    }
  }
}

/** Ends a command that runs with a `watch`, and what it started. */
async function end({ process: { pid }, apart, code }: Running): Promise<void> {
  if (pid === undefined) return;
  if (!apart) {
    await ask(["taskkill", "/F", "/T", "/PID", String(pid)]);
    if (await within(END_SECONDS, code) === null) {
      throw new Stop(`the command does not end: stop process ${pid} by hand`);
    }
    return;
  }
  // The second signal also ends what outlives the command itself.
  for (const how of ["SIGTERM", "SIGKILL"] as const) {
    try {
      process.kill(-pid, how);
    } catch (error) {
      if (codeOf(error) === "ESRCH") return;
      throw error;
    }
    await within(END_SECONDS, code);
  }
}

/**
 * Runs the command and records whether it passed. Returns 0 if it did, 1 if not. A step may take
 * several commands, each in a run of its own: it is done once the last run of each passed on the
 * same code.
 */
export async function runStep(
  branch: Branch,
  step: string,
  command: readonly [string, ...string[]],
  options: RunOptions = {},
): Promise<number | null> {
  if ((await uncommitted(Deno.cwd())).length > 0) {
    throw new Stop("commit first: a result belongs to a commit, and there are uncommitted files");
  }
  const name = stepName(step);
  const commit = await commitOf("HEAD");
  if (commit === null) throw new Stop("commit first: this branch has no commit");
  const line = shellLine(command);
  const records = await folder();
  await Deno.mkdir(records, { recursive: true });
  // Two commands may run at once, each with its log.
  const log = join(records, `${quoted(branch)}.${crc32(line).toString(16).padStart(8, "0")}.log`);
  const started = performance.now();
  const code = await runCommand(command, log, options);
  if (code === null) return null;
  const seconds = (performance.now() - started) / 1000;

  {
    using _lock = await alone();
    const plan = await recorded(branch) ?? await newPlan(branch, branch);
    const { coversAll = false } = options;
    const after = await afterRun(plan.steps.get(name), line, commit, code, { coversAll });
    await write({ ...withStep(plan, name, after), changed: now() });
  }

  const how = code === 0 ? "passed" : `failed, exit code ${code}`;
  console.log(`${how} in ${seconds.toFixed(0)} s: ${line}`);
  if (code === 0) return 0;
  const lines = decode(await Deno.readFile(log)).replace(/(?:\r\n?|\n)$/, "").split(/\r\n?|\n/);
  console.log(lines.slice(-SHOWN_LINES).join("\n"));
  console.log(`The whole output: ${log}`);
  return 1;
}

/** The step once this command ended with this code. */
async function afterRun(
  before: Step | undefined,
  line: string,
  commit: Commit,
  code: number,
  { coversAll }: { readonly coversAll: boolean },
): Promise<Step> {
  const passes = code === 0;
  const onSameCode = before !== undefined && await sameTree(before.commit, commit) ? before : null;
  const runs = new Map([...onSameCode?.ran?.runs ?? [], [line, passes]]);
  const failure = coversAll && passes ? null : onSameCode?.failure ?? null;
  // A failure forgets where every command passed.
  const passed = new Map<string, Commit>(
    passes && failure === null ? [...before?.ran?.passed ?? [], [line, commit]] : [],
  );
  const ran: Ran = { runs, passed, limited: false };
  const failed = [...runs].filter(([, wentWell]) => !wentWell).map(([one]) => `\`${one}\``);
  if (failed.length > 0 || failure !== null) {
    const said = [failure ?? "", failed.length > 0 ? `${failed.join(", ")} failed` : ""];
    return { state: "failed", note: said.filter(Boolean).join("; "), commit, ran, failure };
  }
  const note = runs.size === 1 ? `\`${line}\` passed` : `${runs.size} commands passed`;
  return { state: "done", note, commit, ran, failure: null };
}

/** Says that the checks which just passed are enough, though they are not all of them. */
export async function limitChecks(branch: Branch, note: string): Promise<void> {
  using _lock = await alone();
  const plan = await planOf(branch);
  const checks = plan.steps.get("Checks");
  if (checks === undefined || checks.ran === null) {
    throw new Stop("the checks were set by hand, and ran no command");
  }
  const limited = { ...checks, note, ran: { ...checks.ran, limited: true } };
  await write(withStep(plan, "Checks", limited));
}

/**
 * Records that the user accepts a failed review as it is, with the findings in its note.
 *
 * Changes nothing if the review is already done or skipped, for example because it was accepted
 * before.
 */
export async function accept(branch: Branch, step: string, main: string): Promise<void> {
  const name = stepName(step);
  using _lock = await alone();
  const plan = await planOf(branch);
  const row = await stepRow(plan, await placeOf(plan, main), name);
  if (row.state === "done" || row.state === "skip") return;
  const review = plan.steps.get(name);
  if (review === undefined || row.state !== "failed" || row.note === "") {
    throw new Stop(
      `${name}: ${row.note || `${row.state} without a note`}\nOnly a review of the current code ` +
        "that is recorded as failed, with its open findings as the note, can be accepted",
    );
  }
  const accepted: Step = {
    ...review,
    state: "done",
    note: `accepted by the user: ${row.note}`,
    failure: null,
  };
  await write({ ...withStep(plan, name, accepted), changed: now() });
}

export async function setStep(
  branch: Branch,
  step: string,
  state: State,
  note: string,
  commit: string | null,
): Promise<void> {
  const name = stepName(step);
  if (name === "Merge" && state === "done" && commit === null) {
    throw new Stop("a merge that is done needs --commit, the commit that holds the plan");
  }
  using _lock = await alone();
  const plan = await recorded(branch) ?? await newPlan(branch, branch);
  const changed = await setByHand(plan, name, state, note, commit);
  await write({ ...withStep(plan, name, changed), changed: now(), ended: false });
}

async function setByHand(
  plan: Plan,
  name: string,
  state: State,
  note: string,
  commit: string | null,
): Promise<Step> {
  const at = commit || `refs/heads/${plan.branch}`;
  // The branch is gone once merged: what comes after, such as the cleanup, has no commit.
  const merged = commit === null ? plan.steps.get("Merge")?.commit : undefined;
  const found = await commitOf(at) ?? merged;
  if (found === undefined) throw new Stop(`there is no commit ${at}`);
  const before = plan.steps.get(name);
  if (state !== "waiting" || before === undefined) {
    return { state, note, commit: found, ran: null, failure: state === "failed" ? note : null };
  }
  // Keep the results of the commands, and the commit that they ran on.
  if (before.ran !== null) return { ...before, state, note };
  const failure = await sameTree(before.commit, found) ? before.failure : null;
  return { state, note, commit: found, ran: null, failure };
}

// What git and CI say now

/** The hash of the commit's files, or `null` if git cannot tell. */
async function commitTree(commit: string): Promise<string | null> {
  return await ask(["git", "rev-parse", "--verify", "-q", `${commit}^{tree}`]);
}

/** Whether both commits have the same files. Also `false` if git cannot tell. */
export async function sameTree(one: string, other: string): Promise<boolean> {
  const tree = await commitTree(one);
  return tree !== null && tree === await commitTree(other);
}

/**
 * What the branch itself changes at `commit`, the same after `main` is merged into it. `null` when
 * git cannot tell.
 */
async function ownChange(main: string, commit: string): Promise<string | null> {
  const diff = await ask(["git", "diff", "--no-ext-diff", `${main}...${commit}`]);
  if (diff === null) return null;
  const patch = await ask(["git", "patch-id", "--stable"], { stdin: `${diff}\n` });
  return patch?.split(" ")[0] ?? null;
}

export async function sameChange(main: string, one: string, other: string): Promise<boolean> {
  if (await sameTree(one, other)) return true;
  const change = await ownChange(main, one);
  return change !== null && change === await ownChange(main, other);
}

interface CiRun {
  readonly workflow: string;
  /** Waiting until the run ended. */
  readonly state: State;
}

function ciRun(about: unknown): CiRun {
  if (
    !isRecord(about) || typeof about.workflowName !== "string" || typeof about.status !== "string"
  ) {
    throw new Stop(`gh listed a run that cannot be read: ${JSON.stringify(about)}`);
  }
  const { workflowName: workflow, status, conclusion } = about;
  if (status !== "completed" || typeof conclusion !== "string") {
    return { workflow, state: "waiting" };
  }
  const isGood = ["success", "skipped", "neutral"].includes(conclusion);
  return { workflow, state: isGood ? "done" : "failed" };
}

/** Whether the project has workflows at this commit. `null` when git cannot tell. */
async function hasCi(commit: string): Promise<boolean | null> {
  const found = await ask(["git", "ls-tree", "--name-only", commit, ".github/workflows/"]);
  return found === null ? null : found !== "";
}

/** How CI went for a pushed commit. */
async function ci(commit: Commit): Promise<Row> {
  const step = "CI";
  const asked = ["--commit", commit, "--json", "workflowName,status,conclusion"];
  const shown = await ask(["gh", "run", "list", ...asked]);
  if (shown === null) return { state: "waiting", step, note: "not known: gh gave no answer" };
  const listed: unknown = JSON.parse(shown);
  if (!Array.isArray(listed)) throw new Stop(`gh listed no runs: ${shown}`);
  // The last run of each workflow comes first.
  const last = new Map(listed.map(ciRun).reverse().map((run) => [run.workflow, run.state]));
  if (last.size === 0) return { state: "waiting", step, note: "no run yet" };
  const failed = [...last].filter(([, state]) => state === "failed").map(([workflow]) => workflow);
  if (failed.length > 0) return { state: "failed", step, note: failed.sort().join(", ") };
  const runs = [...last.values()].includes("waiting");
  return runs
    ? { state: "waiting", step, note: "running" }
    : { state: "done", step, note: "passed" };
}

// The table

interface Row {
  readonly state: State;
  readonly step: string;
  readonly note: string;
}

interface Merged {
  /** The commit that holds the plan. */
  readonly commit: Commit;
  readonly pushed: boolean;
}

/** Where a plan's work is. */
interface Place {
  readonly main: string;
  /** The branch's last commit, or `null` once the branch is gone. */
  readonly tip: Commit | null;
  /** `null` until the plan is merged. */
  readonly merged: Merged | null;
}

async function placeOf(plan: Plan, main: string): Promise<Place> {
  const tip = await commitOf(`refs/heads/${plan.branch}`);
  const commit = await mergedAs(plan, main, tip);
  const merged = commit === null ? null : { commit, pushed: await holds(main, commit) };
  return { main, tip, merged };
}

async function mergedAs(plan: Plan, main: string, tip: Commit | null): Promise<Commit | null> {
  const merge = plan.steps.get("Merge");
  if (merge?.state === "done") return merge.commit;
  // Without a record, the built plan's commit in main shows it. The tip alone does not: a new
  // branch that takes main in is there too.
  const implement = plan.steps.get("Implement");
  const isBuilt = implement !== undefined && implement.state !== "waiting" &&
    implement.commit !== plan.start;
  return tip !== null && isBuilt && await holds(main, tip) ? tip : null;
}

/**
 * The commits of a review and of the later ones, whose fixes do not need it again. A later review
 * that still runs or that failed counts too, because the session records it after each pass.
 */
function reviewedAt(plan: Plan, name: string, step: Step): Commit[] {
  const later = REVIEWS.includes(name) ? REVIEWS.slice(REVIEWS.indexOf(name) + 1) : [];
  const steps = later.flatMap((each) => plan.steps.get(each) ?? []);
  return [step, ...steps.filter(({ state }) => state !== "skip")].map(({ commit }) => commit);
}

async function stepRow(plan: Plan, place: Place, name: string): Promise<Row> {
  const step = plan.steps.get(name);
  // The step may be under way or done, because a session can forget to record it.
  if (step === undefined) return { state: "waiting", step: name, note: "not recorded" };
  const { main, tip, merged } = place;
  if ((step.state === "done" || step.state === "failed") && tip !== null && merged === null) {
    if (name === "Checks" && !await sameTree(step.commit, tip)) {
      return { state: "waiting", step: name, note: "run again: the code changed since" };
    }
    if (name.startsWith("Review") && !await isReviewed(reviewedAt(plan, name, step), main, tip)) {
      return { state: "waiting", step: name, note: "one more pass: the code changed since" };
    }
  }
  return { state: step.state, step: name, note: step.note };
}

async function isReviewed(at: readonly Commit[], main: string, tip: Commit): Promise<boolean> {
  for (const commit of at) if (await sameChange(main, commit, tip)) return true;
  return false;
}

async function mergeRow(plan: Plan, { main, tip, merged }: Place): Promise<Row> {
  const step = "Merge";
  const merge = plan.steps.get(step);
  if (merged !== null) {
    return merged.pushed
      ? { state: "done", step, note: merge?.note || `\`${merged.commit.slice(0, 8)}\`` }
      : { state: "waiting", step, note: "not pushed yet" };
  }
  if (tip === null) return { state: "waiting", step, note: "the branch is gone" };
  const missing = await ask(["git", "rev-list", "--count", `${tip}..${main}`]);
  const more = missing === null
    ? `; git cannot compare it with ${main}`
    : missing === "0"
    ? ""
    : `; ${missing} new on ${local(main)}`;
  return { state: merge?.state ?? "waiting", step, note: (merge?.note || "not merged yet") + more };
}

async function ciRow(plan: Plan, place: Place): Promise<Row | null> {
  const { main, tip, merged } = place;
  const onBranch = await commitOf(`refs/remotes/origin/${plan.branch}`);
  const pushed = merged?.pushed ? merged.commit : onBranch === tip ? onBranch : null;
  if (pushed === null && plan.steps.has("CI")) return stepRow(plan, place, "CI");
  const at = pushed ?? merged?.commit ?? tip ?? main;
  const found = await hasCi(at);
  if (found === null) {
    return {
      state: "waiting",
      step: "CI",
      note: `not known: git cannot read ${at.slice(0, 8)}`,
    };
  }
  if (!found) return null;
  return pushed === null ? { state: "waiting", step: "CI", note: "after the push" } : ci(pushed);
}

interface Shown {
  readonly rows: readonly Row[];
  /** Nothing is left to do for the plan. */
  readonly ended: boolean;
}

async function shownOf(plan: Plan, main: string): Promise<Shown> {
  const place = await placeOf(plan, main);
  const others = [...plan.steps.keys()].filter((name) =>
    !STEPS.includes(name) && name !== REVIEW_DOCUMENTATION
  );
  const rows: Row[] = [];
  for (const name of ["Implement", ...others]) rows.push(await stepRow(plan, place, name));
  const worktree = (await worktrees()).get(plan.branch);
  if (place.merged === null && worktree !== undefined && existsSync(worktree)) {
    const files = (await uncommitted(worktree)).length;
    const note = `${files} uncommitted file${files > 1 ? "s" : ""}`;
    if (files > 0) rows.push({ state: "waiting", step: "Commit", note });
  }
  const documentation = plan.steps.has(REVIEW_DOCUMENTATION) ? [REVIEW_DOCUMENTATION] : [];
  for (const name of [...CHECKS_AND_REVIEWS, ...documentation]) {
    rows.push(await stepRow(plan, place, name));
  }
  rows.push(await mergeRow(plan, place));
  const ciFound = await ciRow(plan, place);
  if (ciFound !== null) rows.push(ciFound);
  return {
    rows: rows.filter(({ step }) => plan.steps.get(step)?.state !== "skip"),
    ended: place.merged === null
      ? place.tip === null
      : place.merged.pushed && (ciFound === null || ciFound.state === "done"),
  };
}

/** What the plan still lacks before a merge, a step and its note each. */
export async function unfinished(plan: Plan): Promise<string[]> {
  const merge = plan.steps.get("Merge");
  if (merge?.state === "done") {
    // The branch is a new one of the same name: nothing was recorded about its code.
    const commit = merge.commit.slice(0, 8);
    return [`Merge: this plan was merged as ${commit}: start a plan for the new work`];
  }
  const { rows } = await shownOf(plan, await mainBranch());
  return rows.filter(({ state, step }) => state !== "done" && step !== "Merge" && step !== "CI")
    .map(({ step, note }) => `${step}: ${note}`);
}

function table(plan: Plan, rows: readonly Row[]): string {
  const cell = (text: string): string => text.trim().split(/\s+/).join(" ").replaceAll("|", "\\|");
  // In characters: `length` counts most emoji twice.
  const width = (text: string): number => [...text].length;
  const pad = (text: string, to: number): string => text + " ".repeat(to - width(text));
  const lines = rows.map(({ state, step, note }) =>
    [ICONS[state], cell(step), cell(note)] as const
  );
  const nameWidth = Math.max("Step".length, ...lines.map(([, name]) => width(name)));
  const noteWidth = Math.max(3, ...lines.map(([, , note]) => width(note)));
  const title = `**${plan.title}**`;
  return [
    plan.title === plan.branch ? title : `${title} (\`${plan.branch}\`)`,
    "",
    `|    | ${pad("Step", nameWidth)} | ${pad("", noteWidth)} |`,
    `|----|${"-".repeat(nameWidth + 2)}|${"-".repeat(noteWidth + 2)}|`,
    ...lines.map(([icon, name, note]) =>
      `| ${icon} | ${pad(name, nameWidth)} | ${pad(note, noteWidth)} |`
    ),
  ].join("\n");
}

/**
 * What the project's copy of dev-standards says about itself, such as that it is behind, or `null`
 * without a copy or an answer.
 */
async function newerStandards(): Promise<string | null> {
  const top = await ask(["git", "rev-parse", "--show-toplevel"]);
  if (top === null) return null;
  const standards = join(top, "docs/standards");
  const script = join(standards, "update.ts");
  if (!existsSync(script)) return null;
  const lock = `--lock=${join(standards, "deno.lock")}`;
  return ask([Deno.execPath(), "run", "-A", "--no-config", lock, "--frozen", script, "--check"]);
}

/** What to show of the plan. Records whether it ended. */
async function shownNow(plan: Plan, main: string): Promise<Shown> {
  const found = await shownOf(plan, main);
  if (found.ended !== plan.ended) {
    using _lock = await alone();
    // Another session may have changed it since: the next `show` looks at that.
    const latest = await recorded(plan.branch);
    if (latest !== null && planText(latest) === planText(plan)) {
      await write({ ...plan, ended: found.ended });
    }
  }
  return found;
}

/** The tables of the plans under way, or that of the last one that ended. */
async function everyTable(known: readonly Plan[], main: string): Promise<string[]> {
  const underWay: string[] = [];
  let last: string | null = null;
  for (const plan of known) {
    // Of the plans that ended, show only the last one, and only if none is under way.
    if (plan.ended && (last !== null || underWay.length > 0)) continue;
    const found = await shownNow(plan, main);
    if (!found.ended) underWay.push(table(plan, found.rows));
    else last ??= table(plan, found.rows);
  }
  return underWay.length > 0 || last === null ? underWay : [last];
}

/** For each branch, the table of its plan, or a line when it has none. */
async function namedTables(
  known: readonly Plan[],
  main: string,
  branches: readonly Branch[],
): Promise<string[]> {
  const parts: string[] = [];
  for (const branch of new Set(branches)) {
    const plan = known.find((one) => one.branch === branch);
    parts.push(
      plan === undefined
        ? `No plan is recorded for \`${branch}\`.`
        : table(plan, (await shownNow(plan, main)).rows),
    );
  }
  return parts;
}

/** Counts the plans under way on other branches than these. */
async function othersLine(
  known: readonly Plan[],
  main: string,
  branches: readonly Branch[],
): Promise<string | null> {
  let count = 0;
  for (const plan of known) {
    if (plan.ended || branches.includes(plan.branch)) continue;
    if (!(await shownNow(plan, main)).ended) count++;
  }
  if (count === 0) return null;
  return `${count} other plan${count > 1 ? "s" : ""}: \`/implementation-status all\``;
}

/** The text for the plans of these branches, or for those under way if no branch is given. */
async function show(branches: readonly Branch[]): Promise<string> {
  const known = await plans();
  const parts: (string | null)[] = [];
  let others: string | null = null;
  if (known.length === 0) {
    parts.push("No implementation is recorded in this repository.");
  } else {
    const isOffline = Boolean(await ask(["git", "remote"])) &&
      await ask(["git", "fetch", "-q", "origin"]) === null;
    const main = await mainBranch();
    const isNamed = branches.length > 0;
    parts.push(...await (isNamed ? namedTables(known, main, branches) : everyTable(known, main)));
    if (isOffline) {
      parts.push("The remote gave no answer: the merge is as this machine last saw it.");
    }
    if (isNamed) others = await othersLine(known, main, branches);
  }
  return [...parts, await newerStandards(), others].filter(Boolean).join("\n\n");
}

// The command line

type Request =
  | { readonly kind: "help" }
  | { readonly kind: "show"; readonly branches: readonly Branch[] }
  | { readonly kind: "start"; readonly title: string; readonly branch: string | undefined }
  | { readonly kind: "run"; readonly step: string; readonly command: readonly string[] }
  | {
    readonly kind: "set";
    readonly step: string;
    readonly state: State;
    readonly note: string;
    readonly commit: string | null;
    readonly branch: string | undefined;
  };

/** Throws an error with a message for the user when the arguments cannot be read. */
function readRequest([name = "show", ...args]: readonly string[]): Request {
  if (name === "-h" || name === "--help") return { kind: "help" };
  if (name === "run") {
    // What follows the step is the command's own, also its options.
    const [step, ...line] = args;
    if (step === "-h" || step === "--help") return { kind: "help" };
    if (step === undefined || step.startsWith("-")) throw new Error("run needs a step");
    return { kind: "run", step, command: line[0] === "--" ? line.slice(1) : line };
  }

  // A note may start with a dash, such as "- 2 fixes". The mark hides that from `parseArgs`.
  const mark = "\0";
  const hidden = args.map((arg) =>
    /^-(?:\d+$|\d*\.\d+$|.*\s)/.test(arg) && !/^--(?:branch|commit)=/.test(arg) ? mark + arg : arg
  );
  const { values, positionals } = parseArgs({
    args: hidden,
    allowPositionals: true,
    options: {
      help: { type: "boolean", short: "h" },
      branch: { type: "string" },
      commit: { type: "string" },
    },
  });
  if (values.help) return { kind: "help" };
  if (values.commit !== undefined && name !== "set") throw new Error("only set takes --commit");
  const given = positionals.map((arg) => arg.startsWith(mark) ? arg.slice(mark.length) : arg);
  const { branch, commit } = values;
  switch (name) {
    case "show":
      if (branch !== undefined) throw new Error("show takes the branches without --branch");
      return { kind: "show", branches: given.map((branch) => branch as Branch) };
    case "start": {
      const [title, ...more] = given;
      if (title === undefined || more.length > 0) throw new Error("start needs one title");
      return { kind: "start", title, branch };
    }
    case "set": {
      const [step, state, note = "", ...more] = given;
      if (step === undefined || state === undefined || more.length > 0) {
        throw new Error("set needs a step, a state and at most one note");
      }
      return { kind: "set", step, state: stateFrom(state), note, commit: commit ?? null, branch };
    }
    default:
      throw new Error(`there is no command ${name}`);
  }
}

/** The branch of this name, or the current one without it. */
async function planBranch(named?: string): Promise<Branch> {
  const found = named ?? await ask(["git", "branch", "--show-current"]);
  if (!found) throw new Stop("no branch is checked out here: name the plan's with --branch");
  if (found === local(await mainBranch())) {
    throw new Stop(`${found} holds no plan of its own: name the plan's with --branch`);
  }
  return found as Branch;
}

/** Runs the command of a step until its end or Ctrl+C. */
async function runHere(step: string, [name, ...args]: readonly string[]): Promise<number> {
  const stop = new AbortController();
  let exitCode = 0;
  await onSignals(["SIGINT"], (code) => {
    // Pressed once more, Ctrl+C ends this script at once.
    if (stop.signal.aborted) Deno.exit(code);
    exitCode = code;
    stop.abort(new Stop("stopped by Ctrl+C: nothing was recorded"));
  });
  try {
    // A command runs on the code of this folder, so `run` takes no other branch.
    const branch = await planBranch();
    if (name === undefined) throw new Stop("name the command after --");
    stop.signal.throwIfAborted();
    return await runStep(branch, step, [name, ...args], { signal: stop.signal }) ?? 0;
  } catch (error) {
    if (error !== stop.signal.reason) throw error;
    console.error(`implementation-status: ${messageOf(error)}`);
    return exitCode;
  }
}

async function answer(request: Request): Promise<number> {
  switch (request.kind) {
    case "help":
      console.log(USAGE);
      return 0;
    case "show":
      console.log(await show(request.branches));
      return 0;
    case "start":
      await start(await planBranch(request.branch), request.title);
      return 0;
    case "run":
      return await runHere(request.step, request.command);
    case "set": {
      const { step, state, note, commit } = request;
      await setStep(await planBranch(request.branch), step, state, note, commit);
      return 0;
    }
  }
}

async function main(): Promise<number> {
  let request: Request;
  try {
    request = readRequest(Deno.args);
  } catch (error) {
    // Every error here is about the arguments.
    console.error(`${USAGE}\n\nimplementation-status: ${messageOf(error)}`);
    return 2;
  }
  try {
    return await answer(request);
  } catch (error) {
    if (!(error instanceof Stop)) throw error;
    console.error(`implementation-status: ${error.message}`);
    return 1;
  }
}

if (import.meta.main) Deno.exitCode = await main();
