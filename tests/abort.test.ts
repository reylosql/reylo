import { test } from "node:test";
import assert from "node:assert/strict";
import { getEventListeners } from "node:events";
import { existsSync } from "node:fs";
import { join } from "node:path";
import { defineQuery } from "../src/index.ts";
import { whileRunning } from "../src/execute.ts";
import { CLICKHOUSE, clickhouseLive, DRIVERS, driver, MYSQL, mysqlLive, PG, pgLive } from "./helpers.ts";

// What a signal does to a call: an aborted one sends nothing, a statement it cancels rejects with
// its reason, and one the database finished first resolves. Statements here are defined by hand,
// so they run as written.

const sleep = defineQuery<{ s: number }, string, "many", "postgres">({ dialect: "postgres", sql: "select pg_sleep($1)::text", params: ["s"], value: true });
const one = defineQuery<Record<never, never>, number, "one", "postgres">({ dialect: "postgres", sql: "select 1", params: [], cardinality: "one", value: true });

/** A client that fails the test if anything reaches it. */
const untouchable = new Proxy(
  {},
  {
    get(_target, key) {
      if (key === "then") return undefined;
      throw new Error(`the client was read (${String(key)}) after the signal had aborted`);
    },
  },
) as never;

/** The abort listeners on `signal`, as Node counts them. */
const listeners = (signal: AbortSignal) => getEventListeners(signal, "abort").length;

test("an aborted signal rejects with its reason and touches nothing: .run(), .try() and .with(), with parameters and without", async () => {
  const reason = new Error("gone");
  const signal = AbortSignal.abort(reason);
  await assert.rejects(sleep.run(untouchable, { s: 1 }, { signal }), (e) => e === reason);
  await assert.rejects(one.run(untouchable, {}, { signal }), (e) => e === reason);
  await assert.rejects(one.run(untouchable, undefined, { signal }), (e) => e === reason);
  await assert.rejects(sleep.try(untouchable, { s: 1 }, { signal }), (e) => e === reason);
  await assert.rejects(sleep.with(untouchable)({ s: 1 }, { signal }), (e) => e === reason);
  // The default reason is the AbortError the signal made.
  await assert.rejects(one.run(untouchable, {}, { signal: AbortSignal.abort() }), { name: "AbortError" });
});

test("the options are { signal } alone, and anything else is refused before the statement runs", async () => {
  const signal = new AbortController().signal;
  await assert.rejects(one.run(untouchable, {}, signal as never), { name: "TypeError", message: "The options after the parameters are an object, { signal }; got an AbortSignal itself: pass { signal }." });
  await assert.rejects(one.run(untouchable, {}, { sginal: signal } as never), { name: "TypeError", message: 'The options after the parameters take signal alone; got "sginal".' });
  await assert.rejects(one.run(untouchable, {}, { signal: "soon" } as never), { name: "TypeError", message: "The option signal takes an AbortSignal; got string." });
  await assert.rejects(one.try(untouchable, {}, null as never), { name: "TypeError", message: "The options after the parameters are an object, { signal }; got null." });
});

test("whileRunning: the cancel runs once, on abort, the listener goes when the statement settles, and the result waits for the cancel", async () => {
  const controller = new AbortController();
  let cancels = 0;
  let finish!: (v: string) => void;
  const running = whileRunning(new Promise<string>((resolve) => (finish = resolve)), controller.signal, async () => {
    cancels++;
    await new Promise((resolve) => setTimeout(resolve, 20));
    events.push("cancelled");
  });
  const events: string[] = [];
  assert.equal(listeners(controller.signal), 1);
  controller.abort();
  controller.abort();
  finish("done");
  assert.equal(await running.then((v) => (events.push(v), v)), "done");
  assert.deepEqual(events, ["cancelled", "done"]);
  assert.equal(cancels, 1);
  assert.equal(listeners(controller.signal), 0);
  // A statement that settles before any abort leaves no listener behind, and a cancel that throws leaves the statement to settle.
  const long = new AbortController();
  for (let i = 0; i < 50; i++) await whileRunning(Promise.resolve(i), long.signal, () => assert.fail("no abort"));
  assert.equal(listeners(long.signal), 0);
  const failing = whileRunning(Promise.reject(new Error("statement")), AbortSignal.abort(), () => {
    throw new Error("cancel");
  });
  await assert.rejects(failing, { message: "statement" });
});

