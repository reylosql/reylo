// SQLite's drivers on a statement the build resolved (src/statement.ts). Each gives every storage
// class as a JavaScript value, by place where it can, and the statement's own readers hold it to
// its column's type. A driver never mutates the app's database or changes its other statements.
import { withoutEmptyStatements } from "./empty-statements.ts";
import { EFFECT_SQL, type AnyClient, type EffectSql } from "./execute.ts";
import { rowOf } from "./row.ts";
import { columnNames, rowsOf, sent, type Batcher, type Bound, type Driver, type Statement } from "./statement.ts";
import { DecodeError, ParameterError } from "./values.ts";

type Q = Statement<"sqlite">;

const refuse = (q: Q, i: number, why: string): never => {
  const at = q.params[i]!;
  throw new ParameterError(`Parameter "${typeof at === "number" ? (q.params[at] as readonly [string])[0] : at[0]}" is ${why}`);
};

/**
 * Whether a schema change can move the statement's columns: only a `*` names them anew. A
 * statement with none returns the columns it lists, in its order, so nothing asks the driver their names.
 */
const moves = (q: Q) => !q.row || q.sql.includes("*");

/** Rows by place, or as the objects a driver builds by name, which has no other form. */
function read(q: Q, rows: unknown[], names: () => readonly string[] | undefined, exact?: boolean): unknown[] {
  if (!rows.length) return [];
  let at: readonly string[] | undefined;
  if (!Array.isArray(rows[0])) {
    const first = rows[0] as Record<string, unknown>;
    // One value per row has a name SQLite made up.
    const mine = columnNames(q);
    if (mine.includes("__proto__") && !Object.hasOwn(first, "__proto__")) throw new DecodeError("This client cannot return a column named __proto__: it builds each row by assigning each name, which sets the object's prototype and loses the value. Give the column an alias in the statement.");
    const keys = mine.length && mine.every((n) => n! in first) ? (mine as string[]) : Object.keys(first);
    rows = rows.map((row) => keys.map((k) => (row as Record<string, unknown>)[k]));
    at = keys;
  } else if (moves(q)) at = names();
  return rowsOf(q, rows as unknown[][], at, true, exact, q.row ? undefined : { row: rowOf(at!), read: at!.map(() => q.untyped!) });
}

/** A client that answers at once, by the members its own class has: a promise client has all(), execute() or unsafe() on the database itself. */
const answersAtOnce = (c: AnyClient) =>
  typeof c.prepare === "function" && (typeof c.batch !== "function" || typeof c.maxWriteReplicationIndex === "function") && typeof c.all !== "function" && typeof c.execute !== "function" && typeof c.unsafe !== "function" && !isTurso(c);
/** Turso's own engine through its promise API, @tursodatabase/database. */
const isTurso = (c: AnyClient) => typeof c.prepare === "function" && ((typeof c.connect === "function" && typeof c.maxWriteReplicationIndex === "function") || (typeof c.all === "function" && typeof c.batch === "function"));

/** The statements each database has prepared for Reylo, by their text. */
const kept = /* @__PURE__ */ new WeakMap<object, Map<string, AnyClient>>();
const KEPT = 500;

/** Prepares a statement to read its rows as arrays, and every INTEGER as a BigInt where a column may need it: a mode of this statement's own, whatever the database's. */
function prepare(c: AnyClient, q: Q, text: string): AnyClient {
  const st = c.prepare(text);
  // better-sqlite3 and Turso. bun:sqlite's raw() runs the statement, and its values() reads arrays (below).
  if (st.reader !== false && typeof st.values !== "function") st.raw?.(true);
  st.safeIntegers?.(q.bigints === 1);
  // node:sqlite's own spellings; its numbers past 2^53 throw, so it always reads BigInts.
  st.setReadBigInts?.(true);
  st.setReturnArrays?.(true);
  return st;
}

