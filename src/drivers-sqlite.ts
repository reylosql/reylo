// SQLite's drivers on a statement the build resolved (src/statement.ts). Each gives every storage
// class as a JavaScript value, by place where it can, and the statement's own readers hold it to
// its column's type. A driver never mutates the app's database or changes its other statements.
import { withoutEmptyStatements } from "./empty-statements.ts";
import { going } from "./cancel.ts";
import { EFFECT_SQL, type AnyClient, type EffectSql } from "./definition.ts";
import { columnNames, refuseAt, rowBy, rowsOf, sent, type Batcher, type Bound, type Driver, type Statement } from "./statement.ts";
import { DecodeError } from "./values.ts";

type Q = Statement<"sqlite">;

/** Whether a schema change can move the statement's columns: SQLite lists anew those a `*` names, and no others, so a driver is asked a result's names for a statement that holds one alone. */
const moves = (q: Q): boolean => !q.row || q.sql.includes("*");

/** Rows by place, or as the objects a driver builds by name, which has no other form. */
function read(q: Q, rows: unknown[], names: () => readonly string[] | undefined, exact?: boolean): unknown[] {
  if (!rows.length) return [];
  let at: readonly string[] | undefined;
  if (!Array.isArray(rows[0])) {
    const first = rows[0] as Record<string, unknown>;
    // One value per row has a name SQLite made up.
    const mine = columnNames(q);
    // Its own names alone: every object answers to `constructor` and the rest of its prototype's.
    const has = (n: string) => Object.hasOwn(first, n);
    if (mine.includes("__proto__") && !has("__proto__")) throw new DecodeError("This client cannot return a column named __proto__: it builds each row by assigning each name, which sets the object's prototype and loses the value. Give the column an alias in the statement.");
    const keys = mine.length && mine.every(has) ? (mine as string[]) : Object.keys(first);
    rows = rows.map((row) => keys.map((k) => (row as Record<string, unknown>)[k]));
    at = keys;
  } else if (moves(q)) at = names();
  const name = q.composed?.name;
  if (name) at = at?.map(name);
  return rowsOf(q, rows as unknown[][], at, false, exact, q.row ? undefined : { row: rowBy(q, at!), read: at!.map(() => q.untyped!) });
}

/** A client whose prepare() makes a statement and which has none of `others`, a wrapper's or another driver's. */
const prepares = (c: AnyClient, ...others: string[]) => typeof c.prepare === "function" && !others.some((name) => typeof c[name] === "function");

/** The statements each database has prepared for Reylo, by their text: those that read every INTEGER as a BigInt apart, since a statement keeps the mode it was prepared in. */
const kept = [/* @__PURE__ */ new WeakMap<object, Map<string, Prepared>>(), /* @__PURE__ */ new WeakMap<object, Map<string, Prepared>>()] as const;
const KEPT = 500;

/** A statement prepared for Reylo, and what gives its result's names after a read. */
type Prepared = readonly [st: AnyClient, names: () => readonly string[] | undefined];

/**
 * Prepares a statement to read its rows as arrays, and every INTEGER as a BigInt where a column may need it: a mode of this statement's own, whatever the database's.
 *
 * better-sqlite3's and node:sqlite's columns() costs more than reading a row does. Where node:sqlite counts how often a statement was compiled (Node 26.8 and later), its names are kept until the count moves, since nothing changes them without compiling it again. Where it doesn't, and on better-sqlite3, `one` has the row of a query of at most one read as an object, which holds its names.
 */
function prepare(c: AnyClient, q: Q, text: string, one: unknown): Prepared {
  const st = c.prepare(text);
  // better-sqlite3 and Turso. bun:sqlite's raw() runs the statement, and its values() reads arrays (below).
  if (!one && st.reader !== false && typeof st.values !== "function") st.raw?.(true);
  st.safeIntegers?.(q.bigints === 1);
  // node:sqlite's own spellings; its numbers past 2^53 throw, so it always reads BigInts.
  st.setReadBigInts?.(true);
  st.setReturnArrays?.(!one || !!st.stat);
  let names: readonly string[] | undefined, compiled: number | undefined;
  return [st, () => {
    const now = st.stat?.("reprepare");
    if (now === undefined || now !== compiled) names = st.columns?.().map((f: { name: string }) => f.name) ?? st.columnNames;
    compiled = now;
    return names;
  }];
}

