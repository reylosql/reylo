// A statement as the run time runs it: data a build step resolved, and nothing to work out. Each
// parameter carries the function that writes its value and each column the one that reads it, so a
// bundle holds the conversions its statements use and no other, and a call never looks a type up.
// A query defined by hand (`defineQuery`) is resolved to the same data when it is defined
// (src/resolve.ts), by the same functions.
//
// The data is a Standard Query (src/standard-query.ts) as it stands: its text, its input's values
// (`encode`) and its output's rows (`decode`). `.run()` is those three around a driver.
import type { AbortSignal, AnyClient, Dialect, Marks } from "./definition.ts";
import type { SqlMode } from "./engine-core.ts";
import { withSqlcommenter } from "./sqlcommenter.ts";
import { rowOf } from "./row.ts";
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
export type Bound = { text: string; values: unknown[]; marks: Marks | undefined; signal?: AbortSignal | undefined; taken?: boolean; trace?: { changed?: readonly string[] } | undefined; json?: number[]; wide?: number[]; /** The places of the values a query defined by hand gives no type, which the driver writes its own way. */ given?: number[]; /** The client the statement is bound for, where there is one. */ key?: object | undefined; /** The row types whose fields' order `key` has yet to say, by name, and what writes a value of them again once it has (src/row-order.ts). */ late?: (readonly [names: readonly string[], again: (catalog: import("./row-order.ts").Catalog) => void])[] };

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
  /** The columns' names, by place, where `row` can't tell them: a statement of one value, and one with two columns of a name. */
  readonly names?: readonly string[] | undefined;
  /** How many rows the statement returns: 0, exactly 1, or 2 for one at most; any number where absent. */
  readonly count?: 0 | 1 | 2 | undefined;
  readonly readOnly?: 1 | undefined;
  /** The type of each column a driver is told, by the database's own number: a Postgres built-in type's oid where `read` converts the column, which a result's is compared with (src/drivers-postgres.ts), and MySQL's protocol type of a DATE, a JSON and a GEOMETRY column (src/drivers-mysql.ts). */
  readonly oids?: readonly (number | undefined)[] | undefined;
  /** The columns' readers and row builder, where only the client can say them (src/postgres-rare.ts). */
  readonly live?: Live | undefined;
  /** What the database is asked before the statement runs (a money parameter's locale, a row value's order of fields), by a statement of one value, on the client `key`. */
  readonly before?: ((ask: (sql: string) => Promise<unknown>, key: object, bound: Bound) => Promise<void> | undefined) | undefined;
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
  /** Whether each row is its one column's value, for a statement defined by hand without its columns. */
  readonly lone?: 1 | undefined;
};

/** What reads a result's columns where the build can't: a query defined by hand without its columns, and a row value whose fields the live database orders. */
export type Live = (q: Statement, key: object, fields: readonly { name: string; oid: number }[], load: (sql: string) => Promise<(string | null)[][]>) => Promise<{ readonly row: NonNullable<Statement["row"]>; readonly read: readonly (Read | undefined)[] }>;

