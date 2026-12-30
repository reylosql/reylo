// reylo/sqlite: Reylo's own SQLite driver, which is node:sqlite's database with Reylo's methods and
// a tag, on Node and on Bun. Everything a DatabaseSync does, it does unchanged: `import {
// DatabaseSync } from "node:sqlite"` may become `import { DatabaseSync } from "reylo/sqlite"`.
/// <reference types="node" preserve="true" />
import { existsSync } from "node:fs";
import { isAbsolute } from "node:path";
import { backup, DatabaseSync as Native, type BackupOptions, type DatabaseSyncOptions, type StatementSync } from "node:sqlite";
import { adaptSync, named, statementOf, type SyncKind } from "./adapter.ts";
import type { SyncTransaction } from "./adapter-types.ts";
import type { ParamsArg, Query } from "./query.ts";
import { encode } from "./statement.ts";
import { finalized, iterateSqlite, placedValues, syncSqlite as driver } from "./drivers-sqlite.ts";
import { checkUrl, databaseUrl, lazy } from "./lazy.ts";
import { readSqliteError as readError } from "./query-error.ts";
import { loggerOf, timed, type Log, type Logger } from "./log.ts";
import { ownSyncMethods } from "./own-methods.ts";
import { pieceOf, type Pieces } from "./piece.ts";
import { sqlitePath, sqliteTarget, writtenPath } from "./sqlite-url.ts";
import type { RunsStandard } from "./standard-query.ts";
import { streams } from "./stream.ts";
import { checked, type Ends } from "./transactions.ts";
import { callable, Helper, isTemplate, Piece, write, type Helpers, type Rows } from "./tag.ts";

/** What a statement written in place returns: its rows as node:sqlite reads them. */
export type Result<Row = Record<string, unknown>> = Rows<Row> & {
  /** The rowid of the last row inserted, by a statement that returns no rows. */
  readonly lastInsertRowid: number | bigint | undefined;
};

interface Tag extends Helpers {
  /** A statement written in place, each value bound as a parameter, which runs at once. */
  <T extends readonly unknown[] = Record<string, unknown>[]>(strings: TemplateStringsArray, ...values: readonly unknown[]): Result<T[number]>;
  /** A piece of a statement, to write inside another. It never runs by itself. */
  fragment(strings: TemplateStringsArray, ...values: readonly unknown[]): Piece;
}

/** node:sqlite's options, under its own names, and Reylo's. */
export type Options = DatabaseSyncOptions & {
  /** `true` to print each statement with its values and how long it took, or a function to be given them: those Reylo sends, and not those the app prepares itself. */
  readonly log?: Log | undefined;
};

/** What a transaction takes. */
export type TransactionOptions = {
  /** `true` for a transaction that only reads: a write in it is refused, and it holds up no other connection's. */
  readonly readOnly?: boolean | undefined;
};

type Sync = SyncTransaction<"sqlite">;
/** What runs statements and queries: a transaction, and the client itself too, so that a function which takes one takes either. */
export interface Transaction extends Tag, Omit<Sync, "transaction" | "run">, RunsStandard<"sqlite", true> {
  run: RunsStandard<"sqlite", true>["run"] & Sync["run"];
  /** Runs `f` in a transaction: it commits when `f` returns, and rolls back when it throws. Inside a transaction it opens one within it, on a savepoint. */
  transaction<T>(f: (tx: DatabaseSync) => T extends PromiseLike<unknown> ? never : T): T;
  transaction<T>(options: TransactionOptions, f: (tx: DatabaseSync) => T extends PromiseLike<unknown> ? never : T): T;
  /** Opens a transaction to end by hand: `using tx = sql.transaction()` rolls it back where its scope is left without `tx.commit()`. */
  transaction(options?: TransactionOptions): DatabaseSync & Ends & {
    /** Commits the transaction. */
    commit(): void;
    /** Undoes the transaction. */
    rollback(): void;
  };
}
/** node:sqlite's own database. An interface, since a project without Node's types would have the whole of a type joined with an unknown one be `any`. */
export interface Connection extends Native {}
/** Reylo's SQLite client: node:sqlite's database, with `run`, `try`, `transaction` and the tag. Everything on it answers at once. */
export type DatabaseSync = Transaction & Connection & {
  /** The rows of a query that only reads, or of a statement `sql.fragment` writes, one at a time, read as the loop asks for them. */
  stream<Params, Row>(query: Query<Params, Row, "many", "sqlite", any>, ...params: ParamsArg<Params>): IterableIterator<Row>;
  stream<Row = Record<string, unknown>>(statement: Piece): IterableIterator<Row>;
  /** Copies the database to the file at `path` while it is in use, as node:sqlite's `backup(database, path)` does, which takes no client but node:sqlite's own. Resolves to the number of pages. */
  backup(path: string | Uint8Array | URL, options?: BackupOptions): Promise<number>;
};

