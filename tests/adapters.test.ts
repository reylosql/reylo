import { describe, test } from "node:test";
import assert from "node:assert/strict";
import { DatabaseSync } from "node:sqlite";
import { execFileSync } from "node:child_process";
import { mkdtempSync, readdirSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createRequire } from "node:module";
import { setTimeout as sleep } from "node:timers/promises";
import { pathToFileURL } from "node:url";
import { setFlagsFromString } from "node:v8";
import { runInNewContext } from "node:vm";
import { reylo as reyloSqlite, type Transaction as SqliteTransaction } from "../src/adapters/node-sqlite.ts";
import { reylo as reyloPg, type Client as PgClient, type Transaction as PgTransaction } from "../src/adapters/pg.ts";
import { defineQuery, TransactionError, type PostgresQueryError, type Query, type QueryColumns, type SqliteQueryError } from "../src/index.ts";
import type { Dialect } from "../src/definition.ts";
import { columnKind } from "../src/values.ts";
import { field, pg as postgresType, record } from "./descriptors.ts";
import { driver, mysqlDatabase, mysqlLive, PG, pgLive, postgresDatabase, sqliteWasm, DRIVERS } from "./helpers.ts";

// What every adapter's transaction() holds, on the real driver and a live database, each row read
// from outside on a connection of its own: a commit keeps the writes and nothing else does, a
// callback that returns after the database gave the transaction up is an error and never a success,
// a nested one undoes itself alone, and nothing runs past a transaction's end.

/** One connection an app may open a transaction on itself, and a statement sent on it as the app sends one. */
type Held = (use: (connection: any, say: (sql: string) => unknown) => Promise<void>) => Promise<unknown>;
type Open = { client: any; /** The connection an app holds, or why it holds none. */ held: Held | string; rows(): Promise<string[]>; /** Empties the table, from outside. */ empty(): Promise<unknown>; close(): Promise<unknown> };
type Case = { name: string; subpath: string; dialect: Dialect; skip: string | false; sync?: true; open(): Promise<Open> };

const SCHEMA = "create table t (id int primary key, name varchar(20) not null)";

/** The statements, written by hand in each dialect. */
function queries(dialect: Dialect) {
  const p = (n: number) => (dialect === "postgres" ? `$${n}` : "?");
  const id = { type: { kind: "integer", bits: 32, label: "int" } as never, kind: "int", nullable: false }, name = { type: { kind: "string", label: "text" } as never, kind: "text", nullable: false };
  /** The places of the placeholders in `sql`, as a build step writes them. */
  const marks = (sql: string) => [...sql.matchAll(/\?|\$\d/g)].map((m) => [m.index, m.index + m[0].length] as const);
  const add = `insert into t (id, name) values (${p(1)}, ${p(2)})`, get = `select id, name from t where id = ${p(1)}`;
  return {
    add: defineQuery<{ id: number; name: string }, never, "none", Dialect>({ dialect, source: "add.sql", sql: add, marks: marks(add), params: ["id", "name"], inputs: { id, name }, columns: [], cardinality: "none" }),
    get: defineQuery<{ id: number }, { id: number; name: string }, "maybeOne", Dialect>({ dialect, source: "get.sql", sql: get, marks: marks(get), params: ["id"], inputs: { id }, columns: [["id", "int"], ["name", "text"]], cardinality: "maybeOne", readOnly: true }),
    only: defineQuery<{}, { id: number }, "one", Dialect>({ dialect, source: "only.sql", sql: "select id from t", params: [], columns: [["id", "int"]], cardinality: "one", readOnly: true }),
  } as any;
}

let databases = 0;
/** A connection a pool lends until it is released. */
const lent = (take: () => Promise<any>, say: (c: any, sql: string) => unknown): Held => async (use) => {
  const c = await take();
  try {
    await use(c, (sql) => say(c, sql));
  } finally {
    await c.release();
  }
};
/** The client itself, which is one connection. */
const itself = (c: any, say: (sql: string) => unknown): Held => (use) => use(c, say);
const LENDS = "each statement runs on a connection the client picks";
const pg = (name: string, subpath: string, make: (url: string) => Promise<Omit<Open, "rows" | "empty">>): Case => ({
  name, subpath, dialect: "postgres", skip: pgLive,
  async open() {
    const db = await postgresDatabase(`reylo_adapters_${++databases}`, SCHEMA);
    const own = await make(db.url);
    const outside = driver("postgres")(db.url, { max: 1 });
    return { ...own, rows: async () => [...(await outside`select name from t order by id`)].map((r: any) => r.name), empty: () => outside`delete from t`, close: async () => (await own.close(), await outside.end(), await db.drop()) };
  },
});
const my = (name: string, subpath: string, make: (url: string) => Promise<Omit<Open, "rows" | "empty">>): Case => ({
  name, subpath, dialect: "mysql", skip: mysqlLive,
  async open() {
    const db = await mysqlDatabase(`reylo_adapters_${++databases}`, SCHEMA);
    const own = await make(db.url);
    const outside = await driver("mysql2/promise").createConnection(db.url);
    return { ...own, rows: async () => (await outside.query("select name from t order by id"))[0].map((r: any) => r.name), empty: () => outside.query("delete from t"), close: async () => (await own.close(), await outside.end(), await db.drop()) };
  },
});
/** A SQLite database in a file, which a second connection reads. */
const lite = (name: string, subpath: string, make: (file: string) => Promise<Omit<Open, "rows" | "empty">>, sync?: true): Case => ({
  name, subpath, dialect: "sqlite", skip: false, ...(sync && { sync }),
  async open() {
    const file = join(mkdtempSync(join(tmpdir(), "reylo-adapters-")), "app.db");
    const outside = new DatabaseSync(file);
    outside.exec(SCHEMA);
    const own = await make(file);
    return { ...own, rows: async () => outside.prepare("select name from t order by id").all().map((r: any) => r.name), empty: async () => outside.exec("delete from t"), close: async () => (await own.close(), outside.close()) };
  },
});

const PGLITE = createRequire(join(DRIVERS, "x.js"));
/** The module a package keeps at `file`, imported by its URL, the one form in which Node takes a path on Windows. */
const moduleAt = (file: string): Promise<any> => import(pathToFileURL(file).href);
const CASES: Case[] = [
  pg("pg", "pg", async (url) => {
    const pool = new (driver("pg").Pool)({ connectionString: url, max: 2 });
    return { client: pool, held: lent(() => pool.connect(), (c, sql) => c.query(sql)), close: () => pool.end() };
  }),
  pg("postgres.js", "postgres", async (url) => {
    const sql = driver("postgres")(url, { max: 2, onnotice() {} });
    return { client: sql, held: lent(() => sql.reserve(), (c, text) => c.unsafe(text)), close: () => sql.end() };
  }),
  pg("pg-promise", "pg-promise", async (url) => {
    const db = driver("pg-promise")({ noWarnings: true })(url);
    return { client: db, held: (use) => db.task((t: any) => use(t, (sql) => t.none(sql))), close: () => db.$pool.end() };
  }),
  pg("Slonik", "slonik", async (url) => {
    const { createPool, sql } = await import("slonik");
    const pool = await createPool(url, { maximumPoolSize: 2 });
    const raw = (text: string) => sql.unsafe(Object.freeze(Object.assign([text], { raw: Object.freeze([text]) })) as unknown as TemplateStringsArray);
    return { client: pool, held: (use) => pool.connect((c) => use(c, (text) => c.query(raw(text)))), close: () => pool.end() };
  }),
  pg("Knex on pg", "knex", async (url) => {
    const knex = driver("knex")({ client: "pg", connection: url });
    return { client: knex, held: LENDS, close: () => knex.destroy() };
  }),
  pg("Drizzle over pg", "pg", async (url) => {
    const pool = new (driver("pg").Pool)({ connectionString: url, max: 2 });
    return { client: driver("drizzle-orm/node-postgres").drizzle({ client: pool }), held: LENDS, close: () => pool.end() };
  }),
  pg("Drizzle Postgres", "drizzle", async (url) => {
    const pool = driver("drizzle-orm/postgres/client").createPool({ url, max: 2 });
    return { client: pool, held: async (use) => { const { client, release } = await pool.connect(); try { await use(client, (sql) => client.query(sql)); } finally { release(); } }, close: () => pool.end() };
  }),
  {
    name: "PGlite", subpath: "pglite", dialect: "postgres", skip: false,
    async open() {
      const { PGlite } = await moduleAt(PGLITE.resolve("@electric-sql/pglite").replace(/\.cjs$/, ".js"));
      const db = new PGlite();
      await db.exec(SCHEMA);
      return { client: db, held: itself(db, (sql) => db.exec(sql)), rows: async () => (await db.query("select name from t order by id")).rows.map((r: any) => r.name), empty: () => db.exec("delete from t"), close: () => db.close() };
    },
  },
  my("mysql2", "mysql2", async (url) => {
    const pool = driver("mysql2/promise").createPool({ uri: url, connectionLimit: 2 });
    return { client: pool, held: lent(() => pool.getConnection(), (c, sql) => c.query(sql)), close: () => pool.end() };
  }),
  my("mysql2's callback API", "mysql2", async (url) => {
    const pool = driver("mysql2").createPool({ uri: url, connectionLimit: 2 });
    return { client: pool, held: lent(() => new Promise((resolve, reject) => pool.getConnection((e: unknown, c: any) => (e ? reject(e) : resolve(c)))), (c, sql) => c.promise().query(sql)), close: () => new Promise((resolve) => pool.end(resolve)) };
  }),
  my("mysql2 through Hyperdrive", "mysql2-hyperdrive", async (url) => {
    const pool = driver("mysql2/promise").createPool({ uri: url, connectionLimit: 2 });
    return { client: pool, held: lent(() => pool.getConnection(), (c, sql) => c.query(sql)), close: () => pool.end() };
  }),
  my("mariadb", "mariadb", async (url) => {
    const pool = driver("mariadb").createPool(url.replace("mysql:", "mariadb:") + "?connectionLimit=2");
    return { client: pool, held: lent(() => pool.getConnection(), (c, sql) => c.query(sql)), close: () => pool.end() };
  }),
  my("Knex on mysql2", "knex", async (url) => {
    const knex = driver("knex")({ client: "mysql2", connection: url });
    return { client: knex, held: LENDS, close: () => knex.destroy() };
  }),
  lite("better-sqlite3", "better-sqlite3", async (file) => {
    const db = new (driver("better-sqlite3"))(file);
    return { client: db, held: itself(db, (sql) => db.exec(sql)), close: async () => db.close() };
  }, true),
  lite("node:sqlite", "node-sqlite", async (file) => {
    const db = new DatabaseSync(file);
    return { client: db, held: itself(db, (sql) => db.exec(sql)), close: async () => db.close() };
  }, true),
  lite("Drizzle over better-sqlite3", "better-sqlite3", async (file) => {
    const db = new (driver("better-sqlite3"))(file);
    return { client: driver("drizzle-orm/better-sqlite3").drizzle({ client: db }), held: itself(driver("drizzle-orm/better-sqlite3").drizzle({ client: db }), (sql) => db.exec(sql)), close: async () => db.close() };
  }, true),
  {
    name: "sql.js", subpath: "sql.js", dialect: "sqlite", skip: false, sync: true,
    async open() {
      const db = new (await driver("sql.js")()).Database();
      db.exec(SCHEMA);
      return { client: db, held: itself(db, (sql) => db.exec(sql)), rows: async () => (db.exec("select name from t order by id")[0]?.values ?? []).map((r: any) => r[0]), empty: async () => db.exec("delete from t"), close: async () => db.close() };
    },
  },
  {
    name: "SQLite Wasm", subpath: "sqlite-wasm", dialect: "sqlite", skip: false, sync: true,
    async open() {
      const db = new (await sqliteWasm()).oo1.DB(":memory:");
      db.exec(SCHEMA);
      return { client: db, held: itself(db, (sql) => db.exec(sql)), rows: async () => db.selectObjects("select name from t order by id").map((r: any) => r.name), empty: async () => db.exec("delete from t"), close: async () => db.close() };
    },
  },
  lite("sqlite3", "sqlite3", async (file) => {
    const db = new (driver("sqlite3").Database)(file);
    return { client: db, held: itself(db, (sql) => new Promise<void>((resolve, reject) => db.exec(sql, (e: unknown) => (e ? reject(e) : resolve())))), close: () => new Promise((resolve) => db.close(resolve)) };
  }),
  lite("sqlite", "sqlite", async (file) => {
    const db = await driver("sqlite").open({ filename: file, driver: driver("sqlite3").Database });
    return { client: db, held: itself(db, (sql) => db.exec(sql)), close: () => db.close() };
  }),
  lite("Knex on better-sqlite3", "knex", async (file) => {
    const knex = driver("knex")({ client: "better-sqlite3", connection: { filename: file }, useNullAsDefault: true });
    return { client: knex, held: LENDS, close: () => knex.destroy() };
  }),
  lite("@libsql/client", "libsql", async (file) => {
    const { createClient } = await moduleAt(PGLITE.resolve("@libsql/client").replace("lib-cjs", "lib-esm"));
    const client = createClient({ url: `file:${file}` });
    return { client, held: LENDS, close: async () => client.close() };
  }),
  {
    // Turso's engine keeps a file to one process and reads no other's writes, so its own database is the reader.
    name: "Turso", subpath: "turso", dialect: "sqlite", skip: false,
    async open() {
      const { connect } = await moduleAt(PGLITE.resolve("@tursodatabase/database"));
      const db = await connect(":memory:");
      await db.exec(SCHEMA);
      return { client: db, held: itself(db, (sql) => db.exec(sql)), rows: async () => (await db.all("select name from t order by id")).map((r: any) => r.name), empty: () => db.exec("delete from t"), close: () => db.close() };
    },
  },
];

