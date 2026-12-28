/**
 * Brings the default branch into a finished branch, runs the checks, and merges with `merge.ts`. It
 * starts again when the default branch moved meanwhile.
 *
 *     deno run -A --no-config merge_loop.ts <branch> [-F <message file, or - for the input>]
 *                                           [--check "just check"] [--accept <review>]
 *
 * `--check` is the command that runs every check. If the default branch moves after it passed, the
 * script only runs `just check-merge`, and `just test-crate <crate>` for each crate the branch
 * changes. Every check runs again when the branch itself changed since, after a check that
 * failed, and in a project without these two recipes.
 *
 * It merges nothing when the branch conflicts with the default one, when a check fails, when another
 * step of the plan is not done, or when the default branch still moves in the last round.
 *
 * `--accept <review>` merges with a review that is recorded as failed, because the user accepts the
 * findings in its note. The review is `review`, `review-standard` or `review-documentation`. It then
 * counts as done. If the code changes, it must run again, like any other review. Every other step
 * must still be done. To accept several reviews, repeat `--accept`.
 *
 * The checks run in the branch's worktree, and `/implementation-status` shows them.
 *
 * One merge runs at a time in a repository, all its worktrees included: another one waits for its
 * end.
 *
 * It needs every permission, because Deno does not limit the programs that it starts, such as
 * git, just and cargo.
 */

import { join } from "node:path";
import { parseArgs } from "node:util";

import {
  accept,
  folder as recordsFolder,
  limitChecks,
  planOf,
  REVIEWS,
  type RunOptions,
  runStep,
  sameChange,
  sameTree,
  shellLine,
  type Step,
  STEPS,
  unfinished,
} from "../implementation-status/implementation_status.ts";
import { find as findScope, packages } from "../review/scope.ts";
import {
  ask,
  type Branch,
  commitOf,
  firstWorktree,
  holds,
  local,
  lock,
  mainBranch,
  messageOf,
  need,
  Stop,
  uncommitted,
  worktrees,
} from "../shared/commands.ts";
import { merge, messageFor, ready, warnIfGone } from "./merge.ts";
import { onSignals } from "../shared/signals.ts";

const ACCEPTABLE: readonly string[] = REVIEWS.map((name) =>
  name.toLowerCase().replaceAll(" ", "-")
);
const USAGE = `usage: merge_loop.ts <branch> [-F <file>] [--check <command>] [--accept <review>]
                     [--rounds N] [--look SECONDS]

Checks a branch and merges it, and starts again when the default branch moved meanwhile.

  -F, --file <file>    the file with the commit message, or - for standard input
  --check <command>    the command that runs every check (default: "just check")
  --accept <review>    a failed review whose open findings the user accepted. Repeat it for several:
                       ${ACCEPTABLE.join(", ")}
  --rounds N           how often to start (default: 5)
  --look SECONDS       seconds between two looks at the default branch (default: 60)`;
/** The steps that the merge itself brings. */
const LATER: ReadonlySet<string> = new Set(["Checks", "Merge", "CI"]);
const TURN_SECONDS = 1;

interface Checks {
  /** The command that runs all of them, as one line. */
  readonly every: string;
  /** How often to start. */
  readonly rounds: number;
  /** The seconds between two looks at the default branch. */
  readonly look: number;
}

class Ended extends Error {
  constructor(readonly exitCode: number) {
    super("ended by a signal");
  }
}

const NO_CHECK = "--check names no command";

/** Ends the check that runs, if one does. The listener of the signals needs it. */
let runningCheck: AbortController | null = null;

/** Merges with the `accepted` reviews as they are. */
async function mergeLoop(
  branch: Branch,
  file: string | null,
  checks: Checks,
  accepted: readonly string[],
): Promise<string> {
  await need(["git", "fetch", "-q", "origin"]);
  const main = await mainBranch();
  if (!main.startsWith("origin/")) throw new Stop("origin has no default branch");
  const every = shellLine(checkWords(checks.every));
  if (every === "") throw new Stop(NO_CHECK);
  // Stop before the wait for what can already be checked. The turn checks all of it again.
  await worktreeOf(branch, main);
  const text = await messageFor(branch, main, file);
  for (const step of accepted) await accept(branch, step, main);
  await stopUnlessRecorded(branch);
  // The merge that runs may remove the caller's folder.
  Deno.chdir(await firstWorktree());
  const turn = await takeTurn(branch);
  try {
    await need(["git", "fetch", "-q", "origin"]);
    return await checkAndMerge(branch, main, file === null ? null : text, { ...checks, every });
  } finally {
    turn.close();
  }
}

