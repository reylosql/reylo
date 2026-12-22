// What every build step emits for a `.sql` file: a module that carries everything the query needs
// at run time (the dialect, the statement as the engine rewrote it for the database, the binding
// order, each parameter's type, the row count the analysis proved), so that the running code reads
// no file and asks no database. The analysis comes from `src/analyze.ts`, and the module's source
// text is emitted by the native `reylo` binary (`engine/cli/src/ts_module.rs`, through `reylo
// engine <database>`'s `emit` op), so every bundler and `reylo generate:typescript` share one
// emitter.
import { existsSync } from "node:fs";
import { dirname } from "node:path";
import { setImmediate } from "node:timers/promises";
import { Session } from "./analyze.ts";
import { libraryProblem, ownershipCandidates, sourceName } from "./project.ts";
import { analysisWithBases } from "./engine-type.ts";
import type { Codecs, Library } from "./codecs.ts";
import type { Dialect } from "./definition.ts";
import { DIAGNOSTIC, untypedBy, type Analysis, type Lexed } from "./engine-core.ts";
import { installedDrivers, workspaceWatch, type WatchInputs } from "./installed-drivers.ts";
import { accept, buildEnvironment, currentBatch, invalidateBuild, observeBatch, type BuildInputs } from "./build-inputs.ts";

type ModuleWatches = WatchInputs & {
  /** Recheck membership while Vite waits for writes, before another SQL load. */
  workspace?: ReturnType<typeof workspaceWatch>;
};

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

/**
 * The module of the statement `sql`, read from the file at `path`, built for the app at `app`, the
 * root of the bundle a bundler builds, which says which drivers the module passes
 * (src/installed-drivers.ts); with no app named, as for a module no bundler builds (Node's preload,
 * Jest), it passes every driver.
 */
export async function sqlModule(path: string, sql: string, app?: string | null, env?: NodeJS.ProcessEnv): Promise<SqlModule> {
  const result = await bundledModule(path, sql, app, undefined, env);
  if ("error" in result) throw result.error;
  return result;
}

/** Even a failed build watches the files that chose the project, so correcting a bad URL or
 * removing a conflicting project file rebuilds the module without an edit to the SQL. */
export async function bundledModule(path: string, sql: string, app: string | null = null, build?: object, env = buildEnvironment(build)): Promise<SqlModule | (ModuleWatches & { error: Error })> {
  const compilation = build;
  for (let attempt = 0; ; attempt++) {
    const observed: BuildInputs = new Map();
    const candidates = [...new Set(ownershipCandidates(dirname(path), env, true))];
    await observeBatch(observed, candidates);
    // A boundary can disappear while concurrent loads wait to sample their
    // shared candidates, exposing ancestors that were not in the first set.
    const after = [...new Set(ownershipCandidates(dirname(path), env, true))];
    const moved = candidates.length !== after.length || candidates.some((candidate, i) => candidate !== after[i]);
    const session = await Session.for(dirname(path), env, undefined, observed);
    let installed: WatchInputs | undefined;
    let result: { code: string; entry: string } | { error: Error };
    try {
      const module = await moduleInputOf(path, sql, app, session, build, attempt > 0, observed, true, env);
      installed = module.installed;
      result = { code: await emit(path, session, module.input), entry: module.entry };
    } catch (error) {
      result = { error: error as Error };
    }
    const { changed, ...inputs } = watchInputs(session, dirname(path), installed, env);
    if (!moved && !changed && await currentBatch(observed)) {
      if (!accept(compilation, observed)) return { error: new Error(`${path}: project or package inputs changed during the build; try again.`), ...inputs };
      return { ...result, ...inputs };
    }
    inputs.workspace?.invalidate();
    if (attempt) {
      invalidateBuild(compilation);
      // The last attempt may have left a different project in charge. Watch that project's inputs
      // too, so fixing its configuration can recover the failed build.
      const current = watchInputs(await Session.for(dirname(path), env), dirname(path), undefined, env);
      const missing = new Set([...inputs.missing, ...current.missing]);
      const watched = new Set([...inputs.watched, ...current.watched]);
      for (const file of missing) watched.delete(file);
      return { error: new Error(`${path}: project config or package files changed repeatedly during the build; try again.`), ...inputs, watched: [...watched], missing: [...missing] };
    }
    // Do not reuse this build's driver-discovery snapshot after a selector changes.
    build = {};
  }
}