const named = (name: string): Case => CASES.find((c) => c.name === name)!;

type Own = Case & Open & { db: any; q: any; reylo: any };
type Check = { what: string; run(own: Own): Promise<void>; only: (c: Case) => boolean };
const CHECKS: Check[] = [];
/** A check of every adapter, or of those `only` picks. */
const each = (what: string, run: Check["run"], only: Check["only"] = () => true) => void CHECKS.push({ what, run, only });
const failed = async (run: () => unknown): Promise<any> => {
  try {
    await run();
  } catch (error) {
    return error;
  }
  throw new assert.AssertionError({ message: "nothing was thrown" });
};
// A synchronous adapter's callback answers at once, so each body is written for both: `f` returns the last call.
const boom = new Error("the callback's own");

each("run and try give results at once or by promise, and an error as a value", async ({ db, q, sync }) => {
  const added = db.run(q.add, { id: 1, name: "a" });
  assert.equal(added instanceof Promise, !sync);
  assert.equal(await added, undefined);
  assert.deepEqual(await db.run(q.get, { id: 1 }), { id: 1, name: "a" });
  assert.equal(await db.run(q.get, { id: 2 }), null);
  assert.deepEqual(await db.try(q.get, { id: 1 }), { value: { id: 1, name: "a" } });
  const { error, value } = await db.try(q.add, { id: 1, name: "b" });
  assert.equal(value, undefined);
  assert.equal(error.name, "QueryError");
  // A value Reylo refuses is thrown, and names the file.
  assert.match((await failed(() => db.try(q.get, { id: null }))).message, /^get\.sql: Parameter "id" is null/);
  await db.run(q.add, { id: 2, name: "b" });
  assert.match((await failed(() => db.run(q.only))).message, /^only\.sql: Expected exactly one row, got 2$/);
});

each("a transaction commits what its callback did, and a throw undoes it and passes on", async ({ db, q, rows, sync }) => {
  const kept = db.transaction(sync ? (tx: any) => (tx.run(q.add, { id: 1, name: "a" }), tx.run(q.get, { id: 1 }).name) : async (tx: any) => {
    await tx.run(q.add, { id: 1, name: "a" });
    return (await tx.run(q.get, { id: 1 })).name;
  });
  assert.equal(await kept, "a");
  assert.deepEqual(await rows(), ["a"]);
  const thrown = await failed(() => db.transaction(sync ? (tx: any) => { tx.run(q.add, { id: 2, name: "b" }); throw boom; } : async (tx: any) => { await tx.run(q.add, { id: 2, name: "b" }); throw boom; }));
  assert.equal(thrown, boom);
  assert.deepEqual(await rows(), ["a"]);
  // The connection is as it was: another transaction runs on it.
  await db.transaction((tx: any) => tx.run(q.add, { id: 3, name: "c" }));
  assert.deepEqual(await rows(), ["a", "c"]);
});

each("a nested transaction that fails undoes itself alone, and the one around it commits", async ({ db, q, rows, sync }) => {
  await db.run(q.add, { id: 1, name: "a" });
  const seen: unknown[] = [];
  if (sync)
    db.transaction((tx: any) => {
      tx.run(q.add, { id: 2, name: "b" });
      try { tx.transaction((own: any) => { own.run(q.add, { id: 3, name: "c" }); own.run(q.add, { id: 1, name: "again" }); }); } catch (e) { seen.push(e); }
      tx.transaction((own: any) => { own.run(q.add, { id: 4, name: "d" }); own.transaction((deep: any) => deep.run(q.add, { id: 5, name: "e" })); });
    });
  else
    await db.transaction(async (tx: any) => {
      await tx.run(q.add, { id: 2, name: "b" });
      await tx.transaction(async (own: any) => { await own.run(q.add, { id: 3, name: "c" }); await own.run(q.add, { id: 1, name: "again" }); }).catch((e: unknown) => seen.push(e));
      await tx.transaction(async (own: any) => { await own.run(q.add, { id: 4, name: "d" }); await own.transaction((deep: any) => deep.run(q.add, { id: 5, name: "e" })); });
    });
  assert.equal(seen.length, 1);
  assert.ok(!(seen[0] instanceof TransactionError), "the statement's own error");
  assert.deepEqual(await rows(), ["a", "b", "d", "e"]);
});

each("a failed statement the callback goes on past: after try() the transaction keeps the rest, and after a caught run() Postgres keeps nothing and says so", async ({ db, q, rows, sync, dialect }) => {
  await db.run(q.add, { id: 1, name: "a" });
  for (const [id, fail] of [[2, (tx: any) => tx.try(q.add, { id: 1, name: "again" })], [3, (tx: any) => { try { return Promise.resolve(tx.run(q.add, { id: 1, name: "again" })).catch(() => {}); } catch {} }]] as const) {
    const run = () => db.transaction(sync ? (tx: any) => { tx.run(q.add, { id, name: `n${id}` }); fail(tx); return "done"; } : async (tx: any) => { await tx.run(q.add, { id, name: `n${id}` }); await fail(tx); return "done"; });
    if (dialect !== "postgres" || id === 2) {
      assert.equal(await run(), "done");
      continue;
    }
    const error = await failed(run);
    assert.ok(error instanceof TransactionError, String(error));
    // Slonik wraps pg's own error.
    const cause = error.cause as Error & { cause?: Error };
    assert.match(`${cause.message} ${cause.cause?.message}`, /duplicate key/);
  }
  assert.deepEqual(await rows(), dialect === "postgres" ? ["a", "n2"] : ["a", "n2", "n3"]);
});

each("try() in a transaction gives the database's error back as a value, on the statement alone, at any depth and beside other calls", async ({ db, q, rows }) => {
  await db.run(q.add, { id: 1, name: "a" });
  await db.transaction(async (tx: any) => {
    const settled = await Promise.all([2, 1, 3, 1].map((id) => tx.try(q.add, { id, name: `n${id}` })));
    assert.deepEqual(settled.map((r: any) => (r.error ? r.error.name : "added")), ["added", "QueryError", "added", "QueryError"]);
    await tx.transaction(async (own: any) => {
      assert.ok((await own.try(q.add, { id: 2, name: "again" })).error);
      assert.deepEqual(await own.try(q.get, { id: 3 }), { value: { id: 3, name: "n3" } });
      await own.run(q.add, { id: 4, name: "n4" });
    });
    // A value Reylo refuses, and a row count that is off, are no error of the database's: they reject, and end nothing.
    await assert.rejects(tx.try(q.get, { id: null }), /^TypeError: get\.sql: Parameter "id" is null/);
    await assert.rejects(tx.try(q.only), /^Error: only\.sql: Expected exactly one row, got 4$/);
    await tx.run(q.add, { id: 5, name: "n5" });
  });
  assert.deepEqual(await rows(), ["a", "n2", "n3", "n4", "n5"]);
}, (c) => !c.sync);

each("nothing runs on a transaction past its end", async ({ db, q, rows, sync }) => {
  let late: any;
  await db.transaction((tx: any) => { late = tx; return tx.run(q.add, { id: 1, name: "a" }); });
  for (const call of [() => late.run(q.add, { id: 2, name: "late" }), () => late.try(q.add, { id: 2, name: "late" }), () => late.transaction((own: any) => own.run(q.add, { id: 2, name: "late" }))]) {
    assert.match((await failed(call)).message, /^This transaction has ended/);
  }
  if (sync) {
    // An async callback would leave its writes past the first await outside the transaction.
    const writes: Promise<unknown>[] = [];
    const error = await failed(() => db.transaction((tx: any) => {
      const work = (async () => { tx.run(q.add, { id: 3, name: "before" }); await null; tx.run(q.add, { id: 4, name: "after" }); })();
      writes.push(work.catch((e) => e));
      return work;
    }));
    assert.ok(error instanceof TransactionError);
    assert.match(error.message, /its callback returned a promise/);
    assert.match(String(await writes[0]), /This transaction has ended/);
  }
  assert.deepEqual(await rows(), ["a"]);
});

each("nested transactions started at once take turns, and each undoes its own work alone", async ({ db, q, rows }) => {
  await db.run(q.add, { id: 100, name: "z" });
  const settled = await db.transaction((tx: any) =>
    Promise.allSettled([1, 2, 3, 4, 5, 6].map((id) => tx.transaction(async (own: any) => {
      await own.run(q.add, { id, name: `n${id}` });
      await sleep(id % 3);
      if (id % 2) await own.run(q.add, { id: 100, name: "again" });
    }))),
  );
  assert.deepEqual(settled.map((s: any) => s.status), ["rejected", "fulfilled", "rejected", "fulfilled", "rejected", "fulfilled"]);
  assert.deepEqual(await rows(), ["n2", "n4", "n6", "z"]);
}, (c) => !c.sync);

each("a statement started beside a nested transaction, or beside a try(), is no part of it, whatever the driver sends first", async ({ db, q, rows }) => {
  await db.run(q.add, { id: 100, name: "z" });
  await db.transaction(async (tx: any) => {
    const settled = await Promise.allSettled([
      tx.run(q.add, { id: 1, name: "a" }),
      tx.transaction(async (own: any) => { await own.run(q.add, { id: 2, name: "undone" }); throw boom; }),
      tx.run(q.add, { id: 3, name: "c" }),
      tx.try(q.add, { id: 100, name: "again" }),
      tx.run(q.add, { id: 4, name: "d" }),
      tx.run(q.add, { id: 5, name: "e" }),
    ]);
    assert.deepEqual(settled.map((s) => s.status), ["fulfilled", "rejected", "fulfilled", "fulfilled", "fulfilled", "fulfilled"]);
  });
  assert.deepEqual(await rows(), ["a", "c", "d", "e", "z"]);
}, (c) => !c.sync);

each("a callback that throws rejects the call whatever it threw, and is run once", async ({ db, sync }) => {
  // `undefined` too, and an error of the code a driver of its own might try the transaction again on.
  for (const thrown of [undefined, Object.assign(new Error("could not serialize access"), { code: "40001" })]) {
    let runs = 0, rejected = false;
    try {
      await db.transaction(sync ? () => { runs++; throw thrown; } : async () => { runs++; throw thrown; });
    } catch {
      rejected = true;
    }
    assert.deepEqual([rejected, runs], [true, 1]);
  }
});

each("a call the callback did not await is part of the transaction, and so is its failure", async ({ db, q, rows }) => {
  await db.transaction(async (tx: any) => { void tx.run(q.add, { id: 1, name: "a" }); });
  assert.deepEqual(await rows(), ["a"]);
  await failed(() => db.transaction(async (tx: any) => { await tx.run(q.add, { id: 2, name: "b" }); void tx.run(q.add, { id: 1, name: "again" }); }));
  assert.deepEqual(await rows(), ["a"]);
}, (c) => !c.sync);