/** Where the checks run. Stops when they cannot. */
async function worktreeOf(branch: Branch, main: string): Promise<string> {
  if (await commitOf(`refs/heads/${branch}`) === null || branch === local(main)) {
    throw new Stop(`there is no branch ${branch} to merge`);
  }
  const folder = (await worktrees()).get(branch);
  if (folder === undefined) {
    throw new Stop(`${branch} is checked out nowhere: the checks need its worktree`);
  }
  await planOf(branch);
  const files = await uncommitted(folder);
  if (files.length > 0) throw new Stop(`${branch} has uncommitted files:\n${files.join("\n")}`);
  return folder;
}

/**
 * Stops when a step besides the checks was never recorded as done.
 *
 * Whether the code changed since then is checked later, once the default branch is merged into it.
 */
async function stopUnlessRecorded(branch: Branch): Promise<void> {
  const { steps } = await planOf(branch);
  const left = [...new Set<string>([...STEPS, ...steps.keys()])]
    .filter((name) => !LATER.has(name))
    .map((name) => ({ name, state: steps.get(name)?.state ?? "not recorded" }))
    .filter(({ state }) => state !== "done" && state !== "skip")
    .map(({ name, state }) => `${name}: ${state}`);
  stopIfLeft(left);
}

/** Stops when a step besides the checks is not done. */
async function stopUnlessDone(branch: Branch): Promise<void> {
  const left = await unfinished(await planOf(branch));
  stopIfLeft(left.filter((one) => !one.startsWith("Checks:")));
}

function stopIfLeft(left: readonly string[]): void {
  if (left.length > 0) throw new Stop(`not every step is done:\n${left.join("\n")}`);
}

/** Without a `text`, the message is the branch's own, as it is when its checks start. */
async function checkAndMerge(
  branch: Branch,
  main: string,
  text: string | null,
  checks: Checks,
): Promise<string> {
  for (let round = 1; round <= checks.rounds; round++) {
    Deno.chdir(await worktreeOf(branch, main));
    const message = text ?? await messageFor(branch, main, null);
    console.log(
      `Round ${round}: ${main} is at ${await need(["git", "rev-parse", "--short", main])}`,
    );
    await bringIn(branch, main);
    await ready(branch, main, { allowUnfinished: true });
    await stopUnlessDone(branch);
    if (await check(branch, main, checks) && !await moved(main)) {
      try {
        return await merge(branch, () => Promise.resolve(message), { allowUnfinished: false });
      } catch (error) {
        // The default branch may have moved just before the push.
        if (!(error instanceof Stop) || !await moved(main)) throw error;
      }
    }
    console.log(`${main} moved`);
  }
  throw new Stop(`${main} moved in each of the ${checks.rounds} rounds: nothing was merged`);
}

/**
 * Whether the default branch has commits that the branch lacks, as of the last fetch that worked. If
 * the remote does not answer now, the push still fails when the branch is behind.
 */
async function moved(main: string): Promise<boolean> {
  await ask(["git", "fetch", "-q", "origin"]);
  return !await holds("HEAD", main);
}

async function bringIn(branch: Branch, main: string): Promise<void> {
  try {
    await need(["git", "merge", "-q", "--no-edit", main]);
  } catch (error) {
    if (!(error instanceof Stop)) throw error;
    const files = await ask(["git", "diff", "--name-only", "--diff-filter=U"]);
    // This command fails if git had not begun the merge.
    await ask(["git", "merge", "--abort"]);
    if (files === null || files === "") throw error;
    throw new Stop(
      `${main} conflicts with ${branch}: merge it by hand, then run this again\n${files}`,
      { cause: error },
    );
  }
}

// The turns

/**
 * Waits until no other merge runs in the repository. The next ones wait until the file it returns is
 * closed.
 *
 * The system frees the lock when the process ends, however it ends. The files themselves stay.
 */
