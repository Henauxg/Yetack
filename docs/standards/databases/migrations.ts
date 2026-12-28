/**
 * Formats the new sqlx migrations, and checks that the merged ones never change.
 *
 *     deno run -A --no-config migrations.ts [--dialect sqlite] <folder>...
 *     deno run -A --no-config migrations.ts --check [--dialect sqlite] <folder>...
 *
 * With `--check`, it changes nothing, and fails if a new migration is not formatted.
 * The check also fails if a merged migration was changed, renamed or deleted.
 *
 * sqlx stores a checksum of each migration that it applies, and stops when the file changed, even in
 * a comment. A migration is merged when origin's default branch has it. This script never writes to
 * it.
 *
 * uv installs sqlfluff when there is a new migration, unless `SQL_TOOLS` names the folder that has
 * it.
 *
 * It needs git and Deno 2.9 or later. It needs every permission, because Deno does not limit the
 * programs that it starts, such as git. It imports no other file, because projects copy it without the
 * skills. SPDX-License-Identifier: MIT
 */

import { existsSync } from "node:fs";
import { isAbsolute, join, posix, resolve, sep } from "node:path";
import { parseArgs } from "node:util";

const SECONDS = 60;
// sqlx only reads the files with such a name.
const MIGRATION = /^\d+_[^\n]*\.sql$/;

const USAGE = `usage: migrations.ts [--check] [--dialect <name>] <folder>...

Formats and checks the sqlx migrations.

  --check             change nothing, and fail if a new migration is not formatted or a merged one
                      has changed
  --dialect <name>    the database, as sqlfluff names it (default: sqlite)
  -h, --help          show this text`;

type Commit = string & { readonly commit: unique symbol };

/** The hash of each file's content as git stores it, by the file's path. */
type Files = ReadonlyMap<string, string>;

interface Migrations {
  readonly added: readonly string[];
  /** What happened to each merged one that is not as it was, by its path on the default branch. */
  readonly broken: ReadonlyMap<string, string>;
}

/** A reason to stop, for the user. */
class MigrationError extends Error {
  override name = "MigrationError";
}

/** Why git cannot tell which migrations are merged. */
class SkipError extends Error {
  override name = "SkipError";
}

