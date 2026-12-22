// A statement as the run time runs it: data a build step resolved, and nothing to work out. Each
// parameter carries the function that writes its value and each column the one that reads it, so a
// bundle holds the conversions its statements use and no other, and a call never looks a type up.
// A query defined by hand (`defineQuery`) is resolved to the same data when it is defined
// (src/resolve.ts), by the same functions.
//
// The data is a Standard Query (src/standard-query.ts) as it stands: its text, its input's values
// (`encode`) and its output's rows (`decode`). `.run()` is those three around a driver.
import type { AbortSignal, AnyClient, Dialect, Marks } from "./execute.ts";
import type { SqlMode } from "./engine-core.ts";
import { withSqlcommenter } from "./sqlcommenter.ts";
import { DecodeError, ParameterError } from "./values.ts";

/** A parameter's value as its database's drivers bind it, or a refusal of it (`ParameterError`). `bound` is the statement being bound, whose text a structured insert writes again. */
export type Write = (v: any, name: string, bound: Bound) => unknown;
/** A column's value as `.run()` gives it, from the value its driver read, never NULL. `exact` says the driver reads every whole number exactly (SQLite's), or each document itself (MySQL's Bun.sql). */
export type Read = (v: any, name: string, exact?: boolean) => unknown;

/**
 * A parameter in its place among the statement's placeholders, or for a name used again the place
 * of its first. `nulls` is 1 where the statement takes NULL for it, given or left out, 0 where it
 * takes none, and 2 where `write` is given null and undefined too (JSON, whose null is a value).
 * `fixed` is a value the statement binds itself, whatever the call passes (a clause's).
 */
export type Param = number | readonly [name: string, nulls?: 0 | 1 | 2, write?: Write | undefined, fixed?: unknown];

/** The statement bound to one call's parameters: its values in placeholder order, and its text, which differs from the statement's own only for a structured insert. Its writers record the places of the JSON texts among the values, for a driver that serializes JSON itself (Bun.sql), and of the integers past a number, for one that binds no BigInt there (D1, and mysql2 for a BIT). */
export type Bound = { text: string; values: unknown[]; marks: Marks | undefined; signal?: AbortSignal | undefined; taken?: boolean; trace?: { changed?: readonly string[] } | undefined; json?: number[]; wide?: number[] };

export type Statement<D extends Dialect = any> = {
  readonly dialect: D;
  /** The statement as the engine compiled it for the database: the query's `sql`. */
  readonly sql: string;
  /** The `.sql` file, relative to the project's root: the query's `source`. */
  readonly source?: string | undefined;
  /** Whether the statement is sent without the comment that names its file. */
  readonly bare?: 1 | undefined;
  readonly params: readonly Param[];
  /** Each row from its values in the statement's order; one column with no name gives its value. Absent for a statement that returns no rows, and for one defined by hand without its columns. */
  readonly row?: ((values: readonly any[]) => unknown) | undefined;
  /** Each column's reader, by place; none where the driver's value is the column's. */
  readonly read?: readonly (Read | undefined)[] | undefined;
  /** How many rows the statement returns: 0, exactly 1, or 2 for one at most; any number where absent. */
  readonly count?: 0 | 1 | 2 | undefined;
  readonly readOnly?: 1 | undefined;
  /** The drivers the statement runs on, in the order they are tried. */
  readonly drivers: readonly Driver<D>[];
  /** The type of each column a driver is told, by the database's own number: a Postgres built-in type's oid where `read` converts the column, which a result's is compared with (src/drivers-postgres.ts), and MySQL's protocol type of a DATE, a JSON and a GEOMETRY column (src/drivers-mysql.ts). */
  readonly oids?: readonly (number | undefined)[] | undefined;
  /** The columns' readers and row builder, where only the client can say them (src/decode.ts, `Live`). */
  readonly live?: Live | undefined;
  /** What the client is asked before the statement runs (a money parameter's locale). */
  readonly before?: ((c: AnyClient, q: Statement<D>) => Promise<void>) | undefined;
  /** The statement clauses were first given to, and every clause this one holds, which a later `.extend()` adds to (src/clauses-core.ts). */
  readonly composed?: { readonly base: Statement; readonly clauses: readonly import("./clauses-core.ts").Clause[] } | undefined;
  /** `js.codecs` at run time, for a value a clause binds (src/codecs.ts). */
  readonly codecRuntime?: import("./codecs.ts").CodecRuntime | undefined;
  readonly key?: readonly string[] | undefined;
  readonly ordered?: 1 | undefined;
  /** What about the statement a query around it would undo or could not take, which clauses refuse (src/clauses-core.ts). */
  readonly outer?: { readonly order?: true; readonly limit?: true; readonly lock?: true; readonly writes?: true; readonly end?: number } | undefined;
  /** Each placeholder's place in `sql`, for a driver that takes the statement in pieces or its values in the text. */
  readonly marks?: Marks | undefined;
  /** How the MySQL session the statement was built on reads strings, for a driver that writes values into the text. */
  readonly sqlMode?: SqlMode | undefined;
  /** Each placeholder's type, for a database that is told it: SQL Server's declaration (src/drivers-sqlserver.ts), and ClickHouse's type by its name. */
  readonly declare?: readonly (import("./drivers-sqlserver.ts").Declared | string | undefined)[] | undefined;
  /** Each column's ClickHouse type as the type check read it, which a result's is held against (src/drivers-clickhouse.ts). */
  readonly columns?: readonly (string | undefined)[] | undefined;
  /** Whether a column may need a SQLite INTEGER as a BigInt: a BIGINT, a number of either class, or one with no type. */
  readonly bigints?: 1 | undefined;
  /** The reader of every column of a statement defined by hand without its columns. */
  readonly untyped?: Read | undefined;
};