each("a call on the transaction around, from inside the one it waits for, is refused rather than left to wait for itself", async ({ db, q, rows }) => {
  const errors: any[] = [];
  await db.transaction(async (tx: any) => {
    await tx.transaction(async (own: any) => {
      await sleep(1);
      errors.push(await tx.run(q.add, { id: 1, name: "a" }).catch((e: unknown) => e), await tx.transaction((o: any) => o.run(q.add, { id: 2, name: "b" })).catch((e: unknown) => e));
      await own.run(q.add, { id: 3, name: "c" });
    });
    await tx.run(q.add, { id: 4, name: "d" });
  });
  for (const e of errors) assert.ok(e instanceof TransactionError && /was made inside a transaction on its own connection/.test(e.message), String(e));
  assert.deepEqual(await rows(), ["c", "d"]);
}, (c) => !c.sync);

each("on one connection, a call made while a transaction is open waits for it, and no rollback undoes it", async ({ reylo, held, q, rows }) => {
  if (typeof held === "string") return;
  await held(async (own) => {
    const db = reylo(own), other = reylo(own);
    const work = db.transaction(async (tx: any) => { await tx.run(q.add, { id: 1, name: "undone" }); await sleep(5); throw boom; });
    await Promise.all([assert.rejects(work, boom), other.run(q.add, { id: 2, name: "kept" }), db.transaction((tx: any) => tx.run(q.add, { id: 3, name: "too" }))]);
    assert.deepEqual(await rows(), ["kept", "too"]);
  });
}, (c) => !c.sync);

each("a connection the app gives back with a transaction still running on it is lent again once that has ended, so that the next request's writes are no part of it", async ({ reylo, held, q, rows }) => {
  if (typeof held === "string") return;
  const written = Promise.withResolvers<void>(), resume = Promise.withResolvers<void>();
  let left!: Promise<unknown>;
  try {
    await held(async (own) => {
      left = reylo(own).transaction(async (tx: any) => {
        await tx.run(q.add, { id: 1, name: "undone" });
        written.resolve();
        await resume.promise;
        await tx.run(q.add, { id: 2, name: "undone" });
        throw boom;
      });
      await Promise.race([written.promise, left]);
    });
    // Each pool has two connections. The next request can finish while the first is still open.
    await held(async (_, say) => { await say("insert into t (id, name) values (3, 'kept')"); });
  } finally {
    resume.resolve();
  }
  await assert.rejects(left);
  assert.deepEqual(await rows(), ["kept"]);
  // Its connections are as they were.
  await Promise.all([4, 5].map((id) => held((own) => reylo(own).transaction((tx: any) => tx.run(q.add, { id, name: `n${id}` })))));
  assert.deepEqual(await rows(), ["kept", "n4", "n5"]);
  // A SQLite client and PGlite are one connection, never lent. pg-promise and Drizzle's own client run a transaction of theirs, and keep the release from the connection they lend.
}, (c) => c.dialect !== "sqlite" && !["PGlite", "pg-promise", "Drizzle Postgres"].includes(c.name));

each("on one connection, statements started before a transaction are no part of it", async ({ reylo, held, q, rows }) => {
  if (typeof held === "string") return;
  await held(async (own) => {
    const db = reylo(own);
    const undone = [db.run(q.add, { id: 1, name: "a" }), db.run(q.add, { id: 2, name: "b" }), db.transaction(async (tx: any) => { await tx.run(q.add, { id: 3, name: "undone" }); throw boom; })];
    assert.deepEqual((await Promise.allSettled(undone)).map((s) => s.status), ["fulfilled", "fulfilled", "rejected"]);
    assert.deepEqual(await rows(), ["a", "b"]);
  });
}, (c) => !c.sync);

each("in a transaction of the app's own, calls made together leave nothing behind its rollback, whatever ended them early", async ({ reylo, held, q, rows }) => {
  if (typeof held === "string") return;
  await held(async (own, say) => {
    const db = reylo(own);
    await db.run(q.add, { id: 100, name: "z" });
    const ends: [number, () => Promise<unknown>][] = [
      [10, () => db.run(q.add, { id: 100, name: "again" })],
      [20, () => new Promise((_, reject) => setImmediate(reject, boom))],
      [30, () => db.transaction(async (tx: any) => { await tx.run(q.get, { id: 1 }); throw boom; })],
    ];
    for (const [base, first] of ends) {
      await say("begin");
      const calls = [1, 2, 3].map((i) => (i === 3 ? db.try(q.add, { id: base + i, name: `left ${base + i}` }) : db.run(q.add, { id: base + i, name: `left ${base + i}` })));
      const all = Promise.all([first(), ...calls]);
      if (base === 10) calls.unshift(db.run(q.get, { id: 1 }));
      for (const call of calls) call.catch(() => {});
      await assert.rejects(all);
      await say("rollback");
      await Promise.allSettled(calls);
    }
    assert.deepEqual(await rows(), ["z"]);
  });
}, (c) => !c.sync);

test("Knex: a call whose transaction rolled back while its connection was asked for is refused, and writes nothing", { skip: pgLive }, async () => {
  const db = await postgresDatabase("reylo_adapters_knex_ended", SCHEMA);
  const knex = driver("knex")({ client: "pg", connection: db.url });
  try {
    const { reylo } = await import("../src/adapters/knex.ts");
    const trx = await knex.transaction();
    const late = reylo(trx).run(queries("postgres").add, { id: 1, name: "late" });
    const refused = assert.rejects(late, /This Knex transaction has committed or rolled back/);
    await trx.rollback();
    await refused;
    assert.equal((await knex.raw("select count(*)::int as n from t")).rows[0].n, 0);
  } finally {
    await knex.destroy();
    await db.drop();
  }
});

test("pg: once the app has rolled back, a call that waited and the rest of a nested transaction are refused, and write nothing", { skip: pgLive }, async () => {
  const db = await postgresDatabase("reylo_adapters_outlived", SCHEMA);
  const pool = new (driver("pg").Pool)({ connectionString: db.url, max: 1 });
  const borrow = lent(() => pool.connect(), (c, sql) => c.query(sql));
  try {
    const { add } = queries("postgres"), values = (id: number) => ({ id, name: `n${id}` });
    // Roll back behind the try(), a nested insert or the last insert before RELEASE SAVEPOINT.
    // The callback can also resume after the app has begun another transaction on the same connection.
    for (const [stop, pause] of [[1, false], [3, false], [5, false], [1, true], [3, true], [5, true]] as const) {
      const fail = Promise.withResolvers<never>(), resume = Promise.withResolvers<void>();
      let settled!: Promise<PromiseSettledResult<unknown>[]>;
      const another: Parameters<Held>[0] = async (next, say) => {
        await say("begin");
        resume.resolve();
        await reyloPg(next).run(add, values(9));
        const results = await settled;
        for (const result of results.slice(stop === 1 ? 1 : 2)) {
          assert.equal(result.status, "rejected");
          assert.ok(result.reason instanceof TransactionError, String(result.reason));
        }
        assert.deepEqual((await next.query("select id from t")).rows, [{ id: 9 }]);
        await say("rollback");
      };
      await borrow(async (own, say) => {
        const on = reyloPg(own);
        await say("begin");
        const calls = [
          on.try(add, values(1)),
          on.run(add, values(2)),
          on.transaction(async (tx) => {
            for (const id of [3, 4, 5]) {
              const sent = tx.run(add, values(id));
              if (id === stop) fail.reject(boom);
              await sent;
              if (id === stop && pause) await resume.promise;
            }
          }),
          on.run(add, values(6)),
        ];
        settled = Promise.allSettled(calls);
        if (stop === 1) fail.reject(boom);
        try {
          await assert.rejects(Promise.race([Promise.all(calls), fail.promise]), boom);
          await say("rollback");
          if (pause) await another(own, say);
        } finally {
          resume.resolve();
        }
      });
      if (!pause) await borrow(another);
      assert.equal((await pool.query("select count(*)::int as n from t")).rows[0].n, 0);
    }
    // A savepoint can succeed even though pg reported no transaction when the call started.
    // The app's rollback follows the savepoint, before the callback's first insert.
    await borrow(async (own, say) => {
      const begun = say("begin");
      const refused = assert.rejects(reyloPg(own).transaction((tx) => tx.run(add, values(1))), TransactionError);
      await begun;
      await say("rollback");
      await refused;
      assert.deepEqual((await own.query("select id from t")).rows, []);
    });
    // A call queued behind that callback belongs to the old transaction too.
    await borrow(async (own, say) => {
      const entered = Promise.withResolvers<boolean>(), resume = Promise.withResolvers<void>();
      const begun = say("begin");
      const on = reyloPg(own);
      const refused = assert.rejects(on.transaction(async (tx) => {
        entered.resolve(true);
        await resume.promise;
        await tx.run(add, values(1));
      }), TransactionError);
      const waiting = assert.rejects(on.run(add, values(2)), TransactionError);
      try {
        await begun;
        assert.ok(await Promise.race([entered.promise, refused]), "callback never ran");
        await say("rollback");
        await say("begin");
      } finally {
        resume.resolve();
      }
      await Promise.all([on.run(add, values(9)), refused, waiting]);
      assert.deepEqual((await own.query("select id from t")).rows, [{ id: 9 }]);
      await say("rollback");
    });
  } finally {
    await pool.end();
    await db.drop();
  }
});

test("pg: a rollback behind the savepoint reaches the client before the first insert, even on pg before 8.18", { skip: pgLive }, async () => {
  const own = await named("pg").open();
  try {
    assert.ok(typeof own.held === "function");
    await own.held(async (client, say) => {
      // Older clients report the server's status in readyForQuery alone.
      client.getTransactionStatus = undefined;
      await say("begin");
      const refused = assert.rejects(reyloPg(client).transaction((tx) => tx.run(queries("postgres").add, { id: 1, name: "late" })), TransactionError);
      await say("rollback");
      await refused;
    });
    assert.deepEqual(await own.rows(), []);
  } finally {
    await own.close();
  }
});

test("pg: a money parameter's locale check cannot carry an insert past rollback", { skip: pgLive }, async () => {
  const own = await named("pg").open();
  const pay = defineQuery<{ m: string }, never, "none", "postgres">({
    dialect: "postgres", sql: "insert into t values (1, $1::money::text)", params: ["m"], cardinality: "none",
    inputs: { m: { type: postgresType("money"), kind: "money", nullable: false } }, columns: [], source: "pay.sql",
  });
  try {
    assert.ok(typeof own.held === "function");
    await own.held(async (client, say) => {
      const on = reyloPg(client);
      await say("begin");
      const refused = assert.rejects(on.run(pay, { m: "1.00" }), TransactionError);
      await say("rollback");
      await refused;
      assert.deepEqual(await own.rows(), []);
      // Once the locale is known there is no round trip, even on pg without getTransactionStatus.
      await say("begin");
      const sent = on.run(pay, { m: "1.50" });
      await say("rollback");
      await sent;
      assert.deepEqual(await own.rows(), []);
      await on.run(pay, { m: "2.00" });
      assert.deepEqual(await own.rows(), ["$2.00"]);
    });
  } finally {
    await own.close();
  }
});

test("pg: the question a row value's fields are asked by cannot carry an insert past rollback, and a value bound twice is written in their order at both places", { skip: pgLive }, async () => {
  const own = await named("pg").open(), type = record([field("a", postgresType("text")), field("b", postgresType("text"))], "public.pair");
  const add = defineQuery<{ p: { a: string; b: string } }, never, "none", "postgres">({
    dialect: "postgres", sql: "insert into t values (1, ($1::pair).a || ($2::pair).a)", params: ["p", "p"], cardinality: "none",
    inputs: { p: { type, kind: columnKind(type, "postgres"), nullable: false } }, columns: [], source: "pair.sql",
  });
  try {
    assert.ok(typeof own.held === "function");
    await own.held(async (client, say) => {
      await say("create type pair as (b text, a text)");
      // As a client before pg 8.18, whose status the guard learns by asking.
      client.getTransactionStatus = undefined;
      const on = reyloPg(client);
      await say("begin");
      const refused = assert.rejects(on.run(add, { p: { a: "A", b: "B" } }), TransactionError);
      await say("rollback");
      await refused;
      assert.deepEqual(await own.rows(), []);
      // Once the order is known there is no round trip.
      await say("begin");
      const sent = on.run(add, { p: { a: "A", b: "B" } });
      await say("rollback");
      await sent;
      assert.deepEqual(await own.rows(), []);
      assert.deepEqual(add.params, ["p"]);
      // The pool has asked nothing yet.
      await reyloPg(own.client).run(add, { p: { a: "A", b: "B" } });
      assert.deepEqual(await own.rows(), ["AA"]);
    });
  } finally {
    await own.close();
  }
});

