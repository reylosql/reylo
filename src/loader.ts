// What every build step emits for a `.sql` file: a module that carries everything the query needs
// at run time (the dialect, the statement as the engine rewrote it for the database, the binding
// order, each parameter's type, the row count the analysis proved), so that the running code reads
// no file and asks no database. The analysis comes from `src/analyze.ts`, and the module's source
// text is emitted by the native `reylo` binary (`engine/cli/src/ts_module.rs`, through `reylo
// engine <database>`'s `emit` op), so every bundler and `reylo generate:typescript` share one
// emitter.
import { existsSync } from "node:fs";
import { dirname } from "node:path";
import { Session } from "./analyze.ts";
import { commandModule } from "./command-module.ts";
import { insideCommand, libraryProblem, ownershipCandidates, refusalOf, sourceName } from "./project.ts";
import { analysisWithBases } from "./engine-type.ts";
import type { Codecs, Library } from "./codecs.ts";
import type { Dialect } from "./definition.ts";
import { DIAGNOSTIC, untypedBy, type Analysis, type Lexed } from "./engine-core.ts";
import { accept, buildEnvironment, current, currentBatch, invalidateBuild, observeBatch, type BuildInputs } from "./build-inputs.ts";

/** The project files that choose a module's project and settings, which a bundler watches: those there now, and those that would change it once created. */
type ModuleWatches = { watched: string[]; missing: string[] };

export type SqlModule = ModuleWatches & {
  code: string;
  /** The `reylo/.cache/` entry the module was built from. A bundler watches it, so that the module is built again when the type check analyzes the statement anew (after a migration). */
  entry: string;
};

/** What the build steps of this process have said already: a build says once that it reads `reylo/.cache/` unchecked, however many modules it builds, by why it does. */
const said = new Set<string>();

/** One line on stderr, once a run, where a module is built from `reylo/.cache/` with no database to hold it to: the first such module's line, with the day its entry was written. */
function warnUnverified(line: string): void {
  const why = line.slice(0, line.lastIndexOf("; building from"));
  if (said.has(why)) return;
  said.add(why);
  console.warn(`reylo: ${line}`);
}

/** The module of the statement `sql`, read from the file at `path`. */
export async function sqlModule(path: string, sql: string, env?: NodeJS.ProcessEnv): Promise<SqlModule> {
  const result = await bundledModule(path, sql, undefined, env);
  if ("error" in result) throw result.error;
  return result;
}

/**
 * The text of the statement's module for a program that loads its `.sql` files as it runs (the
 * preload, Bun's runtime plugin). Inside a command of the file's own project, a file that can't be
 * typed loads all the same, and its query throws why when it is run (src/command-module.ts).
 */
export async function runtimeModule(path: string, sql: string, env: NodeJS.ProcessEnv = process.env): Promise<string> {
  const result = await bundledModule(path, sql, undefined, env);
  if (!("error" in result)) return result.code;
  if (insideCommand(dirname(path), env)) return commandModule(sql, result.error.message);
  throw result.error;
}

/** What a directory's `.sql` files resolved to: the session of their project, the files that decided it, each with its version, whether those changed as they were read, and the files a bundler watches. */
type Resolved = { env: NodeJS.ProcessEnv; observed: BuildInputs; moved: boolean; session: Session; files: string[] };
/** By the directory, and the working directory, from which a relative `REYLO_CONFIG` is read. */
const resolved = new Map<string, Resolved>();
const resolvedKey = (from: string) => `${from}\0${process.cwd()}`;

/**
 * What the directory last resolved to, while every file that decided it is as it was, those that
 * weren't there included. Not where something else decides it too: `process.env` itself, which a
 * program may change; with no URL, the entries of `reylo/.cache/`; a `direct_url` command run again
 * since, which may have printed another URL; and where a build must read the database, the build,
 * whose session is its own.
 */
function stillResolved(key: string, env: NodeJS.ProcessEnv): Resolved | undefined {
  const known = resolved.get(key);
  if (!known || known.env !== env || env === process.env) return undefined;
  const { session, observed } = known;
  const { url, requireLive } = session.project;
  return url && !requireLive && !session.urlAsked && Session.opened().includes(session) && current(observed) ? known : undefined;
}

async function resolveFrom(from: string, env: NodeJS.ProcessEnv): Promise<Resolved> {
  const observed: BuildInputs = new Map();
  const candidates = [...new Set(ownershipCandidates(from, env, true))];
  await observeBatch(observed, candidates);
  // A boundary can disappear while concurrent loads wait to sample their
  // shared candidates, exposing ancestors that were not in the first set.
  const after = [...new Set(ownershipCandidates(from, env, true))];
  const moved = candidates.length !== after.length || candidates.some((candidate, i) => candidate !== after[i]);
  const session = await Session.for(from, env, undefined, observed);
  return { env, observed, moved, session, files: watchedFiles(session, from, env) };
}