const quote = (name: string) => `"${name.replaceAll('"', '""')}"`;
const KEPT = 100;
/** Each database's prepared statements by their text, the oldest dropped first. */
const kept = /* @__PURE__ */ new WeakMap<Native, Map<string, ReturnType<typeof prepared>>>();

/** SQLite's own form of a value: it has no type for a truth value. */
const raw = (values: readonly unknown[]) => placedValues(values).map((v) => (typeof v === "boolean" ? Number(v) : v)) as any[];
/** An integer as a number where it is exact, and as a BigInt past 2^53, where node:sqlite would throw. */
const exact = (v: unknown): unknown => (typeof v === "bigint" && v <= 9007199254740991n && v >= -9007199254740991n ? Number(v) : v);

/** A statement SQLite only reads by. */
const READS = /^\s*(?:select|values)\b/i;
const tooLarge = (error: unknown) => (error as { code?: string })?.code === "ERR_OUT_OF_RANGE";
/** A statement written in place, prepared, and what each of its rows becomes. `whole` reads its integers as BigInts, and gives as one only what a number can't hold. */
function prepared(c: Native, text: string, whole = !READS.test(text)): readonly [st: StatementSync, row: ((row: any) => any) | undefined, returns: boolean] {
  const st = c.prepare(text), returns = st.columns().length > 0;
  // An app that set readBigInts gets every integer as one.
  if (bigints.has(c)) return [st, undefined, returns];
  if (returns && !whole) return [st, undefined, true];
  st.setReadBigInts(true);
  return [st, (row) => {
    for (const key in row) if (typeof row[key] === "bigint") row[key] = exact(row[key]);
    return row;
  }, returns];
}
const bigints = /* @__PURE__ */ new WeakSet<Native>();

const logs = /* @__PURE__ */ new WeakMap<object, Logger>();
const send = (c: Native, statement: Pieces): Result => {
  const { text, values } = write(statement, quote);
  return timed(logs.get(c), text, values, () => sendText(c, text, values), (result) => result.count);
};

function sendText(c: Native, text: string, values: readonly unknown[]): Result {
  let statements = kept.get(c);
  if (!statements) kept.set(c, (statements = new Map()));
  let known = statements.get(text);
  if (!known) {
    known = prepared(c, text);
    if (statements.size >= KEPT) statements.delete(statements.keys().next().value!);
    statements.set(text, known);
  }
  const bound = raw(values);
  try {
    return ran(c, statements, text, known, bound);
  } catch (error) {
    if (!finalized(error)) throw error;
    statements.clear();
    return ran(c, statements, text, prepared(c, text), bound);
  }
}

function ran(c: Native, statements: Map<string, ReturnType<typeof prepared>>, text: string, known: ReturnType<typeof prepared>, bound: any[]): Result {
  if (!known[2]) {
    const { changes, lastInsertRowid } = known[0].run(...bound);
    return result([], known[0], Number(changes), exact(lastInsertRowid) as number);
  }
  let rows: unknown[];
  try {
    rows = known[0].all(...bound);
  } catch (error) {
    // An integer no number holds exactly. The statement only reads, so it runs again with each integer whole, as it does from now on.
    if (!tooLarge(error) || known[1]) throw error;
    statements.set(text, (known = prepared(c, text, true)));
    rows = known[0].all(...bound);
  }
  if (known[1]) for (const row of rows) known[1](row);
  return result(rows, known[0], rows.length);
}