/** What reads a result's columns where the build can't: a query defined by hand without its columns, and a row value whose fields the live database orders. */
export type Live = (key: object, fields: readonly { name: string; oid: number }[], load: (sql: string) => Promise<(string | null)[][]>) => Promise<{ readonly row: NonNullable<Statement["row"]>; readonly read: readonly (Read | undefined)[] }>;

/** A driver's way of running a statement: its clients, told apart from every other driver's. */
export type Driver<D extends Dialect = any> = {
  /** What this driver takes, as the refusal of any other client names it. */
  readonly label: string;
  /** The statement's rows on `c`, or undefined where `c` is not this driver's. */
  run?(c: AnyClient, q: Statement<D>, bound: Bound): Promise<unknown[]> | undefined;
  /** The same on a client that answers at once (SQLite's). */
  sync?(c: AnyClient, q: Statement<D>, bound: Bound): unknown[] | undefined;
  /** How `c` runs statements as one batch, or undefined where `c` is not this driver's or runs none. */
  batch?(c: AnyClient): Batcher<D> | undefined;
  /** The clients `batch` takes, where they are fewer than `label` says. */
  readonly batchLabel?: string;
  /** `run` on the connection a wrapper lends or stands for (Knex, Drizzle), or undefined where `c` is no such wrapper. */
  lend?<T>(c: AnyClient, dialect: Dialect, run: (connection: AnyClient) => T, signal?: AbortSignal): T | undefined;
};

/** A driver's batch, in three steps, so that an error in one statement's names its query: each statement as the driver's own, all of them run as one, then each one's rows from its result. */
export type Batcher<D extends Dialect = any> = {
  statement(q: Statement<D>, bound: Bound): unknown;
  run(statements: unknown[]): Promise<readonly unknown[]>;
  rows(q: Statement<D>, result: unknown, bound: Bound): unknown[] | Promise<unknown[]>;
};

/** The parameters' names, each once. */
export const paramNames = (q: Statement): string[] => q.params.flatMap((p) => (typeof p === "number" || p.length > 3 ? [] : [p[0]]));

/** The refusal of a parameter given null or left out, where the statement takes no null for it. */
export function required(name: string, v: unknown): never {
  throw new ParameterError(`Parameter "${name}" is ${v === null ? "null" : "missing"}, and the statement takes no null for it.`);
}