function messageOf(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

// Programs

interface Options {
  readonly stdin?: string;
  readonly env?: Readonly<Record<string, string>>;
  readonly seconds?: number;
}

interface Ended {
  readonly code: number;
  readonly output: string;
  readonly errors: string;
}

async function run(
  [name, ...args]: readonly [string, ...string[]],
  { stdin, env, seconds = SECONDS }: Options = {},
): Promise<Ended> {
  const limit = AbortSignal.timeout(seconds * 1000);
  let child: Deno.ChildProcess;
  try {
    child = new Deno.Command(name, {
      args,
      ...(env === undefined ? {} : { env }),
      stdin: stdin === undefined ? "inherit" : "piped",
      stdout: "piped",
      stderr: "piped",
      signal: limit,
    }).spawn();
  } catch (error) {
    if (!(error instanceof Deno.errors.NotFound)) throw error;
    throw new MigrationError(`${name} is not installed`, { cause: error });
  }
  const written = stdin === undefined ? undefined : write(child.stdin, stdin);
  const [done] = await Promise.all([child.output(), written]);
  if (limit.aborted && !done.success) {
    throw new MigrationError(`${name} did not end in ${seconds} seconds`);
  }
  return { code: done.code, output: decode(done.stdout), errors: decode(done.stderr) };
}

async function write(stream: WritableStream<Uint8Array>, text: string): Promise<void> {
  const writer = stream.getWriter();
  try {
    await writer.write(new TextEncoder().encode(text));
    await writer.close();
  } catch (error) {
    // Git may end before it read everything. Its exit code tells whether that is a failure.
    if (!(error instanceof Deno.errors.BrokenPipe)) throw error;
  }
}

function decode(bytes: Uint8Array): string {
  return new TextDecoder("utf-8", { ignoreBOM: true }).decode(bytes);
}

async function git(args: readonly [string, ...string[]], options?: Options): Promise<string> {
  const done = await run(["git", "--literal-pathspecs", ...args], options);
  if (done.code !== 0) throw new MigrationError(done.errors.trim() || `git ${args[0]} failed`);
  return done.output;
}

// The branches

async function defaultBranch(): Promise<string> {
  // This command fails and prints nothing if there is no default branch.
  const head = await run(["git", "symbolic-ref", "-q", "--short", "refs/remotes/origin/HEAD"]);
  for (const name of [head.output.trim(), "origin/main", "origin/master"]) {
    if (name !== "" && await isCommit(name)) return name;
  }
  throw new SkipError(
    "origin has no default branch in this clone. If it has a remote `origin`, run " +
      "`git fetch origin`, then `git remote set-head origin --auto`",
  );
}

async function isCommit(name: string): Promise<boolean> {
  return (await run(["git", "rev-parse", "--verify", "-q", `${name}^{commit}`])).code === 0;
}

async function mergeBase(main: string): Promise<Commit> {
  if ((await git(["rev-parse", "--is-shallow-repository"])).trim() === "true") {
    throw new SkipError("this clone is shallow. Run `git fetch --unshallow`");
  }
  const done = await run(["git", "merge-base", "HEAD", main]);
  if (done.code === 1) throw new SkipError(`HEAD and ${main} have no commit in common`);
  if (done.code !== 0) throw new MigrationError(done.errors.trim() || "git merge-base failed");
  return done.output.trim() as Commit;
}

// The migrations

/** Whether sqlx would take the file for a migration, from its name. */
function isMigration(path: string): boolean {
  return MIGRATION.test(posix.basename(path));
}

async function migrationsOf(commit: string): Promise<Files> {
  return filesFrom(await git(["ls-tree", "-r", "-z", "--full-tree", commit]));
}

/** The migrations of any folder that `git ls-tree` or `git ls-files -s` listed. */
function filesFrom(listed: string): Files {
  const files = new Map<string, string>();
  for (const entry of listed.split("\0")) {
    const tab = entry.indexOf("\t");
    const path = entry.slice(tab + 1);
    if (!isMigration(path)) continue;
    // It is not at the same place in both lists.
    const hash = /\b[0-9a-f]{40,}\b/.exec(entry.slice(0, tab));
    if (hash === null) throw new Error(`git gave no hash for ${path}`);
    files.set(path, hash[0]);
  }
  return files;
}

/**
 * The migrations of any folder as git would store them now, with the uncommitted ones.
 *
 * They are added to a copy of the index, because git takes the line endings from the index too.
 */
async function migrationsNow(): Promise<Files> {
  const listed = await git(["ls-files", "-z", "--cached", "--others", "--exclude-standard"]);
  const paths = new Set(listed.split("\0").filter(isMigration));
  const index = (await git(["rev-parse", "--git-path", "index"])).trim();
  const folder = await Deno.makeTempDir({ prefix: "migrations-" });
  try {
    const copy = join(folder, "index");
    if (existsSync(index)) await copyWithDate(index, copy);
    const env = { GIT_INDEX_FILE: copy };
    // A sparse checkout leaves files out, which are not deleted.
    const options = ["--add", "--remove", "--ignore-skip-worktree-entries", "-z", "--stdin"];
    const stdin = [...paths].join("\0");
    await git(["-c", "core.safecrlf=false", "update-index", ...options], { stdin, env });
    return filesFrom(await git(["ls-files", "-s", "-z"], { env }));
  } finally {
    try {
      await Deno.remove(folder, { recursive: true });
    } catch (error) {
      // Catch every error, because one thrown here would hide the error of git.
      console.error(`migrations: ${folder} could not be deleted: ${messageOf(error)}`);
    }
  }
}

/**
 * Git takes a file for unchanged if it is older than the index and has the same size and date as
 * there. So the copy must not be newer than the index. Deno cuts the date to a millisecond, which
 * only makes git read more files.
 */
async function copyWithDate(index: string, copy: string): Promise<void> {
  const { atime, mtime } = await Deno.stat(index);
  if (mtime === null) throw new Error(`${index} has no date`);
  await Deno.copyFile(index, copy);
  await Deno.utime(copy, atime ?? mtime, mtime);
}

/** `base` has the migrations of the merge base, and `newer` those of the default branch. */
function sortOut(now: Files, base: Files, newer: Files, folders: readonly string[]): Migrations {
  const merged = new Map([...newer, ...base]);
  const gone = new Map([...merged].filter(([path]) => !now.has(path)));
  const given = [...now.keys()].filter((path) => folders.includes(posix.dirname(path))).sort();
  const added = given.filter((path) => !merged.has(path));
  const moved = movedFrom(added, now, gone, base);
  const broken = new Map<string, string>();
  for (const path of given) {
    if (merged.has(path) && now.get(path) !== merged.get(path)) broken.set(path, "changed");
  }
  for (const [old, path] of moved) {
    if (!hasSameName(old, path)) broken.set(old, `renamed to ${path}`);
    else if (now.get(path) !== gone.get(old)) broken.set(old, `moved to ${path} and changed`);
    else if (folders.includes(posix.dirname(old))) broken.set(old, `moved to ${path}`);
  }
  // A folder that has another name now is checked under its old name too. A branch that is behind
  // never had the newer migrations.
  const checked = new Set([...folders, ...[...moved.keys()].map((old) => posix.dirname(old))]);
  for (const path of gone.keys()) {
    if (base.has(path) && checked.has(posix.dirname(path)) && !moved.has(path)) {
      broken.set(path, "deleted");
    }
  }
  const renamed = new Set(moved.values());
  // A sparse checkout can leave out a new migration too.
  return { added: added.filter((path) => !renamed.has(path) && existsSync(path)), broken };
}

/** The new path of each merged migration whose folder or file has a new name. */
function movedFrom(
  added: readonly string[],
  now: Files,
  gone: Files,
  base: Files,
): ReadonlyMap<string, string> {
  const isSame = (old: string, path: string): boolean => gone.get(old) === now.get(path);
  // Two folders can have the same file, so each file has one match, the surest first.
  const matches: readonly ((old: string, path: string) => boolean)[] = [
    (old, path) => hasSameName(old, path) && isSame(old, path),
    // The branch never had the newer ones, so another file can have the same name.
    (old, path) => hasSameName(old, path) && base.has(old),
    isSame,
  ];
  const moved = new Map<string, string>();
  const matched = new Set<string>();
  for (const isMatch of matches) {
    for (const path of added) {
      if (matched.has(path)) continue;
      const left = [...gone.keys()].filter((old) => !moved.has(old) && isMatch(old, path));
      if (left.length === 0) continue;
      moved.set(closest(left, path, now, gone), path);
      matched.add(path);
    }
  }
  return moved;
}

/** The old path whose folder had the most files in common with the folder of the new path. */
function closest(left: readonly string[], path: string, now: Files, gone: Files): string {
  const beside = filesBeside(path, now);
  const inCommon = (old: string): number =>
    [...filesBeside(old, gone)].filter(([name, hash]) => beside.get(name) === hash).length;
  return left.reduce((best, old) => inCommon(old) > inCommon(best) ? old : best);
}

/** The files in the same folder, by their name, with the file itself. */
function filesBeside(path: string, files: Files): Files {
  const folder = posix.dirname(path);
  return new Map(
    [...files].filter(([one]) => posix.dirname(one) === folder)
      .map(([one, hash]) => [posix.basename(one), hash]),
  );
}

function hasSameName(one: string, other: string): boolean {
  return posix.basename(one) === posix.basename(other);
}

function needsUnchanged(broken: ReadonlyMap<string, string>, main: string): void {
  if (broken.size === 0) return;
  const lines = [...broken].sort().map(([path, what]) => `  ${path} was ${what}\n`);
  throw new MigrationError(
    `${main} already has these migrations, so they must not change:\n${lines.join("")}` +
      "If a database already has one of them, sqlx can stop the program when it starts.\n" +
      "- If you renamed or moved single files, move them back. Use `git mv` if git already " +
      "tracks the new name.\n" +
      "- If you changed or deleted a file, restore it with " +
      `\`git restore --source=${main} -- <file>\`.\n` +
      "- If you moved the whole folder, replace its old path with the new one in " +
      "`migrations` in the justfile. Move each file that you restore into the new folder.\n" +
      "Write a new migration for your change.",
  );
}

// sqlfluff

const HERE = import.meta.dirname ?? "";
const INSTALL_SECONDS = 600;
const FORMAT_SECONDS = 600;
// What sqlfluff returns when it finds a mistake in the format.
const FOUND = 1;

/** The path of the pinned sqlfluff, installed for this checkout. */
async function sqlfluff(start: string): Promise<string> {
  const given = Deno.env.get("SQL_TOOLS") ?? "";
  if (given !== "") return resolve(start, given, "sqlfluff");
  // Windows cannot use an environment that WSL made in the same checkout.
  const place = join(start, ".sql-tools", Deno.build.os);
  const done = await run(["uv", "sync", "-q", "--frozen", "--project", HERE], {
    env: { UV_PROJECT_ENVIRONMENT: place },
    seconds: INSTALL_SECONDS,
  });
  if (done.code !== 0) {
    throw new MigrationError(`uv cannot install sqlfluff:\n${done.errors.trim()}`);
  }
  return join(place, Deno.build.os === "windows" ? "Scripts" : "bin", "sqlfluff");
}

interface FormatOptions {
  readonly dialect: string;
  /** Changes nothing, and fails if a migration needs it. */
  readonly check: boolean;
}

/** Formats these migrations. This is all that writes to the project's files. */
async function format(
  paths: readonly string[],
  start: string,
  { dialect, check }: FormatOptions,
): Promise<void> {
  if (paths.length === 0) return;
  const settings = ["--config", join(HERE, "sqlfluff.cfg"), "--ignore-local-config"];
  const output = ["--disregard-sqlfluffignores", "--disable-progress-bar", "--nocolor"];
  const args = [check ? "lint" : "fix", ...settings, ...output, "--dialect", dialect, ...paths];
  const done = await run([await sqlfluff(start), ...args], {
    env: { PYTHONUTF8: "1" },
    seconds: FORMAT_SECONDS,
  });
  if (done.code === 0) return;
  let said = (done.output + done.errors).trim();
  let advice = "Run `just fmt` to format these migrations.";
  if (said.includes("unparsable")) {
    said += "\nCheck that `sql_dialect` in the justfile names the project's database. If it does " +
      "and the statement is valid, add the line `-- noqa: disable=all` at the top of the " +
      "file, or below `-- no-transaction`.";
    advice = "Then run `just fmt`.";
  }
  if (check && done.code === FOUND) throw new MigrationError(`${said}\n${advice}`);
  const action = check ? "checked" : "formatted";
  throw new MigrationError(
    `${said}\nsqlfluff failed, so at least one migration is not ${action}.`,
  );
}

// The command

/** The folder's path from the root of the repository, as git writes it. */
function inRepository(folder: string, prefix: string): string {
  const path = posix.join(prefix, folder.replaceAll(sep, "/")).replace(/\/$/, "");
  if (isAbsolute(folder) || path === ".." || path.startsWith("../")) {
    throw new MigrationError(`the folder ${folder} is not in this repository`);
  }
  return path;
}

async function work(given: readonly string[], options: FormatOptions): Promise<void> {
  const start = Deno.cwd();
  const prefix = (await git(["rev-parse", "--show-prefix"])).trim();
  const folders = given.map((folder) => inRepository(folder, prefix));
  Deno.chdir((await git(["rev-parse", "--show-toplevel"])).trim());
  const main = await defaultBranch();
  const base = await migrationsOf(await mergeBase(main));
  const now = await migrationsNow();
  const known = new Set([...now.keys(), ...base.keys()].map((path) => posix.dirname(path)));
  for (const folder of folders) {
    if (!known.has(folder)) {
      throw new MigrationError(
        `the folder ${folder} has no migration, which is a file such as 0001_users.sql`,
      );
    }
  }
  const { added, broken } = sortOut(now, base, await migrationsOf(main), folders);
  if (options.check) needsUnchanged(broken, main);
  await format(added, start, options);
}

async function main(): Promise<number> {
  let folders: readonly string[];
  let options: FormatOptions;
  try {
    const { values, positionals } = parseArgs({
      allowPositionals: true,
      options: {
        check: { type: "boolean", default: false },
        dialect: { type: "string", default: "sqlite" },
        help: { type: "boolean", short: "h", default: false },
      },
    });
    if (values.help) {
      console.log(USAGE);
      return 0;
    }
    if (positionals.length === 0) throw new Error("name at least one folder");
    folders = positionals;
    options = values;
  } catch (error) {
    // Every error here is about the arguments.
    console.error(`${USAGE}\n\nmigrations: ${messageOf(error)}`);
    return 2;
  }
  try {
    await work(folders, options);
  } catch (error) {
    if (error instanceof SkipError) {
      const action = options.check ? "checked" : "formatted";
      console.log(`The migrations are not ${action}, because ${error.message}.`);
      return 0;
    }
    if (!(error instanceof MigrationError)) throw error;
    console.error(`migrations: ${error.message}`);
    return 1;
  }
  return 0;
}

if (import.meta.main) Deno.exitCode = await main();
