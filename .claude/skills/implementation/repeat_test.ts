/**
 * Runs one Rust test many times, to tell a test that fails at random from one that is broken.
 *
 *     deno run -A --no-config repeat_test.ts <crate> <test> [--times 30] [--main] [-- <cargo's arguments>]
 *
 * The test's name is the whole one, as `cargo test` prints it: `hub::tests::it_answers`. It runs
 * alone, then with the tests of its module, then with all of its binary, since a test may fail only
 * beside others. Each round ends after a minute, or after `--times` runs.
 *
 * `--main` does the same on the default branch, in a worktree it makes beside this checkout and
 * removes at the end: a failure there is no fault of the branch. It builds everything again.
 *
 * It ends with 0 when every run passed, with 1 when one failed, and with 2 when it could not run.
 *
 * It needs every permission, because Deno does not limit the programs that it starts, such as
 * git and cargo.
 */

import { Buffer } from "node:buffer";
import { basename, dirname, normalize } from "node:path";
import { parseArgs } from "node:util";

import {
  ask,
  decode,
  isMissing,
  isRecord,
  mainBranch,
  messageOf,
  need,
  Stop,
} from "../shared/commands.ts";
import { onSignals } from "../shared/signals.ts";

const USAGE = `usage: repeat_test.ts <crate> <test> [--times N] [--main] [-- <cargo's arguments>]

Runs one Rust test many times: alone, with the tests of its module, and with its whole binary.

  <test>       its whole name, as cargo test prints it
  --times N    at most this many runs a round (default: 30)
  --main       also on the default branch, in a worktree that is removed at the end

It ends with 0 when every run passed, with 1 when one failed, and with 2 when it could not run.`;
const ROUND_SECONDS = 60;
const RUN_SECONDS = 600;

/** Ends the run of cargo on Ctrl+C, so that the script can still remove its worktree. */
const interrupted = new AbortController();

class Interrupted extends Error {
  constructor(readonly exitCode: number) {
    super("interrupted");
  }
}

interface Round {
  readonly title: string;
  readonly passed: number;
  readonly failed: number;
  /** The output of the first run that failed. */
  readonly output: string;
}

interface Printed {
  readonly stdout: string;
  /** With the errors, in the order they came. */
  readonly all: string;
}

/** What `cargo test` printed, whether the tests passed or not. */
async function cargoTest(
  folder: string,
  args: readonly string[],
  filters: readonly string[],
): Promise<Printed> {
  const limit = AbortSignal.timeout(RUN_SECONDS * 1000);
  const signal = AbortSignal.any([limit, interrupted.signal]);
  const child = startCargo(["test", ...args, "--", ...filters], folder, "piped", signal);
  const stdout: Uint8Array[] = [];
  const all: Uint8Array[] = [];
  const into = (...lists: Uint8Array[][]): WritableStream<Uint8Array> =>
    new WritableStream({ write: (chunk) => lists.forEach((list) => list.push(chunk)) });
  // The signal also ends the reading: a test that hangs outlives cargo, and keeps its output open.
  const read = Promise.all([
    child.stdout.pipeTo(into(stdout, all), { signal }),
    child.stderr.pipeTo(into(all), { signal }),
  ]);
  try {
    await read;
  } catch (error) {
    if (!signal.aborted) throw error;
  }
  // The caller looks for the test in the output, because another one may have failed.
  await child.status;
  interrupted.signal.throwIfAborted();
  if (signal.aborted) {
    throw new Stop(`a run took more than ${RUN_SECONDS} seconds: the test may hang`);
  }
  return { stdout: decode(Buffer.concat(stdout)), all: decode(Buffer.concat(all)) };
}

function startCargo(
  args: readonly string[],
  cwd: string,
  stderr: "piped" | "inherit",
  signal: AbortSignal,
): Deno.ChildProcess {
  signal.throwIfAborted();
  try {
    return new Deno.Command("cargo", {
      args: [...args],
      cwd,
      stdout: "piped",
      stderr,
      signal,
    }).spawn();
  } catch (error) {
    if (isMissing(error)) throw new Stop("cargo is not installed", { cause: error });
    throw error;
  }
}

/** Builds the crate's tests, and gives the arguments that choose each of their binaries. */
async function binaries(folder: string, build: readonly string[]): Promise<string[][]> {
  const args = ["test", "-q", ...build, "--no-run", "--message-format", "json"];
  // No time limit: a first build may take very long.
  const done = await startCargo(args, folder, "inherit", interrupted.signal).output();
  interrupted.signal.throwIfAborted();
  if (!done.success) throw new Stop("the tests do not build: see cargo's errors above");
  return decode(done.stdout).split("\n").filter((line) => line.startsWith("{"))
    .flatMap((line) => {
      const chosen = binaryFrom(JSON.parse(line));
      return chosen === null ? [] : [chosen];
    });
}

/** The arguments that choose the test binary that this message of cargo is about, if it is. */
function binaryFrom(message: unknown): string[] | null {
  if (
    !isRecord(message) || message.reason !== "compiler-artifact" ||
    typeof message.executable !== "string" || !isRecord(message.profile) ||
    message.profile.test !== true || !isRecord(message.target)
  ) return null;
  const { kind: kinds, name } = message.target;
  const kind: unknown = Array.isArray(kinds) ? kinds[0] : undefined;
  if (typeof kind !== "string" || typeof name !== "string") return null;
  return ["bin", "test", "example"].includes(kind) ? [`--${kind}`, name] : ["--lib"];
}