test("a driver that can't cancel a statement once sent runs it to its end: PGlite resolves after a mid-statement abort", { skip: !existsSync(join(DRIVERS, "@electric-sql", "pglite")) && "lab/drivers is not installed" }, async () => {
  const { PGlite } = driver("@electric-sql/pglite");
  const db = new PGlite();
  try {
    const signal = AbortSignal.timeout(50);
    assert.deepEqual(await sleep.run(db, { s: 0.3 }, { signal }), [""]);
    assert.equal(signal.aborted, true);
    assert.equal(listeners(signal), 0);
  } finally {
    await db.close();
  }
});

/** Runs `run`, and how long it took to settle, with what. */
async function timed<T>(run: () => Promise<T>): Promise<{ ms: number; value?: T; error?: unknown }> {
  const start = performance.now();
  try {
    return { ms: performance.now() - start, value: await run() };
  } catch (error) {
    return { ms: performance.now() - start, error };
  }
}

/** A statement of five seconds a 150 ms signal cancelled on the server: rejected with the signal's reason well before it would have ended. */
async function cancels(run: (signal: AbortSignal) => Promise<unknown>) {
  const signal = AbortSignal.timeout(150);
  const { ms, error } = await timed(() => run(signal));
  assert.equal(error, signal.reason, `rejected with ${String(error)}`);
  assert.ok(ms < 3000, `took ${ms} ms`);
  assert.equal(listeners(signal), 0);
}

test("pg: a running statement is cancelled on the server, on a Pool, a Client and a PoolClient, and the connection runs the next one", { skip: pgLive || (!existsSync(join(DRIVERS, "pg")) && "lab/drivers is not installed") }, async () => {
  const pg = driver("pg");
  const pool = new pg.Pool({ connectionString: PG, max: 1 });
  const client = new pg.Client(PG);
  await client.connect();
  try {
    await cancels((signal) => sleep.run(pool, { s: 5 }, { signal }));
    assert.equal(await one.run(pool), 1);
    await cancels((signal) => sleep.run(client, { s: 5 }, { signal }));
    assert.equal(await one.run(client), 1);
    const checkedOut = await pool.connect();
    try {
      await cancels((signal) => sleep.with(checkedOut)({ s: 5 }, { signal }));
      assert.equal(await one.run(checkedOut), 1);
    } finally {
      checkedOut.release();
    }
    // `.try()` rejects with the reason, not with Postgres's query_canceled (57014).
    await cancels((signal) => sleep.try(pool, { s: 5 }, { signal }));
    // A custom reason is the rejection itself.
    const controller = new AbortController();
    const mine = new Error("mine");
    setTimeout(() => controller.abort(mine), 100);
    await assert.rejects(sleep.run(client, { s: 5 }, { signal: controller.signal }), (e) => e === mine);
    // A statement the database finishes before the signal aborts resolves, and so does one the signal never reaches.
    const late = AbortSignal.timeout(2000);
    assert.deepEqual(await sleep.run(client, { s: 0.05 }, { signal: late }), [""]);
    assert.equal(listeners(late), 0);
  } finally {
    await client.end();
    await pool.end();
  }
});

test("pg: a statement waiting behind another on the same client is never sent once its signal aborts, and the other runs to its end", { skip: pgLive || (!existsSync(join(DRIVERS, "pg")) && "lab/drivers is not installed") }, async () => {
  const pg = driver("pg");
  const client = new pg.Client(PG);
  await client.connect();
  try {
    const controller = new AbortController();
    const first = sleep.run(client, { s: 0.3 });
    const queued = assert.rejects(sleep.run(client, { s: 5 }, { signal: controller.signal }), (e) => e === controller.signal.reason);
    setTimeout(() => controller.abort(), 50);
    assert.deepEqual(await first, [""]);
    await queued;
    assert.equal(await one.run(client), 1);
  } finally {
    await client.end();
  }
});