/** The statement bound to a call's parameters. */
export function encode(q: Statement, params: unknown = {}): Bound {
  if (params === null || typeof params !== "object" || Array.isArray(params)) {
    throw new ParameterError(`The parameters are one object, keyed by name: { ${paramNames(q).map((n) => `${/^\w+$/.test(n) ? n : JSON.stringify(n)}: ...`).join(", ")} }.`);
  }
  const values: unknown[] = [];
  const bound: Bound = { text: q.sql, values, marks: q.marks };
  for (const p of q.params) {
    if (typeof p === "number") {
      values.push(values[p]);
      continue;
    }
    const [name, nulls, write] = p;
    let v = p.length > 3 ? p[3] : (params as Record<string, unknown>)[name];
    // A name the object does not hold answers with what every object inherits: a function, or for `__proto__` its prototype.
    if ((typeof v === "function" || name === "__proto__") && !Object.hasOwn(params, name)) v = undefined;
    if (v == null && nulls !== 2) v = nulls ? null : required(name, v);
    else if (write) v = write(v, name, bound);
    values.push(v);
  }
  return bound;
}

/** The statement's text as it is sent: with the comment that names its file. */
export function sent(q: Statement, text = q.sql): string {
  if (q.bare || !q.source) return text;
  let kept = texts.get(q);
  if (kept?.[0] !== text) texts.set(q, (kept = [text, withSqlcommenter(text, q.source, q.dialect)]));
  return kept![1];
}
const texts = /* @__PURE__ */ new WeakMap<Statement, readonly [text: string, sent: string]>();

/** The columns' names by place, read off the row builder: under each name it puts the place it takes the value from. */
export function columnNames(q: Statement): readonly (string | undefined)[] {
  let names = named.get(q);
  if (!names) {
    named.set(q, (names = []));
    for (const [name, at] of Object.entries(q.row?.(PLACES) ?? {})) names[at as number] = name;
  }
  return names;
}
const named = /* @__PURE__ */ new WeakMap<Statement, (string | undefined)[]>();
/** An array that holds at every index the index. */
const PLACES = /* @__PURE__ */ new Proxy([] as number[], { get: (_, at) => Number(at) });

/**
 * A result's rows as `.run()` gives them, from arrays of its values in the result's order.
 * `names` are the result's columns: where a migration since the build moved them (under
 * `select *`), each column is read from the one of its name, and is undefined where none is left.
 * `loose` is for a database that names a column with no alias as it likes: a name found nowhere in
 * the result is then its column in its place.
 */
export function rowsOf(q: Statement, rows: unknown[][], names?: readonly string[], loose = false, exact?: boolean, { row, read = [] }: Pick<Statement, "row" | "read"> = q): unknown[] {
  const mine = columnNames(q);
  let at: number[] | undefined;
  if (names && mine.length && row === q.row && !(mine.length === names.length && mine.every((n, i) => n === names[i] || (loose && !names.includes(n!))))) at = mine.map((n) => names.lastIndexOf(n!));
  const reads = read.flatMap((f, i) => (f ? [[i, f, mine[i] ?? names?.[i] ?? ""] as const] : []));
  // A plain array, whatever class of its own the driver's result is.
  const out = new Array<unknown>(rows.length);
  for (let k = 0; k < rows.length; k++) {
    const values = at ? at.map((i) => rows[k]![i]) : rows[k]!;
    for (const [i, f, name] of reads) {
      const v = values[i];
      if (v !== null && v !== undefined) values[i] = f(v, name, exact);
    }
    out[k] = row!(values);
  }
  return out;
}

/**
 * Whether a schema change can move the statement's columns, for a database that lists them as it
 * prepares: only a `*` names them anew. A statement with none returns the columns it lists, in its
 * order, so no driver is asked their names.
 */
export const moves = (q: Statement): boolean => !q.row || q.sql.includes("*");

/** Refuses the value at place `i`, naming its parameter. */
export function refuseAt(q: Statement, i: number, why: string): never {
  const at = q.params[i]!;
  throw new ParameterError(`Parameter "${typeof at === "number" ? (q.params[at] as readonly [string])[0] : at[0]}" is ${why}`);
}