const RESULT = /* @__PURE__ */ Symbol("result");
/** The rows' own members, on a prototype between them and Array's, since defining them on each result costs more than a row does. */
const Members = /* @__PURE__ */ (() => Object.create(Array.prototype, {
  count: { get(this: any) { return this[RESULT][1]; } },
  lastInsertRowid: { get(this: any) { return this[RESULT][2]; } },
  columns: { get(this: any) { return this[RESULT][0].columns().map(({ name, type, table }: any) => ({ name, type, table })); } },
}))();
const result = (rows: unknown[], st: StatementSync, count: number, id?: number | bigint): Result => Object.defineProperty(Object.setPrototypeOf(rows, Members), RESULT, { value: [st, count, id] });

/** Rows one at a time. A loop left early ends the statement, as the iterator's return() does. */
function* stream(c: Native, query: unknown, params?: unknown): Generator<any, void, undefined> {
  const log = logs.get(c);
  if (!log) return yield* rowsOf(c, query, params, () => {});
  const from = performance.now();
  let sql = "", values: readonly unknown[] = [], rows = 0;
  const settled = (error?: unknown) => log({ sql, values, ms: performance.now() - from, ...(error ? { error } : { rows }) });
  try {
    for (const row of rowsOf(c, query, params, (text, bound) => ((sql = text), (values = bound)))) rows++, yield row;
  } catch (error) {
    settled(error);
    throw error;
  }
  settled();
}

function* rowsOf(c: Native, query: unknown, params: unknown, sent: (text: string, values: readonly unknown[]) => void): Generator<any, void, undefined> {
  const piece = pieceOf(query);
  if (piece) {
    const { text, values } = write(piece, quote), [st, row] = prepared(c, text, true);
    sent(text, values);
    for (const r of st.iterate(...raw(values))) yield row ? row(r) : r;
    return;
  }
  const q = statementOf(query, driver);
  streams(q);
  try {
    const bound = encode(q, params);
    sent(bound.text, bound.values);
    yield* iterateSqlite(c as never, q as never, bound);
  } catch (error) {
    throw named(q, error);
  }
}

/** A statement the app prepared in a transaction, each run of which is a call of the transaction's. */
const counted = (st: StatementSync, call: <T>(f: () => T) => T): StatementSync =>
  new Proxy(st, {
    get(_, key) {
      const value = Reflect.get(st, key, st);
      if (typeof value !== "function") return value;
      const own = value.bind(st);
      return key === "run" || key === "all" || key === "get" ? (...args: unknown[]) => call(() => own(...args)) : key === "iterate" ? (...args: unknown[]) => inCalls(call, own(...args)) : own;
    },
  });
/** Rows, each read as a call of the transaction's. */
function* inCalls<T>(call: <T>(f: () => T) => T, rows: Generator<T, void, undefined>): Generator<T, void, undefined> {
  try {
    for (let next; !(next = call(() => rows.next())).done; ) yield next.value as T;
  } finally {
    rows.return();
  }
}

