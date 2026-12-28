/**
 * Says what a review covers: the files that changed, the crates they are part of, and the crates
 * that depend on those.
 *
 *     deno run -A --no-config scope.ts [target]
 *
 * The target is what `/review` takes: nothing for the current branch, with what is not committed; a
 * pull request's number or URL; a path, for all of its files; a branch; or a range, such as `a..b`.
 *
 * A crate also counts when it embeds a file under review, with `include_str!` and the like. The
 * script does not find files that git ignores. It also does not find what a crate only uses when it
 * runs or in its build script, such as a file it opens, a program it starts or a message it receives.
 *
 * It needs every permission, because Deno does not limit the programs that it starts, such as
 * git and cargo.
 */

import { existsSync } from "node:fs";
import { basename, dirname, join, relative, resolve } from "node:path";
import { parseArgs } from "node:util";

import {
  ask,
  type Commit,
  commitOf,
  decode,
  isMissing,
  isRecord,
  mainBranch,
  messageOf,
  need,
  Stop,
} from "../shared/commands.ts";

const USAGE = "usage: scope.ts [target]\n\n" +
  "Lists the files and the crates that a review covers.\n" +
  "The target is a pull request, a path, a branch or a range.";
const PULL_REQUEST = /^(?:https?:\/\/\S+\/pull\/)?#?(\d+)(?:\/\S*)?$/;
// `git diff --numstat` gives a file's two counts and its path. A moved file's paths come after.
const COUNTS = /^([^\t]*)\t[^\t]*\t/;
// What a crate takes in as it compiles, by its path from the file or from the crate's folder.
const EMBEDDED =
  /(?:\binclude(?:_str|_bytes)?!\s*[(\[{]\s*|#\[path\s*=\s*)(concat!\s*\(\s*env!\s*\(\s*"CARGO_MANIFEST_DIR"\s*\)\s*,\s*)?"([^"]+)"/g;
const TOOLCHAIN: ReadonlySet<string> = new Set([
  "Cargo.lock",
  "rust-toolchain",
  "rust-toolchain.toml",
]);

/** `whole` is under review as a whole, not for its changes. */
type State = "added" | "changed" | "deleted" | "untracked" | "whole";

type ReviewedFile =
  | {
    readonly kind: "file";
    readonly path: string;
    readonly state: State;
    /** How many lines are new or changed. */
    readonly added: number;
  }
  /** A file that git found under another path. */
  | {
    readonly kind: "moved";
    readonly path: string;
    readonly old: string;
    readonly copied: boolean;
    readonly added: number;
  };

interface Crate {
  readonly name: string;
  readonly folder: string;
}

interface Changes {
  /** The command that shows them. */
  readonly diff: string;
  /** The commit under review, or `null` for the files as they are in this folder. */
  readonly head: Commit | null;
}

interface Target {
  readonly title: string;
  /** `null` for a path, whose files are under review as a whole. */
  readonly changes: Changes | null;
  readonly files: readonly ReviewedFile[];
}

interface Scope {
  readonly target: Target;
  readonly crates: readonly Crate[];
  readonly dependents: readonly Crate[];
  /** The files under review that every crate below them builds with. */
  readonly everywhere: readonly string[];
  /** The manifests that cargo could not read, whose crates may be missing. */
  readonly unread: readonly string[];
}

export async function find(target: string | undefined): Promise<Scope> {
  const root = resolved(await need(["git", "rev-parse", "--show-toplevel"]));
  return withCrates(await filesUnderReview(target, root), root);
}

/** The path as the system writes it, or as given if the system finds nothing there. */
function resolved(path: string): string {
  try {
    return Deno.realPathSync(path);
  } catch {
    // The path can come from any text in the code, so the system may not even accept it.
    return resolve(path);
  }
}

/** Equal for two resolved paths of one file. Git may write one in another case than Windows. */
type Key = string & { readonly key: unique symbol };

function keyOf(path: string): Key {
  return (Deno.build.os === "windows" ? path.toLowerCase() : path) as Key;
}

function fromRoot(root: string, path: string): string {
  return relative(root, path).replaceAll("\\", "/");
}

// The files

async function filesUnderReview(target: string | undefined, root: string): Promise<Target> {
  if (target === undefined) {
    const main = await mainBranch();
    const base = await common("HEAD", main);
    return {
      title: `The current branch since ${main}`,
      changes: { diff: `git diff ${base.slice(0, 12)}`, head: null },
      files: [...await changedFiles(root, [base]), ...await untracked(root)],
    };
  }
  if (existsSync(target)) {
    return { title: `All of ${target}`, changes: null, files: await allOf(target, root) };
  }
  const [, pullRequest] = PULL_REQUEST.exec(target) ?? [];
  if (pullRequest !== undefined) return ofPullRequest(pullRequest, root);
  const range = /^(.*?)(\.{2,3})(.*)$/.exec(target);
  if (range !== null) {
    const [, old, dots, recent] = range;
    const from = await existing(old || "HEAD");
    const head = await existing(recent || "HEAD");
    const base = dots === "..." ? await common(from, head) : from;
    return between(target, base, head, root);
  }
  const head = await existing(target);
  const main = await mainBranch();
  return between(`${target} since ${main}`, await common(main, head), head, root);
}

/** The last commit that both have. */
async function common(one: string, other: string): Promise<Commit> {
  return await need(["git", "merge-base", one, other]) as Commit;
}

async function existing(name: string): Promise<Commit> {
  const commit = await commitOf(name);
  if (commit === null) throw new Stop(`${name} is no path, pull request, branch or commit`);
  return commit;
}

async function between(title: string, base: Commit, head: Commit, root: string): Promise<Target> {
  return {
    title,
    changes: { diff: `git diff ${base.slice(0, 12)} ${head.slice(0, 12)}`, head },
    files: await changedFiles(root, [base, head]),
  };
}

async function ofPullRequest(number: string, root: string): Promise<Target> {
  const said = await need(["gh", "pr", "view", number, "--json", "baseRefName,title"]);
  const about: unknown = JSON.parse(said);
  if (
    !isRecord(about) || typeof about.baseRefName !== "string" || typeof about.title !== "string"
  ) {
    throw new Stop(`gh said nothing readable of pull request ${number}: ${said}`);
  }
  await need(["git", "fetch", "-q", "origin", about.baseRefName]);
  const main = await need(["git", "rev-parse", "FETCH_HEAD"]) as Commit;
  await need(["git", "fetch", "-q", "origin", `pull/${number}/head`]);
  const head = await need(["git", "rev-parse", "FETCH_HEAD"]) as Commit;
  return between(`Pull request ${number}, ${about.title}`, await common(main, head), head, root);
}

async function changedFiles(root: string, commits: readonly Commit[]): Promise<ReviewedFile[]> {
  const list = async (how: string): Promise<string[]> => {
    const diff = ["git", "diff", "--no-ext-diff", "-M", "-z", how, ...commits] as const;
    return (await need(diff, { cwd: root })).split("\0");
  };
  // Both lists hold the same files, in the same order.
  const counts = (await list("--numstat")).flatMap((entry) => COUNTS.exec(entry)?.[1] ?? []);
  const entries = (await list("--name-status")).values();
  const next = (): string => {
    const entry = entries.next();
    if (entry.done) throw new Error("git ended its list of changed files too early");
    return entry.value;
  };
  const files: ReviewedFile[] = [];
  for (const state of entries) {
    if (state === "") continue;
    const count = counts[files.length];
    if (count === undefined) throw new Error("git counted the lines of fewer files than it listed");
    const added = /^\d+$/.test(count) ? Number(count) : 0; // A binary file has no lines.
    const path = next();
    if (state[0] === "R" || state[0] === "C") {
      files.push({ kind: "moved", path: next(), old: path, copied: state[0] === "C", added });
    } else {
      files.push({ kind: "file", path, state: stateOf(state.charAt(0)), added });
    }
  }
  if (files.length !== counts.length) {
    throw new Error("git counted the lines of more files than it listed");
  }
  return files;
}

/** From git's letter. Any other one, such as for a new type, is a change. */
function stateOf(letter: string): State {
  return letter === "A" ? "added" : letter === "D" ? "deleted" : "changed";
}

async function untracked(root: string): Promise<ReviewedFile[]> {
  const found = await need(["git", "ls-files", "--others", "--exclude-standard", "-z"], {
    cwd: root,
  });
  return found.split("\0").filter(Boolean).map((path) => whole(path, "untracked"));
}

async function allOf(target: string, root: string): Promise<ReviewedFile[]> {
  const options = ["--cached", "--others", "--exclude-standard", "-z", "--full-name"];
  const found = await need(["git", "ls-files", ...options, target]);
  const paths = new Set(found.split("\0").filter((path) => path && existsSync(join(root, path))));
  return [...paths].sort().map((path) => whole(path, "whole"));
}

function whole(path: string, state: State): ReviewedFile {
  return { kind: "file", path, state, added: 0 };
}

// The crates

async function withCrates(target: Target, root: string): Promise<Scope> {
  const { known, needs, unread } = await readCrates(root);
  const paths = new Set(target.files.map((file) => join(root, file.path)));
  for (const file of target.files) if (file.kind === "moved") paths.add(join(root, file.old));
  const touched = await embedding(new Set([...paths].map(keyOf)), known, root);
  for (const path of paths) {
    const folder = crateOf(path, known);
    if (folder !== null) touched.add(folder);
  }

  // Those that depend on them, straight or through others.
  const reached = new Set(touched);
  for (let before = -1; before !== reached.size;) {
    before = reached.size;
    for (const [folder, on] of needs) if (!on.isDisjointFrom(reached)) reached.add(folder);
  }
  return {
    target,
    crates: byName(touched, known),
    dependents: byName(reached.difference(touched), known),
    everywhere: [...paths].filter((path) => isForEveryCrate(path, known))
      .map((path) => fromRoot(root, path)).sort(),
    unread,
  };
}

function isForEveryCrate(path: string, known: ReadonlyMap<Key, Crate>): boolean {
  const name = basename(path);
  // A workspace's own manifest is no crate's.
  if (name === "Cargo.toml") return !known.has(keyOf(dirname(path)));
  return TOOLCHAIN.has(name) || (name === "config.toml" && basename(dirname(path)) === ".cargo");
}

function byName(folders: ReadonlySet<Key>, known: ReadonlyMap<Key, Crate>): Crate[] {
  return [...folders].flatMap((folder) => known.get(folder) ?? [])
    .sort((one, other) => one.name < other.name ? -1 : one.name > other.name ? 1 : 0);
}

/** The folder of the crate the file is in. */
function crateOf(path: string, known: ReadonlyMap<Key, Crate>): Key | null {
  for (let folder = dirname(path);; folder = dirname(folder)) {
    if (known.has(keyOf(folder))) return keyOf(folder);
    if (folder === dirname(folder)) return null;
  }
}

/** The repository's files, new ones included. */
async function listed(root: string, pattern: string): Promise<string[]> {
  const options = ["--cached", "--others", "--exclude-standard", "-z", "--"];
  const found = await need(["git", "ls-files", ...options, pattern], { cwd: root });
  const paths = new Set(found.split("\0").filter(Boolean).map((path) => join(root, path)));
  return [...paths].filter(isFile).sort();
}

function isFile(path: string): boolean {
  try {
    return Deno.statSync(path).isFile;
  } catch (error) {
    // Something else can be in place of a file or a folder that git lists.
    if (isMissing(error) || error instanceof Deno.errors.NotADirectory) return false;
    throw error;
  }
}

interface Package {
  readonly name: string;
  readonly folder: string;
  /** The folders of the local crates it depends on. */
  readonly needs: ReadonlySet<string>;
}

/** The packages in what `cargo metadata` printed. */
export function packages(metadata: string): Package[] {
  const about: unknown = JSON.parse(metadata);
  if (!isRecord(about) || !Array.isArray(about.packages)) {
    throw new Stop("cargo metadata listed no packages");
  }
  return about.packages.map(packageFrom);
}

function packageFrom(about: unknown): Package {
  if (
    !isRecord(about) || typeof about.name !== "string" ||
    typeof about.manifest_path !== "string" || !Array.isArray(about.dependencies)
  ) {
    throw new Stop(
      `cargo metadata listed a package that cannot be read: ${JSON.stringify(about)}`,
    );
  }
  const needs = about.dependencies.flatMap((one: unknown) =>
    isRecord(one) && typeof one.path === "string" ? [resolved(one.path)] : []
  );
  return {
    name: about.name,
    folder: resolved(dirname(about.manifest_path)),
    needs: new Set(needs),
  };
}

interface Crates {
  /** Every crate, by its folder. */
  readonly known: ReadonlyMap<Key, Crate>;
  /** The folders of the local crates that each one depends on. */
  readonly needs: ReadonlyMap<Key, ReadonlySet<Key>>;
  /** The manifests that cargo could not read. */
  readonly unread: readonly string[];
}

/** The crates of the repository, which may hold several workspaces. */
async function readCrates(root: string): Promise<Crates> {
  const known = new Map<Key, Crate>();
  const needs = new Map<Key, ReadonlySet<Key>>();
  const unread: string[] = [];
  const depth = (path: string): number => path.split(/[\\/]/).length;
  const manifests = (await listed(root, "*Cargo.toml"))
    .filter((path) => basename(path) === "Cargo.toml")
    // A workspace's own manifest comes before those of its crates, which are known by then.
    .sort((one, other) => depth(one) - depth(other));
  for (const manifest of manifests) {
    if (known.has(keyOf(dirname(manifest)))) continue;
    const options = ["--no-deps", "--format-version", "1", "--manifest-path", manifest];
    const said = await ask(["cargo", "metadata", ...options]);
    if (said === null) {
      unread.push(fromRoot(root, manifest));
      continue;
    }
    for (const found of packages(said)) {
      known.set(keyOf(found.folder), { name: found.name, folder: found.folder });
      needs.set(keyOf(found.folder), new Set([...found.needs].map(keyOf)));
    }
  }
  return { known, needs, unread };
}

/** The folders of the crates whose code embeds one of the files. */
async function embedding(
  paths: ReadonlySet<Key>,
  known: ReadonlyMap<Key, Crate>,
  root: string,
): Promise<Set<Key>> {
  const found = new Set<Key>();
  for (const source of await listed(root, "*.rs")) {
    const crate = crateOf(source, known);
    if (crate === null) continue;
    for (const [, fromCrate, path = ""] of decode(await Deno.readFile(source)).matchAll(EMBEDDED)) {
      const start = fromCrate === undefined ? dirname(source) : crate;
      if (paths.has(keyOf(resolved(join(start, path.replace(/^\/+/, "")))))) found.add(crate);
    }
  }
  return found;
}

// The text

async function describe(scope: Scope): Promise<string> {
  const { target, target: { changes, files } } = scope;
  const said = [`${target.title}: ${files.length} file${files.length === 1 ? "" : "s"}`];
  if (changes !== null) {
    said.push(`The changes: ${changes.diff}`);
    if (changes.head !== null && changes.head !== await commitOf("HEAD")) {
      said.push(
        `Not what this folder holds: check out ${changes.head.slice(0, 12)} to build it. ` +
          "The crates below are read from this folder.",
      );
    }
  }
  said.push("", "Files:");
  for (const file of files) {
    const how = file.kind === "file"
      ? file.state
      : `${file.copied ? "copied" : "renamed"} from ${file.old}`;
    const lines = `, ${file.added} new or changed line${file.added === 1 ? "" : "s"}`;
    said.push(`- ${file.path} (${how}${file.added > 0 ? lines : ""})`);
  }
  for (
    const [title, crates] of [["Crates", scope.crates], [
      "Depend on them",
      scope.dependents,
    ]] as const
  ) {
    if (crates.length > 0) said.push("", `${title}: ${crates.map(({ name }) => name).join(", ")}`);
  }
  if (scope.everywhere.length > 0) {
    said.push("", `Every crate below it builds with ${scope.everywhere.join(", ")}`);
  }
  if (scope.unread.length > 0) {
    said.push("", `Cargo cannot read ${scope.unread.join(", ")}: look for its crates by hand`);
  }
  return said.join("\n");
}

/** The target, or the exit code if the script printed its help or refused the arguments. */
function readTarget(): { readonly target: string | undefined } | number {
  try {
    const { values, positionals } = parseArgs({
      allowPositionals: true,
      options: { help: { type: "boolean", short: "h" } },
    });
    if (values.help) {
      console.log(USAGE);
      return 0;
    }
    if (positionals.length <= 1) return { target: positionals[0] };
    console.error(`${USAGE}\n\nscope: give one target`);
  } catch (error) {
    console.error(`${USAGE}\n\nscope: ${messageOf(error)}`);
  }
  return 2;
}

async function main(): Promise<number> {
  const given = readTarget();
  if (typeof given === "number") return given;
  try {
    console.log(await describe(await find(given.target)));
  } catch (error) {
    if (!(error instanceof Stop)) throw error;
    console.error(`scope: ${error.message}`);
    return 1;
  }
  return 0;
}

if (import.meta.main) Deno.exitCode = await main();