test("pg: aborting a call while the client is busy stops the insert, not its transaction", { skip: pgLive }, async () => {
  const own = await named("pg").open(), { add } = queries("postgres");
  try {
    assert.ok(typeof own.held === "function");
    await own.held(async (client, say) => {
      await reyloPg(client).transaction(async (tx) => {
        const control = new AbortController(), busy = say("select 1");
        const refused = assert.rejects(tx.run(add, { id: 1, name: "late" }, { signal: control.signal }), (e) => e === control.signal.reason);
        control.abort();
        await Promise.all([refused, busy]);
        await tx.run(add, { id: 2, name: "kept" });
      });
    });
    assert.deepEqual(await own.rows(), ["kept"]);
  } finally {
    await own.close();
  }
});

test("pg: an adapter made when the pool connects works on each checkout", { skip: pgLive }, async () => {
  const own = await named("pg").open();
  const { only } = queries("postgres");
  let on!: ReturnType<typeof reyloPg>;
  own.client.on("connect", (c: PgClient) => (on = reyloPg(c)));
  try {
    assert.ok(typeof own.held === "function");
    await own.held(async (_, say) => {
      await say("insert into t values (1, 'a')");
      assert.deepEqual(await on.run(only), { id: 1 });
      assert.deepEqual(await on.try(only), { value: { id: 1 } });
    });
    await own.held(async () => {
      // A transaction Reylo opened ends before the next call, without refusing it.
      const first = on.transaction((tx) => tx.run(only));
      assert.deepEqual(await Promise.all([first, on.run(only)]), [{ id: 1 }, { id: 1 }]);
    });
  } finally {
    await own.close();
  }
});

/** Each way an app gives a connection back to its pool, but for the two that go past the connection: the function pg hands a connect() callback, and releaseConnection() on mysql2's callback pool. */
const GIVEN_BACK: { name: string; subpath: string; dialect: "postgres" | "mysql"; make(url: string): any; take(pool: any): Promise<any>; ways: Record<string, (c: any, pool: any) => unknown> }[] = [
  { name: "pg", subpath: "pg", dialect: "postgres", make: (connectionString) => new (driver("pg").Pool)({ connectionString, max: 1 }), take: (p) => p.connect(), ways: { "release()": (c) => c.release(), "release() twice": (c) => (c.release(), c.release()) } },
  { name: "postgres.js", subpath: "postgres", dialect: "postgres", make: (url) => driver("postgres")(url, { max: 1 }), take: (p) => p.reserve(), ways: { "release()": (c) => c.release() } },
  { name: "mysql2", subpath: "mysql2", dialect: "mysql", make: (uri) => driver("mysql2/promise").createPool({ uri, connectionLimit: 1 }), take: (p) => p.getConnection(), ways: { "release()": (c) => c.release(), "releaseConnection()": (c, p) => p.releaseConnection(c) } },
  { name: "mysql2's callback API", subpath: "mysql2", dialect: "mysql", make: (uri) => driver("mysql2").createPool({ uri, connectionLimit: 1 }), take: (p) => new Promise((resolve, reject) => p.getConnection((e: unknown, c: any) => (e ? reject(e) : resolve(c)))), ways: { "release()": (c) => c.release() } },
  { name: "mariadb", subpath: "mariadb", dialect: "mysql", make: (url) => driver("mariadb").createPool(url.replace("mysql:", "mariadb:") + "?connectionLimit=1"), take: (p) => p.getConnection(), ways: { "release()": (c) => c.release(), "end()": (c) => c.end(), "close()": (c) => c.close() } },
  { name: "mariadb's callback API", subpath: "mariadb", dialect: "mysql", make: (url) => driver("mariadb/callback").createPool(url.replace("mysql:", "mariadb:") + "?connectionLimit=1"), take: (p) => new Promise((resolve, reject) => p.getConnection((e: unknown, c: any) => (e ? reject(e) : resolve(c)))), ways: { "release(callback)": (c) => new Promise<void>((resolve) => c.release(resolve)) } },
];
for (const { name, subpath, dialect, make, take, ways } of GIVEN_BACK) {
  test(`${name}: however the app gives a connection back, a request that waited for it and one that comes after have it once the calls on it have ended`, { skip: dialect === "mysql" ? mysqlLive : pgLive }, async () => {
    const db = await (dialect === "mysql" ? mysqlDatabase : postgresDatabase)(`reylo_adapters_given_${subpath}${name.length}`, SCHEMA);
    const { reylo } = await import(`../src/adapters/${subpath}.ts`), { add, get } = queries(dialect), pool = make(db.url);
    try {
      for (const [way, give] of Object.entries(ways)) for (const waits of [true, false]) {
        const events: string[] = [], own = await take(pool), on = reylo(own);
        const calls = [
          on.transaction(async (tx: any) => { await tx.run(get, { id: 1 }); await sleep(15); await tx.run(get, { id: 1 }); }).then(() => events.push("transaction")),
          on.run(get, { id: 1 }).then(() => events.push("query")),
        ];
        const next = () => take(pool).then((c) => (events.push("lent"), c));
        const waited = waits ? next() : undefined;
        await sleep(5);
        // Awaited, it waits for none of them.
        await give(own, pool);
        assert.deepEqual(events, [], way);
        const second = await (waited ?? next());
        await reylo(second).run(get, { id: 1 });
        await Promise.all(calls);
        await second.release();
        assert.deepEqual(events, ["transaction", "query", "lent"], `${way}${waits ? ", with a request waiting" : ""}`);
      }
      // One the transaction's own callback awaits gives the connection back once that has committed.
      const own = await take(pool);
      await reylo(own).transaction(async (tx: any) => { await tx.run(add, { id: 1, name: "a" }); await Object.values(ways)[0]!(own, pool); await tx.run(add, { id: 2, name: "b" }); });
      const last = await take(pool);
      assert.equal((await reylo(last).run(get, { id: 2 }))?.name, "b");
      await last.release();
    } finally {
      await pool.end?.();
      await db.drop();
    }
  });
}

test("pg: release(true) closes a client at once, whatever runs on it, and an adapter kept on a client runs on each of its checkouts", { skip: pgLive }, async () => {
  const pool = new (driver("pg").Pool)({ connectionString: PG, max: 1 }), kept = new WeakMap<object, any>();
  const only = defineQuery<{}, { n: number }, "one", Dialect>({ dialect: "postgres", source: "one.sql", sql: "select 1 as n", params: [], columns: [["n", "int"]], cardinality: "one", readOnly: true } as never);
  // pg says a client is new before it has a release().
  pool.on("connect", (client: any) => kept.set(client, reyloPg(client)));
  try {
    for (const close of [false, false, true, false]) {
      const client = await pool.connect(), on = kept.get(client);
      assert.deepEqual(await on.run(only), { n: 1 });
      const work = on.transaction(async (tx: any) => { await tx.run(only); await sleep(10); await tx.run(only); });
      const ended = close ? assert.rejects(work) : work;
      await sleep(3);
      client.release(close);
      await ended;
    }
  } finally {
    await pool.end();
  }
});

test("pg: a connection lost, or closed by a second release(true), while its release waits for a call ends that call alone", { skip: pgLive }, async () => {
  const pool = new (driver("pg").Pool)({ connectionString: PG, max: 1 }), outside = driver("postgres")(PG, { max: 1 });
  const pid = defineQuery<{}, { pid: number }, "one", "postgres">({ dialect: "postgres", source: "pid.sql", sql: "select pg_backend_pid() as pid", params: [], columns: [["pid", "int"]], cardinality: "one", readOnly: true } as never);
  try {
    for (const terminate of [true, false]) {
      const own = await pool.connect();
      const entered = Promise.withResolvers<number>(), resume = Promise.withResolvers<void>();
      const work = reyloPg(own).transaction(async (tx) => {
        entered.resolve((await tx.run(pid)).pid);
        await resume.promise;
        await tx.run(pid);
      });
      const id = await Promise.race([entered.promise, work]).finally(() => { own.release(); });
      // Postgres acknowledges the signal before pg sees the disconnect. Listen for end alone:
      // an error listener here would hide a missing one on the held client.
      const closed = new Promise<void>((resolve) => own.once("end", resolve));
      try {
        assert.ok(id);
        assert.equal(pool.idleCount, 0);
        if (terminate) {
          assert.ok(own.listenerCount("error") > 0, "nobody listens for a lost connection while release waits");
          const [row] = await outside`select pg_terminate_backend(${id}) as killed`;
          assert.equal(row.killed, true);
        } else {
          own.release(true);
          assert.equal(pool.totalCount, 0);
        }
        await closed;
      } finally {
        resume.resolve();
      }
      await assert.rejects(work);
      // An error nobody listens for, and a rejection nobody handles, would each have ended the process by now.
      const next = await pool.connect();
      try {
        assert.notEqual((await reyloPg(next).run(pid)).pid, id);
      } finally {
        next.release();
      }
    }
  } finally {
    await pool.end();
    await outside.end();
  }
});

test("pg: the catalog query of a call nobody awaited is none of the next request's", { skip: pgLive }, async () => {
  const db = await postgresDatabase("reylo_adapters_late_catalog", SCHEMA);
  const pool = new (driver("pg").Pool)({ connectionString: db.url, max: 1 });
  try {
    await pool.query("insert into t values (1, 'a')");
    // Its column is a row, whose fields' types Reylo asks the catalog for once the answer names it.
    const whole = defineQuery<{}, { t: unknown }, "one", Dialect>({ dialect: "postgres", source: "whole.sql", sql: "select t from t", params: [], cardinality: "one", readOnly: true } as never);
    const own = await pool.connect(), call = reyloPg(own).run(whole as never);
    own.release();
    const next = await pool.connect();
    try {
      await next.query("begin");
      // Postgres takes this before a transaction's first query alone.
      await next.query("set transaction isolation level serializable");
      await next.query("commit");
    } finally {
      next.release();
    }
    assert.deepEqual(await call, { t: { id: 1, name: "a" } });
  } finally {
    await pool.end();
    await db.drop();
  }
});

test("Turso: a nested transaction nobody awaited, which the app's rollback went ahead of, leaves none open on the database", async () => {
  const { reylo } = await import("../src/adapters/turso.ts");
  const { connect } = await moduleAt(createRequire(join(DRIVERS, "x.js")).resolve("@tursodatabase/database"));
  const db = await connect(":memory:");
  await db.exec(SCHEMA);
  const { add } = queries("sqlite");
  // The app's own fails at once, and as the nested one's first statement answers.
  for (const early of [true, false]) {
    let nested: Promise<unknown> | undefined;
    await assert.rejects(db.transactionAsync(async (tx: any) => {
      await new Promise<void>((answered) => {
        nested = reylo(tx).transaction(async (t) => {
          await t.run(add, { id: 1, name: "left" }).finally(answered);
          await t.run(add, { id: 2, name: "left" });
        });
        nested.catch(() => {});
        if (early) answered();
      });
      throw boom;
    })(), boom);
    await Promise.allSettled([nested]);
    await db.transactionAsync((tx: any) => reylo(tx).run(add, { id: 3, name: "kept" }))();
    assert.equal((await db.all("select name from t where id = 3")).length, 1);
    await db.exec("delete from t");
  }
  await db.close();
});

for (const name of ["postgres", "postgres-3"]) {
  test(`${name}: on a reserved connection a call is sent as it is made, ahead of a rollback the app sends at once`, { skip: pgLive }, async () => {
    const db = await postgresDatabase("reylo_adapters_reserved", SCHEMA);
    const sql = driver(name)(db.url, { max: 1, onnotice() {} });
    try {
      const { reylo } = await import("../src/adapters/postgres.ts");
      const own = await sql.reserve();
      await own`begin`;
      const call = reylo(own).run(queries("postgres").add, { id: 1, name: "undone" });
      await Promise.all([call, own`rollback`.execute()]);
      assert.equal((await own`select count(*)::int as n from t`)[0].n, 0);
      own.release();
    } finally {
      await sql.end();
      await db.drop();
    }
  });
}

