/**
 * Squash-merges a finished branch into the default branch, pushes it, and cleans up.
 *
 *     deno run -A --no-config merge.ts <branch> [-F <message file, or - for the input>] [--unfinished]
 *
 * `merge_loop.ts` runs the checks first, and starts again when the default branch moved meanwhile.
 *
 * It stops before it changes anything when the branch is not ready: uncommitted files, commits of
 * the default branch it lacks, or a step that `/implementation-status` does not show as done
 * (`--unfinished` merges all the same). The push comes first: refused, it leaves everything as it
 * was.
 *
 * The worktree stays when its removal could lose work in it or in a submodule.
 *
 * The message is the branch's own when it has a single commit. With several, give one with `-F`.
 *
 * It needs every permission, because Deno does not limit the programs that it starts, such as
 * git.
 */

import { existsSync } from "node:fs";
import { normalize } from "node:path";
import { parseArgs } from "node:util";

import { recorded, setStep, unfinished } from "../implementation-status/implementation_status.ts";
import {
  ask,
  type Branch,
  type Commit,
  commitOf,
  firstWorktree,
  holds,
  local,
  mainBranch,
  messageOf,
  need,
  Stop,
  uncommitted,
  worktrees,
} from "../shared/commands.ts";
import { onSignals } from "../shared/signals.ts";
import { submodulesOf, workIn } from "./submodules.ts";

const USAGE = `usage: merge.ts <branch> [-F <file>] [--unfinished]

Squash-merges a branch, pushes and cleans up. It runs no check: merge_loop.ts does.

  -F, --file <file>    the file with the commit message, or - for standard input
  --unfinished         merge with steps not done`;
const PUSH_SECONDS = 600;
/** Git deletes the files one by one, and a build folder can have tens of thousands. */
const REMOVE_SECONDS = 600;

/** Stops with the first reason why the branch cannot be merged now. */
export async function ready(
  branch: Branch,
  main: string,
  { allowUnfinished }: { readonly allowUnfinished: boolean },
): Promise<void> {
  const name = local(main);
  const tip = await commitOf(`refs/heads/${branch}`);
  if (tip === null || branch === name) {
    throw new Stop(`there is no branch ${branch} to merge into ${name}`);
  }
  const folders = await worktrees();
  for (const one of [branch, name]) {
    const folder = folders.get(one);
    const files = folder === undefined ? [] : await uncommitted(folder);
    if (folder !== undefined && files.length > 0) {
      throw new Stop(`${normalize(folder)} has uncommitted files:\n${files.join("\n")}`);
    }
  }
  if (await commitOf(`refs/heads/${name}`) !== null && !await holds(main, `refs/heads/${name}`)) {
    throw new Stop(`the local ${name} has commits that are not pushed`);
  }
  const behind = await need(["git", "rev-list", "--count", `${tip}..${main}`]);
  if (behind !== "0") {
    throw new Stop(
      `${main} has ${behind} commit(s) the branch lacks: merge it into ${branch}, then run the ` +
        "checks again",
    );
  }
  if (await ask(["git", "diff", "--quiet", main, tip]) !== null) {
    throw new Stop(`${branch} changes nothing`);
  }
  const plan = await recorded(branch);
  if (plan === null || allowUnfinished) return;
  const left = await unfinished(plan);
  if (left.length > 0) throw new Stop(`not every step is done:\n${left.join("\n")}`);
}

/** The merge's message, from the file if there is one, or else from the branch's only commit. */
export async function messageFor(
  branch: Branch,
  main: string,
  file: string | null,
): Promise<string> {
  const text = file === null ? await ownMessage(branch, main) : await readMessage(file);
  if (text.trim() === "") throw new Stop("the message is empty");
  return `${text.trim()}\n`;
}

/** The text of the file. Throws a `Stop` if it cannot be read. */
async function readMessage(file: string): Promise<string> {
  try {
    const read = file === "-"
      ? await new Response(Deno.stdin.readable).bytes()
      : await Deno.readFile(file);
    return new TextDecoder("utf-8", { fatal: true }).decode(read);
  } catch (error) {
    throw new Stop(`the message cannot be read: ${messageOf(error)}`, { cause: error });
  }
}

async function ownMessage(branch: Branch, main: string): Promise<string> {
  const listed = await need(["git", "rev-list", "--no-merges", `${main}..${branch}`]);
  const commits = listed.split("\n").filter(Boolean);
  const [commit, ...others] = commits;
  if (commit === undefined || others.length > 0) {
    throw new Stop(`the branch has ${commits.length} commits: give the merge's message with -F`);
  }
  return await need(["git", "log", "-1", "--format=%B", commit]);
}

/**
 * The branch as one commit on top of the default branch, pushed.
 *
 * The branch holds all of the default branch, so its files are the merge's: the commit is made from
 * them, without touching a checkout.
 */
async function pushSquashed(branch: Branch, main: string, text: string): Promise<Commit> {
  const isSigned = await ask(["git", "config", "--type=bool", "commit.gpgsign"]) === "true";
  const sign = isSigned ? ["-S"] : [];
  const made = ["git", "commit-tree", `${branch}^{tree}`, "-p", main, ...sign] as const;
  const commit = await need(made, { stdin: text }) as Commit;
  const target = `${commit}:refs/heads/${local(main)}`;
  await need(["git", "push", "-q", "origin", target], { seconds: PUSH_SECONDS });
  return commit;
}