/** The rows as the query's result: its cardinality held to. */
export function materialize(q: Statement, rows: unknown[]): unknown {
  const { count } = q;
  if (count === undefined) return rows;
  if (count === 0) return undefined;
  if (rows.length > 1 || (count === 1 && !rows.length)) throw new DecodeError(`Expected ${count === 1 ? "exactly" : "at most"} one row, got ${rows.length}`);
  return rows.length ? rows[0] : null;
}

/** The first of the module's drivers that takes `c`, through a wrapper's connection where `c` is one. */
export function on<T>(q: Statement, c: AnyClient, run: (d: Driver, c: AnyClient) => T | undefined, signal?: AbortSignal): T {
  for (const d of q.drivers) {
    const rows = c && (d.lend ? d.lend(c, q.dialect, (inner) => on(q, inner, run, signal), signal) : run(d, c));
    if (rows !== undefined && rows !== null) return rows as T;
  }
  const took = (c as { constructor?: { name?: string } } | null | undefined)?.constructor?.name;
  throw new TypeError(`Reylo runs this ${q.dialect} statement on ${q.drivers.map((d) => d.label).join("; ")}, and was given ${took ? `a ${took}` : String(c)}. Pass the driver's own client, not a wrapper around it. A driver missing here is one the app's package.json doesn't declare: add it there, or name it in js.drivers in the project file, and build again.`);
}

/** The statement's rows on `client`. A client that answers at once has run it when this returns. */
export async function send(q: Statement, client: AnyClient, params: unknown, signal?: AbortSignal, trace?: Bound["trace"]): Promise<unknown[]> {
  signal?.aborted && fail(signal.reason);
  const bound = encode(q, params);
  bound.signal = signal;
  bound.trace = trace;
  try {
    if (q.before) await on(q, client, async (_, c) => q.before!(c, q), signal);
    return await on(q, client, (d, c) => d.sync?.(c, q, bound) ?? d.run?.(c, q, bound), signal);
  } catch (error) {
    // A statement its driver cancelled fails with the signal's reason; any other error is its own.
    throw bound.taken && signal!.aborted && cancelled(error, signal!) ? signal!.reason : error;
  }
}
const fail = (error: unknown): never => {
  throw error;
};

/** The call's signal, for a driver that cancels a statement on it. `reads` alone where its cancel can leave a write behind (one that rejects before the database answers). */
export function take(q: Statement, bound: Bound, reads: boolean): AbortSignal | undefined {
  if (!bound.signal || (reads && !q.readOnly)) return undefined;
  bound.taken = true;
  return bound.signal;
}

/** Whether `error` is the cancellation's own: the signal's reason, an AbortError, or Postgres's query_canceled, itself or as what a driver's error wraps. */
function cancelled(error: any, signal: AbortSignal): boolean {
  for (let depth = 0; error && depth < 4; depth++, error = error.cause ?? error.sourceError) if (error === signal.reason || error.name === "AbortError" || error.code === "57014") return true;
  return false;
}

/** Warns once per query that its result's columns `names` have other types than it was built with, as a Node warning whose code is REYLO_COLUMN_RETYPED, or on the console where the runtime has no `process.emitWarning`; and names them on the call's trace. */
export function retyped(q: Statement, bound: Bound, names: readonly string[]): void {
  if (bound.trace) bound.trace.changed = names;
  if (warned.has(q)) return;
  warned.add(q);
  const message = `${q.source ?? "A query"}: the type of ${names.map((n) => JSON.stringify(n)).join(", ")} changed since the query was built. Until the next build, ${names.length > 1 ? "their" : "its"} values may not match the query's types.`;
  const g = globalThis as { process?: { emitWarning?(message: string, type: string, code: string): void }; console?: { warn?(message: string): void } };
  // A warning never fails the call it is about, whatever a runtime's stand-in for Node's does.
  try {
    g.process?.emitWarning ? g.process.emitWarning(message, "Warning", "REYLO_COLUMN_RETYPED") : g.console?.warn?.(`Warning: ${message}`);
  } catch {}
}
const warned = /* @__PURE__ */ new WeakSet<Statement>();