test("mariadb 2: its callback pool, which names no column of a result, gives each query a connection, which does", async () => {
  const { reylo } = await import("../src/adapters/mariadb-hyperdrive.ts");
  const meta = [{ name: () => "b", columnType: 253 }, { name: () => "a", columnType: 253 }];
  let lent = 0;
  const query = (named: boolean) => (_options: unknown, _values: unknown, done: (e: unknown, rows: unknown, meta?: unknown) => void) => void setImmediate(done, null, [["B", "A"]], named ? meta : undefined);
  const connection = { query: query(true), batch: () => {}, escapeId: String, release: (done: (e: unknown) => void) => void (lent--, setImmediate(done, null)) };
  const pool = { query: query(false), batch: () => {}, escapeId: String, getConnection: (done: (e: unknown, c: unknown) => void) => void (lent++, setImmediate(done, null, connection)) };
  const q = defineQuery({ dialect: "mysql", sql: "select * from t", params: [], columns: [["a", "text"], ["b", "text"]], cardinality: "one" });
  assert.deepEqual(await reylo(pool as never).run(q), { a: "A", b: "B" });
  assert.equal(lent, 0);
});

each("on one connection outside a transaction, calls made together each stand alone: one that fails takes none of the others with it", async ({ reylo, held, q, rows }) => {
  if (typeof held === "string") return;
  await held(async (own) => {
    const db = reylo(own);
    // Twice, since a client may think itself in a transaction after an error.
    for (const base of [0, 10]) {
      await db.run(q.add, { id: base + 1, name: `n${base + 1}` });
      const settled = await Promise.allSettled([db.run(q.add, { id: base + 1, name: "again" }), db.run(q.add, { id: base + 2, name: `n${base + 2}` }), db.run(q.add, { id: base + 3, name: `n${base + 3}` })]);
      assert.deepEqual(settled.map((s) => s.status), ["rejected", "fulfilled", "fulfilled"]);
    }
    assert.deepEqual(await rows(), ["n1", "n2", "n3", "n11", "n12", "n13"]);
  });
}, (c) => !c.sync);

each("on one connection, a call made as a transaction ends follows the ones that waited for it", async ({ reylo, held, q, rows }) => {
  if (typeof held === "string") return;
  await held(async (own) => {
    const db = reylo(own);
    for (const id of [1, 3, 5, 7]) {
      const work = db.transaction((tx: any) => tx.run(q.get, { id }));
      // The second is refused where it is sent first, since its key is the first's.
      const first = db.run(q.add, { id, name: `n${id}` });
      await work;
      await assert.rejects(db.run(q.add, { id, name: "overtook" }));
      await first;
    }
    assert.deepEqual(await rows(), ["n1", "n3", "n5", "n7"]);
  });
}, (c) => !c.sync);

each("a synchronous call on the transaction around, from inside a nested one, is refused rather than undone with it", async ({ reylo, db, client, q, rows }) => {
  const refused = (run: () => unknown) => assert.throws(run, (e) => e instanceof TransactionError && /was made inside a transaction on its own connection/.test(e.message));
  db.transaction((tx: any) => {
    for (const outer of [db, reylo(client)]) for (const call of [() => outer.run(q.get, { id: 1 }), () => outer.try(q.get, { id: 1 }), () => outer.transaction(() => 1)]) refused(call);
    tx.transaction((own: any) => {
      refused(() => tx.run(q.add, { id: 1, name: "a" }));
      own.run(q.add, { id: 2, name: "b" });
    });
    tx.run(q.add, { id: 3, name: "c" });
  });
  db.run(q.add, { id: 4, name: "d" });
  assert.deepEqual(await rows(), ["b", "c", "d"]);
}, (c) => !!c.sync);

each("try() on a connection in a transaction of the app's own leaves that transaction going, and outside one is a statement alone", async ({ reylo, held, q, rows }) => {
  if (typeof held === "string") return;
  await held(async (own, say) => {
    const db = reylo(own);
    await say("begin");
    await db.run(q.add, { id: 1, name: "a" });
    assert.equal((await db.try(q.add, { id: 1, name: "again" })).error.name, "QueryError");
    assert.deepEqual(await db.try(q.add, { id: 2, name: "b" }), { value: undefined });
    await say("commit");
    assert.deepEqual(await rows(), ["a", "b"]);
    assert.equal((await db.try(q.add, { id: 1, name: "again" })).error.name, "QueryError");
    assert.deepEqual(await db.try(q.add, { id: 3, name: "c" }), { value: undefined });
    assert.deepEqual(await rows(), ["a", "b", "c"]);
  });
});

each("a connection in a transaction of the app's own gets one inside it, which the app's rollback undoes", async ({ reylo, held, client, q, rows, dialect }) => {
  if (typeof held === "string") return;
  await held(async (own, say) => {
    const db = reylo(own), outside = own !== client;
    await say("begin");
    await db.run(q.add, { id: 1, name: "a" });
    assert.equal(await db.transaction((tx: any) => tx.run(q.add, { id: 2, name: "b" })), undefined);
    if (outside) assert.deepEqual(await rows(), [], "nothing is committed yet");
    await failed(() => db.transaction((tx: any) => tx.run(q.add, { id: 1, name: "again" })));
    await db.run(q.add, { id: 3, name: "c" });
    await say("rollback");
    assert.deepEqual(await rows(), [], "the app's rollback undoes everything since its begin");
    // The same in a commit, and with one inside the one inside it.
    await say("begin");
    await (dialect === "sqlite" && !(db.run(q.get, { id: 1 }) instanceof Promise)
      ? db.transaction((tx: any) => tx.transaction((deep: any) => deep.run(q.add, { id: 4, name: "d" })))
      : db.transaction(async (tx: any) => void (await tx.transaction((deep: any) => deep.run(q.add, { id: 4, name: "d" })))));
    await say("commit");
    assert.deepEqual(await rows(), ["d"]);
    // And outside one, a transaction commits by itself.
    await db.transaction((tx: any) => tx.run(q.add, { id: 5, name: "e" }));
    assert.deepEqual(await rows(), ["d", "e"]);
  });
});

test("pg: a commit Postgres answers with a rollback is an error, where the app's own statement failed on the connection", { skip: pgLive }, async () => {
  const { reylo } = await import("../src/adapters/pg.ts");
  const c = named("pg"), own = await c.open(), q = queries("postgres");
  try {
    let client: any;
    own.client.on("acquire", (got: any) => (client = got));
    const check = async (on: PgClient) => {
      const error = await failed(() => reylo(on).transaction(async (tx: any) => {
        await tx.run(q.add, { id: 1, name: "a" });
        await client.query("select 1 / 0").catch(() => {});
      }));
      assert.ok(error instanceof TransactionError);
      assert.match(error.message, /rolled this transaction back, since a statement in it had failed/);
    };
    await check(own.client);
    assert.ok(typeof own.held === "function");
    await own.held(check);
    assert.deepEqual(await own.rows(), []);
  } finally {
    await own.close();
  }
});

test("pg: a client that says it is in no transaction is asked nothing before one of its own, or a try()", { skip: pgLive }, async () => {
  const own = await named("pg").open(), q = queries("postgres") as any, client = await own.client.connect();
  try {
    const sent: string[] = [], query = client.query;
    client.query = (...args: any[]) => (sent.push((args[0].text ?? args[0]).split(" ")[0]), query.apply(client, args));
    const db = reyloPg(client) as any;
    await db.try(q.add, { id: 1, name: "a" });
    await db.transaction((tx: any) => tx.run(q.add, { id: 2, name: "b" }));
    assert.deepEqual(sent.splice(0), ["insert", "begin", "insert", "commit"]);
    // One the app has not awaited is not known to the client yet, and the server is asked.
    void client.query("begin");
    await db.transaction((tx: any) => tx.run(q.add, { id: 3, name: "c" }));
    await client.query("rollback");
    assert.deepEqual(sent, ["begin", "savepoint", "insert", "release", "rollback"]);
    assert.deepEqual(await own.rows(), ["a", "b"]);
  } finally {
    client.release();
    await own.close();
  }
});

test("queries started together in a transaction go one at a time on pg, which refuses two at once from version 9, and postgres.js sends each before the last has answered", { skip: pgLive }, async () => {
  const q = queries("postgres") as any, three = (tx: any) => Promise.all([1, 2, 3].map((id) => tx.run(q.add, { id, name: "n" })));
  const pg = await named("pg").open(), js = await named("postgres.js").open();
  try {
    let most = 0;
    pg.client.on("connect", (c: any) => {
      const { query } = c;
      c.query = (...args: any[]) => ((most = Math.max(most, c._queryQueue.length)), query.apply(c, args));
    });
    await (reyloPg(pg.client) as any).transaction(three);
    assert.deepEqual([most, await pg.rows()], [0, ["n", "n", "n"]]);
    const { reylo } = await import("../src/adapters/postgres.ts");
    let under = 0, together = 0;
    await (js.client as any).begin(async (tx: any) => {
      const { unsafe } = tx;
      tx.unsafe = (...args: any[]) => {
        const sent = unsafe.apply(tx, args);
        together = Math.max(together, ++under);
        sent.then(() => under--, () => under--);
        return sent;
      };
      await three(reylo(tx));
    });
    assert.deepEqual([together, await js.rows()], [3, ["n", "n", "n"]]);
  } finally {
    await pg.close();
    await js.close();
  }
});

test("pg: one connection to Aurora DSQL, which takes no savepoint, runs a transaction with begin, and joins none of the app's", async () => {
  for (const open of [false, true]) {
    const sent: string[] = [];
    const client = {
      getTypeParser: () => String,
      connect() {},
      async query(q: string | { text: string; types: { getTypeParser(oid: number, format: string): unknown } }) {
        const text = typeof q === "string" ? q : q.text;
        sent.push(text.split(" ")[0]!);
        if (text.startsWith("savepoint")) throw Object.assign(new Error("unsupported statement: Savepoint"), { code: "0A000", severity: "ERROR" });
        if (open) throw Object.assign(new Error("current transaction is aborted"), { code: "25P02", severity: "ERROR" });
        if (typeof q !== "string") q.types.getTypeParser(23, "text");
        return { rows: [], fields: [] };
      },
    };
    const run = () => reyloPg(client as never).transaction((tx) => tx.run(defineQuery({ dialect: "postgres", sql: "delete from t", params: [], cardinality: "none" }) as never));
    if (open) await assert.rejects(run, { code: "25P02" });
    else await run();
    assert.deepEqual(sent, open ? ["savepoint", "begin"] : ["savepoint", "begin", "delete", "commit"]);
  }
});

for (const subpath of ["mysql2", "mariadb"]) {
  test(`${subpath}: a deadlock ends the whole transaction, so nothing after it commits by itself`, { skip: mysqlLive }, async () => {
    const { reylo } = await import(`../src/adapters/${subpath}.ts`);
    const c = named(subpath), own = await c.open(), q = queries("mysql") as any;
    const touch = defineQuery<{ id: number }, never, "none", "mysql">({ dialect: "mysql", source: "touch.sql", sql: "update t set name = concat(name, '+') where id = ?", params: ["id"], columns: [], cardinality: "none" });
    const db = reylo(own.client);
    try {
      await db.run(q.add, { id: 1, name: "a" });
      await db.run(q.add, { id: 2, name: "b" });
      const outcomes = await Promise.allSettled([[1, 2], [2, 1]].map(([first, second], i) => db.transaction(async (tx: any) => {
        await tx.run(touch, { id: first });
        await sleep(100);
        // The deadlock comes back as a value, and the code goes on, in a nested transaction too.
        const { error } = await tx.transaction((o: any) => o.try(touch, { id: second })).catch((e: any) => ({ error: e.cause ?? e }));
        if (error) await tx.run(q.add, { id: 10 + i, name: "orphan" }).catch(() => {});
        return "done";
      })));
      assert.deepEqual(outcomes.map((o) => o.status).sort(), ["fulfilled", "rejected"]);
      const lost: any = outcomes.find((o) => o.status === "rejected");
      assert.ok(lost.reason instanceof TransactionError, String(lost.reason));
      assert.equal(lost.reason.cause.errno, 1213);
      assert.deepEqual(await own.rows(), ["a+", "b+"]);
    } finally {
      await own.close();
    }
  });
}

