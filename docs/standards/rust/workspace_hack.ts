/**
 * Makes every Cargo command of a workspace build the libraries with the same features.
 *
 *     deno run -A --no-config workspace_hack.ts            sets up the helper crate, or updates it
 *     deno run -A --no-config workspace_hack.ts --check    fails when it is out of date, and changes
 *                                                          nothing
 *
 * The helper crate, `workspace_hack`, depends on the libraries with every feature that the workspace
 * needs, and every other crate depends on it. `cargo hakari` writes its dependencies. Run this again
 * after a change to the dependencies, and for a new crate.
 *
 * It needs Cargo, `cargo-hakari` and Deno 2.9 or later. It needs every permission, because Deno does
 * not limit the programs that it starts, such as Cargo. It imports no other file, because projects
 * copy it without the skills. SPDX-License-Identifier: MIT
 */

import { existsSync } from "node:fs";
import { dirname, isAbsolute, join, relative, sep } from "node:path";
import { parseArgs } from "node:util";

// deno-lint-ignore no-import-prefix -- a project has no import map for this file
import { parse as parseToml } from "jsr:@std/toml@1.0.11";

const NAME = "workspace_hack";
const SETTINGS = ".config/hakari.toml";
const INSTALL = "cargo install cargo-hakari --locked";
const UPDATE = "Run `just update-workspace-hack`.";
const SECONDS = 600;
const OUT_OF_DATE = 1;
const INTERRUPTED = 130;

const USAGE = `usage: workspace_hack.ts [--check]

Sets up or updates the crate ${NAME}.

  --check       change nothing, and fail when it is out of date
  -h, --help    show this text`;

// These builds must not get the features and the libraries of the desktop programs: a phone app, a
// web page, and a server that is linked statically for any Linux.
const NOT_FOR: readonly string[] = [
  'target_os = "android"',
  'target_os = "ios"',
  'target_family = "wasm"',
  'target_env = "musl"',
];
const TABLE = `[target.'cfg(not(any(${NOT_FOR.join(", ")})))'.dependencies]`;
// rustfmt puts each condition on its own line.
const USE = `\
// Cargo reports a dependency that no code names.
#[cfg(not(any(
    ${NOT_FOR.join(",\n    ")}
)))]
use ${NAME} as _;`;

const NEW_SETTINGS = `\
# The settings of \`cargo hakari\`, which writes the dependencies of the crate ${NAME}.
hakari-package = "${NAME}"
dep-format-version = "4"
resolver = "3"
# Without these, it leaves out the libraries that only one system uses, such as windows-sys.
platforms = ["x86_64-pc-windows-msvc", "x86_64-unknown-linux-gnu", "aarch64-apple-darwin"]
`;
const NEW_CRATE = `\
[package]
name = "${NAME}"
version = "0.1.0"
edition = "2024"
publish = false
description = "Makes every Cargo command build the libraries with the same features"

# No code uses these dependencies.
[lints.cargo]
unused_dependencies = "allow"

# \`cargo hakari generate\` writes the lines between the two markers.

### BEGIN HAKARI SECTION
### END HAKARI SECTION
`;
const NEW_CODE =
  "//! Makes every Cargo command build the libraries with the same features. It has no code.\n";
const KEEP_LINE_ENDINGS = "Cargo.toml text eol=lf";
const NEW_ATTRIBUTES = `\
# cargo-hakari cannot update Cargo.toml if its lines have Windows endings.
${KEEP_LINE_ENDINGS}
`;