/** better-sqlite3, node:sqlite, bun:sqlite and Turso's compat Database. */
export const syncSqlite: Driver<"sqlite"> = {
  label: "a better-sqlite3, node:sqlite or bun:sqlite database",
  sync(c, q, bound) {
    if (!answersAtOnce(c) || typeof c.selectObjects === "function" || typeof c.getRowsModified === "function") return undefined;
    // Turso's compat Database: a statement of a transaction's ends with it, so none is kept.
    const turso = typeof c.maxWriteReplicationIndex === "function";
    if (turso && typeof c.sync !== "function") tursoValues(q, bound);
    const text = sent(q, bound.text);
    let statements = kept.get(c);
    let st = statements?.get(text);
    if (!st) {
      st = prepare(c, q, text);
      if (!turso) {
        if (!statements) kept.set(c, (statements = new Map()));
        if (statements.size >= KEPT) statements.delete(statements.keys().next().value!);
        statements.set(text, st);
      }
    }
    try {
      // better-sqlite3 refuses all() on a statement that returns no rows. Turso 0.4's `reader` throws, and its all() runs any statement.
      let reader: unknown;
      try {
        reader = st.reader;
      } catch {}
      if (reader === false) return st.run(...bound.values), [];
      const rows = typeof st.values === "function" ? (st.values(...bound.values) ?? []) : st.all(...bound.values);
      const names = () => st!.columns?.().map((f: { name: string }) => f.name) ?? st!.columnNames;
      const exact = q.bigints === 1 || typeof st.setReadBigInts === "function";
      return Array.isArray(rows) ? read(q, rows, names, exact) : rows.then((r: unknown[]) => read(q, r, names, exact));
    } finally {
      if (turso) st.close?.();
    }
  },
  batchLabel: "Turso's compat Database",
  batch: (c) => (answersAtOnce(c) && typeof c.maxWriteReplicationIndex === "function" && typeof c.sync !== "function" && typeof c.batch === "function" ? tursoBatch(c, false) : undefined),
};

/** A Durable Object's `ctx.storage.sql`. */
export const durableObject: Driver<"sqlite"> = {
  label: "a Durable Object's ctx.storage.sql",
  sync(c, q, bound) {
    if (typeof c.exec !== "function" || typeof c.prepare === "function" || typeof c.all === "function" || !("databaseSize" in c)) return undefined;
    const cursor = c.exec(withoutEmptyStatements(sent(q, bound.text)), ...numbers(q, bound, "A Durable Object's SQL storage binds no BigInt"));
    // The cursor's raw() skips no row; a stand-in for it may have toArray() alone.
    return typeof cursor.raw === "function" ? read(q, [...cursor.raw()], () => cursor.columnNames) : read(q, cursor.toArray(), () => undefined);
  },
};

/** The oo1 Database of @sqlite.org/sqlite-wasm. */
export const sqliteWasm: Driver<"sqlite"> = {
  label: "the oo1 Database of @sqlite.org/sqlite-wasm",
  sync(c, q, bound) {
    if (!answersAtOnce(c) || typeof c.selectObjects !== "function") return undefined;
    bound.values.forEach((v, i) => {
      if (typeof v === "number" && Number.isInteger(v) && (v >= 2 ** 63 || v < -(2 ** 63)) && !bindsReals(c)) refuse(q, i, `${v}, a whole number past 2^63, which this SQLite Wasm binds as a 64-bit integer that wraps around, so it would store another number: SQLite Wasm 3.55.0 and later bind it as a REAL.`);
    });
    return stepped(c.prepare(sent(q, bound.text)), "finalize", q, bound, (st) => st.get([]));
  },
};

const real = /* @__PURE__ */ new WeakMap<object, boolean>();
/** Whether a SQLite Wasm binds a whole number past 2^63 as a REAL, asked of it once. */
function bindsReals(db: AnyClient): boolean {
  if (!real.has(db)) {
    const st = db.prepare("select typeof(?)");
    try {
      st.bind([2 ** 63]);
      st.step();
      real.set(db, st.get([])[0] === "real");
    } finally {
      st.finalize();
    }
  }
  return real.get(db)!;
}

/** A statement read row by row, then released after its one run. */
function stepped(st: AnyClient, release: string, q: Q, bound: Bound, row: (st: AnyClient) => unknown[]): unknown[] {
  try {
    // bind() refuses an array, even an empty one, on a statement that has no parameters.
    if (bound.values.length) st.bind(bound.values);
    const rows: unknown[][] = [];
    while (st.step()) rows.push(row(st));
    return read(q, rows, () => st.getColumnNames(), true);
  } finally {
    st[release]();
  }
}

/** sql.js's Database. */
export const sqlJs: Driver<"sqlite"> = {
  label: "a sql.js database",
  sync(c, q, bound) {
    if (!answersAtOnce(c) || typeof c.getRowsModified !== "function") return undefined;
    if (!current(c)) throw new TypeError("This sql.js binds a BigInt as its text and throws SQLite's errors with no code: Reylo takes sql.js 1.17.0 or later.");
    return stepped(c.prepare(sent(q, bound.text)), "free", q, bound, (st) => st.get(null, { useBigInt: true }));
  },
};