test("mysql2: a deadlock ends a transaction on a session with autocommit off, for the statements started beside it too", { skip: mysqlLive }, async () => {
  const { reylo } = await import("../src/adapters/mysql2.ts");
  const own = await named("mysql2").open(), q = queries("mysql") as any, pool = own.client;
  const touch = defineQuery<{ id: number }, never, "none", "mysql">({ dialect: "mysql", source: "touch.sql", sql: "update t set name = concat(name, '+') where id = ?", params: ["id"], columns: [], cardinality: "none" });
  const off = async (f: (tx: any) => Promise<unknown>) => {
    const c = await pool.getConnection();
    try {
      await c.query("set autocommit = 0");
      await (reylo(c) as any).transaction(f);
      await c.commit();
    } finally {
      await c.rollback();
      await c.query("set autocommit = 1");
      c.release();
    }
  };
  try {
    // Beside the statement that failed, and after a try(), which gave the deadlock back as a value.
    for (const beside of [true, false]) {
      await own.empty();
      await (reylo(pool) as any).run(q.add, { id: 1, name: "a" });
      await (reylo(pool) as any).run(q.add, { id: 2, name: "b" });
      const outcomes = await Promise.allSettled([[1, 2], [2, 1]].map(([first, second], i) => off(async (tx) => {
        await tx.run(touch, { id: first });
        await sleep(100);
        const next = () => tx.run(q.add, { id: 10 + i, name: "beside" });
        if (beside) {
          for (const s of await Promise.allSettled([tx.run(touch, { id: second }), next()])) if (s.status === "rejected") throw s.reason;
        } else if ((await tx.try(touch, { id: second })).error) await next().catch(() => {});
      })));
      assert.deepEqual(outcomes.map((o) => o.status).sort(), ["fulfilled", "rejected"]);
      assert.deepEqual(await own.rows(), beside ? ["a+", "b+", "beside"] : ["a+", "b+"]);
    }
  } finally {
    await own.close();
  }
});

test("mysql2: a deadlock inside a nested transaction refuses what waits on the connection the app opened the one around it on", { skip: mysqlLive }, async () => {
  const { reylo } = await import("../src/adapters/mysql2.ts");
  const own = await named("mysql2").open(), q = queries("mysql") as any, pool = own.client;
  const touch = defineQuery<{ id: number }, never, "none", "mysql">({ dialect: "mysql", source: "touch.sql", sql: "update t set name = concat(name, '+') where id = ?", params: ["id"], columns: [], cardinality: "none" });
  try {
    for (const id of [1, 2]) await (reylo(pool) as any).run(q.add, { id, name: `n${id}` });
    const outcomes = await Promise.allSettled([[1, 2], [2, 1]].map(async ([first, second], i) => {
      const c = await pool.getConnection(), db = reylo(c) as any;
      try {
        await c.beginTransaction();
        await db.run(touch, { id: first });
        await sleep(100);
        const both = await Promise.allSettled([db.transaction((tx: any) => tx.run(touch, { id: second })), db.run(q.add, { id: 10 + i, name: "beside" })]);
        for (const s of both) if (s.status === "rejected") throw s.reason;
        await c.commit();
      } catch (error) {
        await c.rollback();
        throw error;
      } finally {
        c.release();
      }
    }));
    assert.deepEqual(outcomes.map((o) => o.status).sort(), ["fulfilled", "rejected"]);
    assert.deepEqual(await own.rows(), ["n1+", "n2+", "beside"]);
  } finally {
    await own.close();
  }
});

test("mysql2: a transaction is rolled back after an error with a deadlock's number that did not end it", { skip: mysqlLive }, async () => {
  const { reylo } = await import("../src/adapters/mysql2.ts");
  const own = await named("mysql2").open(), q = queries("mysql") as any, { host, port, user, password, database } = own.client.pool.config.connectionConfig;
  const one = driver("mysql2/promise").createPool({ host, port, user, password, database, connectionLimit: 1 });
  const raise = defineQuery<{}, never, "none", "mysql">({ dialect: "mysql", source: "raise.sql", sql: "call raise_deadlock()", params: [], columns: [], cardinality: "none" });
  try {
    await one.query("create procedure raise_deadlock() signal sqlstate '40001' set mysql_errno = 1213, message_text = 'as a deadlock'");
    const db = reylo(one) as any;
    await assert.rejects(db.transaction(async (tx: any) => { await tx.run(q.add, { id: 1, name: "undone" }); await tx.run(raise); }), /as a deadlock/);
    // The pool's one connection is in no transaction.
    await db.run(q.add, { id: 2, name: "kept" });
    assert.deepEqual(await own.rows(), ["kept"]);
    // Inside another one, the savepoint's work alone is undone, and the rest is refused.
    await assert.rejects(db.transaction(async (tx: any) => {
      await tx.run(q.add, { id: 3, name: "undone" });
      await tx.transaction((inner: any) => inner.run(raise)).catch(() => {});
      await tx.run(q.add, { id: 4, name: "undone" });
    }), TransactionError);
    assert.deepEqual(await own.rows(), ["kept"]);
  } finally {
    await one.end();
    await own.close();
  }
});

test("a transaction a timer set in the last one's callback opens holds nothing of the ones before it", async () => {
  const { reylo } = await import("../src/adapters/mysql2.ts");
  const lent: WeakRef<object>[] = [];
  const query = async () => [[], []];
  // Each transaction has a connection of its own, which its level holds.
  const connection = () => { const c = { query, execute: query, release() {}, destroy() {} }; lent.push(new WeakRef(c)); return c; };
  const db = reylo({ getConnection: async () => connection(), query, execute: query } as never) as any;
  const timers: NodeJS.Timeout[] = [];
  /** Opens the next from its own context, as a poll that schedules itself does. */
  const poll = (left: number): Promise<void> => new Promise((resolve, reject) => void db.transaction(async () => {
    // The timer keeps the last one's context.
    if (left) setImmediate(() => poll(left - 1).then(resolve, reject));
    else timers.push(setInterval(() => {}, 1e6)), resolve();
  }).catch(reject));
  await poll(3);
  setFlagsFromString("--expose_gc");
  const gc = runInNewContext("gc") as () => void;
  // Read once, after them all: a value read here is held until this function returns.
  for (let i = 0; i < 10; i++) {
    await sleep(5);
    gc();
  }
  const held = lent.map((c) => c.deref() !== undefined);
  timers.forEach(clearInterval);
  assert.deepEqual(held.slice(0, 3), [false, false, false]);
});

test("a transaction whose nested one undid what the one inside it could not carries on", async () => {
  const { reylo } = await import("../src/adapters/sqlite.ts");
  const file = new DatabaseSync(":memory:"), q = queries("sqlite") as any;
  file.exec(SCHEMA);
  let refused = 0;
  // The first undo of a savepoint fails.
  const exec = async (sql: string) => { if (sql.startsWith("rollback to") && !refused++) throw new Error("not now"); file.exec(sql); };
  const db = reylo({ all: async (sql: string, values: any[]) => file.prepare(sql).all(...values), exec, getDatabaseInstance() {} } as never) as any;
  await db.transaction(async (tx: any) => {
    await tx.run(q.add, { id: 1, name: "a" });
    const error = await tx.transaction((middle: any) => middle.transaction(async (deep: any) => { await deep.run(q.add, { id: 2, name: "undone" }); throw boom; })).catch((e: unknown) => e);
    assert.ok(error instanceof TransactionError && error.cause === boom, String(error));
    await tx.run(q.add, { id: 3, name: "c" });
  });
  assert.deepEqual([refused > 1, file.prepare("select name from t order by id").all().map((r: any) => r.name)], [true, ["a", "c"]]);
});

test("mysql2: a nested transaction that could not be undone ends the one around it", { skip: mysqlLive }, async () => {
  const { reylo } = await import("../src/adapters/mysql2.ts");
  const own = await named("mysql2").open(), q = queries("mysql") as any;
  // MySQL commits before it creates a table, and drops every savepoint.
  const table = defineQuery<{}, never, "none", "mysql">({ dialect: "mysql", source: "table.sql", sql: "create table made (id int)", params: [], columns: [], cardinality: "none" });
  try {
    const seen: unknown[] = [];
    const error = await failed(() => (reylo(own.client) as any).transaction(async (tx: any) => {
      await tx.transaction(async (inner: any) => { await inner.run(table); throw boom; }).catch((e: unknown) => seen.push(e));
      await tx.run(q.add, { id: 1, name: "orphan" }).catch((e: unknown) => seen.push(e));
    }));
    for (const e of [...seen, error]) assert.ok(e instanceof TransactionError, String(e));
    assert.deepEqual([seen.length, await own.rows()], [2, []]);
    assert.match(String(seen[0]), /undoing it failed too, so the one around it is over/);
  } finally {
    await own.close();
  }
});

test("a call on a connection whose transaction it is made in, through one on another connection, is refused rather than left to wait for itself", async () => {
  const { reylo } = await import("../src/adapters/sqlite3.ts");
  const [a, b] = [await named("sqlite3").open(), await named("sqlite3").open()], q = queries("sqlite") as any;
  const [one, two] = [reylo(a.client), reylo(b.client)] as any[];
  try {
    const error = await failed(() => one.transaction(() => two.transaction(() => two.transaction === undefined ? 0 : one.run(q.get, { id: 1 }))));
    assert.match(String(error), /was made inside a transaction on its own connection/);
    // The other connection's own calls go on as ever.
    await one.transaction(async (tx: any) => { await two.run(q.add, { id: 1, name: "b" }); await tx.run(q.add, { id: 1, name: "a" }); });
    assert.deepEqual([await a.rows(), await b.rows()], [["a"], ["b"]]);
  } finally {
    await a.close();
    await b.close();
  }
});

test("sqlite: an adapter over its database and one over the sqlite3 database inside it take turns", async () => {
  const [{ reylo }, { reylo: inner }] = [await import("../src/adapters/sqlite.ts"), await import("../src/adapters/sqlite3.ts")];
  const own = await named("sqlite").open(), q = queries("sqlite") as any;
  try {
    const work = (reylo(own.client) as any).transaction(async (tx: any) => { await tx.run(q.add, { id: 1, name: "undone" }); await sleep(5); throw boom; });
    await Promise.all([assert.rejects(work, boom), (inner(own.client.getDatabaseInstance()) as any).run(q.add, { id: 2, name: "kept" })]);
    assert.deepEqual(await own.rows(), ["kept"]);
  } finally {
    await own.close();
  }
});

test("Drizzle Postgres: try() on a connection in no transaction opens none", { skip: pgLive }, async () => {
  const { reylo } = await import("../src/adapters/drizzle.ts");
  const own = await named("Drizzle Postgres").open(), { client: c, release } = await own.client.connect();
  const vacuum = defineQuery<{}, never, "none", "postgres">({ dialect: "postgres", source: "vacuum.sql", sql: "vacuum t", params: [], columns: [], cardinality: "none" });
  try {
    assert.deepEqual(await (reylo(c) as any).try(vacuum), { value: undefined });
  } finally {
    release();
    await own.close();
  }
});