/** The values of a statement, none of them an object: these drivers read one that comes first as named parameters, and give each value after it the place before its own. */
export function placedValues(values: readonly unknown[]): readonly unknown[] {
  const plain = (v: unknown) => typeof v !== "object" || v === null || ArrayBuffer.isView(v);
  if (values.every(plain)) return values;
  return values.map((v) => {
    if (plain(v)) return v;
    // Node before 26.13 reads one of these so too.
    if (v instanceof ArrayBuffer) return new Uint8Array(v);
    throw new TypeError("SQLite takes no object as a value. Pass its text, as JSON.stringify() or toISOString() writes it.");
  });
}

/** Whether a kept statement is of the database as it was before the app closed it and opened it again, as node:sqlite's open() does. It ran nothing. A trigger may raise the same words, and its error is SQLite's, whose code is another. */
export const finalized = (error: any): boolean => error?.code === "ERR_INVALID_STATE" && /\bfinalized\b/.test(error.message);

/** better-sqlite3, node:sqlite, bun:sqlite, and the Database of libsql and of Turso's compat module, which have better-sqlite3's API. */
export const syncSqlite: Driver<"sqlite"> = {
  dialect: "sqlite",
  label: "a better-sqlite3, node:sqlite or bun:sqlite database",
  is: (c) => prepares(c, "all", "execute", "selectObjects", "getRowsModified", "withSession"),
  sync(c, q, bound) {
    // Turso's compat Database: a statement of a transaction's ends with it, so none is kept.
    const turso = typeof c.maxWriteReplicationIndex === "function";
    if (turso && typeof c.sync !== "function") tursoValues(q, bound);
    const values = placedValues(bound.values), text = sent(q, bound.text);
    const of = kept[q.bigints ?? 0];
    let statements = of.get(c);
    const known = statements?.get(text);
    let prepared = known;
    if (!prepared) {
      // An object only for a read, which can run again (below), with no column named __proto__, whose value better-sqlite3's objects lose.
      prepared = prepare(c, q, text, !turso && q.count && q.readOnly && q.row && moves(q) && !columnNames(q).includes("__proto__"));
      if (!turso) {
        if (!statements) of.set(c, (statements = new Map()));
        if (statements.size >= KEPT) statements.delete(statements.keys().next().value!);
        statements.set(text, prepared);
      }
    }
    const [st, names] = prepared;
    try {
      // better-sqlite3 refuses all() on a statement that returns no rows. Turso 0.4's `reader` throws, and its all() runs any statement.
      let reader: unknown;
      try {
        reader = st.reader;
      } catch {}
      if (reader === false) return st.run(...values), [];
      const all = () => (typeof st.values === "function" ? (st.values(...values) ?? []) : st.all(...values));
      let rows: unknown;
      try {
        rows = all();
      } catch (error) {
        // Node 22, 24 before 24.20, 25, and 26 before 26.6 count the columns before the read that compiles the statement again, so the first read of an object after a column was dropped finds a column with no name, and throws. The next finds them all.
        if (!q.readOnly || !/^Cannot get name of column/.test((error as Error).message)) throw error;
        rows = all();
      }
      const exact = q.bigints === 1 || typeof st.setReadBigInts === "function";
      if (!Array.isArray(rows)) throw new TypeError("This database answers through a promise, and this reylo() takes one that answers at once: import the one for its driver.");
      return read(q, rows, names, exact);
    } catch (error) {
      if (!known || !finalized(error)) throw error;
      statements!.clear();
      return syncSqlite.sync!(c, q, bound);
    } finally {
      if (turso) st.close?.();
    }
  },
};

/** The rows of a statement on node:sqlite one at a time, on a statement of their own, since one kept may run again before the loop ends. */
export function* iterateSqlite(c: AnyClient, q: Q, bound: Bound): Generator<unknown, void, undefined> {
  const [st, names] = prepare(c, q, sent(q, bound.text), false);
  for (const row of st.iterate(...placedValues(bound.values))) yield read(q, [row], names, true)[0];
}

/** A Durable Object's `ctx.storage`, whose `sql` runs its statements. */
export const durableObject: Driver<"sqlite"> = {
  dialect: "sqlite",
  label: "a Durable Object's ctx.storage",
  is: (c) => typeof c.sql?.exec === "function",
  sync(c, q, bound) {
    const cursor = c.sql.exec(withoutEmptyStatements(sent(q, bound.text)), ...numbers(q, bound, "A Durable Object's SQL storage binds no BigInt"));
    // The cursor's raw() skips no row; a stand-in for it may have toArray() alone.
    return typeof cursor.raw === "function" ? read(q, [...cursor.raw()], () => cursor.columnNames) : read(q, cursor.toArray(), () => undefined);
  },
};