test("postgres.js, from 3 and on 4.2, and Drizzle's Postgres driver: a running statement is cancelled on the server, inside a transaction too", { skip: pgLive }, async () => {
  for (const name of ["postgres", "postgres-3"]) {
    const sql = driver(name)(PG!, { max: 1, onnotice: () => {} });
    try {
      await cancels((signal) => sleep.run(sql, { s: 5 }, { signal }));
      assert.equal(await one.run(sql), 1);
      // A cancelled statement fails its transaction, as any error does, and postgres.js rolls it back.
      await assert.rejects(
        sql.begin(async (tx: unknown) => {
          await cancels((signal) => sleep.run(tx as never, { s: 5 }, { signal }));
          await one.run(tx as never);
        }),
        { name: "PostgresError" },
      );
      assert.equal(await one.run(sql), 1);
    } finally {
      await sql.end();
    }
  }
  const { createPool } = driver("drizzle-orm/postgres/client");
  const pool = createPool(PG);
  try {
    await cancels((signal) => sleep.run(pool, { s: 5 }, { signal }));
    assert.equal(await one.run(pool), 1);
  } finally {
    await pool.end();
  }
});

test("Knex over pg: the statement on the connection Knex lends is cancelled, and the connection goes back to the pool", { skip: pgLive || (!existsSync(join(DRIVERS, "knex")) && "lab/drivers is not installed") }, async () => {
  const knex = driver("knex")({ client: "pg", connection: PG, pool: { min: 0, max: 1 } });
  try {
    await cancels((signal) => sleep.run(knex, { s: 5 }, { signal }));
    assert.equal(await one.run(knex), 1);
  } finally {
    await knex.destroy();
  }
});

test("ClickHouse: a running statement is killed on the server by its query id, and the client runs the next one", { skip: clickhouseLive }, async () => {
  const { createClient } = driver("@clickhouse/client");
  const client = createClient({ url: CLICKHOUSE, log: { level: 127 } });
  const slow = defineQuery<Record<never, never>, number, "many", "clickhouse">({ dialect: "clickhouse", sql: "select sleepEachRow(0.5) from numbers(10) settings max_block_size = 1", params: [], value: true });
  const once = defineQuery<Record<never, never>, number, "one", "clickhouse">({ dialect: "clickhouse", sql: "select 1", params: [], cardinality: "one", value: true });
  try {
    await cancels((signal) => slow.run(client, {}, { signal }));
    await cancels((signal) => slow.try(client, {}, { signal }));
    assert.equal(await once.run(client), 1);
    const left = await client.query({ query: "select count() as n from system.processes where query like '%sleepEachRow(0.5)%' and query not like '%system.processes%'", format: "JSONEachRow" });
    assert.deepEqual(((await left.json()) as { n: string | number }[]).map(({ n }) => Number(n)), [0]);
  } finally {
    await client.close();
  }
});

// MySQL's SLEEP() returns 1 when its statement is killed, so a statement that only sleeps would
// succeed: sleeping on two rows, the second checks the kill and fails the statement.
const mysqlSleep = defineQuery<{ s: number }, bigint, "many", "mysql">({ dialect: "mysql", sql: "select sleep(?) from (select 1 union all select 2) t", params: ["s"], value: true });
const mysqlOne = defineQuery<Record<never, never>, bigint, "one", "mysql">({ dialect: "mysql", sql: "select 1", params: [], cardinality: "one", value: true });

/** The statements of the test MySQL still sleeping, which a kill leaves none of. */
async function sleeping(admin: { query(sql: string): Promise<[unknown[], unknown]> }) {
  const [rows] = await admin.query("select count(*) as n from information_schema.processlist where info like 'select sleep(%'");
  return Number((rows[0] as { n: number }).n);
}