for (const [name, subpath] of [["mysql2", "mysql2"], ["mysql2 through Hyperdrive", "mysql2-hyperdrive"], ["mariadb", "mariadb"], ["Knex on mysql2", "knex"]] as const) {
  test(`${name}: a statement started beside the one a transaction was lost to does not commit by itself`, { skip: mysqlLive }, async () => {
    const { reylo } = await import(`../src/adapters/${subpath}.ts`);
    const c = named(name), own = await c.open(), q = queries("mysql") as any;
    const touch = defineQuery<{ id: number }, never, "none", "mysql">({ dialect: "mysql", source: "touch.sql", sql: "update t set name = concat(name, '+') where id = ?", marks: [[49, 50]], params: ["id"], inputs: { id: { type: { kind: "integer", bits: 32, label: "int" } as never, kind: "int", nullable: false } }, columns: [], cardinality: "none" });
    const giveUp = defineQuery<{}, never, "none", "mysql">({ dialect: "mysql", source: "give_up.sql", sql: "call give_up()", params: [], columns: [], cardinality: "none" });
    const db = reylo(own.client);
    try {
      await db.run(q.add, { id: 1, name: "a" });
      await db.run(q.add, { id: 2, name: "b" });
      const outcomes = await Promise.allSettled([[1, 2], [2, 1]].map(([first, second], i) => db.transaction(async (tx: any) => {
        await tx.run(touch, { id: first });
        await sleep(100);
        const both = await Promise.allSettled([tx.run(touch, { id: second }), tx.run(q.add, { id: 10 + i, name: "beside" })]);
        for (const s of both) if (s.status === "rejected") throw s.reason;
      })));
      assert.deepEqual(outcomes.map((o) => o.status).sort(), ["fulfilled", "rejected"]);
      assert.deepEqual(await own.rows(), ["a+", "b+", "beside"]);
      // Any error a statement ends the transaction with, not a deadlock's alone.
      await own.empty();
      await own.client[c.name === "Knex on mysql2" ? "raw" : "query"]("create procedure give_up() begin rollback; signal sqlstate '45000' set message_text = 'gave up'; end");
      const error = await failed(() => db.transaction(async (tx: any) => {
        await tx.run(q.add, { id: 1, name: "a" });
        await tx.try(giveUp);
        await tx.run(q.add, { id: 2, name: "orphan" }).catch(() => {});
      }));
      assert.ok(error instanceof TransactionError, String(error));
      assert.match(String((error.cause as Error).message), /gave up/);
      assert.deepEqual(await own.rows(), []);
    } finally {
      await own.close();
    }
  });
}

test("mysql2: two adapters over one connection, from its promise and its callback API and through Drizzle, take turns on it", { skip: mysqlLive }, async () => {
  const { reylo } = await import("../src/adapters/mysql2.ts");
  const own = await named("mysql2's callback API").open(), q = queries("mysql") as any;
  try {
    const c: any = await new Promise((resolve, reject) => own.client.getConnection((e: unknown, c: any) => (e ? reject(e) : resolve(c))));
    const work = (reylo(c) as any).transaction(async (tx: any) => { await tx.run(q.add, { id: 1, name: "undone" }); await sleep(20); throw boom; });
    await Promise.all([assert.rejects(work, boom), ...[c.promise(), driver("drizzle-orm/mysql2").drizzle({ client: c })].map((other, i) => (reylo(other) as any).run(q.add, { id: 2 + i, name: `kept ${i}` }))]);
    assert.deepEqual(await own.rows(), ["kept 0", "kept 1"]);
    c.release();
  } finally {
    await own.close();
  }
});