/**
 * Records the merge, if the branch has a plan. Returns what could not be done, as `cleanUp` does.
 */
async function record(branch: Branch, commit: Commit): Promise<string[]> {
  try {
    if (await recorded(branch) !== null) await setStep(branch, "merge", "done", "", commit);
  } catch (error) {
    // Catch every error, because the merge is already pushed and the rest must still run.
    return [`record the merge: ${messageOf(error)}`];
  }
  return [];
}

async function removeWorktree(folder: string): Promise<void> {
  const submodules = await submodulesOf(folder);
  const work = await workIn(folder, submodules ?? { folders: [], repositories: [] });
  if (work.length > 0) {
    throw new Stop(
      `the worktree ${folder} stays, because its removal could lose work:\n${work.join("\n")}`,
    );
  }
  // With `--force`, git deletes uncommitted files too.
  const force = submodules === null ? [] : ["--force"];
  await need(["git", "worktree", "remove", ...force, folder], { seconds: REMOVE_SECONDS });
}

/** The folders of the repository, as they were before the merge. */
interface Folders {
  /** The main checkout, which git never removes. */
  readonly first: string;
  readonly of: ReadonlyMap<Branch, string>;
}

/**
 * Moves the local default branch on, and removes the branch and its worktree. Returns what could
 * not be done: the merge is pushed by then, so nothing here stops it.
 */
async function cleanUp(
  branch: Branch,
  name: Branch,
  commit: Commit,
  folders: Folders,
): Promise<string[]> {
  const left: string[] = [];
  const attempt = async (step: Promise<unknown>): Promise<boolean> => {
    try {
      await step;
      return true;
    } catch (error) {
      // Catch every error, because the merge is already pushed and the rest must still run.
      left.push(messageOf(error));
      return false;
    }
  };

  // The folder this process is in may go.
  Deno.chdir(folders.first);
  const checkout = folders.of.get(name);
  await attempt(
    checkout === undefined
      ? need(["git", "fetch", "-q", ".", `${commit}:refs/heads/${name}`])
      : need(["git", "merge", "-q", "--ff-only", commit], { cwd: checkout }),
  );
  const home = folders.of.get(branch);
  let isFree = true;
  if (home === folders.first) isFree = await attempt(need(["git", "switch", "-q", name]));
  else if (home !== undefined) isFree = await attempt(removeWorktree(normalize(home)));
  if (isFree) await attempt(need(["git", "branch", "-q", "-D", branch]));
  return left;
}

/** Merges with the message that `read` gives, asked once the branch is ready. */
export async function merge(
  branch: Branch,
  read: (main: string) => Promise<string>,
  { allowUnfinished }: { readonly allowUnfinished: boolean },
): Promise<string> {
  await need(["git", "fetch", "-q", "origin"]);
  const main = await mainBranch();
  if (!main.startsWith("origin/")) throw new Stop("origin has no default branch");
  const name = local(main);
  await ready(branch, main, { allowUnfinished });
  const isOnRemote = await commitOf(`refs/remotes/origin/${branch}`) !== null;
  const folders = { first: await firstWorktree(), of: await worktrees() };
  const commit = await pushSquashed(branch, main, await read(main));
  const left = [
    ...await record(branch, commit),
    ...await cleanUp(branch, name, commit, folders),
  ];
  if (isOnRemote) left.push(`origin still has the branch ${branch}`);
  const said = `Merged ${branch} into ${name} as ${commit.slice(0, 8)}, and pushed it.`;
  return left.length === 0
    ? `${said}\nRemoved the branch and its worktree.`
    : [said, "Left to do by hand:", ...left.map((one) => `- ${one}`)].join("\n");
}

/** Prints a line if the folder that the script started in was removed. */
export function warnIfGone(here: string): void {
  if (!existsSync(here)) console.log(`This shell's folder, ${here}, is gone: move to another one.`);
}

interface Arguments {
  readonly branch: Branch;
  readonly file: string | null;
  readonly allowUnfinished: boolean;
}

/** The arguments, or the exit code if the script printed its help or refused the arguments. */
function readArguments(): Arguments | number {
  try {
    const { values, positionals } = parseArgs({
      allowPositionals: true,
      options: {
        help: { type: "boolean", short: "h" },
        file: { type: "string", short: "F" },
        unfinished: { type: "boolean", default: false },
      },
    });
    if (values.help) {
      console.log(USAGE);
      return 0;
    }
    if (positionals.length !== 1) throw new Error("give one branch");
    return {
      branch: positionals[0] as Branch,
      file: values.file ?? null,
      allowUnfinished: values.unfinished,
    };
  } catch (error) {
    console.error(`${USAGE}\n\nmerge: ${messageOf(error)}`);
    return 2;
  }
}

async function main(): Promise<number> {
  // A signal ends the script at once, unless it was started to ignore it.
  await onSignals([], () => {});
  const given = readArguments();
  if (typeof given === "number") return given;
  const { branch, file, allowUnfinished } = given;
  const here = Deno.cwd();
  try {
    console.log(await merge(branch, (main) => messageFor(branch, main, file), { allowUnfinished }));
  } catch (error) {
    if (!(error instanceof Stop)) throw error;
    console.error(`merge: ${error.message}`);
    return 1;
  }
  warnIfGone(here);
  return 0;
}

if (import.meta.main) Deno.exitCode = await main();