test("mysql2: a running statement is killed on the server, on a Pool, a Connection, a PoolConnection and the callback API, and the connection runs the next one", { skip: mysqlLive }, async () => {
  const mysql = driver("mysql2/promise");
  const callbackApi = driver("mysql2");
  const pool = mysql.createPool({ uri: MYSQL, connectionLimit: 1 });
  const conn = await mysql.createConnection(MYSQL);
  const callbackConn = callbackApi.createConnection(MYSQL);
  try {
    await cancels((signal) => mysqlSleep.run(pool, { s: 5 }, { signal }));
    assert.equal(await mysqlOne.run(pool), 1n);
    await cancels((signal) => mysqlSleep.run(conn, { s: 5 }, { signal }));
    assert.equal(await mysqlOne.run(conn), 1n);
    await cancels((signal) => mysqlSleep.try(conn, { s: 5 }, { signal }));
    await cancels((signal) => mysqlSleep.run(callbackConn, { s: 5 }, { signal }));
    assert.equal(await mysqlOne.run(callbackConn), 1n);
    const checkedOut = await pool.getConnection();
    try {
      await cancels((signal) => mysqlSleep.with(checkedOut)({ s: 5 }, { signal }));
      assert.equal(await mysqlOne.run(checkedOut), 1n);
    } finally {
      checkedOut.release();
    }
    assert.equal(await sleeping(conn), 0);
    // A statement the database finishes first resolves.
    const late = AbortSignal.timeout(3000);
    assert.deepEqual(await mysqlSleep.run(conn, { s: 0 }, { signal: late }), [0n, 0n]);
    assert.equal(listeners(late), 0);
  } finally {
    await conn.end();
    await pool.end();
    await new Promise((resolve) => callbackConn.end(resolve));
  }
});

test("mysql2: a statement sent behind another caller's on the same connection is never killed, so the kill can't reach the other's", { skip: mysqlLive }, async () => {
  const conn = await driver("mysql2/promise").createConnection(MYSQL);
  try {
    const first = mysqlSleep.run(conn, { s: 0.3 });
    const signal = AbortSignal.timeout(100);
    const second = mysqlSleep.run(conn, { s: 0.3 }, { signal });
    assert.deepEqual(await first, [0n, 0n]);
    assert.deepEqual(await second, [0n, 0n]);
  } finally {
    await conn.end();
  }
});

test("mariadb: a running statement on a Pool is killed on the server with the connection it was checked out on, and the pool runs the next one", { skip: mysqlLive || (!existsSync(join(DRIVERS, "mariadb")) && "lab/drivers is not installed") }, async () => {
  const mariadb = driver("mariadb");
  const url = new URL(MYSQL!);
  const pool = mariadb.createPool({ host: url.hostname, port: Number(url.port), user: decodeURIComponent(url.username), password: decodeURIComponent(url.password), connectionLimit: 1 });
  try {
    await cancels((signal) => mysqlSleep.run(pool, { s: 5 }, { signal }));
    assert.equal(await mysqlOne.run(pool), 1n);
    const admin = await driver("mysql2/promise").createConnection(MYSQL);
    try {
      assert.equal(await sleeping(admin), 0);
    } finally {
      await admin.end();
    }
  } finally {
    await pool.end();
  }
});

test("Knex over mysql2: the statement on the connection Knex lends is killed, and the connection goes back to the pool", { skip: mysqlLive || (!existsSync(join(DRIVERS, "knex")) && "lab/drivers is not installed") }, async () => {
  const knex = driver("knex")({ client: "mysql2", connection: MYSQL, pool: { min: 0, max: 1 } });
  try {
    await cancels((signal) => mysqlSleep.run(knex, { s: 5 }, { signal }));
    assert.equal(await mysqlOne.run(knex), 1n);
  } finally {
    await knex.destroy();
  }
});