async function takeTurn(branch: Branch): Promise<Deno.FsFile> {
  const folder = await recordsFolder();
  // Windows lets nobody read the locked file, so the holder's name is in another one.
  const holderFile = join(folder, "merge.holder");
  let said = "";
  while (true) {
    // Without a lock, the push still refuses what another merge overtook.
    const file = await lock(join(folder, "merge.lock"), "Merging without a turn");
    if (file !== null) {
      // At once, because until then another merge reads the name of the holder before this one.
      Deno.writeTextFileSync(holderFile, `${branch}, process ${Deno.pid}`);
      return file;
    }
    const holder = await nameIn(holderFile);
    // Empty for the moment while the name is written.
    if (holder !== "" && holder !== said) {
      console.log(`Waiting for the merge of ${holder}`);
      said = holder;
    }
    await new Promise((resolve) => setTimeout(resolve, TURN_SECONDS * 1000));
  }
}

/** The name in the file, or nothing if it cannot be read now. */
async function nameIn(path: string): Promise<string> {
  try {
    return await Deno.readTextFile(path);
  } catch {
    return "";
  }
}

// The checks

/** Runs the checks that the branch still needs. False when the default branch moved first. */
async function check(branch: Branch, main: string, checks: Checks): Promise<boolean> {
  const step = (await planOf(branch)).steps.get("Checks");
  if (step !== undefined && await areDone(step, checks.every)) return true;
  const crates = await cratesToTest(step, main, checks.every);
  const lines = crates === null
    ? [checks.every, ...await failedOnThisCode(step, checks.every)]
    : ["just check-merge", ...crates.map((crate) => `just test-crate ${crate}`)];
  // If fewer checks can follow this run, do not stop it when the default branch moves. If each move
  // restarted it, it might never finish.
  const isToTheEnd = crates === null && await hasRecipes();
  for (const line of lines) {
    console.log(`Running ${line}`);
    const code = await runCheck(branch, line, {
      watch: { giveUp: async () => !isToTheEnd && await moved(main), every: checks.look },
      coversAll: line === checks.every,
    });
    if (code === null) return false;
    if (code !== 0) throw new Stop(`\`${line}\` failed: fix it, commit, and run this again`);
  }
  if (crates !== null) {
    const tests = crates.length > 0 ? ` and the tests of ${crates.join(", ")}` : "";
    const note =
      `\`just check-merge\`${tests} passed; \`${checks.every}\` did on an earlier ${main}`;
    await limitChecks(branch, note);
  }
  return true;
}

/** Runs one check so that a signal ends it: it is in a session of its own. */
async function runCheck(
  branch: Branch,
  line: string,
  options: Omit<RunOptions, "signal">,
): Promise<number | null> {
  const [program, ...args] = checkWords(line);
  if (program === undefined) throw new Stop(NO_CHECK);
  const running = new AbortController();
  runningCheck = running;
  try {
    const { signal } = running;
    const code = await runStep(branch, "checks", [program, ...args], { ...options, signal });
    // The signal may come after the check's own end, while its result is recorded.
    signal.throwIfAborted();
    return code;
  } finally {
    runningCheck = null;
  }
}

async function areDone(step: Step, everyCheck: string): Promise<boolean> {
  if (step.state !== "done" || !await sameTree(step.commit, "HEAD")) return false;
  // A step set by hand holds a failure that is known.
  return step.ran === null || step.ran.limited || step.ran.runs.get(everyCheck) === true;
}

/** What failed on this very code stays recorded until it passes. */
async function failedOnThisCode(step: Step | undefined, everyCheck: string): Promise<string[]> {
  const ran = step?.ran ?? null;
  if (step === undefined || ran === null || !await sameTree(step.commit, "HEAD")) return [];
  return [...ran.runs].flatMap(([line, passed]) => passed || line === everyCheck ? [] : [line]);
}

/** The crates whose tests are enough, beside `check-merge`. `null` when every check must run. */
async function cratesToTest(
  step: Step | undefined,
  main: string,
  everyCheck: string,
): Promise<string[] | null> {
  const passedAt = step?.ran?.passed.get(everyCheck);
  if (passedAt === undefined || !await hasRecipes()) return null;
  if (!await sameChange(main, "HEAD", passedAt)) return null;
  const changed = await findScope(undefined);
  if (changed.unread.length > 0) return null;
  if (changed.crates.length === 0) return [];
  const said = await ask(["cargo", "metadata", "--no-deps", "--format-version", "1"]);
  if (said === null) return null;
  // A crate outside the workspace, such as a fuzz crate, is in no `cargo test` of it.
  const members = new Set(packages(said).map(({ name }) => name));
  return changed.crates.map(({ name }) => name).filter((name) => members.has(name));
}