const BYTE_ORDER_MARK = "\ufeff";
// `\s` and `trim` also take the byte order mark, which must stay the first character of a file. They
// leave out U+0085, which is a space for Rust.
const WHITE = "(?:(?!\\ufeff)[\\s\\x1c-\\x1f\\x85])";
// With the flag `m`, `^` and `$` also match beside a lone `\r`.
const LINE_START = "(?<![^\\n])";
const LINE_END = "(?![^\\n])";
const SPACE = new RegExp(`${WHITE}+`, "y");
const SPACE_AT_START = new RegExp(`^${WHITE}+`);
const SPACE_AT_END = new RegExp(`(?<!${WHITE})${WHITE}+$`);
const HAS_USE = new RegExp(`${LINE_START}${WHITE}*use ${NAME} as _;`);
const USE_LINES = USE.split("\n").map(RegExp.escape).join("\\r?\\n");
const OUR_USE = new RegExp(`${LINE_START}${BYTE_ORDER_MARK}?(${USE_LINES}${WHITE}*)`);
const OUR_TABLE = new RegExp(`${LINE_START}${RegExp.escape(TABLE)}[ \\t]*\\r?${LINE_END}`);
const OUR_LINE = new RegExp(`${LINE_START}${NAME}(?![\\w-])[^\\n]*(?:\\n|$)`, "g");
const EMPTY_TABLE = new RegExp(
  `${WHITE}*${LINE_START}${RegExp.escape(TABLE)}${WHITE}*(?=${LINE_START}\\[|$)`,
  "g",
);
// Four slashes start a comment, and three the docs of the next item.
const LINE_COMMENT = /\/\/(?!\/(?!\/))[^\n]*/y;
const ATTRIBUTE = new RegExp(`#!${WHITE}*\\[`, "y");
const OUTER_DOC = /\/\*\*(?![*/])/y;
const BLOCK_EDGE = /\/\*|\*\//g;
// Strings, characters and comments can contain brackets that do not end the attribute.
const TEXT = /b?r(?<hashes>#*)".*?"\k<hashes>|"(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)'|\/\/[^\n]*/suy;

/** A reason to stop, for the user. */
class HackError extends Error {
  override name = "HackError";
}

/** The user pressed Ctrl+C while the script changed files. */
class Interrupted extends Error {
  override name = "Interrupted";
}

/** A crate of the workspace, with the file that its code starts from. */
interface Crate {
  readonly name: string;
  readonly manifest: string;
  readonly code: string;
  readonly hasHelper: boolean;
}

interface Workspace {
  readonly root: string;
  readonly crates: readonly Crate[];
}

/** The new text of each file to write. */
type Texts = ReadonlyMap<string, string>;

function isRecord(value: unknown): value is Readonly<Record<string, unknown>> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function messageOf(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function isMissing(error: unknown): boolean {
  return error instanceof Deno.errors.NotFound;
}

// Cargo

interface Ended {
  readonly code: number;
  readonly output: string;
  readonly errors: string;
}

async function cargo(
  args: readonly [string, ...string[]],
  interrupt?: AbortSignal,
): Promise<Ended> {
  const limit = AbortSignal.timeout(SECONDS * 1000);
  let done: Deno.CommandOutput;
  try {
    done = await new Deno.Command("cargo", {
      args: [...args],
      stdin: "inherit",
      stdout: "piped",
      stderr: "piped",
      signal: interrupt === undefined ? limit : AbortSignal.any([limit, interrupt]),
    }).output();
  } catch (error) {
    if (isMissing(error)) throw new HackError("cargo is not installed", { cause: error });
    throw error;
  }
  if (interrupt?.aborted) throw new Interrupted();
  if (limit.aborted && !done.success) {
    throw new HackError(`cargo ${args[0]} did not end in ${SECONDS} seconds`);
  }
  return { code: done.code, output: printed(done.stdout), errors: printed(done.stderr) };
}

function printed(bytes: Uint8Array): string {
  return new TextDecoder().decode(bytes).replaceAll(/\r\n?/g, "\n");
}

async function readWorkspace(interrupt?: AbortSignal): Promise<Workspace> {
  const done = await cargo(["metadata", "--no-deps", "--format-version", "1"], interrupt);
  if (done.code !== 0) throw new HackError(done.errors.trim());
  const about: unknown = JSON.parse(done.output);
  if (
    !isRecord(about) || !Array.isArray(about.packages) || typeof about.workspace_root !== "string"
  ) {
    throw new HackError("cargo metadata gave an answer that cannot be read");
  }
  return { root: about.workspace_root, crates: about.packages.map(crateFrom) };
}

function crateFrom(about: unknown): Crate {
  if (
    !isRecord(about) || typeof about.name !== "string" ||
    typeof about.manifest_path !== "string" ||
    !Array.isArray(about.targets) || !Array.isArray(about.dependencies)
  ) {
    throw new HackError(
      `cargo metadata gave a crate that cannot be read: ${JSON.stringify(about)}`,
    );
  }
  return {
    name: about.name,
    manifest: about.manifest_path,
    code: codeFrom(about.name, about.targets),
    hasHelper: about.dependencies.some(isHelper),
  };
}

function isHelper(need: unknown): boolean {
  return isRecord(need) && need.name === NAME && need.kind === null;
}

/** The library's file, else that of a program, else that of a test or an example. */
function codeFrom(name: string, targets: readonly unknown[]): string {
  let best: { readonly rank: number; readonly path: string } | null = null;
  for (const target of targets) {
    if (!isRecord(target)) {
      throw new HackError(`cargo metadata gave a target of ${name} that cannot be read`);
    }
    const rank = rankOf(target);
    if (rank === null) continue;
    if (typeof target.src_path !== "string") {
      throw new HackError(`cargo metadata gave a target of ${name} that cannot be read`);
    }
    if (best === null || rank < best.rank) best = { rank, path: target.src_path };
  }
  if (best === null) throw new HackError(`${name} has no code`);
  return best.path;
}

/** How well the target suits, 0 for the best, or `null` for a build script. */
function rankOf(target: Readonly<Record<string, unknown>>): number | null {
  // A library can have several kinds, and every other target has one.
  const kind: unknown = Array.isArray(target.kind) && target.kind.length === 1
    ? target.kind[0]
    : null;
  const needed = target["required-features"];
  switch (kind) {
    case "custom-build":
      return null;
    case "bin":
      return Array.isArray(needed) && needed.length > 0 ? 2 : 1;
    case "example":
    case "test":
    case "bench":
      return 3;
    default:
      return 0;
  }
}

async function needsHakari(): Promise<void> {
  const signal = AbortSignal.timeout(SECONDS * 1000);
  try {
    // Only whether it starts matters, because later commands report any other failure.
    await new Deno.Command("cargo-hakari", { args: ["--version"], signal }).output();
  } catch (error) {
    if (!isMissing(error)) throw error;
    throw new HackError(`cargo-hakari is not installed. Run \`${INSTALL}\`.`, { cause: error });
  }
}

// The files

/** The file's text, with its line endings and any byte order mark as they are. */
async function read(path: string): Promise<string> {
  const bytes = await Deno.readFile(path);
  try {
    return new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes);
  } catch (error) {
    if (error instanceof TypeError) {
      throw new HackError(`${path} is not UTF-8`, { cause: error });
    }
    throw error;
  }
}

function trimEnd(text: string): string {
  return text.replace(SPACE_AT_END, "");
}

function trim(text: string): string {
  return trimEnd(text.replace(SPACE_AT_START, ""));
}

function lineEndOf(text: string): string {
  return text.includes("\r\n") ? "\r\n" : "\n";
}

/** The path as Cargo and git write it, with slashes. On Windows, it ignores the case. */
function pathFrom(folder: string, path: string): string {
  return relative(folder, path).replaceAll(sep, "/") || ".";
}

function isInside(path: string, folder: string): boolean {
  const rest = pathFrom(folder, path);
  return rest !== ".." && !rest.startsWith("../") && !isAbsolute(rest);
}

/** The crates that the settings of hakari keep without the helper crate. */
async function leftOut(workspace: Workspace): Promise<ReadonlySet<string>> {
  if (!existsSync(SETTINGS)) return new Set();
  const text = await read(SETTINGS);
  let about: Readonly<Record<string, unknown>>;
  try {
    about = parseToml(text);
  } catch (error) {
    // Every error here comes from the parser, which cannot read the text.
    throw new HackError(
      `${SETTINGS} cannot be read: ${
        messageOf(error).trim()
      }\nIf cargo-hakari can read it, write it ` +
        "in a simpler way. For example, put [final-excludes] before [[final-excludes.third-party]].",
      { cause: error },
    );
  }
  const other = about["hakari-package"];
  if (other === undefined) {
    throw new HackError(`${SETTINGS} lacks the line \`hakari-package = "${NAME}"\``);
  }
  if (other !== NAME) {
    throw new HackError(`${SETTINGS} names the helper crate ${other}. Rename it to ${NAME} first.`);
  }
  await needsReadableSettings();
  const names = new Set<string>();
  for (const table of [about["final-excludes"], about["traversal-excludes"]]) {
    if (!isRecord(table) || !Array.isArray(table["workspace-members"])) continue;
    const members: readonly unknown[] = table["workspace-members"];
    for (const member of members) names.add(String(member));
  }
  // The parser gives a wrong name for one with an escape such as `\U00000061`.
  const unknown = [...names].filter((name) => workspace.crates.every((one) => one.name !== name));
  if (unknown.length > 0) {
    const shown = unknown.map((name) => JSON.stringify(name)).join(", ");
    throw new HackError(`${SETTINGS} leaves out ${shown}, but the workspace has no such crate`);
  }
  return names;
}

/** Has cargo-hakari read the settings, because the parser here accepts a key that is there twice. */
async function needsReadableSettings(): Promise<void> {
  const done = await cargo(["hakari", "generate", "--diff"]);
  // This command also fails when the crate is out of date. A later command reports any other failure.
  if (done.code !== 0 && done.errors.includes("error deserializing Hakari config")) {
    throw new HackError(done.errors.trim());
  }
}

// The manifests

function withDependency(manifest: string, path: string): string {
  const end = lineEndOf(manifest);
  const line = `${NAME} = { path = "${path}" }`;
  const table = OUR_TABLE.exec(manifest);
  if (table === null) return `${trimEnd(manifest)}${end}${end}${TABLE}${end}${line}${end}`;
  const at = table.index + table[0].length;
  return `${trimEnd(manifest.slice(0, at))}${end}${line}${manifest.slice(at)}`;
}

/** The manifest without the line of the helper, and without its table if that is empty. */
function withoutDependency(manifest: string): string {
  // An empty line stays before the next table.
  return manifest.replace(OUR_LINE, "").replace(
    EMPTY_TABLE,
    (removed: string, at: number, text: string) =>
      lineEndOf(removed).repeat(at + removed.length === text.length ? 1 : 2),
  );
}

// The code

function withoutUse(code: string): string {
  const ours = OUR_USE.exec(code);
  if (ours === null) throw new HackError(`a line \`use ${NAME} as _;\` to delete by hand`);
  const [line, lineEnd = ""] = ours;
  const end = ours.index + line.length;
  const head = code.slice(0, end - lineEnd.length);
  const rest = code.slice(end);
  if (rest !== "" || head === "" || head === BYTE_ORDER_MARK) return head + rest;
  return trimEnd(head) + lineEndOf(code);
}

/** The code with the helper named after the comments and the attributes of the whole file. */
function withUse(code: string): string {
  const end = lineEndOf(code);
  const at = headEnd(code);
  const head = trimEnd(code.slice(0, at));
  const parts = [
    head === BYTE_ORDER_MARK ? "" : head,
    USE.replaceAll("\n", end),
    trim(code.slice(at)),
  ];
  const start = head === BYTE_ORDER_MARK ? BYTE_ORDER_MARK : "";
  return start + parts.filter((part) => part !== "").join(end + end) + end;
}

/** What the pattern, which has the flag `y`, matches at this place. */
function matchAt(pattern: RegExp, code: string, at: number): string | null {
  pattern.lastIndex = at;
  return pattern.exec(code)?.[0] ?? null;
}

/** Where the docs and the attributes of the whole file end, or its first comment. */
function headEnd(code: string): number {
  const start = code.startsWith(BYTE_ORDER_MARK) ? BYTE_ORDER_MARK.length : 0;
  let at = start;
  let end = start;
  if (code.startsWith("#!", at) && matchAt(ATTRIBUTE, code, at) === null) {
    at = end = code.includes("\n") ? code.indexOf("\n", at) : code.length;
  }
  while (at < code.length) {
    const space = matchAt(SPACE, code, at);
    if (space !== null) {
      at += space.length;
      continue;
    }
    const line = matchAt(LINE_COMMENT, code, at);
    if (line !== null) {
      // A comment on the line of an attribute is about the attribute.
      const isBeside = end > start && !code.slice(end, at).includes("\n");
      at += line.length;
      if (line.startsWith("//!") || isBeside || isApart(code, at)) end = at;
      continue;
    }
    if (code.startsWith("/*", at) && matchAt(OUTER_DOC, code, at) === null) {
      const isInner = code.startsWith("/*!", at);
      at = blockEnd(code, at);
      if (isInner || isApart(code, at)) end = at;
      continue;
    }
    const attribute = matchAt(ATTRIBUTE, code, at);
    if (attribute === null) break;
    at = end = attributeEnd(code, at + attribute.length);
  }
  return end;
}

/** Whether an empty line follows, so that the comment is not about the next item. */
function isApart(code: string, at: number): boolean {
  const space = matchAt(SPACE, code, at);
  return space === null || space.split("\n").length > 2 || at + space.length === code.length;
}

function blockEnd(code: string, at: number): number {
  let depth = 0;
  BLOCK_EDGE.lastIndex = at;
  for (let edge = BLOCK_EDGE.exec(code); edge !== null; edge = BLOCK_EDGE.exec(code)) {
    depth += edge[0] === "/*" ? 1 : -1;
    if (depth === 0) return BLOCK_EDGE.lastIndex;
  }
  throw new HackError("a comment that does not end");
}

function attributeEnd(code: string, start: number): number {
  let depth = 1;
  let at = start;
  while (at < code.length) {
    const text = matchAt(TEXT, code, at);
    if (text !== null) {
      at += text.length;
    } else if (code.startsWith("/*", at)) {
      at = blockEnd(code, at);
    } else {
      if (code[at] === "[") depth += 1;
      if (code[at] === "]") depth -= 1;
      at += 1;
      if (depth === 0) return at;
    }
  }
  throw new HackError("an attribute that does not end");
}

// The changes

/** Where the helper crate is, or the folders to try for a new one. */
function helperFolders({ root, crates }: Workspace): readonly string[] {
  const helper = crates.find(({ name }) => name === NAME);
  if (helper !== undefined) return [dirname(helper.manifest)];
  // Where most crates are, inside the workspace.
  const counts: { readonly folder: string; count: number }[] = [];
  for (const { manifest } of crates) {
    const folder = dirname(dirname(manifest));
    if (isSame(dirname(manifest), root) || !isInside(folder, root)) continue;
    const found = counts.find((one) => isSame(one.folder, folder));
    if (found === undefined) counts.push({ folder, count: 1 });
    else found.count += 1;
  }
  counts.sort((one, other) => other.count - one.count);
  const usual = join(counts[0]?.folder ?? join(root, "crates"), NAME);
  const atRoot = join(root, NAME);
  return isSame(usual, atRoot) ? [usual] : [usual, atRoot];
}

function isSame(one: string, other: string): boolean {
  return pathFrom(one, other) === ".";
}

/** The new text of each file to write, the helper crate's first. */
async function changes(
  workspace: Workspace,
  names: ReadonlySet<string>,
  helper: string,
): Promise<Texts> {
  const isNew = workspace.crates.every(({ name }) => name !== NAME);
  const others = workspace.crates.filter(({ name }) => name !== NAME && !names.has(name));
  if (others.length <= 1) {
    const advice = isNew ? "" : `. Delete ${NAME}, ${SETTINGS} and the lines that name ${NAME}`;
    throw new HackError(`a single crate does not need the helper crate${advice}`);
  }
  const texts = new Map(await helperChanges(helper, { isNew }));
  if (!existsSync(SETTINGS)) texts.set(join(workspace.root, SETTINGS), NEW_SETTINGS);
  for (const crate of others) {
    if (!crate.hasHelper) {
      const path = pathFrom(dirname(crate.manifest), helper);
      texts.set(crate.manifest, withDependency(await read(crate.manifest), path));
    }
    const code = await read(crate.code);
    if (!HAS_USE.test(code)) texts.set(crate.code, changed(crate, withUse, code));
  }
  for (const crate of workspace.crates.filter(({ name }) => names.has(name))) {
    if (crate.hasHelper) {
      texts.set(crate.manifest, withoutDependency(await read(crate.manifest)));
    }
    const code = await read(crate.code);
    if (HAS_USE.test(code)) texts.set(crate.code, changed(crate, withoutUse, code));
  }
  return texts;
}

/** Creates the helper crate if it is new, and keeps Windows line endings out of it. */
async function helperChanges(
  folder: string,
  { isNew }: { readonly isNew: boolean },
): Promise<Texts> {
  const manifest = join(folder, "Cargo.toml");
  const attributes = join(folder, ".gitattributes");
  const texts = new Map<string, string>();
  if (isNew) {
    texts.set(join(folder, "src", "lib.rs"), NEW_CODE);
    texts.set(manifest, NEW_CRATE);
  } else {
    const text = await read(manifest);
    if (text.includes("\r\n")) texts.set(manifest, text.replaceAll("\r\n", "\n"));
  }
  const before = existsSync(attributes) ? await read(attributes) : "";
  if (!before.split(/\r\n?|\n/).includes(KEEP_LINE_ENDINGS)) {
    const kept = trimEnd(before);
    texts.set(attributes, (kept === "" ? "" : `${kept}\n\n`) + NEW_ATTRIBUTES);
  }
  return texts;
}

function changed(crate: Crate, change: (code: string) => string, code: string): string {
  try {
    return change(code);
  } catch (error) {
    if (error instanceof HackError) {
      throw new HackError(`${crate.code} has ${error.message}`, { cause: error });
    }
    throw error;
  }
}

/**
 * Writes every file and returns true, or writes none when Cargo cannot read the result, or when it
 * leaves the helper crate out of the workspace. Returns false for the latter.
 */
async function write(texts: Texts, root: string): Promise<boolean> {
  const before = new Map<string, Uint8Array | null>();
  for (const path of texts.keys()) {
    before.set(path, existsSync(path) ? await Deno.readFile(path) : null);
  }
  // Ctrl+C must restore the files too.
  const interrupt = new AbortController();
  const stop = (): void => interrupt.abort();
  Deno.addSignalListener("SIGINT", stop);
  try {
    const isDone = await isWritten(texts, interrupt.signal).catch(async (first: unknown) => {
      try {
        await restore(before, root);
      } catch (error) {
        // Catch every error, because one thrown here would hide the first.
        const paths = [...before.keys()].join("\n");
        console.error(`workspace_hack: ${messageOf(error)}. Check these files by hand:\n${paths}`);
      }
      throw first;
    });
    if (!isDone) await restore(before, root);
    return isDone;
  } finally {
    Deno.removeSignalListener("SIGINT", stop);
  }
}

/** Writes the files. Returns whether the workspace then has the helper crate. */
async function isWritten(texts: Texts, interrupt: AbortSignal): Promise<boolean> {
  for (const [path, text] of texts) {
    await Deno.mkdir(dirname(path), { recursive: true });
    await Deno.writeTextFile(path, text);
  }
  return await hasHelper(interrupt);
}

async function restore(
  before: ReadonlyMap<string, Uint8Array | null>,
  root: string,
): Promise<void> {
  for (const [path, content] of before) {
    if (content === null) await remove(path, root);
    else await Deno.writeFile(path, content);
  }
}

/** Whether the workspace has the helper crate. Stops when Cargo cannot read a crate. */
async function hasHelper(interrupt: AbortSignal): Promise<boolean> {
  try {
    const workspace = await readWorkspace(interrupt);
    return workspace.crates.some(({ name }) => name === NAME);
  } catch (error) {
    if (!(error instanceof HackError)) throw error;
    throw new HackError(
      "Cargo cannot read the files after the change, so the script restores them. Change the " +
        `dependency on \`${NAME}\` in this crate by hand. It belongs under\n${TABLE}\n` +
        error.message,
      { cause: error },
    );
  }
}

/** Removes a file and the folders that it leaves empty, which Cargo could take for crates. */
async function remove(path: string, root: string): Promise<void> {
  if (existsSync(path)) await Deno.remove(path);
  for (let folder = dirname(path); !isSame(folder, root); folder = dirname(folder)) {
    if (!existsSync(folder) || [...Deno.readDirSync(folder)].length > 0) return;
    await Deno.remove(folder);
  }
}

// The commands

async function update(): Promise<void> {
  await needsHakari();
  const workspace = await readWorkspace();
  Deno.chdir(workspace.root);
  for (const path of (await writeChanges(workspace)).keys()) {
    console.log(`Changed ${pathFrom(workspace.root, path)}`);
  }
  const done = await cargo(["hakari", "generate"]);
  // It also ends with this code when it wrote something.
  if (done.code !== 0 && done.code !== OUT_OF_DATE) throw new HackError(done.errors.trim());
  const problem = await outOfDate();
  if (problem !== "") throw new HackError(problem);
  console.log(`${NAME} is up to date.`);
}

/** Writes the changes, with a new helper crate in the first folder that Cargo accepts. */
async function writeChanges(workspace: Workspace): Promise<Texts> {
  const names = await leftOut(workspace);
  for (const folder of helperFolders(workspace)) {
    const texts = await changes(workspace, names, folder);
    // Only Cargo can tell whether the workspace excludes the folder. The TOML parser refuses some
    // valid manifests.
    if (await write(texts, workspace.root)) return texts;
  }
  throw new HackError(
    `the workspace excludes the folder of ${NAME}, so the script restored the files. ` +
      "Change `exclude` in its Cargo.toml",
  );
}

/** What `cargo hakari` would change, or nothing. */
async function outOfDate(): Promise<string> {
  for (const args of [["generate", "--diff"], ["manage-deps", "--dry-run"]]) {
    const done = await cargo(["hakari", ...args]);
    const said = (done.output + done.errors).trim();
    if (done.code === OUT_OF_DATE) return said;
    if (done.code !== 0) throw new HackError(said);
  }
  return "";
}

async function check(): Promise<void> {
  const workspace = await readWorkspace();
  Deno.chdir(workspace.root);
  if (!existsSync(SETTINGS)) return;
  await needsHakari();
  // `cargo hakari` would update a lock file that is out of date.
  const done = await cargo(["metadata", "--locked", "--format-version", "1"]);
  if (done.code !== 0) throw new HackError(`${done.errors.trim()}\n${UPDATE}`);
  const problem = await outOfDate();
  if (problem === "") return;
  for (const { name, manifest } of workspace.crates) {
    if (name === NAME && (await read(manifest)).includes("\r\n")) {
      throw new HackError(
        `${pathFrom(workspace.root, manifest)} has Windows line endings, which cargo-hakari ` +
          `cannot update. ${UPDATE}`,
      );
    }
  }
  throw new HackError(`${problem}\n${NAME} is out of date. ${UPDATE}`);
}

async function main(): Promise<number> {
  let isCheck: boolean;
  try {
    const { values } = parseArgs({
      options: {
        check: { type: "boolean", default: false },
        help: { type: "boolean", short: "h", default: false },
      },
    });
    if (values.help) {
      console.log(USAGE);
      return 0;
    }
    isCheck = values.check;
  } catch (error) {
    // Every error here is about the arguments.
    console.error(`${USAGE}\n\nworkspace_hack: ${messageOf(error)}`);
    return 2;
  }
  try {
    await (isCheck ? check() : update());
  } catch (error) {
    if (error instanceof Interrupted) return INTERRUPTED;
    if (!(error instanceof HackError)) throw error;
    console.error(`workspace_hack: ${error.message}`);
    return 1;
  }
  return 0;
}

if (import.meta.main) Deno.exitCode = await main();