/** The oo1 Database of @sqlite.org/sqlite-wasm. */
export const sqliteWasm: Driver<"sqlite"> = {
  dialect: "sqlite",
  label: "the oo1 Database of @sqlite.org/sqlite-wasm",
  is: (c) => prepares(c) && typeof c.selectObjects === "function",
  sync(c, q, bound) {
    bound.values.forEach((v, i) => {
      if (typeof v === "number" && Number.isInteger(v) && (v >= 2 ** 63 || v < -(2 ** 63)) && !bindsReals(c)) refuseAt(q, i, `${v}, a whole number past 2^63, which this SQLite Wasm binds as a 64-bit integer that wraps around, so it would store another number: SQLite Wasm 3.55.0 and later bind it as a REAL.`);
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
  dialect: "sqlite",
  label: "a sql.js database",
  is: (c) => prepares(c) && typeof c.getRowsModified === "function",
  sync(c, q, bound) {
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
    return bound.wide?.includes(i) ? String(v) : refuseAt(q, i, `${v}, past 2^53 - 1, where a number stops being exact, and ${why}: pass it as a string of digits, which SQLite stores as that integer in an INTEGER column.`);
  });

/** Cloudflare D1's database and sessions, and Drizzle's own statements over one, which have all() alone. */
export const d1: Driver<"sqlite"> = {
  dialect: "sqlite",
  label: "a Cloudflare D1 database or session",
  is: (c) => prepares(c, "all", "execute", "transactionAsync", "maxWriteReplicationIndex") && typeof c.batch === "function",
  run: async (c, q, bound) => read(q, (await d1Bound(c.prepare(sent(q, bound.text)), q, bound).all()).results, () => undefined),
};
export const d1Batch = (c: AnyClient): Batcher<"sqlite"> => ({
  statement: (q, bound) => d1Bound(c.prepare(sent(q, bound.text)), q, bound),
  run: (statements) => c.batch(statements),
  rows: (q, r: any) => read(q, r.results, () => undefined),
});
function d1Bound(st: AnyClient, q: Q, bound: Bound): AnyClient {
  finite(q, bound, "which D1 sends as null: pass a finite number, or run the statement on another SQLite driver.");
  return (st as Record<string, any>).bind(...numbers(q, bound, "D1 binds no BigInt"));
}
const finite = (q: Q, bound: Bound, why: string) =>
  bound.values.forEach((v, i) => {
    if (v === Infinity || v === -Infinity) refuseAt(q, i, `${v}, ${why}`);
  });

/** @libsql/client's Client and Transaction. */
export const libsql: Driver<"sqlite"> = {
  dialect: "sqlite",
  label: "an @libsql/client Client or Transaction",
  is: (c) => typeof c.execute === "function" && typeof c.executeMultiple === "function",
  run: async (c, q, bound) => libsqlRows(q, await c.execute({ sql: sent(q, bound.text), args: bound.values })),
};
export const libsqlBatch = (c: AnyClient): Batcher<"sqlite"> => ({
  statement: (q, bound) => ({ readOnly: q.readOnly, statement: { sql: sent(q, bound.text), args: bound.values } }),
  run: (statements) => c.batch((statements as Batched[]).map((s) => s.statement), mode(statements as Batched[])),
  rows: (q, r) => libsqlRows(q, r as LibsqlResult),
});
type LibsqlResult = { rows: ArrayLike<unknown>[]; columns?: string[] };
/** libSQL's rows are objects that hold their values by place too. */
const libsqlRows = (q: Q, { rows, columns }: LibsqlResult) => read(q, columns && rows[0]?.length === columns.length ? rows.map((row) => Array.from(row)) : (rows as unknown[]), () => columns);
type Batched = { readonly readOnly?: 1 | undefined; readonly statement: { readonly sql: string; readonly args: unknown[] } };
const mode = (statements: readonly Batched[]) => (statements.every((s) => s.readOnly) ? "read" : "write");

const tursoValues = (q: Q, bound: Bound) =>
  bound.values.forEach((v, i) => {
    if (v === 2 ** 63) refuseAt(q, i, "2^63 (9223372036854775808), which Turso's engine binds as 2^63 - 1 (9223372036854775807), so it would store another number.");
  });

/** Turso's batch(), which runs its statements in one transaction where it is given a mode. */
export const tursoBatch = (c: AnyClient): Batcher<"sqlite"> => ({
  statement(q, bound) {
    tursoValues(q, bound);
    finite(q, bound, "which the batch() of Turso's @tursodatabase/database refuses: run this query alone, inside db.transactionAsync().");
    return { readOnly: q.readOnly, statement: { sql: sent(q, bound.text), args: bound.values } };
  },
  async run(statements) {
    if (typeof c.batch !== "function") throw new TypeError("This @tursodatabase/database has no batch(), which it has from 0.7.0: run the queries in db.transaction().");
    return c.batch((statements as Batched[]).map((s) => s.statement), { mode: mode(statements as Batched[]), raw: true });
  },
  rows: (q, r: any) => read(q, r.rows, () => r.columns),
});

/** Turso's own engine, @tursodatabase/database. */
export const turso: Driver<"sqlite"> = {
  dialect: "sqlite",
  label: "a @tursodatabase/database database or transaction",
  is(c) {
    // Its connection, and the transaction it hands a callback, have the same methods, but its all() takes the values as one array, and spread into it binds the first alone.
    if (typeof c.reconnect === "function" || (typeof c.execute === "function" && typeof c.finish === "function")) throw new TypeError("Reylo does not run on @tursodatabase/serverless, Turso Cloud's HTTP client. Pass a client from @libsql/client, made with the database's libsql:// URL, to reylo/adapters/libsql.");
    return prepares(c, "each") && typeof c.exec === "function" && typeof c.all === "function";
  },
  run(c, q, bound) {
    tursoValues(q, bound);
    // A Transaction's statements end with it, so each is prepared for its one run and closed.
    return (async () => {
      const prepared: any = c.prepare(sent(q, bound.text));
      // Waited for only where it is a promise, so that a rollback the app sends next follows this.
      const st = typeof prepared.then === "function" ? await prepared : prepared;
      try {
        st.safeIntegers?.(q.bigints === 1);
        st.raw?.(true);
        return read(q, await st.all(...bound.values), () => st.columns().map((f: { name: string }) => f.name), q.bigints === 1);
      } finally {
        st.close?.();
      }
    })();
  },
};

const NO_BIGINT = "sqlite3 binds a BigInt as NULL";
/** What `f` sends on a sqlite3 database, after every statement before it: the driver runs them side by side otherwise, in any order. */
export const inOrder = <T>(db: AnyClient, f: () => T): T => {
  if (typeof db?.serialize !== "function") return f();
  let sent!: T;
  db.serialize(() => void (sent = f()));
  return sent;
};
/** The sqlite package, whose all() answers through a promise. */
export const sqlitePackage: Driver<"sqlite"> = {
  dialect: "sqlite",
  label: "a sqlite package database",
  is: (c) => typeof c.getDatabaseInstance === "function",
  run: async (c, q, bound) => read(q, await inOrder(c.getDatabaseInstance(), () => c.all(sent(q, bound.text), numbers(q, bound, NO_BIGINT))), () => undefined),
};

/** sqlite3, whose all() answers through a callback. */
export const sqlite3: Driver<"sqlite"> = {
  dialect: "sqlite",
  label: "a sqlite3 database",
  is: (c) => typeof c.all === "function" && typeof c.each === "function" && typeof c.getDatabaseInstance !== "function",
  run(c, q, bound) {
    const values = numbers(q, bound, NO_BIGINT);
    return new Promise<unknown[]>((resolve, reject) => inOrder(c, () => c.all(sent(q, bound.text), values, (error: Error | null, rows: unknown[]) => (error ? reject(error) : resolve(rows))))).then((rows) => read(q, rows, () => undefined));
  },
};

/** Bun.sql over SQLite. */
export const bunSqlite: Driver<"sqlite"> = {
  dialect: "sqlite",
  label: "a Bun.sql client",
  is: (c) => typeof c.unsafe === "function" && typeof c.commitDistributed === "function",
  run: async (c, q, bound) => read(q, await going(c.unsafe(sent(q, bound.text), bound.values)), () => undefined),
};

/** Effect SQL's SQLite clients, as effect(query, params) from reylo/effect passes them (src/effect.ts). */
export const effectSqlite: Driver<"sqlite"> = {
  dialect: "sqlite",
  label: "the client effect(query, params) from reylo/effect passes",
  is: (c) => EFFECT_SQL in c,
  run(c, q, bound) {
    const effect = (c as unknown as EffectSql)[EFFECT_SQL] as Extract<EffectSql[typeof EFFECT_SQL], { dialect: "sqlite" }>;
    if (effect.driver === "d1") finite(q, bound, "which D1 sends as null: pass a finite number, or run the statement on another SQLite driver.");
    const values = effect.driver === "d1" || effect.driver === "sqlite-do" ? numbers(q, bound, effect.driver === "d1" ? "D1 binds no BigInt" : "A Durable Object's SQL storage binds no BigInt") : bound.values;
    return effect.raw(sent(q, bound.text), values).then((r: any) => (Array.isArray(r) ? read(q, r, () => undefined, effect.exact) : Array.isArray(r?.rows) ? libsqlRows(q, r) : read(q, r?.results ?? [], () => undefined, effect.exact)));
  },
};