/** Even a failed build watches the files that chose the project, so correcting a bad URL or
 * removing a conflicting project file rebuilds the module without an edit to the SQL. */
export async function bundledModule(path: string, sql: string, build?: object, env = buildEnvironment(build)): Promise<SqlModule | (ModuleWatches & { error: Error })> {
  const from = dirname(path);
  for (let attempt = 0; ; attempt++) {
    const key = resolvedKey(from);
    const found = stillResolved(key, env) ?? (await resolveFrom(from, env));
    const { observed, session } = found;
    let result: { code: string; entry: string } | { error: Error };
    try {
      result = await moduleOf(path, sql, session);
    } catch (error) {
      result = { error: error as Error };
    }
    const inputs = watchInputs(found.files);
    if (!found.moved && await currentBatch(observed)) {
      if (!("error" in result) && key === resolvedKey(from)) resolved.set(key, found);
      if (!accept(build, observed)) return { error: new Error(`${path}: project or package inputs changed during the build; try again.`), ...inputs };
      return { ...result, ...inputs };
    }
    if (attempt) {
      invalidateBuild(build);
      // The last attempt may have left a different project in charge. Watch that project's inputs
      // too, so fixing its configuration can recover the failed build.
      const now = watchInputs(watchedFiles(await Session.for(from, env), from, env));
      const missing = new Set([...inputs.missing, ...now.missing]);
      const watched = new Set([...inputs.watched, ...now.watched]);
      for (const file of missing) watched.delete(file);
      return { error: new Error(`${path}: project config or package files changed repeatedly during the build; try again.`), watched: [...watched], missing: [...missing] };
    }
  }
}

/** The module of the statement `sql`: the one kept in `reylo/.cache/` where it was written from the same analysis, settings and `reylo`, else a new one, which is kept. */
async function moduleOf(path: string, sql: string, session: Session): Promise<{ code: string; entry: string }> {
  const { input, entry } = await moduleInputOf(path, sql, session);
  const kept = session.keptModule(input);
  const emitted = kept.module ?? (await session.emit({ ...input, params: await paramsOf(path, input, session) }, true));
  if (!kept.module) kept.keep(emitted);
  // The libraries a codec builds values with are imported from the app's own install beside the
  // `.sql` file.
  for (const library of emitted.libraries as Library[]) {
    const missing = libraryProblem(library, dirname(path));
    if (missing) throw new Error(`${path}: ${missing}`);
  }
  return { code: emitted.code, entry };
}

function watchedFiles(session: Session, from: string, env: NodeJS.ProcessEnv): string[] {
  return [...new Set([...session.project.watched, ...ownershipCandidates(from, env)])];
}

function watchInputs(files: string[]): ModuleWatches {
  const watched: string[] = [];
  const missing: string[] = [];
  for (const file of files) (existsSync(file) ? watched : missing).push(file);
  return { watched, missing };
}

/** The statement's parameters by name, in the order it first writes them. */
async function paramsOf(path: string, { analysis, raw, dialect }: Omit<ModuleInput, "params">, session: Session): Promise<string[]> {
  // A MySQL session reads its strings by its sql_mode, which the analysis asked for: its
  // placeholders are the ones the server finds.
  if (dialect === "mysql") return analysis.params.map((p) => p.name);
  try {
    return (await session.lex(raw)).params;
  } catch (e) {
    throw new Error(`${path}: ${(e as Error).message}`);
  }
}

/**
 * What the module of the statement `sql`, read from the file at `path`, is written from, typed by
 * the project's database, but for its parameters' names, which the statement holds; and the
 * `reylo/.cache/` entry the analysis came from. Or the error that fails the build, which starts with
 * `path`.
 */
export async function moduleInputOf(path: string, sql: string, session?: Session): Promise<{ input: Omit<ModuleInput, "params">; entry: string }> {
  session ??= await Session.for(dirname(path));
  let outcome = await session.analyze(sql);
  // A statement nothing typed may have been analyzed against a schema read a few seconds
  // before a migration (a session reads it again at most every 5 seconds, and SQLite's analysis
  // replays it): it is analyzed again when the schema has changed since.
  if (outcome.ok && untypedBy(outcome.analysis) && (await session.recheck())) outcome = await session.analyze(sql);
  if (!outcome.ok) throw new Error(`${path}: ${outcome.message}`);
  if (outcome.unverified) warnUnverified(outcome.unverified);
  // Each domain written as its base type, which the run time decodes its values by.
  const analysis = analysisWithBases(outcome.analysis);
  // A column list that does not read, or that disagrees with the table its insert writes, fails
  // the build, before the database's own refusal of the insert it writes; so does a document
  // holding a value its database writes no JSON for, which would run and return another value.
  const descriptor = analysis.diagnostics.find((d) => d.code === DIAGNOSTIC.columnList || d.code === DIAGNOSTIC.columnListTable || d.code === DIAGNOSTIC.unwritten);
  if (descriptor) throw new Error(`${path}: ${descriptor.message}`);
  // A statement nothing typed fails the build, at its line and column as the type check places it:
  // its module would run a statement with no columns and any number of rows.
  const untyped = untypedBy(analysis);
  if (untyped) throw new Error(`${path}:${place(sql, untyped.start)}: ${untyped.code === DIAGNOSTIC.refused ? refusalOf(session.project, outcome.unverified, untyped.message) : untyped.message}`);
  const dialect = session.project.dialect;
  const input = { analysis, raw: sql, marks: undefined, source: sourceName(path, session.project.root), dialect, codecs: session.project.codecs, sqlcommenter: session.project.sqlcommenter, allowNestedArrays: session.project.allowNestedArrays };
  return { input, entry: outcome.entry };
}