const checked = /* @__PURE__ */ new WeakMap<object, boolean>();
/** Whether a sql.js binds a BigInt as an INTEGER and gives its errors a code, asked of it once. */
function current(db: AnyClient): boolean {
  if (!checked.has(db)) {
    const st = db.prepare("select typeof(?)");
    let ok: boolean;
    try {
      st.bind([0n]);
      st.step();
      ok = st.get()[0] === "integer";
    } finally {
      st.free();
    }
    try {
      if (ok) db.prepare("select from").free();
    } catch (e) {
      ok = (e as { code?: unknown }).code === "SQLITE_ERROR";
    }
    checked.set(db, ok);
  }
  return checked.get(db)!;
}

/** The values for a client that binds no BigInt: each as a number where one holds it, else as its digits for a BIGINT column's parameter, which SQLite stores as that integer. */
const numbers = (q: Q, bound: Bound, why: string): unknown[] =>
  bound.values.map((v, i) => {
    if (typeof v !== "bigint") return v;
    if (Number.isSafeInteger(Number(v))) return Number(v);
    return bound.wide?.includes(i) ? String(v) : refuse(q, i, `${v}, past 2^53 - 1, where a number stops being exact, and ${why}: pass it as a string of digits, which SQLite stores as that integer in an INTEGER column.`);
  });

/** Cloudflare D1's database and sessions, and Drizzle's own statements over one, which have all() alone. */
export const d1: Driver<"sqlite"> = {
  label: "a Cloudflare D1 database",
  batchLabel: "a Cloudflare D1 database or session",
  run(c, q, bound) {
    if (!isD1(c)) return undefined;
    const st = c.prepare(sent(q, bound.text));
    if (typeof st.bind === "function") return d1Bound(st, q, bound).all().then((r: any) => read(q, r.results ?? r, () => undefined));
    return st.all(...bound.values).then((rows: unknown[]) => read(q, rows, () => undefined));
  },
  batch: (c) =>
    isD1(c) && typeof c.batch === "function"
      ? {
          statement(q, bound) {
            const st = c.prepare(sent(q, bound.text));
            if (typeof st.first !== "function") throw new TypeError("batch() takes a Cloudflare D1 database or session, whose statements have first(): this client's have none.");
            return d1Bound(st, q, bound);
          },
          run: (statements) => c.batch(statements),
          rows: (q, r: any) => read(q, r.results, () => undefined),
        }
      : undefined,
};
const isD1 = (c: AnyClient) => typeof c.prepare === "function" && typeof c.unsafe !== "function" && typeof c.execute !== "function" && !(typeof c.all === "function" && typeof c.exec === "function") && typeof c.getDatabaseInstance !== "function" && !isTurso(c) && !answersAtOnce(c);

function d1Bound(st: AnyClient, q: Q, bound: Bound): AnyClient {
  finite(q, bound, "which D1 sends as null: pass a finite number, or run the statement on another SQLite driver.");
  return (st as Record<string, any>).bind(...numbers(q, bound, "D1 binds no BigInt"));
}
const finite = (q: Q, bound: Bound, why: string) =>
  bound.values.forEach((v, i) => {
    if (v === Infinity || v === -Infinity) refuse(q, i, `${v}, ${why}`);
  });

/** @libsql/client's Client and Transaction. */
export const libsql: Driver<"sqlite"> = {
  label: "an @libsql/client client",
  batchLabel: "@libsql/client's Client or Transaction",
  run: (c, q, bound) => (isLibsql(c) ? c.execute({ sql: sent(q, bound.text), args: bound.values }).then((r: LibsqlResult) => libsqlRows(q, r)) : undefined),
  batch: (c) =>
    isLibsql(c) && typeof c.batch === "function"
      ? {
          statement: (q, bound) => ({ readOnly: q.readOnly, statement: { sql: sent(q, bound.text), args: bound.values } }),
          run: (statements) => c.batch((statements as Batched[]).map((s) => s.statement), mode(statements as Batched[])),
          rows: (q, r) => libsqlRows(q, r as LibsqlResult),
        }
      : undefined,
};
const isLibsql = (c: AnyClient) => typeof c.unsafe !== "function" && typeof c.execute === "function" && !isTurso(c);
type LibsqlResult = { rows: ArrayLike<unknown>[]; columns?: string[] };
/** libSQL's rows are objects that hold their values by place too. */
const libsqlRows = (q: Q, { rows, columns }: LibsqlResult) => read(q, columns && rows[0]?.length === columns.length ? rows.map((row) => Array.from(row)) : (rows as unknown[]), () => columns);
type Batched = { readonly readOnly?: 1 | undefined; readonly statement: { readonly sql: string; readonly args: unknown[] } };
const mode = (statements: readonly Batched[]) => (statements.every((s) => s.readOnly) ? "read" : "write");

