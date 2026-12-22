import { describe, test } from "node:test";
import assert from "node:assert/strict";
import { DatabaseSync } from "node:sqlite";
import { mkdtempSync, readdirSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createRequire } from "node:module";
import { setTimeout as sleep } from "node:timers/promises";
import { reylo as reyloSqlite, type Transaction as SqliteTransaction } from "../src/adapters/node-sqlite.ts";
import { reylo as reyloPg, type Client as PgClient, type Transaction as PgTransaction } from "../src/adapters/pg.ts";
import { defineQuery, TransactionError, type PostgresQueryError, type Query, type QueryColumns, type SqliteQueryError } from "../src/index.ts";
import type { Dialect } from "../src/definition.ts";
import { driver, mysqlDatabase, mysqlLive, pgLive, postgresDatabase, sqliteWasm, DRIVERS } from "./helpers.ts";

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
  {
    name: "PGlite", subpath: "pglite", dialect: "postgres", skip: false,
    async open() {
      const { PGlite } = await import(PGLITE.resolve("@electric-sql/pglite").replace(/\.cjs$/, ".js"));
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
    const { createClient } = await import(PGLITE.resolve("@libsql/client").replace("lib-cjs", "lib-esm"));
    const client = createClient({ url: `file:${file}` });
    return { client, held: LENDS, close: async () => client.close() };
  }),
  {
    // Turso's engine keeps a file to one process and reads no other's writes, so its own database is the reader.
    name: "Turso", subpath: "turso", dialect: "sqlite", skip: false,
    async open() {
      const { connect } = await import(PGLITE.resolve("@tursodatabase/database"));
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
  for (const e of errors) assert.ok(e instanceof TransactionError && /would wait for the transaction it is made in/.test(e.message), String(e));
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
    const error = await failed(() => reylo(own.client).transaction(async (tx: any) => {
      await tx.run(q.add, { id: 1, name: "a" });
      await client.query("select 1 / 0").catch(() => {});
    }));
    assert.ok(error instanceof TransactionError);
    assert.match(error.message, /rolled this transaction back, since a statement in it had failed/);
    assert.deepEqual(await own.rows(), []);
  } finally {
    await own.close();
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
    assert.equal(exports[file.replace("./src/adapters/", "./").replace(/\.ts$/, "")], file);
    // reylo/mssql imports the app's own mssql, which a checkout doesn't install.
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
