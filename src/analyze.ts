// One analysis path for every consumer of a `.sql` file — the type check, the bundler plugins and
// the runtime hook — and one cache they share: `reylo/.cache/` in the project
// file, one entry per statement and server. The cache is only for speed. An entry records the
// current and previous schemas; while the database answers, an unseen schema is analyzed live,
// and while it does not, no URL names it, or `REYLO_OFFLINE` is on, the entries are used as they are,
// so a build that cannot reach the database runs on what an earlier type check or build wrote.
import { existsSync, mkdirSync, readdirSync, readFileSync, renameSync, rmdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import { createHash } from "node:crypto";
import { dirname, join, relative } from "node:path";
import { anyEngine, DIAGNOSTIC, engine, reason, MissingEngine, REYLO_VERSION, Unreachable, type Analysis, type EmittedModule, type Engine, type Lexed, type Schema } from "./engine.ts";
import { packageDir, resolveProject, sqliteName, sqlitePath, sqliteTarget, type Dialect, type ResolvedProject } from "./project.ts";
import type { BuildInputs } from "./build-inputs.ts";
import { NotMysql, refusedLogin } from "./connection.ts";
import { keptError } from "./server-errors.ts";
import { NotPrepared, openProjectDrivers, placeRefusal, projectDriverVersions, type SqliteDriver } from "./sqlite-drivers.ts";

/** What `reylo/.cache/` holds for one statement. */
export type Entry = {
  version: 1;
  dialect: ResolvedProject["dialect"];
  schema: string;
  analysis: Analysis;
  /** When it was written, in milliseconds since 1970: a copy of `reylo/.cache/` keeps it where it may not keep the file's time. */
  at: number;
  /** A promotion is a new write, not a new analysis. */
  analyzedAt?: number;
};

// Only the top level answers offline. The previous analysis is never itself a history.
type RecordOnDisk = Entry & { previous?: Entry };

export type Outcome =
  | {
      ok: true;
      analysis: Analysis;
      source: "cache" | "database";
      entry: string;
      /**
       * Where the analysis is `reylo/.cache/`'s and nothing held it to the database's schema, why, and
       * when it was made: `cannot connect to the database at localhost:5432/app (DATABASE_URL in
       * .env): connection refused; building from reylo/.cache/, analyzed 2026-11-07`. The types are then
       * as old as the entry, so a build step prints the line and a hover shows it.
       */
      unverified?: string;
    }
  | { ok: false; message: string; code: number };

/**
 * A connection the engine holds (src/engine.ts): `analyze` runs a statement's whole analysis over
 * it, `query` runs a catalog query of the caller's, `schema` reads the schema's fingerprint by the
 * engine's own query, as every host reads it, and `forget` drops the answers the engine keeps once
 * the schema changes. On SQLite, `drivers` are the app's own, which each statement is prepared on
 * too (src/sqlite-drivers.ts).
 */
type Io = { analyze(sql: string, label?: string): Promise<{ analysis: Analysis; kept: boolean; after?: string; again?: boolean }>; query(sql: string, params: unknown[]): Promise<unknown[][]>; schema(): Promise<Schema>; forget(): Promise<void>; close(): Promise<void>; drivers?: () => Promise<SqliteDriver[]> };
type SchemaRead = { value: string | null; error?: string; fatal?: boolean; notMysql?: NotMysql };

const ENTRY_VERSION = 1;
// How long a schema fingerprint is trusted, as long as a statement answer: a migration shows up
// in a running dev server or editor within seconds. Once the database is found unreachable, the
// session stays offline for a minute instead of paying the connect timeout per file.
const SCHEMA_TTL = 5_000;
/** How many times a statement is analyzed while the schema moves under its analysis, before the last analysis is given and written nowhere. */
const ANALYSES = 3;
/** How many databases' entries a statement keeps. */
const ENTRIES_KEPT = 4;
const OFFLINE_TTL = 60_000;
// A build step's session closes its connection a moment after its last file, so that a build
// process ends when its work does: the plugins whose bundler says when a build ends close it then
// (`releaseConnections`), and a loader (webpack, Rspack, Turbopack) has no such signal. The type
// check's session keeps its connection.
const BUILD_IDLE = 250;
/**
 * The URL parameters that choose the server or the database a session reads, beside the URL's
 * host and path, as each dialect's engine reads them (engine/native/src/): libpq's, among them
 * `user`, which names the role as the URL's user part does, and `options`, which may set the
 * search path a name is read through; mysql2's socket; and ClickHouse's database, the header that
 * names it, and the path in front of its interface. They name a session's entries with its server
 * (`#server`), as `server` in rust/reylo-build/src/analysis.rs names them.
 */
const CHOOSING: Record<Dialect, readonly string[]> = {
  postgres: ["dbname", "host", "hostaddr", "options", "port", "user"],
  mysql: ["socket", "socketPath"],
  clickhouse: ["ch_database", "clickhouse_setting_database", "http_header_x-clickhouse-database", "pathname"],
  // A SQL Server connection is named by the engine's reader of it (`#server`).
  sqlserver: [],
  sqlite: [],
};

const sessions = new Map<string, Session>();

/**
 * The project a directory belongs to, its file read by the engine's core, and the engine of its own
 * database (or of the one `url` names in its place), or why that cannot be run.
 */
async function openProject(dir: string, env: Record<string, string | undefined>, url?: string, from = dir, inputs?: BuildInputs): Promise<{ project: ResolvedProject; engine: Engine | MissingEngine }> {
  const project = resolveProject(await anyEngine(), dir, env, { from, ...(inputs && { inputs }), ...(url === undefined ? {} : { url: { value: url, source: "--url" } }) });
  const own = await engine(project.dialect).catch((e: unknown) => (e instanceof MissingEngine ? e : new MissingEngine((e as Error).message)));
  return { project, engine: own };
}

export class Session {
  /** The project as resolved when the session opened, or again once a failed `direct_url` command succeeds (`#reread`). */
  project!: ResolvedProject;
  /** The project's directory. */
  readonly root: string;
  /** The engine of the project's database, or why there is none, which an analysis reports. */
  #engine!: Engine | MissingEngine;
  #engineFingerprint!: string;
  #emitter!: string;
  readonly #idle: number;
  /** Where the project was resolved from, the directory of the file it was resolved for, and with what environment, for `#reread`. */
  readonly #dir: string;
  readonly #from: string;
  readonly #env: Record<string, string | undefined>;
  /** The URL the caller named in place of the project's, if any. */
  readonly #given: string | undefined;
  #io: Promise<Io> | undefined;
  /** The URL the connection opens: the project's, until a command in `direct_url` gives a fresh one. */
  #url: string | undefined;
  /** Whether a refused login had `direct_url`'s command run again, whose output the project resolves with from then on. */
  urlAsked = false;
  #busy = 0;
  #live: Promise<void> | undefined;
  #timer: ReturnType<typeof setTimeout> | undefined;
  /** Query files grouped by statement. Writers update their own listing under the directory lock. */
  #listing: { modified: bigint; byStatement: Map<string, Set<string>> } | undefined;
  /** Concurrent imports can share a live check, never a completed one, before promoting history. */
  #verifying: Promise<SchemaRead> | undefined;
  /** The schema's fingerprint read last, with its stamp where the database keeps one (`Schema`), and when. */
  #schema: (SchemaRead & { stamp?: number | null; at: number }) | undefined;
  #schemaPending: Promise<SchemaRead> | undefined;
  /** The fingerprint and stamp read last, or the unverified value that stood in for them, which a spell offline leaves in place: the engine's answers are of that schema. */
  #known: string | undefined;

  private constructor(engine: Engine | MissingEngine, project: ResolvedProject, idle: number, dir: string, env: Record<string, string | undefined>, given?: string, from = dir) {
    this.root = project.root;
    this.#idle = idle;
    this.#dir = dir;
    this.#from = from;
    this.#env = env;
    this.#given = given;
    this.#adopt(engine, project);
  }

  #adopt(engine: Engine | MissingEngine, project: ResolvedProject): void {
    this.#engine = engine;
    this.project = project;
    this.#url = project.url;
    this.#engineFingerprint = engine instanceof MissingEngine ? "unknown" : engine.cache;
    this.#emitter = engine instanceof MissingEngine ? "unknown" : engine.program;
  }

  /**
   * Reads the project again while a `direct_url` command's failure is its error, as when a
   * password manager was locked: the command runs again once its failure has stood a minute
   * (src/project.ts), so that a session kept open, as the type check's is, recovers without a
   * restart.
   */
  async #reread(): Promise<void> {
    if (!this.project.error || !this.project.refreshUrl) return;
    const { project, engine } = await openProject(this.#dir, this.#env, this.#given, this.#from);
    if (project.error) return;
    this.#adopt(engine, project);
    this.#schema = undefined;
  }

  /**
   * The build steps' session for the project a file or directory belongs to: one per project (and
   * connection) and process. `url` names a database to read in place of the project's.
   */
  static async for(from: string, env: Record<string, string | undefined> = process.env, url?: string, inputs?: BuildInputs): Promise<Session> {
    // Its messages name files from the package's directory, whichever directory of it asks.
    const dir = packageDir(from, env);
    const { project, engine } = await openProject(dir, env, url, from, inputs);
    // The whole project as resolved is the key, every setting a build step reads from it (`js.codecs`,
    // `sqlcommenter`, `dir`, which places the cache, and the rest) included, so a change to any of them in
    // the project file or an env file reaches a running watch process. Its `refreshUrl`, a function, is
    // no part of the key.
    const key = JSON.stringify([project, engine instanceof MissingEngine ? engine.message : null]);
    let session = sessions.get(key);
    // Each compilation has one environment snapshot (buildEnvironment). A new strict build must
    // open the database even if the previous build has not released its connection yet.
    if (!session || (project.requireLive && session.#env !== env)) {
      const previous = session;
      sessions.set(key, (session = new Session(engine, project, BUILD_IDLE, dir, env, url, from)));
      if (previous && !previous.#busy) await previous.release();
    }
    return session;
  }

  /**
   * A session of its own, for a caller that must not share one (the type check, a test); it keeps its
   * connection until closed. The project is the one `from` belongs to, and its messages name files from
   * `dir`, as `for` names them from the file's package.
   */
  static async open(from: string, env: Record<string, string | undefined> = process.env, idle = Infinity, dir = from): Promise<Session> {
    const { project, engine } = await openProject(dir, env, undefined, from);
    return new Session(engine, project, idle, dir, env, undefined, from);
  }

  /** Opens the project snapshot a caller already resolved, without resolving it a second time. */
  static async openResolved(project: ResolvedProject, from: string, env: Record<string, string | undefined> = process.env, idle = Infinity, dir = from): Promise<Session> {
    const own = await engine(project.dialect).catch((e: unknown) => (e instanceof MissingEngine ? e : new MissingEngine((e as Error).message)));
    return new Session(own, project, idle, dir, env, undefined, from);
  }

  /** Every build-step session this process opened, for a caller that ends them (a test). */
  static opened(): Session[] {
    return [...sessions.values()];
  }

  async lex(sql: string): Promise<Lexed> {
    if (this.#engine instanceof MissingEngine) throw this.#engine;
    return this.#engine.lexAsync(sql, this.project.dialect);
  }

  async emit(input: object, computeMarks = false): Promise<EmittedModule> {
    if (this.#engine instanceof MissingEngine) throw this.#engine;
    return this.#engine.emit(input, computeMarks);
  }

  /**
   * The module `reylo/.cache/modules/` keeps of the file `input` names, where the same `reylo` wrote it
   * from the same `input`, and what keeps another in its place. The input is all a module is written
   * from, so a new analysis, statement or setting is another input, and nothing else outdates one.
   */
  keptModule(input: { source: string }): { module?: EmittedModule; keep(module: EmittedModule): void } {
    const file = join(this.project.cache, "modules", `${sha256(input.source).slice(0, 32)}.json`);
    const from = JSON.stringify([this.#emitter, input]);
    // One checksum of the input and the module, so that a damaged file is no more a match than another input's.
    const sum = ({ code, libraries }: EmittedModule) => sha256(JSON.stringify([from, code, libraries]));
    const keep = (module: EmittedModule) => void writeCache(this.project.cache, file, JSON.stringify({ sum: sum(module), code: module.code, libraries: module.libraries }) + "\n");
    try {
      const kept = JSON.parse(readFileSync(file, "utf8")) as EmittedModule & { sum: string };
      if (kept.sum === sum(kept)) return { module: kept, keep };
    } catch {}
    return { keep };
  }

  /**
   * Where this session's entry for a statement lives, whether or not it exists yet: named by the
   * statement, then by the server. Two databases keep an entry each, and one whose schema matches
   * reads the other's (`#sameSchema`), so a fresh database built by the same migrations analyzes
   * nothing again. A session that cannot reach its database reads its own entry all the same, and
   * one with no URL the newest of any server's (`#offlineEntry`), each saying so (`#unverified`).
   */
  entryFile(sql: string): string {
    return join(this.project.cache, "queries", `${this.#statementKey(sql)}-${sha256(this.#server()).slice(0, 16)}.json`);
  }

  #statementKey(sql: string): string {
    return sha256(JSON.stringify([ENTRY_VERSION, this.#engineFingerprint, this.project.dialect, sql])).slice(0, 32);
  }

  /**
   * The statement's entry for a session that cannot reach its database, or has no URL: its own
   * server's, else the best of any other's where `others` allows (`byRank`). A URL that names a
   * server and fails reads that server's entry alone, since another's says nothing of the database
   * the URL asks for, and a mistyped host would otherwise build from whichever database was
   * analyzed last. A database that is a file has no server to mistake: its project built elsewhere,
   * as in a container, names the same file at another path; but a file the caller named (`--url`)
   * is the one it asked for, so a typo in it reads no other database's entry.
   */
  #offlineEntry(sql: string, others = !this.project.url || (this.project.dialect === "sqlite" && this.#given === undefined)): { file: string; entry: Entry } | undefined {
    const own = this.entryFile(sql);
    const entry = readEntry(own);
    if (entry) return { file: own, entry };
    if (!others) return undefined;
    let best: { file: string; entry: Entry } | undefined;
    for (const file of this.#entries(this.#statementKey(sql))) {
      const other = readEntry(file);
      if (other && (!best || byRank(other, best.entry) > 0)) best = { file, entry: other };
    }
    return best;
  }

  /** The file names `reylo/.cache/queries` holds of a statement, by its key. */
  #entries(key: string): Set<string> {
    const dir = join(this.project.cache, "queries");
    try {
      const modified = statSync(dir, { bigint: true }).mtimeNs;
      if (this.#listing?.modified !== modified) {
        const byStatement = new Map<string, Set<string>>();
        for (const name of readdirSync(dir)) {
          if (!name.endsWith(".json")) continue;
          const key = name.slice(0, name.indexOf("-"));
          let files = byStatement.get(key);
          if (!files) byStatement.set(key, (files = new Set()));
          files.add(join(dir, name));
        }
        this.#listing = { modified, byStatement };
      }
      let files = this.#listing.byStatement.get(key);
      if (!files) this.#listing.byStatement.set(key, (files = new Set()));
      return files;
    } catch {
      this.#listing = undefined;
      return new Set();
    }
  }

  /** Only a live fingerprint can select a previous analysis, here or at another URL. */
  #sameSchema(sql: string, schema: string, own: string, current?: RecordOnDisk): Entry | undefined {
    if (schema.startsWith("unverified ")) return undefined;
    let best = current?.previous?.schema === schema ? current.previous : undefined;
    for (const file of this.#entries(this.#statementKey(sql))) {
      if (file === own) continue;
      const entry = readEntry(file);
      if (entry?.dialect !== this.project.dialect) continue;
      const hit = entry.schema === schema ? entry : entry.previous?.schema === schema ? entry.previous : undefined;
      if (hit && (!best || (hit.analyzedAt ?? hit.at) > (best.analyzedAt ?? best.at))) best = hit;
    }
    return best;
  }

  /** A per-build database has a new URL each time. Keep the last few, and let go of errors first, so that databases without the tables never evict the analysis an offline build reads. */
  #prune(files: Set<string>, written: string): void {
    if (files.size <= ENTRIES_KEPT) return;
    const others = [...files].filter((f) => f !== written);
    const oldest = others.map((file) => [readEntry(file), file] as const).sort((a, b) => byRank(a[0], b[0]));
    for (const [, file] of oldest.slice(0, others.length - ENTRIES_KEPT + 1)) {
      try {
        rmSync(file, { force: true });
        files.delete(file);
      } catch {}
    }
  }

  async #publish(key: string, file: string, observed: RecordOnDisk | undefined, next?: Omit<Entry, "at">): Promise<void> {
    // The lock lives outside queries, so taking it doesn't invalidate the directory listing.
    const lock = join(this.project.cache, "queries.lock");
    try {
      mkdirSync(this.project.cache, { recursive: true });
      if (!acquire(lock) && !(await retryLock(lock))) return;
    } catch {
      return;
    }
    try {
      // Another process may have checked a newer schema during the lookup or analysis.
      const old = readEntry(file);
      if (JSON.stringify(old) !== JSON.stringify(observed)) return;
      if (!next) {
        rmSync(file, { force: true });
        this.#listing = undefined;
        return;
      }
      // Neither a same-schema refresh nor a session-local label displaces verified history.
      const previous = old?.schema === next.schema || old?.schema.startsWith("unverified ") ? old.previous : old;
      const record: RecordOnDisk = { ...next, at: Date.now() };
      if (previous && previous.dialect === next.dialect && previous.schema !== next.schema) {
        delete (previous as RecordOnDisk).previous;
        record.previous = previous;
      }
      const files = this.#entries(key);
      if (writeCache(this.project.cache, file, JSON.stringify(record) + "\n")) {
        files.add(file);
        this.#prune(files, file);
        if (this.#listing) this.#listing.modified = statSync(dirname(file), { bigint: true }).mtimeNs;
      }
    } catch {
      // A read-only cache is a miss, not a build error.
    } finally {
      try {
        rmdirSync(lock);
      } catch {}
    }
  }

  /**
   * The statement's analysis: from `reylo/.cache/` when the entry matches the schema, else from the
   * database. `store: false` neither reads nor writes `reylo/.cache/`, for a statement that is no file of
   * the project (`reylo play`'s, analyzed at each keystroke).
   */
  async analyze(sql: string, options: { force?: boolean; store?: boolean; project?: ResolvedProject } = {}): Promise<Outcome> {
    clearTimeout(this.#timer);
    this.#busy++;
    // Keep each live request's forget and analyze together. Wait before checking the schema:
    // the previous request may have lost the connection and recorded why.
    const previous = this.#live;
    const live = options.store === false ? Promise.withResolvers<void>() : undefined;
    if (live) this.#live = live.promise;
    try {
      if (previous) await previous;
      await this.#reread();
      const outcome = await this.#analyze(sql, options);
      return outcome.ok && this.project.dialect === "sqlite" ? await this.#onDrivers(sql, outcome) : outcome;
    } finally {
      if (live) {
        if (this.#live === live.promise) this.#live = undefined;
        live.resolve();
      }
      if (--this.#busy === 0 && this.#io && Number.isFinite(this.#idle)) this.#timer = setTimeout(() => this.#release(), this.#idle).unref();
    }
  }

  /** Rows of a catalog query on the session's connection, as arrays of values: what `reylo play` completes. */
  async query(sql: string, params: unknown[] = []): Promise<unknown[][]> {
    return (await this.#connection()).query(sql, params);
  }

  /**
   * A SQLite statement prepared on the app's own drivers too, whose SQLite may be older than the
   * engine's: the first that refuses it is an error at the place SQLite names. Not kept in
   * `reylo/.cache/`, since the drivers are the project's and not the database's; a session that cannot
   * open the database checks nothing. One whose connection was released while its schema is still
   * trusted opens it again, so a `reylo/.cache/` hit is checked however long the session sat idle.
   */
  async #onDrivers(sql: string, outcome: Extract<Outcome, { ok: true }>): Promise<Outcome> {
    const { analysis } = outcome;
    if (analysis.diagnostics.length || this.#schema?.value == null) return outcome;
    const io = await this.#connection().catch(() => undefined);
    for (const driver of (await io?.drivers?.()) ?? []) {
      let refusal: string | undefined;
      try {
        refusal = await driver.refuses(analysis.rewritten.sql, analysis.rewritten.order.length);
      } catch (e) {
        // Neither a refusal nor a pass: the next analysis asks the driver again.
        if (e instanceof NotPrepared) return { ok: false, message: `${driver.name} could not prepare this statement: ${e.message}`, code: DIAGNOSTIC.unreachable };
        throw e;
      }
      if (refusal === undefined) continue;
      const { start, length } = placeRefusal(sql, refusal);
      const message = driver.says(refusal);
      return { ...outcome, analysis: { ...analysis, diagnostics: [{ message, start, length, code: DIAGNOSTIC.refused }] } };
    }
    return outcome;
  }

  async #analyze(sql: string, options: { force?: boolean; store?: boolean; project?: ResolvedProject }): Promise<Outcome> {
    const project = options.project && !options.project.error ? options.project : this.project;
    if (this.project.error) return { ok: false, message: this.project.error, code: DIAGNOSTIC.project };
    const canRead = options.store !== false && !options.force;
    // With no URL, or offline, `reylo/.cache/` answers as it does where the database cannot be reached (the dialect
    // is the one its entries record, src/project.ts), and a statement it lacks needs a URL.
    if (!this.project.url) {
      if (project.requireLive) return { ok: false, message: `REYLO_REQUIRE_LIVE=1: ${project.missingUrl}`, code: DIAGNOSTIC.noDatabase };
      if (project.offline && this.#engine instanceof MissingEngine) return { ok: false, message: this.#engine.message, code: DIAGNOSTIC.project };
      const hit = canRead && !(this.#engine instanceof MissingEngine) ? this.#offlineEntry(sql) : undefined;
      return hit ? { ok: true, analysis: hit.entry.analysis, source: "cache", entry: hit.file, unverified: this.#unverified(hit.entry, undefined, project) } : { ok: false, message: project.missingUrl, code: DIAGNOSTIC.noDatabase };
    }
    // The URL names the database, whose engine reylo has to be able to run.
    const engine = this.#engine;
    if (engine instanceof MissingEngine) return { ok: false, message: engine.message, code: DIAGNOSTIC.project };
    const file = this.entryFile(sql);
    const observed = options.store === false ? undefined : readEntry(file);
    const entry = canRead && observed?.dialect === this.project.dialect ? observed : undefined;
    const cached = this.#schema;
    const joined = this.#verifying !== undefined || this.#schemaPending !== undefined;
    let schema = await (this.#verifying ?? this.schema());
    // A TTL hit can read the current answer, but cannot switch the offline choice. Check again
    // if another writer saw a change, or if this fingerprint would promote a cached answer.
    const candidate = (value: string | null) => canRead && value !== null && entry?.schema !== value ? this.#sameSchema(sql, value, file, entry) : undefined;
    let shared = candidate(schema.value);
    if ((schema === cached || joined) && schema.value !== null && (shared || (entry && entry.schema !== schema.value && (joined || entry.at >= cached!.at)))) {
      const priorValue = schema.value;
      this.#verifying ??= this.recheck().then(() => this.schema()).finally(() => { this.#verifying = undefined; });
      schema = await this.#verifying;
      if (schema.value !== priorValue) shared = candidate(schema.value);
    }
    if (schema.fatal) return { ok: false, message: schema.notMysql ? this.notMysql(schema.notMysql, project) : schema.error!, code: DIAGNOSTIC.unreachable };
    if (schema.value === null) {
      if (project.requireLive) return { ok: false, message: `REYLO_REQUIRE_LIVE=1: ${this.cannotConnect(schema.error, project)}`, code: DIAGNOSTIC.unreachable };
      if (options.store === false) return { ok: false, message: this.cannotConnect(schema.error, project), code: DIAGNOSTIC.unreachable };
      const hit = canRead ? this.#offlineEntry(sql) : undefined;
      if (hit) return { ok: true, analysis: hit.entry.analysis, source: "cache", entry: hit.file, unverified: this.#unverified(hit.entry, schema.error, project) };
      // Another database's analysis is no answer for the one the URL names.
      const elsewhere = canRead && this.#offlineEntry(sql, true) !== undefined;
      const cache = this.#cacheName();
      const next = elsewhere ? `${cache} has this statement's analysis from another database only, which a build reads where no database URL is set: run the type check or a build where this database can be reached, or build with no URL` : `${cache} has no analysis of this statement, so run the type check or a build where the database can be reached first`;
      return { ok: false, message: `${this.cannotConnect(schema.error, project)}; ${next}.`, code: DIAGNOSTIC.unreachable };
    }
    if (entry && entry.schema === schema.value) return { ok: true, analysis: entry.analysis, source: "cache", entry: file };
    if (shared) {
      // Publish under this URL, never the donor's: the next offline build must see this schema.
      await this.#publish(this.#statementKey(sql), file, observed, { version: ENTRY_VERSION, dialect: this.project.dialect, schema: schema.value, analysis: shared.analysis, analyzedAt: shared.analyzedAt ?? shared.at });
      return { ok: true, analysis: shared.analysis, source: "cache", entry: file };
    }
    let analysis: Analysis;
    let replicas = true;
    let after: string | undefined;
    let again: boolean | undefined;
    let label: string = schema.value;
    let stamp = this.#schema?.stamp;
    for (let tries = 1; ; tries++) {
      const io = this.#connection();
      try {
        const connection = await io;
        // Within the schema TTL a repeat could otherwise replay entirely from memory.
        if (options.store === false) await connection.forget();
        // The label goes with the analysis only where it may be kept under it.
        ({ analysis, kept: replicas, after, again } = await connection.analyze(sql, options.store === false || label.startsWith("unverified ") ? undefined : label));
      } catch (e) {
        // A dead connection is reopened by the next call; a server error is reported.
        if (e instanceof Unreachable) {
          this.#drop(io);
          this.#schema = { value: null, at: Date.now(), error: reason(e) };
          return { ok: false, message: this.cannotConnect(reason(e), project), code: DIAGNOSTIC.unreachable };
        }
        if (e instanceof NotMysql) {
          this.#drop(io);
          this.#schema = { value: null, at: Date.now(), error: this.notMysql(e), notMysql: e, fatal: true };
          return { ok: false, message: this.notMysql(e, project), code: DIAGNOSTIC.unreachable };
        }
        return { ok: false, message: (e as Error).message, code: DIAGNOSTIC.unreachable };
      }
      // A fingerprint the server refused to compute is this session's own, and labels nothing another reads.
      if (options.store === false || label.startsWith("unverified ")) break;
      // The fingerprint was read before the analysis, as long as SCHEMA_TTL ago, and the analysis is of
      // the schema as it was while it ran, with the answers the engine kept since the fingerprint last
      // moved. An entry labelled with a fingerprint that a migration has since moved would be served to
      // a database that still has the old schema, or has gone back to it, so the fingerprint is read
      // again now, and the entry written only where it has not moved. Where it has, the engine's
      // answers are dropped (`schema()`) and the statement analyzed again. Where the database keeps a
      // stamp (SQLite), a stamp that moved is a schema that changed in between, even one changed
      // back to the same fingerprint, so the statement is analyzed again then too.
      // On ClickHouse the engine read it after the analysis itself, from the servers that answered it.
      if (after !== undefined) await this.#took(await io, { fingerprint: after, stamp: null }, Date.now());
      else await this.recheck();
      const read = await this.schema();
      const now = read.value;
      const moved = this.#schema?.stamp;
      // One kept back for a replica that had not shown the schema yet, which the engine read
      // after the analysis, is analyzed again while the schema stands, unless the engine says no
      // try would keep it, as where it can't tell the servers that answered apart.
      if (now === label && moved === stamp && (replicas || again === false || tries === ANALYSES)) break;
      // A read that found the database gone leaves the next statement to try it again, rather than a minute offline.
      if (now === null && !read.fatal) this.#schema = undefined;
      if (now === null || now.startsWith("unverified ") || tries === ANALYSES) return { ok: true, analysis, source: "database", entry: file };
      label = now;
      stamp = moved;
    }
    // An analysis that carries an error the server raised for a reason of its own rather than the
    // statement's, which the engine's host fails the analysis with and which would stand for the
    // statement until the schema moved, is not kept, nor one a privilege decides, since a grant
    // moves no schema's fingerprint (src/server-errors.ts).
    // Nor is one whose answers came from replicas that did not show the schema it would be kept by
    // throughout, though nothing shows it wrong: the next analysis asks again.
    const kept = keptAnalysis(this.project.dialect, analysis);
    if (options.store !== false && kept && replicas) {
      await this.#publish(this.#statementKey(sql), file, observed, { version: ENTRY_VERSION, dialect: this.project.dialect, schema: label, analysis });
    } else if (options.store !== false && !kept) {
      // An entry of an older schema is no answer where the database now refuses the statement, so
      // a build with the database out of reach does not build from it.
      await this.#publish(this.#statementKey(sql), file, observed);
    }
    return { ok: true, analysis, source: "database", entry: file };
  }

  /**
   * The fingerprint of the database's schema; null when the database cannot be reached, and
   * `fatal` when no connection can be made at all (no driver installed) or the server is one the type
   * check refuses (MariaDB, `NotMysql`). A server that refuses the
   * fingerprint query gets a value no entry matches, so every statement is analyzed live.
   */
  async schema(): Promise<SchemaRead> {
    const now = Date.now();
    if (this.#schema && now - this.#schema.at < (this.#schema.value === null ? OFFLINE_TTL : SCHEMA_TTL)) return this.#schema;
    if (this.#schemaPending) return this.#schemaPending;
    const pending = this.#readSchema(now);
    this.#schemaPending = pending;
    try {
      return await pending;
    } finally {
      if (this.#schemaPending === pending) this.#schemaPending = undefined;
    }
  }

  async #readSchema(now: number): Promise<SchemaRead> {
    const pending = this.#connection();
    let io: Io;
    try {
      io = await pending;
    } catch (e) {
      this.#drop(pending);
      this.#schema = e instanceof Unreachable ? { value: null, at: now, error: reason(e) } : e instanceof NotMysql ? { value: null, at: now, error: this.notMysql(e), notMysql: e, fatal: true } : { value: null, at: now, error: (e as Error).message, fatal: true };
      return this.#schema;
    }
    try {
      await this.#took(io, await io.schema(), now);
    } catch (e) {
      if (e instanceof Unreachable) {
        this.#drop(pending);
        this.#schema = { value: null, at: now, error: reason(e) };
      } else {
        // With no fingerprint to tell a change by, the engine's answers last as long as this value, and
        // are dropped once a fingerprint is read again.
        await io.forget().catch(() => {});
        const value = `unverified ${process.pid} ${now}`;
        this.#schema = { value, at: now };
        this.#known = value;
      }
    }
    return this.#schema!;
  }

  /** The fingerprint read at `at`, as the session's own. */
  async #took(io: Io, { fingerprint: value, stamp }: Schema, at: number): Promise<void> {
    // The engine's answers describe the old schema too, and outlast a spell offline: a schema
    // whose stamp moved may have been another in between, whatever its fingerprint is now.
    const known = JSON.stringify([value, stamp]);
    if (this.#known !== undefined && this.#known !== known) await io.forget().catch(() => {});
    this.#known = known;
    this.#schema = { value, stamp, at };
  }

  /**
   * What this session's analyses are a function of besides the statement: reylo's version, the
   * engine, the schema's fingerprint, and on SQLite the app's drivers each statement is prepared on
   * too. Where there is no fingerprint (no URL is set, the database cannot be reached, or it refuses
   * the query), the analyses come from `reylo/.cache/` or are not given, and the value is this process's
   * own, matching no other.
   */
  async identity(): Promise<string> {
    const value = this.project.url ? (await this.schema()).value : null;
    const drivers = this.project.dialect === "sqlite" ? projectDriverVersions(this.project.package) : [];
    return JSON.stringify([REYLO_VERSION, this.#engineFingerprint, value ?? `offline ${process.pid} ${Date.now()}`, drivers]);
  }

  /** A newly discovered project gets one retry of a shared session's offline result. */
  async retryOffline(): Promise<void> {
    if (this.#schemaPending) await this.#schemaPending;
    if (this.#schema?.value === null && !this.#schema.fatal) this.#schema = { ...this.#schema, at: -Infinity };
  }

  /** Reads the schema's fingerprint again now, however recent the last read; whether it changed. */
  async recheck(): Promise<boolean> {
    if (!this.project.url) return false;
    const before = this.#schema?.value;
    // A forced check must start after the analysis that requested it, not join an older read.
    if (this.#schemaPending) await this.#schemaPending;
    if (this.#schema) this.#schema = { ...this.#schema, at: -Infinity };
    return (await this.schema()).value !== before;
  }

  /**
   * What an analysis read from `reylo/.cache/` with no schema to hold it to says of itself
   * (`Outcome.unverified`): why the database was not asked, and the day the entry was written.
   */
  #unverified(entry: Entry, why?: string, project = this.project): string {
    const found = this.project.url ? this.cannotConnect(why, project) : this.project.offline ? "offline (REYLO_OFFLINE in the environment)" : "no database URL is set";
    const at = entry.analyzedAt ?? entry.at;
    const date = new Date(at);
    const day = Number.isFinite(date.getTime()) ? `, analyzed ${date.toISOString().slice(0, 10)}` : "";
    return `${found[0]!.toLowerCase()}${found.slice(1)}; building from ${this.#cacheName()}/${day}`;
  }

  /** The cache as a message names it: from the project's root, as `reylo/.cache`. */
  #cacheName(): string {
    return relative(this.project.root, this.project.cache).replaceAll("\\", "/");
  }

  /** Where the database was looked for, and where that came from; never the credentials. */
  cannotConnect(why?: string, project = this.project): string {
    const { dialect, url, root, urlSource } = project;
    if (dialect === "sqlite") return `Cannot open the database ${sqlitePath(url ?? "", root)} (${urlSource})${why ? `: ${why}` : ""}`;
    return `Cannot connect to the database at ${this.where()} (${urlSource})${why ? `: ${why}` : ""}`;
  }

  /** Why a server the type check cannot read is refused, and what to point it at instead. */
  notMysql(e: NotMysql, project = this.project): string {
    return `Cannot type-check against the database at ${this.where()} (${project.urlSource}): it is ${e.server}, and Reylo type-checks MySQL statements against MySQL. Point the type check's URL at a MySQL server, 8.4 or later, with the same schema.`;
  }

  /**
   * The server, without credentials, that names this session's entries: none with no URL, which
   * writes none. The URL's parameters that choose the server or the database follow it, so that
   * two databases they tell apart keep an entry each.
   */
  #server(): string {
    const { dialect, url, root } = this.project;
    if (!url) return "";
    if (dialect === "sqlite") return sqliteName(url, root);
    if (dialect === "sqlserver") return this.#sqlserver(url).name;
    return serverName(url, dialect);
  }

  /**
   * A SQL Server connection, in either spelling, as the engine reads it (engine/core/src/url/sqlserver.rs):
   * the name the cache keeps its analyses under, and how a message shows it. Where the engine can't name
   * it, nothing is named, so that no two databases share an entry's name.
   */
  #sqlserver(url: string): { name: string; shown: string } {
    if (this.#engine instanceof MissingEngine) throw new Error(this.#engine.message);
    const read = this.#engine.call({ op: "connection", url });
    if (read.status !== "connection") throw new Error(`Cannot read the SQL Server connection (${this.project.urlSource}): ${read.status === "error" ? read.message : `unexpected ${read.status}`}`);
    return read;
  }

  /** The database as a person names it: host, port and database, the SQLite file, or a SQL Server connection with no password. */
  where(): string {
    const { dialect, url, root } = this.project;
    if (dialect === "sqlite") return sqlitePath(url ?? "", root);
    if (dialect === "sqlserver") {
      try {
        return this.#sqlserver(url ?? "").shown;
      } catch {
        return "the database";
      }
    }
    try {
      const u = new URL(url ?? "");
      // A database `?dbname=` names, whatever the path says, the last as the engine reads it.
      const dbname = u.searchParams.getAll("dbname").at(-1);
      // The query's host and port replace the URL's own, as the engine reads them.
      const port = u.searchParams.getAll("port").at(-1) || u.port;
      return `${u.searchParams.getAll("host").at(-1) || u.hostname || "localhost"}${port ? `:${port}` : ""}${dbname ? `/${dbname}` : u.pathname}`;
    } catch {
      return "the database";
    }
  }

  async close(): Promise<void> {
    for (const [key, session] of sessions) if (session === this) sessions.delete(key);
    await this.release();
  }

  /** Closes the connection now, for a caller that knows no file is coming; the next analysis opens another. */
  async release(): Promise<void> {
    clearTimeout(this.#timer);
    await this.#release();
  }

  /** Closes the connection; the next analysis opens another. */
  async #release(): Promise<void> {
    const io = this.#io;
    this.#io = undefined;
    // The next live-only build needs a fingerprint of its own, even within SCHEMA_TTL.
    if (this.project.requireLive) this.#schema = undefined;
    if (io) await io.then((i) => i.close()).catch(() => {});
  }

  #connection(): Promise<Io> {
    this.#io ??= (async (): Promise<Io> => {
      let first: Io;
      try {
        first = await this.#open(this.#url!);
      } catch (e) {
        const fresh = this.#freshUrl(e);
        if (fresh === undefined) throw e;
        first = await this.#open(fresh);
      }
      if (!this.project.refreshUrl) return first;
      // A refused login can surface at any call, where a token expired while the session was open:
      // the call is asked once more on a connection with the command's fresh output. The calls refused
      // together, as every call waiting when a token expires is, share one reopen, so that the
      // command runs once and one connection replaces the old; a call that fails on a connection
      // already replaced is asked again on the one that replaced it.
      let current: Promise<Io> = Promise.resolve(first);
      const again = async <T>(call: (on: Io) => Promise<T>): Promise<T> => {
        const used = current;
        const on = await used;
        try {
          return await call(on);
        } catch (e) {
          if (current === used) {
            if (!refusedLogin(e)) throw e;
            current = (async () => {
              await on.close().catch(() => {});
              const fresh = this.#freshUrl(e);
              if (fresh === undefined) throw e;
              return this.#open(fresh);
            })();
            current.catch(() => {});
          }
          return call(await current);
        }
      };
      return {
        analyze: (sql, label) => again((on) => on.analyze(sql, label)),
        query: (text, params) => again((on) => on.query(text, params)),
        schema: () => again((on) => on.schema()),
        forget: () => again((on) => on.forget()),
        close: () => current.then((on) => on.close(), () => {}),
        ...(first.drivers && { drivers: first.drivers }),
      };
    })();
    const io = this.#io;
    io.catch(() => {
      if (this.#io === io) this.#io = undefined;
    });
    return io;
  }

  /**
   * Forgets a connection a call found dead, and closes it, since one opened in its place with a
   * command's fresh output may be live. Only the connection that call ran on: a call that fails
   * late never ends one opened since.
   */
  #drop(io: Promise<Io>): void {
    if (this.#io !== io) return;
    this.#io = undefined;
    io.then((i) => i.close()).catch(() => {});
  }

  /**
   * A URL to try instead, when the server refused the login and `direct_url`'s command now prints
   * something else, as when a short-lived password has expired; else undefined, so that nothing
   * is tried twice on the same password.
   */
  #freshUrl(e: unknown): string | undefined {
    if (!refusedLogin(e)) return undefined;
    this.urlAsked = true;
    const fresh = this.project.refreshUrl?.();
    if (fresh === undefined || fresh === this.#url) return undefined;
    this.#url = fresh;
    return fresh;
  }

  async #open(url: string): Promise<Io> {
    const { dialect, root } = this.project;
    // The URL names a database whose engine reylo cannot run: its error, as the import's.
    if (this.#engine instanceof MissingEngine) throw this.#engine;
    // The engine opens the database itself: on SQLite the file the project names, and the statement
    // is prepared on the app's own SQLite drivers too, which are the app's, not the engine's.
    const target = dialect === "sqlite" ? sqliteTarget(url, root) : url;
    // The app's drivers open the file by its path, the options the engine's URI carries being SQLite's.
    const file = dialect === "sqlite" ? sqlitePath(url, root) : url;
    // On SQLite the package's directory too, whose package.json names the SQLite engines the app runs.
    const c = await this.#engine.open(target, dialect === "sqlite" ? { project: this.project.package } : {});
    let drivers: SqliteDriver[] | undefined;
    // The drivers are opened again once the package.json that names them changes, so a build step's
    // session that outlives an edit of it asks the drivers the app has now.
    let named = dialect === "sqlite" ? JSON.stringify(projectDriverVersions(this.project.package)) : "";
    try {
      drivers = dialect === "sqlite" ? await openProjectDrivers(this.project.package, file) : undefined;
    } catch (e) {
      await c.close();
      throw e;
    }
    // One refresh at a time, which every analysis waits on, so that none asks the drivers it replaces.
    let refreshed: Promise<void> = Promise.resolve();
    const current = async (): Promise<SqliteDriver[]> => {
      // A refresh that failed (a package moved as it was read) leaves the next to try again.
      refreshed = refreshed.catch(() => {}).then(async () => {
        const now = JSON.stringify(projectDriverVersions(this.project.package));
        if (now === named) return;
        const old = drivers ?? [];
        drivers = await openProjectDrivers(this.project.package, file);
        named = now;
        await Promise.all(old.map((d) => d.close().catch(() => {})));
      });
      await refreshed;
      return drivers ?? [];
    };
    return {
      analyze: (sql, label) => c.analyzeFor(sql, label),
      query: (text, params) => c.query(text, params),
      schema: () => c.schema(),
      forget: () => c.forget(),
      close: async () => {
        await Promise.all((drivers ?? []).map((d) => d.close().catch(() => {})));
        await c.close();
      },
      ...(drivers && { drivers: current }),
    };
  }
}

/** Closes every build-step session's connection, for a build step whose build has ended: the process then ends without waiting out the idle time. */
export async function releaseConnections(): Promise<void> {
  await Promise.all([...sessions.values()].map((session) => session.release()));
}

const sha256 = (text: string) => createHash("sha256").update(text).digest("hex");

/**
 * The server `url` names, without credentials: the scheme, the user, the hosts and ports, and the
 * path, read off the text as `server` in rust/reylo-build/src/analysis.rs reads them (both are held
 * to entry-name-cases.json), since `URL` refuses a URL libpq reads, as `postgres://app@/shop` and a
 * list of hosts. Then the parameters that choose the server or the database (`CHOOSING`), as
 * `?name=value&…`, or nothing where it has none, which keeps the name its entries were written
 * under. A name is matched decoded, as the engine and the bridge to a Unix socket read it
 * (src/host-url.ts), and a header's in any case, as HTTP compares header names. A name and its
 * value are kept as written, since their readers decode a value each their own way (libpq reads a
 * `+` as a plus, ClickHouse and mysql2 as a space), so that a database written two ways is at most
 * analyzed again under a name of its own. They keep the URL's order, which decides which of
 * `socket` and `socketPath` the engine opens. The URL alone names the connection: no variable of
 * the environment is part of it.
 */
function serverName(url: string, dialect: Dialect): string {
  const q = url.indexOf("?");
  const [base, query] = q < 0 ? [url, ""] : [url.slice(0, q), url.slice(q + 1)];
  const s = base.indexOf("://");
  const [scheme, rest] = s < 0 ? ["", base] : [base.slice(0, s), base.slice(s + 3)];
  const p = rest.indexOf("/");
  const [authority, path] = p < 0 ? [rest, ""] : [rest.slice(0, p), rest.slice(p)];
  const a = authority.lastIndexOf("@");
  const [user, host] = a < 0 ? ["", authority] : [authority.slice(0, a).split(":")[0]!, authority.slice(a + 1)];
  const chosen = query ? query.split("&").filter((pair) => CHOOSING[dialect].includes(listed(pair))) : [];
  return `${scheme}://${user}@${host}${path}${chosen.length ? `?${chosen.join("&")}` : ""}`;
}

/**
 * A URL parameter's name as `CHOOSING` lists it: decoded, or as written where it does not decode,
 * and a header's in lower case.
 */
function listed(pair: string): string {
  let name = pair.split("=")[0]!;
  try {
    name = decodeURIComponent(name);
  } catch {}
  return name.startsWith("http_header_") ? name.toLowerCase() : name;
}

/** Whether an analysis may stand in `reylo/.cache/`: none of its diagnostics carries an error no analysis is kept with (src/server-errors.ts). */
function keptAnalysis(dialect: Dialect, analysis: Analysis): boolean {
  return analysis.diagnostics.every((d) => d.server_code === undefined || keptError(dialect, d.server_code, d.message));
}

/**
 * Orders two entries by how well each answers with no database to hold it to, best last: one that
 * types the statement over an error, which may be only a database without the project's tables, then
 * the newest (`rank` in rust/reylo-build/src/cache.rs, which shares the cache). A Postgres session's
 * DateStyle is no error to a Rust build. An entry's own time is read, since a copy (`cp -r`,
 * `fs.cpSync`, a CI artifact) may reset the file's.
 */
function byRank(a: Entry | undefined, b: Entry | undefined): number {
  const typed = (entry: Entry | undefined) => (entry === undefined ? -1 : Number(entry.analysis.diagnostics.every((d) => d.code === DIAGNOSTIC.dateStyle)));
  return typed(a) - typed(b) || (a?.at ?? 0) - (b?.at ?? 0);
}

function valid(entry: Entry): boolean {
  return entry.version === ENTRY_VERSION && typeof entry.schema === "string" && Number.isSafeInteger(entry.at)
    && (entry.analyzedAt === undefined || Number.isSafeInteger(entry.analyzedAt)) && keptAnalysis(entry.dialect, entry.analysis);
}

function readEntry(file: string): RecordOnDisk | undefined {
  if (!existsSync(file)) return undefined;
  try {
    const entry = JSON.parse(readFileSync(file, "utf8")) as RecordOnDisk;
    // An entry that carries an error no analysis is kept with, as one an older build wrote, is none.
    if (!valid(entry)) return undefined;
    try {
      const previous = entry.previous;
      if (previous && previous.dialect === entry.dialect && valid(previous) && !previous.schema.startsWith("unverified ") && previous.schema !== entry.schema) return entry;
    } catch {}
    delete entry.previous;
    return entry;
  } catch {
    return undefined;
  }
}

// Coordinate with reylo-build/src/cache.rs. Only the short read/replace/prune takes the lock.
// Give up on a busy cache, and recover a directory left by a killed writer.
function acquire(lock: string): boolean {
  try {
    mkdirSync(lock);
    return true;
  } catch (e) {
    if ((e as NodeJS.ErrnoException).code !== "EEXIST") throw e;
    return false;
  }
}

async function retryLock(lock: string): Promise<boolean> {
  for (const delay of [1, 2, 4, 8, 16]) {
    try {
      if (Date.now() - statSync(lock).mtimeMs > 60_000) rmdirSync(lock);
    } catch {}
    await new Promise((resolve) => setTimeout(resolve, delay));
    if (acquire(lock)) return true;
  }
  return false;
}

/** Keep cache entries out of version control, including files written as watch signals. */
export function ignoreCache(cache: string): void {
  const ignore = join(cache, ".gitignore");
  if (!existsSync(ignore)) writeFileSync(ignore, "# reylo's cache: written by the type check, the build steps and the migrations; never committed.\n*\n");
}

/** Writes a complete file or leaves the old one in place. */
export function writeCache(cache: string, file: string, text: string): boolean {
  const tmp = `${file}.${process.pid}.${Math.random().toString(36).slice(2)}.tmp`;
  try {
    mkdirSync(dirname(file), { recursive: true });
    ignoreCache(cache);
    writeFileSync(tmp, text);
    renameSync(tmp, file);
    return true;
  } catch {
    try {
      rmSync(tmp, { force: true });
    } catch {}
    return false;
  }
}