const tursoValues = (q: Q, bound: Bound) =>
  bound.values.forEach((v, i) => {
    if (v === 2 ** 63) refuse(q, i, "2^63 (9223372036854775808), which Turso's engine binds as 2^63 - 1 (9223372036854775807), so it would store another number.");
  });

const tursoBatch = (c: AnyClient, promised: boolean): Batcher<"sqlite"> => ({
  statement(q, bound) {
    tursoValues(q, bound);
    if (promised) finite(q, bound, "which the batch() of Turso's @tursodatabase/database refuses: run this query alone, inside db.transactionAsync().");
    return { readOnly: q.readOnly, statement: { sql: sent(q, bound.text), args: bound.values } };
  },
  run: async (statements) => c.batch((statements as Batched[]).map((s) => s.statement), { mode: mode(statements as Batched[]), raw: true }),
  rows: (q, r: any) => read(q, r.rows, () => r.columns),
});

/** Turso's own engine, @tursodatabase/database. */
export const turso: Driver<"sqlite"> = {
  label: "a @tursodatabase/database client",
  run(c, q, bound) {
    if (!isTurso(c)) return undefined;
    if (isServerless(c)) throw new TypeError("Reylo does not run on @tursodatabase/serverless, Turso Cloud's HTTP client. Pass a client from @libsql/client, made with the database's libsql:// URL.");
    tursoValues(q, bound);
    // A Transaction's statements end with it, so each is prepared for its one run and closed.
    return (async () => {
      const st = await c.prepare(sent(q, bound.text));
      try {
        st.safeIntegers?.(q.bigints === 1);
        st.raw?.(true);
        return read(q, await st.all(...bound.values), () => st.columns().map((f: { name: string }) => f.name), q.bigints === 1);
      } finally {
        st.close?.();
      }
    })();
  },
  batch: (c) => (isTurso(c) && typeof c.batch === "function" && !isServerless(c) ? tursoBatch(c, true) : undefined),
};
const isServerless = (c: AnyClient) => typeof c.reconnect === "function" || (typeof c.execute === "function" && typeof c.finish === "function");

const NO_BIGINT = "sqlite3 binds a BigInt as NULL";
/** The sqlite package, whose all() answers through a promise. */
export const sqlitePackage: Driver<"sqlite"> = {
  label: "a sqlite package database",
  run: (c, q, bound) => (typeof c.getDatabaseInstance === "function" && typeof c.unsafe !== "function" && typeof c.execute !== "function" && !isTurso(c) ? c.all(sent(q, bound.text), numbers(q, bound, NO_BIGINT)).then((rows: unknown[]) => read(q, rows, () => undefined)) : undefined),
};

/** sqlite3, whose all() answers through a callback. */
export const sqlite3: Driver<"sqlite"> = {
  label: "a sqlite3 database",
  run(c, q, bound) {
    if (typeof c.getDatabaseInstance === "function" || typeof c.all !== "function" || typeof c.exec !== "function" || typeof c.unsafe === "function" || typeof c.execute === "function" || isTurso(c)) return undefined;
    const values = numbers(q, bound, NO_BIGINT);
    return new Promise<unknown[]>((resolve, reject) => c.all(sent(q, bound.text), values, (error: Error | null, rows: unknown[]) => (error ? reject(error) : resolve(rows)))).then((rows) => read(q, rows, () => undefined));
  },
};

/** Bun.sql over SQLite. */
export const bunSqlite: Driver<"sqlite"> = {
  label: "a Bun.sql client",
  run: (c, q, bound) => (typeof c.unsafe === "function" && !isTurso(c) ? c.unsafe(sent(q, bound.text), bound.values).then((rows: unknown[]) => read(q, rows, () => undefined)) : undefined),
};

/** Effect SQL's SQLite clients, as effect(query, params) from reylo/effect passes them (src/effect.ts). */
export const effectSqlite: Driver<"sqlite"> = {
  label: "the client effect(query, params) from reylo/effect passes",
  run(c, q, bound) {
    const effect = (c as unknown as Partial<EffectSql>)[EFFECT_SQL];
    if (effect?.dialect !== "sqlite") return undefined;
    if (effect.driver === "d1") finite(q, bound, "which D1 sends as null: pass a finite number, or run the statement on another SQLite driver.");
    const values = effect.driver === "d1" || effect.driver === "sqlite-do" ? numbers(q, bound, effect.driver === "d1" ? "D1 binds no BigInt" : "A Durable Object's SQL storage binds no BigInt") : bound.values;
    return effect.raw(sent(q, bound.text), values).then((r: any) => (Array.isArray(r) ? read(q, r, () => undefined, effect.exact) : Array.isArray(r?.rows) ? libsqlRows(q, r) : read(q, r?.results ?? [], () => undefined, effect.exact)));
  },
};