/** Whether both recipes exist. If `just` does not answer, every check runs, as without them. */
async function hasRecipes(): Promise<boolean> {
  const recipes = (await ask(["just", "--summary"]) ?? "").split(/\s+/);
  return ["check-merge", "test-crate"].every((name) => recipes.includes(name));
}

// The arguments

/** The words of the check. Throws a `Stop` if the line cannot be read. */
function checkWords(line: string): string[] {
  try {
    return shellWords(line);
  } catch (error) {
    throw new Stop(`--check cannot be read: ${messageOf(error)}`, { cause: error });
  }
}

/** The arguments that a POSIX shell reads in the line, without its operators and variables. */
export function shellWords(line: string): string[] {
  const words: string[] = [];
  // `null` between two words, because a pair of quotes alone is an empty word.
  let word: string | null = null;
  let quote: "" | "'" | '"' = "";
  for (let at = 0; at < line.length; at++) {
    const char = line.charAt(at);
    if (char === "\\" && quote !== "'") {
      at += 1;
      if (at === line.length) throw new Error("No escaped character");
      // Between double quotes, a backslash only escapes these two.
      const isKept = quote === '"' && line[at] !== '"' && line[at] !== "\\";
      word = (word ?? "") + (isKept ? "\\" : "") + line.charAt(at);
    } else if (quote !== "") {
      if (char === quote) quote = "";
      else word += char;
    } else if (char === "'" || char === '"') {
      quote = char;
      word ??= "";
    } else if (/[ \t\r\n]/.test(char)) {
      if (word !== null) words.push(word);
      word = null;
    } else {
      word = (word ?? "") + char;
    }
  }
  if (quote !== "") throw new Error("No closing quotation");
  return word === null ? words : [...words, word];
}

interface Arguments {
  readonly branch: Branch;
  readonly file: string | null;
  readonly checks: Checks;
  readonly accepted: readonly string[];
}

/** The arguments, or the exit code if the script printed its help or refused the arguments. */
function readArguments(): Arguments | number {
  try {
    const { values, positionals } = parseArgs({
      allowPositionals: true,
      options: {
        help: { type: "boolean", short: "h" },
        file: { type: "string", short: "F" },
        check: { type: "string", default: "just check" },
        accept: { type: "string", multiple: true, default: [] },
        rounds: { type: "string", default: "5" },
        look: { type: "string", default: "60" },
      },
    });
    if (values.help) {
      console.log(USAGE);
      return 0;
    }
    if (positionals.length !== 1) throw new Error("give one branch");
    const unknown = values.accept.find((name) => !ACCEPTABLE.includes(name));
    if (unknown !== undefined) {
      const choices = ACCEPTABLE.join(", ");
      throw new Error(`--accept: invalid choice: ${unknown} (choose from ${choices})`);
    }
    if (!/^\d+$/.test(values.rounds)) throw new Error(`--rounds is no number: ${values.rounds}`);
    if (!/^(\d+\.?\d*|\.\d+)$/.test(values.look)) {
      throw new Error(`--look is no number: ${values.look}`);
    }
    return {
      branch: positionals[0] as Branch,
      file: values.file ?? null,
      checks: { every: values.check, rounds: Number(values.rounds), look: Number(values.look) },
      accepted: values.accept,
    };
  } catch (error) {
    console.error(`${USAGE}\n\nmerge-loop: ${messageOf(error)}`);
    return 2;
  }
}

async function main(): Promise<number> {
  await onSignals(["SIGHUP", "SIGINT", "SIGTERM"], (exitCode) => {
    // A second signal does not wait for the end of the check.
    if (runningCheck === null || runningCheck.signal.aborted) Deno.exit(exitCode);
    runningCheck.abort(new Ended(exitCode));
  });
  const given = readArguments();
  if (typeof given === "number") return given;
  const here = Deno.cwd();
  try {
    console.log(await mergeLoop(given.branch, given.file, given.checks, given.accepted));
  } catch (error) {
    if (error instanceof Ended) return error.exitCode;
    if (!(error instanceof Stop)) throw error;
    console.error(`merge-loop: ${error.message}`);
    return 1;
  }
  warnIfGone(here);
  return 0;
}

if (import.meta.main) Deno.exitCode = await main();