/** The arguments that run the one binary that holds the test. */
async function binaryWith(
  test: string,
  folder: string,
  build: readonly string[],
): Promise<string[]> {
  const holding: string[][] = [];
  for (const binary of await binaries(folder, build)) {
    const filters = [test, "--exact", "--list"];
    const listed = await cargoTest(folder, ["-q", ...build, ...binary], filters);
    if (listed.stdout.split(/\r?\n/).includes(`${test}: test`)) holding.push(binary);
  }
  const [binary, ...others] = holding;
  if (binary === undefined) {
    throw new Stop(`no test has the name ${test}: give it whole, as cargo test prints it`);
  }
  if (others.length > 0) {
    const choices = holding.map((one) => one.join(" ")).join(" or ");
    throw new Stop(`several binaries have ${test}: choose one after --, ${choices}`);
  }
  return [...build, ...binary];
}

interface Trial {
  readonly test: string;
  readonly folder: string;
  /** Those of cargo, which choose the test's binary. */
  readonly args: readonly string[];
  readonly times: number;
}

async function repeat(title: string, trial: Trial, filters: readonly string[]): Promise<Round> {
  let passed = 0;
  const failures: string[] = [];
  const started = performance.now();
  while (passed + failures.length < trial.times) {
    const printed = await cargoTest(trial.folder, trial.args, filters);
    // Only this test counts: another one may fail beside it.
    if (printed.stdout.includes(`test ${trial.test} ... ok`)) passed += 1;
    else failures.push(printed.all);
    if (performance.now() - started > ROUND_SECONDS * 1000) break;
  }
  console.log(`${title}: ${passed} of ${passed + failures.length} passed`);
  return { title, passed, failed: failures.length, output: failures[0] ?? "" };
}

async function rounds(
  test: string,
  folder: string,
  build: readonly string[],
  times: number,
): Promise<Round[]> {
  const trial = { test, folder, args: await binaryWith(test, folder, build), times };
  const module = test.slice(0, Math.max(0, test.lastIndexOf("::")));
  const found = [await repeat("Alone", trial, [test, "--exact"])];
  if (module !== "") found.push(await repeat(`With ${module}`, trial, [`${module}::`]));
  found.push(await repeat("With its whole binary", trial, []));
  return found;
}

async function roundsOnMain(
  test: string,
  build: readonly string[],
  times: number,
): Promise<Round[]> {
  const main = await mainBranch();
  const root = normalize(await need(["git", "rev-parse", "--show-toplevel"]));
  const prefix = `${basename(root)}-main-`;
  const folder = await Deno.makeTempDir({ dir: dirname(root), prefix });
  console.log(`\nOn ${main}, in ${folder}:`);
  const limit = { seconds: RUN_SECONDS };
  try {
    await need(["git", "worktree", "add", "-q", "--detach", folder, main], limit);
  } catch (error) {
    // Its failure must not hide the one of git.
    await Deno.remove(folder, { recursive: true }).catch(() => {});
    throw error;
  }
  try {
    return await rounds(test, folder, build, times);
  } finally {
    // Its failure must not hide the one of a run.
    if (await ask(["git", "worktree", "remove", "--force", folder], limit) === null) {
      console.error(`${folder} is left: remove it with git worktree remove`);
    }
  }
}

function showFailure(found: readonly Round[]): void {
  const first = found.find((one) => one.failed > 0);
  if (first !== undefined) {
    console.log(`\nThe first failure, ${first.title.toLowerCase()}:\n${first.output.trim()}`);
  }
}

interface Arguments {
  readonly crate: string;
  readonly test: string;
  readonly times: number;
  readonly onMain: boolean;
  /** Those after `--`, for cargo. */
  readonly extra: readonly string[];
}

/** The arguments, or the exit code if the script printed its help or refused the arguments. */
function readArguments(): Arguments | number {
  const dashes = Deno.args.indexOf("--");
  const ours = dashes === -1 ? Deno.args : Deno.args.slice(0, dashes);
  const extra = dashes === -1 ? [] : Deno.args.slice(dashes + 1);
  try {
    const { values, positionals } = parseArgs({
      args: ours,
      allowPositionals: true,
      options: {
        help: { type: "boolean", short: "h" },
        times: { type: "string", default: "30" },
        main: { type: "boolean", default: false },
      },
    });
    if (values.help) {
      console.log(USAGE);
      return 0;
    }
    const [crate, test, ...others] = positionals;
    if (crate === undefined || test === undefined || others.length > 0) {
      throw new Error("give one crate and one test");
    }
    if (!/^\d+$/.test(values.times)) throw new Error(`--times is no number: ${values.times}`);
    return { crate, test, times: Number(values.times), onMain: values.main, extra };
  } catch (error) {
    console.error(`${USAGE}\n\nrepeat_test: ${messageOf(error)}`);
    return 2;
  }
}

async function main(): Promise<number> {
  await onSignals(["SIGINT"], (exitCode) => interrupted.abort(new Interrupted(exitCode)));
  const given = readArguments();
  if (typeof given === "number") return given;
  const { test, times, onMain } = given;
  const build = ["-p", given.crate, ...given.extra];
  try {
    const found = await rounds(test, Deno.cwd(), build, times);
    showFailure(found);
    if (onMain) found.push(...await roundsOnMain(test, build, times));
    return found.some((one) => one.failed > 0) ? 1 : 0;
  } catch (error) {
    if (error instanceof Interrupted) return error.exitCode;
    if (!(error instanceof Stop)) throw error;
    console.error(`repeat_test: ${error.message}`);
    return 2;
  }
}

if (import.meta.main) Deno.exitCode = await main();