const kind: SyncKind = /* @__PURE__ */ (() => ({
  driver: { ...driver, sync: (c, q, bound) => timed(logs.get(c), bound.text, bound.values, () => driver.sync!(c, q, bound), (rows) => (q.count === 0 ? undefined : rows.length)) },
  readError,
  say: (c, text) => timed(logs.get(c), text, [], () => c["exec"](text), () => undefined),
  own: ownSyncMethods({
    standard(c, query, input) {
      const st: StatementSync = c["prepare"](query.text);
      st.setReturnArrays(true);
      st.setReadBigInts(true);
      // Integers as the tag gives them, for a query that hands its values on as they are.
      return query.decode((st.all(...(placedValues(query.encode(input) as unknown[]) as any[])) as unknown as unknown[][]).map((row) => row.map(exact)) as never);
    },
    dress(c, { hold, ...methods }, call, nested) {
      /** Has SQLite refuse a write until it is told otherwise, and gives what tells it. */
      const readOnly = (): (() => void) => {
        const before = Object.values(c["prepare"]("pragma query_only").get())[0];
        c["exec"]("pragma query_only = 1");
        return () => c["exec"](`pragma query_only = ${before}`);
      };
      const transaction = (...args: any[]) => {
        const f = args.find((arg) => typeof arg === "function");
        const options = checked(args.find((arg) => typeof arg === "object" && arg !== null) ?? {}, nested, ["readOnly"]);
        if (f) return methods.transaction(!options.readOnly ? f : (tx: unknown) => { const back = readOnly(); try { return f(tx); } finally { back(); } }, options);
        const { tx, ended, commit, rollback } = hold(options);
        let back = options.readOnly ? readOnly() : () => {};
        // Writes are let through again only once the transaction that takes none is over.
        const after = (end: () => void) => () => {
          try {
            end();
          } finally {
            // Once: a call after the end fails, and another transaction that takes none may be open by then.
            if (ended()) back(), (back = () => {});
          }
        };
        const more = { commit: after(commit), rollback: after(rollback), [Symbol.dispose]: () => void (ended() || after(rollback)()) };
        for (const key of Reflect.ownKeys(more)) Object.defineProperty(tx, key, { value: more[key as keyof typeof more], configurable: true });
        return tx;
      };
      const tag = (first: any, ...rest: any[]) => {
        if (!isTemplate(first)) return new Helper(first, rest);
        return call(() => send(c as never, new Piece(first, rest)));
      };
      return callable(c as object, tag, { ...methods, transaction, stream: (query: unknown, params?: unknown) => inCalls(call, stream(c as never, query, params)), backup: (path: string, options: BackupOptions = {}) => backup(c as never, path, options), fragment: (strings: TemplateStringsArray, ...values: unknown[]) => new Piece(strings, values) }, nested ? (key, method) => (key === "exec" ? (...args) => call(() => method(...args)) : key === "prepare" ? (...args) => call(() => counted(method(...args), call)) : method) : undefined);
    },
  }),
}))();

const isUrl = (at: unknown): at is string => typeof at === "string" && /^(sqlite|file):/i.test(at);
/** What node:sqlite opens for a SQLite URL (`sqlite:./app.db`, as `DATABASE_URL` writes it), with the options its query asks for, or the path given. */
const target = (at: unknown): any => (isUrl(at) ? sqliteTarget(at, process.cwd(), true) : at);
/** `DATABASE_URL`, whose file has to be there where its path is relative: started in another directory, the app would make an empty database beside the one it means. */
function ownUrl(): string {
  const url = databaseUrl("reylo/sqlite", true), path = isUrl(url) ? sqlitePath(url, process.cwd()) : ":memory:";
  if (path !== ":memory:" && !isAbsolute(writtenPath(url)) && !existsSync(path)) throw new TypeError(`DATABASE_URL is ${url}, and there is no file at ${path}: a relative path starts at the directory the app is started in. Start it in the project's own directory, or write the whole path. To make a new database there, open it with new DatabaseSync(path).`);
  return url;
}

function open(path: unknown, { log, ...options }: Options = {}): DatabaseSync {
  if (!path) throw new TypeError('new DatabaseSync(path) was given no path. Is its environment variable set? A database in memory is ":memory:".');
  checkUrl(path, /^(sqlite|file)$/, "reylo/sqlite");
  // A write waits for another connection's, for as long as better-sqlite3 has it wait. node:sqlite fails it at once.
  const c = new Native(target(path), { timeout: 5000, ...options });
  if (options.readBigInts) bigints.add(c);
  const logger = loggerOf(log);
  if (logger) logs.set(c, logger);
  return adaptSync(kind, c as never);
}

type Open = {
  /** Opens the database file at `path`, which may be a `sqlite:` URL, as `DATABASE_URL` holds, or `:memory:`. */
  new (path: string | Uint8Array | URL | undefined, options?: Options): DatabaseSync;
  (path: string | Uint8Array | URL | undefined, options?: Options): DatabaseSync;
};

/**
 * Reylo's SQLite client, on node:sqlite:
 *
 * ```ts
 * const sql = new DatabaseSync("app.db");
 * const user = sql.run(getUser, { id: 1 });
 * ```
 */
export const DatabaseSync: Open = /* @__PURE__ */ (() => Object.assign(function DatabaseSync(path: unknown, options?: Options) { return open(path, options); }, { prototype: Native.prototype }))() as never;

/** The database `DATABASE_URL` names. */
export const sql: DatabaseSync = /* @__PURE__ */ lazy(() => open(ownUrl()));
