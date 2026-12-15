// The content mapper, in reylo's build-time half (src/tooling.ts), which src/mapper.ts starts:
// the type check's view of a `.sql` file. The analysis itself (the
// database, the engine, the cache in `reylo/.cache/`, shared with the bundler plugins)
// is `src/analyze.ts`; this file renders it as types and places its diagnostics in the file.
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, realpathSync } from "node:fs";
import { basename, dirname, join, relative, resolve, sep } from "node:path";
import { serve } from "./rpc.ts";
import { anyEngine, DIAGNOSTIC, type Lexed } from "./engine.ts";
import { moduleTypes, queryErrorType, withinFile } from "./module-types.ts";
import { queryModule, queryModuleAt, UNTYPED } from "./query-module.ts";
import { decimalLibraryProblem, geojsonTypesProblem, libraryProblem, MANIFESTS, OWN_CONFIG, packageDir, packageLocator, projectRoot, PROJECT_FILE, PROJECT_FILES, resolveProject, type ResolvedProject } from "./project.ts";
import type { Codecs } from "./codecs.ts";
import { ignoreCache, Session, writeCache } from "./analyze.ts";
import { docComment, leadingComment, statementAfter, withoutMark } from "./doc-comment.ts";
import { reportDiagnostics, type MapperDiagnostic } from "./mapper-diagnostics.ts";
import { trimmedStatement } from "./loader.ts";
import { rowKeys, type Key } from "./intellisense.ts";
import { SelectorWatch } from "./selector-watch.ts";
import { isNetworkPath, localMapperSignal, mapperSignal, recordWritable } from "./mapper-signal.ts";

/** How long after a change the mapper first writes its signal: past TypeScript's 500 ms watch coalescing (`tsconfig.monitor`). */
const SIGNAL_AFTER = 1000;

type Project = {
  /** Where the project is and the file it reads (`placeOf`): two directories whose projects have the same key share one. */
  key: string;
  /** What its modules are a function of besides their text and the analysis (`settings`). */
  settings: unknown[];
  /** The files a change to which changes the project (`ResolvedProject.watched`). */
  watched: string[];
  strictParams: boolean;
  /** The project file's `js.codecs` (src/codecs.ts). */
  codecs: Codecs;
  allowNestedArrays: boolean;
  /** The project file as its messages name it: from the tsconfig's directory. */
  projectFile: string;
  resolved: ResolvedProject;
  session: Promise<Session>;
};

/**
 * A tsconfig TypeScript has opened. Each `.sql` file is typed with the project of its own directory,
 * as every build step resolves it (`Session.for`), which need not be the tsconfig's: a file another
 * package holds is typed with that package's settings and database. TypeScript asks which files to
 * watch only when it opens a tsconfig, so every imported directory is added to `record`, a file of the tsconfig's own project's cache that
 * TypeScript watches: the change makes TypeScript open the tsconfig again, now with that project's
 * files watched and its settings in the identity, as a compiler's dependency file names, for its next
 * build, the headers it found.
 */
type Opened = {
  /** The tsconfig's directory. */
  dir: string;
  /** The tsconfig's own project's cache, which holds `record`. */
  cache: string;
  /** The record of imported directories. */
  record: string;
  /** Each project opened, by its key. */
  projects: Map<string, Promise<Project>>;
  /** Sessions belong to this opening, not the mapper process or another tsconfig. */
  sessions: Map<string, Promise<Session>>;
  identities: Map<Promise<Session>, Promise<string>>;
  active: Set<Promise<unknown>>;
  ready: Promise<void>;
  closing?: Promise<void>;
  /** Each directory's project, once resolved. */
  dirs: Map<string, Promise<Project>>;
  resolutions: Map<string, Promise<Project>>;
  recordedDirs: Set<string>;
  packageDir: (from: string) => string;
  boundaries: Map<string, string | undefined>;
  monitor: SelectorWatch;
  signal: string;
  releaseSignal: () => void;
  signalTimer?: NodeJS.Timeout;
  pendingRecord?: NodeJS.Timeout;
  /** Whether `openProject` has answered, after which a project opened anew is recorded. */
  answered: boolean;
};
function closeSessions(tsconfig: Opened): Promise<void> {
  return tsconfig.closing ??= (async () => {
    await Promise.allSettled(tsconfig.active);
    await Promise.allSettled(tsconfig.dirs.values());
    tsconfig.monitor.close();
    if (tsconfig.signalTimer) clearTimeout(tsconfig.signalTimer);
    tsconfig.releaseSignal();
    if (tsconfig.pendingRecord) flushRecord(tsconfig);
    const closed = await Promise.allSettled([...tsconfig.sessions.values()].map(async (session) => (await session).close()));
    const failed = closed.find((result) => result.status === "rejected");
    if (failed?.status === "rejected") throw failed.reason;
  })();
}