async function emit(path: string, session: Session, input: ModuleInput): Promise<string> {
  const emitted = await session.emit(input, true);
  // The libraries a codec builds values with are imported from the app's own install beside the
  // `.sql` file.
  for (const library of emitted.libraries as Library[]) {
    const missing = libraryProblem(library, dirname(path));
    if (missing) throw new Error(`${path}: ${missing}`);
  }
  return emitted.code;
}

function watchInputs(session: Session, from: string, installed?: WatchInputs, env: NodeJS.ProcessEnv = process.env): ModuleWatches & { changed: boolean } {
  const watched = new Set<string>();
  const missing = new Set<string>();
  const priorWatched = new Set(installed?.watched ?? []);
  const priorMissing = new Set(installed?.missing ?? []);
  let changed = false;
  for (const file of [...session.project.watched, ...ownershipCandidates(from, env)]) {
    const exists = existsSync(file);
    if ((exists && priorMissing.has(file)) || (!exists && priorWatched.has(file))) changed = true;
    (exists ? watched : missing).add(file);
  }
  // Driver discovery already checked each path, shared across queries in this build.
  for (const file of installed?.watched ?? []) if (!missing.has(file)) watched.add(file);
  for (const file of installed?.missing ?? []) {
    watched.delete(file);
    missing.add(file);
  }
  return {
    watched: [...watched], missing: [...missing], directories: installed?.directories ?? [], changed,
    listings: installed?.listings ?? new Map(), manifestDirs: installed?.manifestDirs ?? [],
    ...(installed?.root ? { workspace: workspaceWatch(installed.root, installed.listings) } : {}),
  };
}

// Vite dev and Turbopack have no build boundary. Share one validation among loads already
// waiting for drivers, retiring the token before any of them resumes.
let pending: Promise<object> | undefined;
function driverBatch(): Promise<object> {
  return pending ??= setImmediate().then(() => {
    pending = undefined;
    return {};
  });
}

/**
 * What the module of the statement `sql`, read from the file at `path`, is written from, for the app
 * at `app`, typed by the project's database, with the session that analyzed it and the
 * `reylo/.cache/` entry the analysis came from; or the error that fails the build, which starts
 * with `path`.
 */
export async function moduleInputOf(path: string, sql: string, app: string | null = null, session?: Session, build?: object, fresh = false, inputs?: BuildInputs, membership = false, env: NodeJS.ProcessEnv = process.env) {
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
  if (untyped) throw new Error(`${path}:${place(sql, untyped.start)}: ${untyped.message}`);
  let params: string[];
  if (session.project.dialect === "mysql") {
    // A MySQL session reads its strings by its sql_mode, which the analysis asked for: its
    // placeholders are the ones the server finds.
    params = analysis.params.map((p) => p.name);
  } else {
    try {
      params = (await session.lex(sql)).params;
    } catch (e) {
      throw new Error(`${path}: ${(e as Error).message}`);
    }
  }
  const dialect = session.project.dialect;
  const input: ModuleInput = { analysis, raw: sql, params, marks: undefined, source: sourceName(path, env), dialect, codecs: session.project.codecs, sqlcommenter: session.project.sqlcommenter, allowNestedArrays: session.project.allowNestedArrays };
  // The drivers the app declares, or the project file names, which the module passes, so that the
  // app bundles theirs alone.
  if (!build && app !== null) build = await driverBatch();
  const options = { dir: dirname(path), declared: session.project.drivers, build, fresh, inputs, membership };
  const installed = installedDrivers(dialect, app, options);
  if (installed) input.drivers = installed.drivers;
  return { input, session, entry: outcome.entry, installed };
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
  /** The drivers the module passes, as "reylo/module" exports them, in the order they are tried (src/installed-drivers.ts); undefined for a dialect whose module names none yet. */
  drivers?: readonly string[];
};

/** The compiled statement without the file's trailing blank lines: the module's `sql`. The comment naming the file is added where the statement is sent (src/execute.ts, `sentText`). */
export function compiledText(m: ModuleInput): string {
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