/**
 * What a statement's module is written from: its analysis, each domain written as its base type;
 * the statement as written and its parameters' names; optional precomputed placeholder marks;
 * the file it came from, relative to the project's root; and the project's settings that reach the
 * module.
 */
export type ModuleInput = {
  analysis: Analysis;
  raw: string;
  params: readonly string[];
  marks: readonly (readonly [number, number])[] | undefined;
  source: string;
  dialect: Dialect;
  codecs: Codecs;
  sqlcommenter: boolean;
  allowNestedArrays: boolean;
};

/** The compiled statement without the file's trailing blank lines: the module's `sql`. The comment naming the file is added where the statement is sent (src/statement.ts, `sent`). */
export function compiledText(m: Pick<ModuleInput, "analysis">): string {
  return trimmedStatement(m.analysis.rewritten.sql);
}

/** A statement without its trailing whitespace, but for one character after a `/*` it would leave last: SQLite reads a block comment that no `*` and `/` close as a comment to the end of the text when anything follows its `/*`, and a bare `/*` as two operators, which it refuses. The whitespace is ASCII's alone: a no-break or an ideographic space a statement ends with is part of its last name on Postgres, MySQL and SQLite (`as x\u00a0` names a column so), which `trimEnd()` would rename. */
export function trimmedStatement(sql: string): string {
  const trimmed = sql.replace(/[ \t\n\r\f\v]+$/, "");
  return trimmed.endsWith("/*") && trimmed.length < sql.length ? sql.slice(0, trimmed.length + 1) : trimmed;
}

/**
 * Each placeholder's place in `text`, the compiled statement, at JavaScript's offsets, in text
 * order. Used by `tests/execute.test.ts` to test MySQL literal inlining directly; production builds
 * compute marks inside the native binary (`engine/cli/src/ts_module.rs`, `marks_of`).
 */
export async function marksOf(analysis: Analysis, text: string, dialect: Dialect, lex: (sql: string) => Promise<Lexed>): Promise<[number, number][] | undefined> {
  const bytes = Buffer.from(analysis.rewritten.sql, "utf8");
  const mode = analysis.sqlMode;
  const otherMode = mode !== undefined && (!mode.backslashEscapes || mode.ansiQuotes);
  const marks: [number, number][] = [];
  for (const [, , start, end] of analysis.rewritten.spans) {
    const written = bytes.subarray(start, end);
    const region = written.toString("utf8");
    if (dialect === "clickhouse" ? region.startsWith("{") && region.endsWith("}") : dialect === "mysql" || dialect === "sqlite" ? region === "?" : /^\$[0-9]+$/.test(region)) {
      marks.push([utf16(text, start), utf16(text, end)]);
      continue;
    }
    let lexed: Lexed;
    try {
      lexed = await lex(region);
    } catch {
      return undefined;
    }
    const [p, ...more] = lexed.placeholders;
    if (p === undefined || more.length || !/^[0-9]+$/.test(p.name)) return undefined;
    if (otherMode && lexed.opaque.some(([s, e]) => written[s] === 0x22 || written.subarray(s, e).includes(0x5c))) return undefined;
    marks.push([utf16(text, start + p.start), utf16(text, start + p.end)]);
  }
  return marks;
}

/** The line and column, from 1, of a UTF-8 byte offset into `text`. */
export function place(text: string, bytes: number): string {
  // A byte order mark that opens the file is the encoding's, and no column an editor shows.
  const before = text.slice(0, utf16(text, bytes)).replace(/^\uFEFF/, "");
  return `${before.split("\n").length}:${before.length - before.lastIndexOf("\n")}`;
}

/** The JavaScript offset into `text` of a UTF-8 byte offset. */
function utf16(text: string, bytes: number): number {
  return Buffer.from(text, "utf8").subarray(0, bytes).toString("utf8").length;
}