/** The directories a record names that still exist, or undefined where there is none to read. */
function recorded(record: string): string[] | undefined {
  try {
    const dirs = JSON.parse(readFileSync(record, "utf8")) as unknown;
    return Array.isArray(dirs) ? dirs.filter((d): d is string => typeof d === "string" && existsSync(d)) : undefined;
  } catch {
    return undefined;
  }
}

/** A path as its links resolve, so that a project reached two ways is one; a path that is not there is as written. */
function real(path: string): string {
  try {
    return realpathSync(path);
  } catch {
    return path;
  }
}

/** The project of a `.sql` file's directory: resolved from its package's directory, and refusing a project file below the manifest from its own, as `Session.for` resolves it; opened once per key for the tsconfig. */
function projectOf(tsconfig: Opened, from: string): Promise<Project> {
  let project = tsconfig.dirs.get(from);
  if (project) return project;
  project = (async () => {
    const dir = tsconfig.packageDir(from);
    const candidates: string[] = [];
    let misplaced = "";
    for (let path = resolve(from); ; path = dirname(path)) {
      for (const name of [...MANIFESTS, ...PROJECT_FILES]) candidates.push(join(path, name));
      if (!process.env.REYLO_CONFIG && path !== dir && !misplaced) misplaced = PROJECT_FILES.map((name) => join(path, name)).find(existsSync) ?? "";
      if (path === dir || dirname(path) === path) break;
    }
    let boundary = tsconfig.boundaries.get(dir);
    if (!tsconfig.boundaries.has(dir)) {
      const root = projectRoot(dir);
      boundary = process.env.REYLO_CONFIG ? dir : MANIFESTS.some((name) => existsSync(join(root, name))) && OWN_CONFIG.some((name) => existsSync(join(root, name))) ? root : undefined;
      tsconfig.boundaries.set(dir, boundary);
    }
    // A manifest may also appear above the nearest package, beside an existing project marker.
    const home = process.platform === "win32" ? process.env.USERPROFILE : process.env.HOME;
    for (let path = dir; path !== boundary && basename(path) !== "node_modules" && (!home || (path !== resolve(home) && path !== real(home))); ) {
      path = dirname(path);
      if (basename(path) === "node_modules" || (home && (path === resolve(home) || path === real(home)))) break;
      for (const name of [...MANIFESTS, ...PROJECT_FILES]) candidates.push(join(path, name));
      if (path === boundary || dirname(path) === path) break;
    }
    tsconfig.monitor.add(candidates);
    const currentDir = packageDir(from);
    let currentMisplaced = "";
    if (!process.env.REYLO_CONFIG) {
      for (let path = resolve(from); path !== currentDir && dirname(path) !== path; path = dirname(path)) {
        currentMisplaced = PROJECT_FILES.map((name) => join(path, name)).find(existsSync) ?? "";
        if (currentMisplaced) break;
      }
    }
    if (dir !== currentDir || misplaced !== currentMisplaced) {
      tsconfig.packageDir = packageLocator();
      tsconfig.boundaries.clear();
      tsconfig.dirs.delete(from);
      return projectOf(tsconfig, from);
    }
    const resolution = JSON.stringify([dir, misplaced]);
    const existing = tsconfig.resolutions.get(resolution);
    if (existing) return existing;
    const opening = (async () => {
      const engine = await anyEngine();
      let resolved = resolveProject(engine, dir, process.env, { from });
      tsconfig.monitor.add(resolved.watched);
      // Configured env paths are known only after reading the project file. Read again after their
      // watches are installed so a change during the first read cannot be missed.
      resolved = resolveProject(engine, dir, process.env, { from });
      tsconfig.monitor.add(resolved.watched);
      const key = JSON.stringify(placeOf(resolved));
      let shared = tsconfig.projects.get(key);
      if (!shared) {
        const sessionKey = resolved.file && resolved.dialect !== "sqlite" && !resolved.error
          ? JSON.stringify([real(resolved.file), real(resolved.root), resolved.cache, resolved.dialect, resolved.url, resolved.strictParams, resolved.allowNestedArrays, resolved.sqlcommenter, resolved.codecs, resolved.drivers])
          : key;
        let session = tsconfig.sessions.get(sessionKey);
        const reused = session !== undefined;
        if (!session) tsconfig.sessions.set(sessionKey, (session = Session.openResolved(resolved, from, process.env, Infinity, dir)));
        const currentSession = session;
        tsconfig.projects.set(key, (shared = (async () => {
          if (reused && tsconfig.answered) await currentSession.then((s) => s.retryOffline());
          return { key, settings: settings(resolved), watched: resolved.watched, strictParams: resolved.strictParams, allowNestedArrays: resolved.allowNestedArrays, codecs: resolved.codecs, projectFile: relative(tsconfig.dir, resolved.file ?? join(resolved.root, PROJECT_FILE)).split(sep).join("/"), resolved, session: currentSession };
        })()));
      }
      return shared;
    })();
    tsconfig.resolutions.set(resolution, opening);
    return opening;
  })();
  tsconfig.dirs.set(from, project);
  if (tsconfig.answered && !tsconfig.recordedDirs.has(from)) {
    tsconfig.recordedDirs.add(from);
    if (tsconfig.pendingRecord) clearTimeout(tsconfig.pendingRecord);
    tsconfig.pendingRecord = setTimeout(() => flushRecord(tsconfig), 50);
  }
  return project;
}

