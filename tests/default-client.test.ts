// A query given no client runs on the one setDefaultClient set (src/index.ts, `callArgs`).
import { test } from "node:test";
import assert from "node:assert/strict";
import { DatabaseSync } from "node:sqlite";
import { defineQuery, setDefaultClient } from "../src/index.ts";
import { closeSessions, driver, PG, pgLive } from "./helpers.ts";

const plus = defineQuery<{ n: number }, { n: number }, "one", "sqlite">({ dialect: "sqlite", sql: "select ? + 1 as n", params: ["n"], cardinality: "one" });
const optional = defineQuery<{ n?: number | null }, { n: number }, "one", "sqlite">({ dialect: "sqlite", sql: "select coalesce(?, 0) as n", params: ["n"], cardinality: "one" });
const one = defineQuery<{}, { n: number }, "one", "sqlite">({ dialect: "sqlite", sql: "select 1 as n", params: [], cardinality: "one" });

test("a query given no client runs on the default client, and one passed to the call still wins", async (t) => {
  const db = new DatabaseSync(":memory:");
  const other = new DatabaseSync(":memory:");
  other.exec("create table marker (x)");
  const inOther = defineQuery<{}, { n: number }, "one", "sqlite">({ dialect: "sqlite", sql: "select count(*) as n from marker", params: [], cardinality: "one" });
  t.after(() => setDefaultClient(undefined));
  await assert.rejects(() => plus.run({ n: 1 }), { name: "TypeError", message: /^No client to run the query on: pass one, as \.run\(db, params\), or set one for every query with setDefaultClient\(db\)\.$/ });
  assert.throws(() => one.runSync(), { name: "TypeError", message: /^No client to run the query on/ });
  setDefaultClient(db);
  assert.deepEqual({ ...(await plus.run({ n: 1 })) }, { n: 2 });
  assert.deepEqual({ ...plus.runSync({ n: 2 }) }, { n: 3 });
  assert.deepEqual({ ...(await one.run()) }, { n: 1 });
  assert.deepEqual({ ...one.runSync() }, { n: 1 });
  assert.deepEqual({ ...((await plus.try({ n: 3 })).value ?? {}) }, { n: 4 });
  assert.deepEqual({ ...(plus.trySync({ n: 4 }).value ?? {}) }, { n: 5 });
  // Parameters that may all be left out: one argument that holds data is the parameters, none is no parameters.
  assert.deepEqual({ ...(await optional.run({ n: 7 })) }, { n: 7 });
  assert.deepEqual({ ...(await optional.run()) }, { n: 0 });
  // A client passed to the call, as a transaction would be, runs it, a proxy of one included (a
  // binding in Wrangler's local dev has no prototype); one passed as undefined is refused, never the default.
  assert.deepEqual({ ...(await inOther.run(other)) }, { n: 0 });
  assert.deepEqual({ ...(await optional.run(other, { n: 8 })) }, { n: 8 });
  const proxied = new Proxy(Object.create(null), { get: (_, key) => (typeof (other as any)[key] === "function" ? (other as any)[key].bind(other) : (other as any)[key]) });
  assert.deepEqual({ ...(await inOther.run(proxied)) }, { n: 0 });
  await assert.rejects(() => optional.run(undefined as never, { n: 9 }), /reylo cannot run a sqlite statement on undefined\./);
  // Parameters that are no plain object, as a class's instance, are parameters still.
  assert.deepEqual({ ...(await plus.run(Object.create({ unused: 1 }, { n: { value: 5, enumerable: true } }))) }, { n: 6 });
  await assert.rejects(() => inOther.run(), /no such table: marker/);
  // The database's error is read as the default client's.
  const failing = defineQuery<{}, unknown, "many", "sqlite">({ dialect: "sqlite", sql: "select * from missing", params: [], cardinality: "many" });
  const { error } = await failing.try();
  assert.equal(error?.code, "SQLITE_ERROR");
  db.close();
  other.close();
});

test("postgres: a query given no client runs on a default pg pool or postgres.js client", { skip: pgLive }, async (t) => {
  const add = defineQuery<{ n: number }, { n: number }, "one", "postgres">({ dialect: "postgres", sql: "select $1::int + 1 as n", params: ["n"], cardinality: "one" });
  const pg = driver("pg");
  const pool = new pg.Pool({ connectionString: PG });
  const js = driver("postgres")(PG, { max: 1 });
  t.after(async () => {
    setDefaultClient(undefined);
    await pool.end();
    await js.end();
    await closeSessions();
  });
  for (const db of [pool, js]) {
    setDefaultClient(db);
    assert.deepEqual(await add.run({ n: 1 }), { n: 2 });
  }
});