test("planetscale: statements started together in a transaction are sent one at a time, since each answer holds the session the next one goes with", async () => {
  // Vitess opens a shard's transaction at its first write, which the session it answers with names, and commits the ones the session it is sent names.
  const kept: string[] = [];
  let sent = 0;
  const fetch = async (_: string, init: { body: string }) => {
    const { query, session } = JSON.parse(init.body), mine = ++sent;
    const [word, , id] = query.match(/^(\w+)(?: .*?values \((\d+))?/i)! && [query.split(" ")[0]!.toLowerCase(), "", /\((\d+)/.exec(query)?.[1]];
    const open = session?.vitessSession ?? { inTransaction: false, shards: [] };
    if (word === "insert") await sleep(mine % 2 ? 10 : 1);
    const next = word === "begin" ? { inTransaction: true, shards: [] } : word === "insert" ? { ...open, shards: [...open.shards, id] } : { inTransaction: false, shards: [] };
    if (word === "commit") kept.push(...open.shards);
    return { ok: true, status: 200, text: async () => JSON.stringify({ session: { signature: "s", vitessSession: next }, result: {} }) };
  };
  const { Client } = await moduleAt(PGLITE.resolve("@planetscale/database").replace("index.cjs", "index.js"));
  const { reylo } = await import("../src/adapters/planetscale.ts"), q = queries("mysql") as any;
  const client = new Client({ host: "example.com", username: "u", password: "p", fetch });
  await (reylo(client) as any).transaction((tx: any) => Promise.all([1, 2, 3].map((id) => tx.run(q.add, { id, name: "n" }))));
  assert.deepEqual(kept.splice(0), ["1", "2", "3"]);
  // One the app opened, on a client of its own.
  await client.transaction((tx: any) => Promise.all([4, 5, 6].map((id) => (reylo(tx) as any).run(q.add, { id, name: "n" }))));
  assert.deepEqual(kept, ["4", "5", "6"]);
});

const FILES = [["better-sqlite3", "better-sqlite3"], ["node:sqlite", "node-sqlite"], ["sqlite3", "sqlite3"], ["sqlite", "sqlite"], ["Knex on better-sqlite3", "knex"], ["Knex on sqlite3", "knex"]] as const;
/** A file of `name`'s driver with the schema in it, and connections to it that wait 20 ms for a lock. They are all the same driver's: a process's locks on a file don't hold back its own other copies of SQLite. */
function sharedFile(name: string) {
  const file = join(mkdtempSync(join(tmpdir(), "reylo-adapters-")), "app.db"), setup = new DatabaseSync(file), { Database, OPEN_READONLY, OPEN_READWRITE } = driver("sqlite3"), opened: any[] = [];
  setup.exec(`${SCHEMA}; insert into t values (0, 'z')`);
  setup.close();
  const open: Record<string, (readonly: boolean) => any> = {
    "better-sqlite3": (readonly) => new (driver("better-sqlite3"))(file, { readonly }),
    "node:sqlite": (readOnly) => new DatabaseSync(file, { readOnly }),
    sqlite3: (readonly) => new Database(file, readonly ? OPEN_READONLY : OPEN_READWRITE),
    sqlite: (readonly) => driver("sqlite").open({ filename: file, driver: Database, mode: readonly ? OPEN_READONLY : OPEN_READWRITE }),
    "Knex on better-sqlite3": (readonly) => driver("knex")({ client: "better-sqlite3", connection: { filename: file, options: { readonly } }, useNullAsDefault: true }),
    "Knex on sqlite3": () => driver("knex")({ client: "sqlite3", connection: { filename: file }, useNullAsDefault: true }),
    Turso: (readonly) => driver("@tursodatabase/database").connect(file, { readonly }),
  };
  const say = (c: any, sql: string) => c.raw ? c.raw(sql) : (name === "sqlite3" ? new Promise<void>((resolve, reject) => c.exec(sql, (e: unknown) => (e ? reject(e) : resolve()))) : c.exec(sql));
  return {
    say,
    async connect(readonly = false) {
      const c = await open[name]!(readonly);
      opened.push(c);
      await say(c, "pragma busy_timeout = 20");
      return c;
    },
    names() {
      const reader = new DatabaseSync(file);
      try {
        return reader.prepare("select name from t order by id").all().map((r: any) => r.name);
      } finally {
        reader.close();
      }
    },
    async close() {
      for (const c of opened) await (c.destroy ? c.destroy() : name === "sqlite3" ? new Promise((resolve) => c.close(resolve)) : c.close());
    },
  };
}

for (const [name, subpath] of FILES) {
  test(`${name}: a commit another reader of the file refuses undoes the transaction, and the next one commits`, async () => {
    const { reylo } = await import(`../src/adapters/${subpath}.ts`);
    const file = sharedFile(name), q = queries("sqlite"), [client, reader] = [await file.connect(), await file.connect()], db = reylo(client);
    const add = (id: number) => db.transaction((tx: any) => tx.run(q.add, { id, name: `n${id}` }));
    try {
      await file.say(reader, "begin");
      await reylo(reader).run(q.get, { id: 0 });
      const error = await failed(() => add(1));
      assert.match(`${error.code} ${error.message}`, /SQLITE_BUSY|database is locked/);
      await file.say(reader, "commit");
      await add(2);
      await db.run(q.add, { id: 3, name: "n3" });
      assert.deepEqual(file.names(), ["z", "n2", "n3"], "each is in the file, not in a transaction left open");
    } finally {
      await file.close();
    }
  });
}

for (const [name, subpath] of [...FILES, ["Turso", "turso"]] as const) {
  test(`${name}: a transaction holds the file's write lock from its start, so a write after a read goes in, and one that can't have the lock runs nothing`, async () => {
    const { reylo } = await import(`../src/adapters/${subpath}.ts`);
    const file = sharedFile(name), q = queries("sqlite"), locked = /SQLITE_BUSY|database is locked/;
    const client = await file.connect();
    // Readers and a writer run side by side in this mode, where a plain `begin` would let the other write in.
    if (name !== "Turso") await file.say(client, "pragma journal_mode = wal");
    const other = await file.connect(), db = reylo(client);
    // One body for each driver, whose steps answer at once or through a promise.
    const steps = (list: (() => unknown)[]): unknown => list.reduce<unknown>((before, step) => (before instanceof Promise ? before.then(step) : step()), undefined);
    try {
      let refused: unknown;
      await db.transaction((tx: any) => steps([
        () => tx.run(q.get, { id: 0 }),
        () => { try { const r = reylo(other).run(q.add, { id: 1, name: "other" }); return r instanceof Promise ? r.catch((e) => (refused = e)) : r; } catch (e) { refused = e; } },
        () => tx.run(q.add, { id: 2, name: "read, then written" }),
      ]));
      assert.match(String((refused as Error).message), locked);
      await file.say(other, "begin immediate");
      let ran = false;
      assert.match((await failed(() => db.transaction(() => void (ran = true)))).message, locked);
      assert.equal(ran, false);
      // A connection in a transaction of the app's own is joined, whichever kind it is, but for Knex's, which lends any of its pool.
      await (other.raw ? reylo(other).run(q.add, { id: 3, name: "joined" }) : reylo(other).transaction((tx: any) => tx.run(q.add, { id: 3, name: "joined" })));
      await file.say(other, "commit");
      await db.transaction((tx: any) => tx.run(q.add, { id: 4, name: "next" }));
      // One opened inside a plain `begin` of the app's takes the lock for that one, or runs nothing either, and leaves the app its transaction. Turso's goes in with no question asked.
      if (!client.raw && name !== "Turso") {
        await file.say(client, "begin");
        await file.say(other, "begin immediate");
        assert.match((await failed(() => db.transaction(() => void (ran = true)))).message, locked);
        assert.equal(ran, false);
        await file.say(other, "rollback");
        await db.transaction((tx: any) => tx.run(q.get, { id: 0 }));
        assert.match((await failed(() => reylo(other).run(q.add, { id: 5, name: "other" }))).message, locked);
        await file.say(client, "rollback");
      }
      const reads = reylo(await file.connect(true));
      assert.deepEqual(await reads.transaction((tx: any) => tx.run(q.get, { id: 4 })), await db.run(q.get, { id: 4 }), "a file opened to be read alone, which Knex can't ask of sqlite3");
    } finally {
      await file.close();
    }
    if (name !== "Turso") assert.deepEqual(file.names(), ["z", "read, then written", "joined", "next"]);
  });
}

for (const [name, subpath] of FILES) {
  test(`${name}: a transaction leaves the foreign keys the connection defers to its commit`, async () => {
    const { reylo } = await import(`../src/adapters/${subpath}.ts`);
    const file = sharedFile(name), client = await file.connect(), db = reylo(client);
    const write = (sql: string) => defineQuery({ dialect: "sqlite", sql, params: [], columns: [], cardinality: "none" });
    try {
      for (const sql of ["create table parent (id integer primary key)", "create table child (parent_id integer references parent)", "pragma foreign_keys = on", "pragma defer_foreign_keys = on"]) await file.say(client, sql);
      await db.transaction((tx: any) => {
        const child = tx.run(write("insert into child values (1)")), parent = () => tx.run(write("insert into parent values (1)"));
        return child instanceof Promise ? child.then(parent) : parent();
      });
      // SQLite clears the setting as a transaction ends, so the next one holds each row to its key at once.
      assert.match((await failed(() => db.transaction((tx: any) => tx.run(write("insert into child values (2)"))))).message, /FOREIGN KEY constraint failed/);
    } finally {
      await file.close();
    }
  });
}

for (const [name] of FILES.filter(([, subpath]) => subpath === "knex")) {
  test(`${name}: a transaction, a nested one and a try() that fails show the app's Knex listeners no statement of Reylo's own`, async () => {
    const { reylo } = await import("../src/adapters/knex.ts");
    const file = sharedFile(name), client = await file.connect(), db = reylo(client) as any, q = queries("sqlite"), errors: string[] = [], sent: string[] = [];
    client.on("query-error", (error: Error) => errors.push(error.message));
    client.on("query", ({ sql }: { sql: string }) => sent.push(sql.replace(/trx\d+/, "trx")));
    try {
      await db.transaction(async (tx: any) => {
        await tx.transaction((inner: any) => inner.run(q.add, { id: 1, name: "a" }));
        assert.ok((await tx.try(q.add, { id: 1, name: "again" })).error);
      });
      assert.deepEqual(errors, []);
      assert.deepEqual(sent, ["BEGIN;", "SAVEPOINT trx;", "RELEASE SAVEPOINT trx;", "COMMIT;"]);
      assert.deepEqual(file.names(), ["z", "a"]);
    } finally {
      await file.close();
    }
  });
}

test("Turso: a transaction waits for one the app opened with transactionAsync(), rather than join it", async () => {
  const { reylo } = await import("../src/adapters/turso.ts");
  const own = await named("Turso").open(), q = queries("sqlite") as any, db = reylo(own.client) as any;
  try {
    const app = own.client.transactionAsync(async (tx: any) => { await tx.exec("insert into t values (1, 'undone')"); await sleep(20); throw boom; })();
    await sleep(5);
    await Promise.all([assert.rejects(app, boom), db.transaction((tx: any) => tx.run(q.add, { id: 2, name: "kept" }))]);
    assert.deepEqual(await own.rows(), ["kept"]);
  } finally {
    await own.close();
  }
});

test("a pooled connection whose begin failed, which the server may have run all the same, is not given back to the pool", async () => {
  const { reylo } = await import("../src/adapters/mysql2.ts");
  const late = async () => { throw new Error("Query read timeout"); };
  const given: unknown[] = [];
  const pool = new (driver("pg").Pool)({ connectionString: "postgres://example.com" });
  pool.connect = async () => ({ query: late, on() {}, off() {}, release: (broken: unknown) => given.push(broken) });
  await assert.rejects(reyloPg(pool).transaction(async () => 1), /Query read timeout/);
  assert.deepEqual(given.splice(0), [true]);
  const own = { query: late, execute: late, release: () => given.push("released"), destroy: () => given.push("destroyed") };
  await assert.rejects(reylo({ getConnection: async () => own, execute: late, query: late } as never).transaction(async () => 1), /Query read timeout/);
  assert.deepEqual(given, ["destroyed"]);
});

test("a runtime with AsyncLocalStorage as a global alone tells a call made inside a transaction on its own connection", () => {
  const script = `
    import { AsyncLocalStorage } from "node:async_hooks";
    globalThis.AsyncLocalStorage = AsyncLocalStorage;
    process.getBuiltinModule = undefined;
    const { reylo } = await import(${JSON.stringify(new URL("../src/adapters/sqlite.ts", import.meta.url).href)});
    const { defineQuery } = await import(${JSON.stringify(new URL("../src/index.ts", import.meta.url).href)});
    const one = defineQuery({ dialect: "sqlite", sql: "select 1", params: [], columns: [], cardinality: "none" });
    const db = reylo({ all: async () => [], exec: async () => {}, getDatabaseInstance() {} });
    console.log(await db.transaction(async () => { await null; return db.run(one); }).catch((e) => e.name));`;
  assert.equal(execFileSync(process.execPath, ["--input-type=module", "-e", script], { encoding: "utf8", timeout: 20_000 }).trim(), "TransactionError");
});

test("a call nobody awaited, which failed while its transaction went on, is an unhandled rejection", () => {
  const script = `
    import { reylo } from ${JSON.stringify(new URL("../src/adapters/sqlite.ts", import.meta.url).href)};
    import { defineQuery } from ${JSON.stringify(new URL("../src/index.ts", import.meta.url).href)};
    import { DatabaseSync } from "node:sqlite";
    const db = new DatabaseSync(":memory:"), seen = [];
    db.exec("create table t (id int primary key)");
    process.on("unhandledRejection", (e) => seen.push(e.message));
    const add = defineQuery({ dialect: "sqlite", sql: "insert into t values (1)", params: [], columns: [], cardinality: "none" });
    const client = { all: async (sql) => db.prepare(sql).all(), exec: async (sql) => db.exec(sql), getDatabaseInstance() {} };
    await reylo(client).transaction(async (tx) => { await tx.run(add); tx.run(add); await new Promise((r) => setTimeout(r, 5)); });
    // One still running as the callback returns fails the transaction, which says so alone.
    await reylo(client).transaction(async (tx) => { tx.run(add); }).catch((e) => seen.push("rejected: " + e.message));
    await new Promise((r) => setTimeout(r, 5));
    console.log(JSON.stringify(seen));`;
  const out = JSON.parse(execFileSync(process.execPath, ["--input-type=module", "-e", script], { encoding: "utf8" }));
  assert.deepEqual(out, ["UNIQUE constraint failed: t.id", "rejected: UNIQUE constraint failed: t.id"]);
});

for (const [name, subpath] of [["better-sqlite3", "better-sqlite3"], ["sqlite3", "sqlite3"]] as const) {
  test(`${name}: a trigger that rolls the transaction back ends it, so nothing after it commits by itself`, async () => {
    const { reylo } = await import(`../src/adapters/${subpath}.ts`);
    const c = CASES.find((o) => o.name === name)!, own = await c.open(), q = queries("sqlite");
    try {
      await new Promise<void>((resolve, reject) => {
        const sql = "create trigger no_x before insert on t when new.name = 'x' begin select raise(rollback, 'no x'); end";
        if (c.sync) resolve(own.client.exec(sql));
        else own.client.exec(sql, (e: Error | null) => (e ? reject(e) : resolve()));
      });
      const db = reylo(own.client);
      const error = await failed(() => db.transaction(c.sync
        ? (tx: any) => { tx.run(q.add, { id: 1, name: "a" }); tx.try(q.add, { id: 2, name: "x" }); try { tx.run(q.add, { id: 3, name: "orphan" }); } catch {} return 1; }
        : async (tx: any) => { await tx.run(q.add, { id: 1, name: "a" }); await tx.try(q.add, { id: 2, name: "x" }); await tx.run(q.add, { id: 3, name: "orphan" }).catch(() => {}); return 1; }));
      assert.ok(error instanceof TransactionError, String(error));
      assert.match(String((error.cause as Error).message), /no x/);
      assert.deepEqual(await own.rows(), []);
      await db.transaction((tx: any) => tx.run(q.add, { id: 4, name: "after" }));
      assert.deepEqual(await own.rows(), ["after"]);
    } finally {
      await own.close();
    }
  });
}

each("a query of another database, and a client of another driver, are refused", async ({ reylo, db, dialect }) => {
  const other = queries(dialect === "sqlite" ? "postgres" : "sqlite");
  assert.match((await failed(() => db.run(other.get, { id: 1 }))).message, /^get\.sql is written for \w+, and this is /);
  assert.match((await failed(() => db.run({}))).message, /^This takes a query/);
  assert.throws(() => reylo({ nothing: true }), /^TypeError: This reylo\(\) takes /);
  assert.throws(() => reylo(undefined), /^TypeError: This reylo\(\) takes /);
});

// The drivers side by side, each on one database, whose table every check starts empty.
describe("each adapter", { concurrency: 8 }, () => {
  for (const c of CASES) {
    test(c.name, { skip: c.skip }, async (t) => {
      const { reylo } = await import(`../src/adapters/${c.subpath}.ts`);
      const own = await c.open(), db = reylo(own.client), q = queries(c.dialect);
      try {
        for (const check of CHECKS) {
          if (!check.only(c)) continue;
          await own.empty();
          await t.test(check.what, () => check.run({ ...c, ...own, reylo, db, q }));
        }
      } finally {
        await own.close();
      }
    });
  }
});

// What try() resolves to, which only the type check runs: the error is the query's own, with the
// codes and names its module writes, on an import, whose type is its query's and its columns'.
async function errorTypes(pool: PgClient, sqlite: DatabaseSync, byHand: Query<{ id: number }, { id: number }, "many", "postgres">, imported: Query<{ id: number }, { id: number }, "one", "postgres", PostgresQueryError<{ "23505": { constraint: "users_email_key"; table: "users" } }>> & QueryColumns<{ id: number }>, lite: Query<{}, never, "none", "sqlite"> & { readonly params: readonly [] }) {
  const db = reyloPg(pool);
  const a = await db.try(byHand, { id: 1 });
  if (a.error) a.error satisfies PostgresQueryError;
  const b = await db.transaction((tx) => tx.try(imported, { id: 1 }));
  if (b.error) b.error satisfies PostgresQueryError<{ "23505": { constraint: "users_email_key"; table: "users" } }>;
  else b.value satisfies { id: number };
  const c = reyloSqlite(sqlite).try(lite);
  if (c.error) c.error satisfies SqliteQueryError;
}
void errorTypes;

test("each driver's reylo() has a subpath of the package, and no other export at run time", async () => {
  const root = new URL("../", import.meta.url);
  const { exports } = JSON.parse(readFileSync(new URL("package.json", root), "utf8")) as { exports: Record<string, string> };
  const files = readdirSync(new URL("src/adapters/", root)).map((file) => `./src/adapters/${file}`);
  assert.deepEqual(Object.values(exports).filter((file) => file.startsWith("./src/adapters/")).sort(), files.sort());
  for (const file of files) {
    assert.equal(exports[file.replace("./src/", "./").replace(/\.ts$/, "")], file);
    // reylo/adapters/mssql imports the app's own mssql, which a checkout doesn't install.
    if (file !== "./src/adapters/mssql.ts") assert.deepEqual(Object.keys(await import(new URL(file, root).href)), ["reylo"], file);
  }
});

// What a call takes and gives, which only the type check runs: the query alone says its parameters'
// types and its rows', whatever the call passes.
type Roles = { roles: ("admin" | "member")[] };
function callTypes(pool: PgClient, sqlite: DatabaseSync, q: Query<Roles, { id: number }, "many", "postgres">, lite: Query<Roles, { id: number }, "many", "sqlite">, rows: Query<{ id: number }, Record<string, unknown>, "one", "postgres"> & { readonly own: 1 }, none: Query<{}, { id: number }, "many", "postgres">) {
  const db = reyloPg(pool), sync = reyloSqlite(sqlite);
  db.run(q, { roles: ["admin"] });
  // @ts-expect-error a value the parameter's type doesn't list, which the call's own must not widen it to
  db.run(q, { roles: ["owner"] });
  // @ts-expect-error the same through try()
  db.try(q, { roles: ["owner"] });
  // @ts-expect-error the same through stream()
  db.stream(q, { roles: ["owner"] });
  // @ts-expect-error the same through bindParams()
  q.bindParams({ roles: ["owner"] });
  // @ts-expect-error the same on a client that answers at once
  sync.run(lite, { roles: ["owner"] });
  // @ts-expect-error the same through its try()
  sync.try(lite, { roles: ["owner"] });
  // @ts-expect-error a parameter the statement doesn't have
  db.run(q, { roles: ["admin"], nope: 1 });
  // @ts-expect-error the parameters left out
  db.run(q);
  db.run(none);
  db.run(none, {}, { signal: new AbortController().signal });
  // A row typed by an index signature alone is that row, not its values.
  db.run(rows, { id: 1 }) satisfies Promise<Record<string, unknown>>;
  // @ts-expect-error a row, where unknown would be taken for anything's
  db.run(rows, { id: 1 }) satisfies Promise<string>;
  // A function that takes a subpath's Transaction takes the adapter, a transaction and one inside it.
  const add = (tx: PgTransaction) => tx.run(none), addNow = (tx: SqliteTransaction) => tx.run(lite, { roles: ["admin"] });
  add(db);
  db.transaction((tx) => (add(tx), tx.transaction(add)));
  addNow(sync);
  sync.transaction((tx) => (addNow(tx), tx.transaction(addNow)));
  // @ts-expect-error a function that answers later, where the client answers at once
  sync.transaction(async (tx) => addNow(tx));
}
void callTypes;