function flushRecord(tsconfig: Opened): void {
  if (tsconfig.pendingRecord) clearTimeout(tsconfig.pendingRecord);
  delete tsconfig.pendingRecord;
  for (const dir of recorded(tsconfig.record) ?? []) tsconfig.recordedDirs.add(dir);
  writeCache(tsconfig.cache, tsconfig.record, JSON.stringify([...tsconfig.recordedDirs].sort()) + "\n");
}

/**
 * Which project a directory's is: its root, its package (whose app drivers it checks, and whose own
 * configuration would make it a project of its own, so that each package's files are watched), the file
 * it reads, and why that file is not read (a project file below its manifest among them). Within one opening of a tsconfig nothing else tells two apart, since
 * a change to any file they read is watched and opens it again; a `direct_url` command that fails and later
 * succeeds is the session's to read again (`Session`), and never makes a second project.
 */
function placeOf(resolved: ResolvedProject): unknown[] {
  return [real(resolved.root), real(resolved.package), resolved.file ? real(resolved.file) : null, resolved.unread ?? null];
}

/** What a project's modules are a function of besides their text and the analysis: its settings. */
function settings(resolved: ResolvedProject): unknown[] {
  return [resolved.root, resolved.file ?? null, resolved.dialect, resolved.strictParams, resolved.allowNestedArrays, resolved.codecs, resolved.cache, resolved.url ?? null, resolved.error ?? null];
}

/** A diagnostic of the file, its range kept inside the file's `size` bytes (`withinFile`). */
function diag(size: number, messageText: string, start: number, length: number, code: number): MapperDiagnostic {
  return { messageText, ...withinFile(start, length, size), code };
}

/**
 * The span map TypeScript reads as `mappings`: `[virtualStart, virtualLength, originalStart,
 * originalLength, kind, features]`, in UTF-8 bytes, the encoding `initialize` chose. One atom takes the
 * whole module to the statement, so go-to-definition on anything the module declares (the query, a
 * column, a parameter) opens the `.sql` file at its statement: TypeScript maps a definition only when
 * its whole range lies in one segment. Go-to-definition on the import's path opens the file at its
 * top, which TypeScript places itself, without the map. No hover, references or rename, which would
 * land on the whole statement or write the TypeScript into it: those go through the row's keys alone,
 * which src/intellisense.ts maps onto their names.
 */
