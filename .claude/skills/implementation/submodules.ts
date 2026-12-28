/**
 * Finds the work that is lost when git removes a worktree with submodules.
 *
 * Git refuses to remove such a worktree without `--force`, and with it, git checks nothing. The
 * repository of each submodule is deleted with the worktree, because it is in the worktree's own
 * folder under `.git/worktrees`.
 */

import { join } from "node:path";

import { type Commit, decode, isMissing, need, type Options, Stop } from "../shared/commands.ts";

const SUBMODULE_MODE = "160000";
/** How many commits of a submodule to list. */
const SHOWN = 10;

/** A folder, and its name in the messages, with `/` on every system. */
interface Named {
  readonly path: string;
  readonly name: string;
}

/** Those of a worktree, nested ones too. */
export interface Submodules {
  /** Each folder that has files checked out. */
  readonly folders: readonly Named[];
  /** Each repository. It can remain after the submodule's folder is gone. */
  readonly repositories: readonly Named[];
}

interface LocalCommits {
  /** Each commit as its short hash and its subject. */
  readonly commits: readonly string[];
  /** False if git cannot read a remote, which may have some of them. */
  readonly isCertain: boolean;
}

/** The worktree's submodules, or `null` if git can remove it without `--force`. */
export async function submodulesOf(worktree: string): Promise<Submodules | null> {
  const folders = await checkedOut(worktree);
  const names = new Map<string, string>();
  for (const { path, name } of folders) names.set(await gitDir(path), name);
  const own = await gitDir(worktree);
  if (folders.length === 0 && !statOf(join(own, "modules"))?.isDirectory) return null;
  for (const start of [own, ...names.keys()]) {
    for (const { path, name } of repositoriesIn(join(start, "modules"))) {
      if (!names.has(path)) names.set(path, name);
    }
  }
  return { folders, repositories: Array.from(names, ([path, name]) => ({ path, name })) };
}

async function checkedOut(folder: string, prefix = ""): Promise<Named[]> {
  const found: Named[] = [];
  for (const entry of (await need(["git", "ls-files", "-s", "-z"], { cwd: folder })).split("\0")) {
    const tab = entry.indexOf("\t");
    if (tab === -1 || !entry.startsWith(SUBMODULE_MODE)) continue;
    const inFolder = entry.slice(tab + 1);
    const path = join(folder, inFolder);
    if (statOf(join(path, ".git")) === null) continue;
    const name = prefix + inFolder;
    found.push({ path, name }, ...await checkedOut(path, `${name}/`));
  }
  return found;
}

async function gitDir(folder: string): Promise<string> {
  return Deno.realPathSync(await need(["git", "rev-parse", "--absolute-git-dir"], { cwd: folder }));
}

/** The repositories in a folder `modules` of git. The name of a submodule can have slashes. */
function repositoriesIn(modules: string, prefix = ""): Named[] {
  if (!statOf(modules)?.isDirectory) return [];
  return Array.from(Deno.readDirSync(modules)).flatMap((entry) => {
    const folder = join(modules, entry.name);
    const name = prefix + entry.name;
    if (statOf(join(folder, "HEAD"))?.isFile) {
      const nested = repositoriesIn(join(folder, "modules"), `${name}/modules/`);
      return [{ path: Deno.realPathSync(folder), name }, ...nested];
    }
    return repositoriesIn(folder, `${name}/`);
  });
}

/**
 * What is at the path, or `null` for nothing. Any other error is thrown, because a submodule that
 * cannot be read must not look like one that is not there.
 */
function statOf(path: string): Deno.FileInfo | null {
  try {
    return Deno.statSync(path);
  } catch (error) {
    if (isMissing(error) || error instanceof Deno.errors.NotADirectory) return null;
    throw error;
  }
}

/** What the removal of the worktree could lose, as one text for each problem found. */
export async function workIn(worktree: string, submodules: Submodules): Promise<string[]> {
  const work: string[] = [];
  // The loop checks each submodule's own files. For the parent, git then only reports a submodule
  // that is not at the commit that the parent records.
  const options = ["--untracked-files=normal", "--ignore-submodules=dirty"];
  for (const { path, name } of [{ path: worktree, name: "the worktree" }, ...submodules.folders]) {
    const files = await need(["git", "status", "--porcelain", ...options], { cwd: path });
    if (files !== "") work.push(`${name} has uncommitted files:\n${files}`);
  }
  for (const { path, name } of submodules.repositories) {
    const { commits, isCertain } = await localCommits(path);
    if (commits.length === 0) continue;
    const hidden = commits.length - SHOWN;
    const more = hidden > 0 ? `\nand ${hidden} more` : "";
    const what = isCertain ? "its remote does not have" : "its remote may not have";
    work.push(`${name} has commits that ${what}:\n${commits.slice(0, SHOWN).join("\n")}${more}`);
    if (!isCertain) work.push(`git cannot read the remote of ${name} to check them`);
  }
  return work;
}

async function inRepository(
  repository: string,
  args: readonly string[],
  options: Pick<Options, "stdin"> = {},
): Promise<string> {
  // Without a folder given, git stops if the one in the repository's settings is gone.
  const place = [`--git-dir=${repository}`, `--work-tree=${repository}`];
  return await need(["git", ...place, ...args], { ...options, cwd: repository });
}

/** The commits that only this repository has, as far as its remotes show, with the stashes. */
async function localCommits(repository: string): Promise<LocalCommits> {
  const shallow = join(repository, "shallow");
  // A shallow clone ends at commits that come from the remote.
  const text = statOf(shallow) === null ? "" : decode(Deno.readFileSync(shallow));
  const fetched = text.split(/\s+/).filter(Boolean) as Commit[];
  const commits = await commitsWithout(repository, fetched);
  if (commits.length === 0) return { commits, isCertain: true };
  let isCertain = true;
  // A tag's commit can be on no branch. Only the remote says which tags it has.
  for (const remote of linesOf(await inRepository(repository, ["remote"]))) {
    try {
      const listed = linesOf(await inRepository(repository, ["ls-remote", remote]));
      fetched.push(...listed.map((line) => line.replace(/\s.*$/, "") as Commit));
    } catch (error) {
      if (!(error instanceof Stop)) throw error;
      isCertain = false;
    }
  }
  return { commits: await commitsWithout(repository, fetched), isCertain };
}

async function commitsWithout(repository: string, fetched: readonly Commit[]): Promise<string[]> {
  // `git submodule update` leaves a commit that is on no branch to the reflog.
  const refs = ["--all", "--reflog", "--not", "--remotes"];
  const known = fetched.map((commit) => `^${commit}\n`).join("");
  const command = ["log", "--topo-order", "--format=%h %s", "--ignore-missing", ...refs, "--stdin"];
  return linesOf(await inRepository(repository, command, { stdin: known }));
}

function linesOf(text: string): string[] {
  return text === "" ? [] : text.split("\n");
}