/** A driver's way of running a statement on its own clients. */
export type Driver<D extends Dialect = any> = {
  readonly dialect: D;
  /** The clients it takes, as the refusal of any other names them. */
  readonly label: string;
  /** Whether `c` is one of them, told apart from another driver's or a wrapper around one. */
  is(c: AnyClient): boolean;
  /** The statement's rows on `c`. */
  run?(c: AnyClient, q: Statement<D>, bound: Bound): Promise<unknown[]>;
  /** The same on a client that answers at once (SQLite's). */
  sync?(c: AnyClient, q: Statement<D>, bound: Bound): unknown[];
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

/** The statement bound to a call's parameters, on the client `key` where there is one. */
export function encode(q: Statement, params: unknown = {}, key?: object): Bound {
  if (params === null || typeof params !== "object" || Array.isArray(params)) {
    throw new ParameterError(`The parameters are one object, keyed by name: { ${paramNames(q).map((n) => `${/^\w+$/.test(n) ? n : JSON.stringify(n)}: ...`).join(", ")} }.`);
  }
  const values: unknown[] = [];
  const bound: Bound = { text: q.sql, values, marks: q.marks, key };
  for (const p of q.params) {
    if (typeof p === "number") {
      // What the writer noted of the value holds at each of its places.
      for (const places of [bound.wide, bound.given]) if (places?.includes(p)) places.push(values.length);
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

/** The row of a statement defined by hand without its columns, from the names of its result. */
export const rowBy = (q: Statement, names: readonly string[]): NonNullable<Statement["row"]> => (q.lone ? (v) => v[0] : rowOf(names));

/** The columns' names by place, read off the row builder where the statement holds none: under each name it puts the place it takes the value from. */
export function columnNames(q: Statement): readonly string[] {
  let names = q.names ?? named.get(q);
  if (!names) {
    const mine: string[] = [];
    for (const [name, at] of Object.entries(q.row?.(PLACES) ?? {})) mine[at as number] = name;
    named.set(q, (names = mine));
  }
  return names;
}
const named = /* @__PURE__ */ new WeakMap<Statement, readonly string[]>();
/** Whether each row is its one column's value, a column the statement gives no name. */
export const oneValue = (q: Statement): boolean => typeof q.row?.(PLACES) === "number";
/** An array that holds at every index the index. */
const PLACES = /* @__PURE__ */ new Proxy([] as number[], { get: (_, at) => Number(at) });

/**
 * A result's rows as `.run()` gives them, from arrays of its values in the result's order.
 * `names` are the result's columns: where a migration since the build moved them (under
 * `select *` or `table t`), each column is read from the one of its name, and is undefined where
 * none is left. A result that has none of them all is refused. One value has no name of its own.
 * `renamed` says the driver may write any name otherwise: one found nowhere in the result is then the
 * column in its place, where every other is that too or is in its own.
 * `from` holds, by place in the result, what the driver itself makes of a column's value before the
 * statement's reader, by the type the result says it has. It runs on the columns a row holds and on
 * no other: one it refuses that the statement never named would fail a call, a write's too.
 */
export function rowsOf(q: Statement, rows: unknown[][], names?: readonly string[], renamed = false, exact?: boolean, { row, read = [] }: Pick<Statement, "row" | "read"> = q, from: readonly (Read | undefined)[] = []): unknown[] {
  // Of a statement that returns none, a trigger's may still come.
  if (q.count === 0) return [];
  const mine = columnNames(q);
  let at: number[] | undefined;
  if (names?.length && mine.length && row === q.row && !(mine.length === names.length && mine.every((n, i) => n === names[i] || (renamed && !names.includes(n)))) && !(names.length === 1 && oneValue(q))) {
    at = mine.map((n) => names.lastIndexOf(n));
    if (at.every((i) => i < 0)) throw new DecodeError(`The result has none of the statement's columns (${mine.join(", ")}): it has ${names.join(", ")}.`);
  }
  const reads: [number, Read, string][] = [];
  // The row's names, where two may be one: it holds the last one's value, so the first is never read.
  const keys = row === q.row ? q.names : q.lone ? undefined : names;
  for (let i = 0; i < Math.max(read.length, (at ?? from).length); i++) {
    if (keys && keys.lastIndexOf(keys[i]!) !== i) continue;
    for (const f of [from[at ? at[i]! : i], read[i]]) if (f) reads.push([i, f, mine[i] ?? names?.[i] ?? ""]);
  }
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
  if (rows.length > 1 || (count === 1 && !rows.length)) throw new Error(`${q.source ? `${q.source}: ` : ""}Expected ${count === 1 ? "exactly" : "at most"} one row, got ${rows.length}`);
  return rows.length ? rows[0] : null;
}

/** The call's signal, for a driver that cancels a statement on it. `reads` alone where its cancel can leave a write behind (one that rejects before the database answers). */
export function take(q: Statement, bound: Bound, reads: boolean): AbortSignal | undefined {
  if (!bound.signal || (reads && !q.readOnly)) return undefined;
  bound.taken = true;
  return bound.signal;
}

/** Warns once per query that its result's columns `names` have other types than it was built with, as a Node warning whose code is REYLO_COLUMN_RETYPED, or on the console where the runtime has no `process.emitWarning`; and names them on the call's trace. */
export function retyped(q: Statement, bound: Bound, names: readonly string[]): void {
  if (bound.trace) bound.trace.changed = names;
  if (warned.has(q)) return;
  warned.add(q);
  const message = `${q.source ?? "A query"}: the type of ${names.map((n) => JSON.stringify(n)).join(", ")} changed since the query was built, so values may not match the query's types until the next build.`;
  const g = globalThis as { process?: { emitWarning?(message: string, type: string, code: string): void }; console?: { warn?(message: string): void } };
  // A warning never fails the call it is about, whatever a runtime's stand-in for Node's does.
  try {
    g.process?.emitWarning ? g.process.emitWarning(message, "Warning", "REYLO_COLUMN_RETYPED") : g.console?.warn?.(`Warning: ${message}`);
  } catch {}
}
const warned = /* @__PURE__ */ new WeakSet<Statement>();