function mapToStatement(text: string, sql: string): number[][] {
  const bytes = Buffer.from(sql, "utf8");
  let start = 0;
  let end = bytes.length;
  while (start < end && /\s/.test(String.fromCharCode(bytes[start]!))) start++;
  while (end > start && /\s/.test(String.fromCharCode(bytes[end - 1]!))) end--;
  const ATOM = 1;
  const DEFINITION = 8, TYPE_DEFINITION = 16, IMPLEMENTATION = 32;
  return [[0, Buffer.byteLength(text), start, end - start, ATOM, DEFINITION | TYPE_DEFINITION | IMPLEMENTATION]];
}

/**
 * The module's map with the row's keys' (src/intellisense.ts) in it: the atom that takes the module
 * to its statement is cut around each key, since TypeScript takes no overlapping segments, and every
 * segment is in order of where it starts in the module.
 * An atom takes a position in the statement to one of its ends, and TypeScript reads a position at
 * either end of a name as the name; so each piece of the atom stops a byte short of a cut, at the
 * space before a key, and resumes where its field ends, at the space after it, and no position in
 * the statement reads as a column it is not.
 */
function around(atoms: number[][], inside: number[][]): number[][] {
  const out: number[][] = [];
  const cuts = inside.filter((m) => atoms.some((a) => m[0]! >= a[0]! && m[0]! < a[0]! + a[1]!)).sort((a, b) => a[0]! - b[0]!);
  for (const atom of atoms) {
    let from = atom[0]!;
    const piece = (to: number) => {
      if (to > from) out.push([from, to - from, ...atom.slice(2)]);
    };
    const end = atom[0]! + atom[1]!;
    for (const cut of cuts.filter((c) => c[0]! >= from && c[0]! < end)) {
      piece(cut[0]! - 1);
      out.push(cut);
      from = cut[0]! + cut[1]!;
    }
    piece(end);
  }
  out.push(...inside.filter((m) => !cuts.includes(m)));
  return out.sort((a, b) => a[0]! - b[0]!);
}

export type MapperHandlers = Record<string, (params: unknown) => unknown | Promise<unknown>>;

/** Answers TypeScript's content mapper protocol over this process's stdin and stdout. */
export function serveMapper(): void {
  serve(mapperHandlers());
}

/** The content mapper's methods, for an entry point that serves them (src/mapper.ts). */
export function mapperHandlers(): MapperHandlers {
  const opened = new Map<string, Opened>();
  const operations = new Map<string, Promise<unknown>>();
  const handlers: MapperHandlers = {
    initialize(params) {
      // Builds from 2026-09-18 on send `protocolVersion: 1` and refuse a mapper that does not
      // answer with the version it speaks; the npm nightly of the same day does not send it yet.
      const { protocolVersion } = (params ?? {}) as { protocolVersion?: number };
      return { protocolVersion: protocolVersion ?? 1, positionEncoding: "utf-8", diagnosticSource: "reylo" };
    },
    async openProject(params) {
      const p = params as { projectHandle: string; options?: Record<string, unknown>; configFileName: string };
      const dir = dirname(p.configFileName);
      // Every setting lives in the project file, which other hosts read too.
      const own = resolveProject(await anyEngine(), packageDir(dir), process.env, { from: dir });
      const projectFile = relative(dir, own.file ?? join(own.root, PROJECT_FILE)).split(sep).join("/");
      const optionDiagnostics = Object.keys(p.options ?? {}).map((key) => ({ path: [key], messageText: `reylo reads its settings from ${projectFile}, not from the content mapper's options; move "${key}" there.`, code: DIAGNOSTIC.mapperOption }));
      const record = join(own.cache, "type-check", `${createHash("sha1").update(p.configFileName).digest("hex").slice(0, 16)}.json`);
      // The record as it stood: where there was none (a cache cleared, never written, or not writable),
      // this opening cannot know which projects its files belong to, so its identity matches no other.
      const before = recorded(record);
      let lease: ReturnType<typeof mapperSignal> | undefined;
      try { lease = mapperSignal(record, p.projectHandle); } catch {}
      let canRecord = lease !== undefined && recordWritable(record);
      if (canRecord) try { ignoreCache(own.cache); } catch { canRecord = false; }
      if (!canRecord) { lease?.close(); lease = undefined; }
      // The signal by the name TypeScript watches it by (`watchedPath`), held to what TypeScript's
      // watcher refuses: a network path, a directory too near the root, and what it ignores.
      const canonicalSignal = lease && lease.path.split(sep).join("/");
      if (canonicalSignal && (isNetworkPath(canonicalSignal) || dirname(canonicalSignal).split("/").filter(Boolean).length < 5 || canonicalSignal.includes("/node_modules/.") || canonicalSignal.includes("/.git/") || canonicalSignal.includes("/.#"))) {
        lease?.close();
        lease = undefined;
      }
      const cacheSignal = lease !== undefined;
      if (!lease) {
        lease = localMapperSignal(record, p.projectHandle);
      }
      const chosen = lease;
      const signal = chosen.path;
      let ready!: () => void;
      const tsconfig: Opened = { dir, cache: own.cache, record, signal, releaseSignal: chosen.close, projects: new Map(), sessions: new Map(), identities: new Map(), active: new Set(), ready: new Promise<void>((resolve) => { ready = resolve; }), dirs: new Map(), resolutions: new Map(), recordedDirs: new Set(before ?? []), packageDir: packageLocator(), boundaries: new Map(), monitor: undefined!, answered: false };
      const notify = () => {
        if (cacheSignal) try { mkdirSync(own.cache, { recursive: true }); ignoreCache(own.cache); } catch { return; }
        chosen.notify();
      };
      // The signal is written only past TypeScript's 500 ms watch coalescing (its fswatch debounce, on
      // every platform), so that one change reaches TypeScript once. A file it watches itself opens the
      // tsconfig again within that window, which closes this opening and cancels the signal; and its
      // event for a file it does not watch is judged before the signal's reopen, never after one that
      // has made the file watched, which would read the same change as a second. Until the tsconfig is
      // opened again the signal is written again at growing intervals, in case TypeScript missed a
      // write, and each change brings the next write back to within that first second.
      let due = 0;
      let interval = SIGNAL_AFTER;
      const write = (delay: number) => {
        if (tsconfig.signalTimer) clearTimeout(tsconfig.signalTimer);
        due = Date.now() + delay;
        tsconfig.signalTimer = setTimeout(() => {
          notify();
          write(interval);
          interval = Math.min(interval * 2, 30_000);
        }, delay);
        tsconfig.signalTimer.unref();
      };
      tsconfig.monitor = new SelectorWatch(() => {
        if (tsconfig.signalTimer && due <= Date.now() + SIGNAL_AFTER) return;
        interval = SIGNAL_AFTER;
        write(SIGNAL_AFTER);
      });
      opened.set(p.projectHandle, tsconfig);
      try {
      if (!before) writeCache(own.cache, record, "[]\n");
      const projects = await Promise.all([dir, ...(before ?? [])].map((from) => projectOf(tsconfig, from)));
      tsconfig.answered = true;
      // What every file's module is a function of besides its own text: each project's settings, and
      // what `Session.identity` names (reylo's version, the engine, the database's schema, the app's
      // SQLite drivers). An incremental `tsc` keeps a file's type errors, and those of the files that
      // import it, while its text and this identity stay the same, so a migration that changes a
      // column's type is checked again.
      const uniqueProjects = [...new Set(projects)];
      const identities = await Promise.all(uniqueProjects.map(async (project) => {
        let identity = tsconfig.identities.get(project.session);
        if (!identity) tsconfig.identities.set(project.session, (identity = project.session.then((s) => s.identity()).catch((e: unknown) => `unopened ${(e as Error).message}`)));
        return JSON.stringify([project.key, project.settings, await identity]);
      }));
      const associations = before?.map((from, i) => [from, projects[i + 1]!.key]);
      const configIdentity = createHash("sha1").update(JSON.stringify([p.options ?? null, before && canRecord ? [identities.sort(), associations] : `unrecorded ${process.pid} ${Date.now()} ${Math.random()}`])).digest("hex");
      const root = real(dir);
      const watched = [...new Set(uniqueProjects.flatMap((project) => project.watched))].filter((file) => !relative(root, real(file)).startsWith(".."));
      return { configIdentity, watchedFiles: [...new Set([record, signal, ...watched])], optionDiagnostics };
      } catch (error) {
        if (opened.get(p.projectHandle) === tsconfig) opened.delete(p.projectHandle);
        ready();
        await closeSessions(tsconfig).catch(() => {});
        throw error;
      } finally {
        ready();
      }
    },
    async transform(params) {
      const p = params as { fileName: string; content: string; projectHandle: string };
      const sql = p.content;
      const size = Buffer.byteLength(sql);
      const diagnostics: MapperDiagnostic[] = [];
      // A project file (`.reylo.yaml` or `.reylo.yml`, or a `<name>.reylo.yaml` that `include` takes
      // in) is no query, and its module declares nothing.
      if (PROJECT_FILES.some((name) => p.fileName.endsWith(name))) return { extension: ".ts" as const, text: "export {};\n", mappings: [] };
      const tsconfig = opened.get(p.projectHandle);
      const project = tsconfig && (await projectOf(tsconfig, dirname(p.fileName)));
      if (!project) {
        // A transform for a project this process never opened: answer, never throw, so the file
        // keeps its default export instead of becoming an empty module.
        diagnostics.push(diag(size, `The content mapper has no project for this file; restart the TypeScript server.`, 0, 1, DIAGNOSTIC.noProject));
        const leading = leadingComment(withoutMark(sql));
        const doc = docComment(leading.prose, statementAfter(withoutMark(sql), leading));
        const text = queryModule({ fileName: p.fileName, ...UNTYPED, dialect: "postgres", queryError: `import("reylo").QueryError`, queryErrorOfQuery: `import("reylo").QueryError<"postgres">`, doc });
        return { extension: ".ts" as const, ...reportDiagnostics(diagnostics), text, mappings: mapToStatement(text, sql) };
      }
      // The analysis first, and the dialect from the session after it: a session whose `direct_url`
      // command has just succeeded takes the project the command's URL resolves to (src/analyze.ts).
      const session = await project.session;
      const outcome = await session.analyze(sql, { project: project.resolved });
      const { dialect } = session.project;
      // The engine's lexer names the parameters. A statement it cannot read (a placeholder form the
      // dialect would misread, named and positional mixed) comes back from the analysis as an error
      // at its place, and its query is untyped (`UNTYPED`).
      let lexed: Lexed | undefined;
      try {
        lexed = await session.lex(sql);
      } catch {}
      // `compiled` is the engine's rewritten text, the query's `sql`, which an analysis that failed
      // has not given: then `sql` is any string. The comment at the top of the file and the statement
      // go into the query's doc comment, so a hover over the import shows the prose and the
      // statement as written. The module's `sql` and `raw` exports are declared as their own texts,
      // which a hover over either shows once, with no doc comment to repeat it; the query's `raw`
      // is its text too, and its `sql` a string with the statement in its doc comment.
      const leading = leadingComment(withoutMark(sql), dialect);
      const emit = (compiled: string | undefined, paramsType: string, rowType: string, cardinality: string | undefined, names: string[], queryError = queryErrorType(dialect, undefined), columns?: string, ordered = false, keys: Key[] = []) => {
        const written = statementAfter(withoutMark(sql), leading);
        const notes = outcome.ok ? [...(outcome.analysis.notes ?? []), ...(outcome.unverified ? [`reylo: ${outcome.unverified}`] : [])].join("\n\n") : undefined;
        const { text, rows } = queryModuleAt({ fileName: p.fileName, params: paramsType, row: rowType, cardinality, dialect, queryError, doc: docComment(leading.prose, written, notes), texts: { sql: compiled, raw: sql, names, sqlDoc: docComment("", compiled?.trim(), "", "  ") }, columns, ordered });
        // The row's keys in both its types, the exported `Row` and the query's, which `.run()` gives
        // (src/intellisense.ts).
        const keyed = rowKeys(text, rows, keys, outcome.ok ? outcome.analysis.places : undefined, size);
        return { extension: ".ts" as const, ...reportDiagnostics(diagnostics), text, mappings: around(mapToStatement(text, sql), keyed) };
      };

      if (!outcome.ok) {
        diagnostics.push(diag(size, outcome.message, 0, 1, outcome.code));
        return emit(undefined, UNTYPED.params, UNTYPED.row, UNTYPED.cardinality, lexed?.params ?? []);
      }
      const { analysis } = outcome;
      // The types, the diagnostics the analysis gives and the untyped parameters' are one function
      // the docs site's playground shares (src/module-types.ts).
      const types = moduleTypes(sql, analysis, dialect, lexed, project.strictParams, project.projectFile, project.codecs, project.allowNestedArrays && dialect === "postgres");
      diagnostics.push(...types.diagnostics.map((d) => diag(size, d.message, d.start, d.length, d.code)));
      // A decimal library the declared types name is the app's install beside the file, which the
      // project file can name before the app installs it.
      const library = project.codecs.decimal;
      if (library !== undefined && library !== "string" && library !== "number" && [types.params, types.row, types.columns ?? ""].some((t) => t.includes(`import("${library}")`))) {
        const missing = decimalLibraryProblem(project.codecs, dirname(p.fileName));
        if (missing) diagnostics.push(diag(size, missing, 0, 1, DIAGNOSTIC.project));
      }
      // So is ip-address, a network address's.
      if (project.codecs.inet === "ip-address" && [types.params, types.row, types.columns ?? ""].some((t) => t.includes(`import("ip-address")`))) {
        const missing = libraryProblem("ip-address", dirname(p.fileName));
        if (missing) diagnostics.push(diag(size, missing, 0, 1, DIAGNOSTIC.project));
      }
      // So is the GeoJSON a geometry's type names, which @types/geojson holds.
      if (project.codecs.geometry !== undefined && [types.params, types.row, types.columns ?? ""].some((t) => t.includes(`import("geojson")`))) {
        const missing = geojsonTypesProblem(dirname(p.fileName));
        if (missing) diagnostics.push(diag(size, missing, 0, 1, DIAGNOSTIC.project));
      }
      // The compiled statement, without the comment naming its file, which the run time adds where
      // it sends the statement (src/sqlcommenter.ts).
      return emit(trimmedStatement(analysis.rewritten.sql), types.params, types.row, types.cardinality, types.names, types.queryError, types.columns, analysis.ordered === true, types.keys);
    },
    async closeProject(params) {
      const handle = (params as { projectHandle: string }).projectHandle;
      const tsconfig = opened.get(handle);
      opened.delete(handle);
      if (!tsconfig) return {};
      await tsconfig.ready;
      await closeSessions(tsconfig);
      return {};
    },
  };
  const open = handlers.openProject!;
  const close = handlers.closeProject!;
  const ordered = (params: unknown, run: () => unknown | Promise<unknown>) => {
    const handle = (params as { projectHandle: string }).projectHandle;
    const previous = operations.get(handle);
    const result = (async () => {
      if (previous) await previous.catch(() => {});
      return run();
    })();
    operations.set(handle, result);
    return result.finally(() => { if (operations.get(handle) === result) operations.delete(handle); });
  };
  handlers.openProject = (params) => ordered(params, async () => {
    if (opened.has((params as { projectHandle: string }).projectHandle)) await close(params);
    return open(params);
  });
  handlers.closeProject = (params) => ordered(params, () => close(params));
  const transform = handlers.transform!;
  handlers.transform = (params) => {
    const tsconfig = opened.get((params as { projectHandle: string }).projectHandle);
    const result = Promise.resolve(transform(params));
    if (!tsconfig) return result;
    tsconfig.active.add(result);
    return result.finally(() => tsconfig.active.delete(result));
  };
  return handlers;
}
