import assert from "node:assert/strict";
import { getEventListeners } from "node:events";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { pathToFileURL } from "node:url";
import { build } from "esbuild";
import { reylo as reyloPg, type Reylo } from "../src/adapters/pg.ts";
import { reylo as reyloPostgres } from "../src/adapters/postgres.ts";
import { reylo as reyloSqlite } from "../src/adapters/node-sqlite.ts";
import { defineQuery, where, type Query } from "../src/index.ts";
import { sqlModule } from "../src/loader.ts";
import { pg as postgresType } from "./descriptors.ts";
import { closeSessions, driver, MODULE, PG, pgLive, postgresDatabase, ROOT } from "./helpers.ts";
import { imported } from "./run.ts";

// `db.stream()` on a pg Pool and on postgres.js, each with one connection, so that a stream that
// kept its own past the rows it still has to read would block the statement after it.

type Pool = { readonly name: string; readonly db: Reylo; readonly pool: any; say(sql: string): Promise<any[]>; end(): Promise<void> };
/** A pool of one connection on each driver. */
function pools(url: string, options: object = {}): Pool[] {
  const pool = new (driver("pg").Pool)({ connectionString: url, max: 1, connectionTimeoutMillis: 5000, ...options });
  return [
    { name: "pg", db: reyloPg(pool), pool, say: async (sql) => (await pool.query(sql)).rows, end: () => pool.end() },
    ...["postgres", "postgres-3"].map((name): Pool => {
      const sql = driver(name)(url, { max: 1, onnotice: () => {}, ...options });
      return { name, db: reyloPostgres(sql), pool: sql, say: (text) => sql.unsafe(text), end: () => sql.end({ timeout: 1 }) };
    }),
  ];
}

const setup = "create table items(id int primary key); insert into items select generate_series(1, 9); create sequence seq";
const list = defineQuery<Record<string, never>, { id: number }, "many", "postgres">({
  dialect: "postgres", sql: "select id from items order by id desc", params: [], columns: [["id", "int"]], cardinality: "many", readOnly: true,
});
/** Runs `f` on each driver's pool over a database of its own. */
async function each(name: string, sql: string, f: (on: Pool, own: Awaited<ReturnType<typeof postgresDatabase>>) => Promise<void>, options?: object): Promise<void> {
  const own = await postgresDatabase(name, sql);
  try {
    for (const on of pools(own.url, options)) {
      try {
        await f(on, own);
      } catch (error) {
        if (error instanceof Error) error.message = `${on.name}: ${error.message}`;
        throw error;
      } finally {
        await on.end();
      }
    }
  } finally {
    await closeSessions();
    await own.drop();
  }
}
const pid = async (on: Pool): Promise<number> => (await on.say("select pg_backend_pid() as p"))[0].p;

test("a stream gives the rows run() does, whatever its page size and whatever the app set its driver up to do", { skip: pgLive, timeout: 60_000 }, async () => {
  const dir = mkdtempSync(join(tmpdir(), "reylo-stream-"));
  writeFileSync(join(dir, "package.json"), "{}");
  writeFileSync(join(dir, ".reylo.yaml"), "js:\n  codecs:\n    decimal: number\n    bytes: string\n");
  await each("reylo_stream_rows", setup, async (on, own) => {
    writeFileSync(join(dir, ".env"), `DATABASE_URL=${own.url}\n`);
    async function built(name: string, sql: string) {
      const file = join(dir, `${name}.sql`), out = join(dir, `${name}.mjs`);
      writeFileSync(file, sql);
      writeFileSync(out, (await sqlModule(file, sql)).code.replace('from "reylo/module"', `from ${JSON.stringify(MODULE)}`));
      return await imported(out);
    }
    const db = on.db as any;
    const read = await built("export", `select id, id::bigint * 10000000000 as external_id, :ratio::numeric as ratio, :bytes::bytea as b,
      array[id,null] as a, jsonb_build_object('id',id,'d',1.25::numeric) as j, date '2020-01-02' as day
      from items where id > :after order by id desc`);
    for (const after of [9, 8, 3, 2]) {
      const params = { after, ratio: 1.25, bytes: "AAEC" }, expected = await db.run(read, params);
      assert.deepEqual(expected.map((row: { id: number }) => row.id), Array.from({ length: 9 - after }, (_, i) => 9 - i));
      for (const pageSize of [undefined, 1, 3, 100]) assert.deepEqual(await Array.fromAsync(db.stream(read, params, { pageSize })), expected);
    }
    await assert.rejects(Array.fromAsync(db.stream(read, { after: 1, ratio: 2, bytes: "%" })), /export\.sql: Parameter "bytes"/);
    // A parameter may have an option's name.
    const names = await built("names", "select :signal::text as message, :pageSize::int as size from items");
    const params = { signal: "ready", pageSize: 42 };
    assert.deepEqual(await Array.fromAsync(db.stream(names, params, { pageSize: 3 })), await db.run(names, params));
    // A type the database created, and a row value, whose fields its catalog orders: read on the
    // stream's own connection while its cursor is open, since the pool may have no other.
    const custom = await built("custom", "select i, 'happy'::text as mood from items i order by i.id");
    assert.deepEqual(await Array.fromAsync(db.stream(custom, {}, { pageSize: 2 })), Array.from({ length: 9 }, (_, i) => ({ i: { id: i + 1 }, mood: "happy" })));
    // What may write, lock or give another answer the next time is no stream's.
    const plain = await built("plain", "select id from items");
    for (const unsafe of [
      await built("delete", "delete from items returning id"),
      await built("cte", "with d as (delete from items returning id) select * from d"),
      await built("lock", "select id from items for update"),
      await built("volatile", "select nextval('seq') from items"),
      plain.extend(where`random() > 0`),
    ]) {
      assert.equal(unsafe.readOnly, false);
      await assert.rejects(Array.fromAsync(db.stream(unsafe)), /takes a query that only reads/);
    }
    assert.equal((await Array.fromAsync(db.stream(plain))).length, 9);
  }, { types: { getTypeParser: () => () => "not raw" }, transform: { value: { from: () => "not raw" } } });
  rmSync(dir, { recursive: true, force: true });
});

test("a client with no connection to lend, a query of no list and an option it can't take run nothing", { skip: pgLive }, async () => {
  const { Pool, Client } = driver("pg");
  const pool = new Pool({ connectionString: "postgres://127.0.0.1:1/postgres" }), db = reyloPg(pool) as any;
  const sql = driver("postgres")("postgres://127.0.0.1:1/postgres");
  try {
    await assert.rejects(Array.fromAsync(reyloPg(new Client()).stream(list)), /pass reylo\(\) a Pool/);
    await assert.rejects(Array.fromAsync(db.stream({})), /takes a query, imported from its \.sql file/);
    await assert.rejects(Array.fromAsync(db.stream(defineQuery({ dialect: "sqlite", sql: "select 1", params: [], cardinality: "many", readOnly: true }))), /written for sqlite/);
    for (const pageSize of [0, -1, 0.5, NaN, Infinity, 2 ** 31, "2"]) await assert.rejects(Array.fromAsync(db.stream(list, {}, { pageSize })), RangeError);
    const { signal } = new AbortController();
    await assert.rejects(Array.fromAsync(db.stream(list, { signal })), /A signal goes in the options/);
    await assert.rejects(Array.fromAsync(db.stream(list, {}, signal)), /A signal goes in the options/);
    await assert.rejects(Array.fromAsync(db.stream(list, { pageSize: 5 })), /A pageSize goes in the options/);
    for (const cardinality of ["one", "maybeOne", "none"] as const) {
      const single = defineQuery({ dialect: "postgres", sql: "select 1", params: [], cardinality, readOnly: true });
      await assert.rejects(Array.fromAsync(db.stream(single)), /returns a list of rows/);
    }
    assert.equal(pool.totalCount, 0);
    assert.equal("stream" in reyloSqlite(new (await import("node:sqlite")).DatabaseSync(":memory:")), false);
  } finally {
    await pool.end();
    await sql.end();
  }
  // A transaction's client of postgres.js, and its reserved connection, can lend none.
  const own = driver("postgres")(PG!, { max: 1 });
  try {
    await own.begin(async (tx: any) => assert.rejects(Array.fromAsync(reyloPostgres(tx).stream(list)), /reserve on a pool/));
    const reserved = await own.reserve();
    await assert.rejects(Array.fromAsync(reyloPostgres(reserved).stream(list)), /reserve on a pool/);
    await reserved.release();
    // pg's native bindings and a pool of binary results hand over no text.
    const binary = new Pool({ connectionString: PG, max: 1, binary: true });
    await assert.rejects(Array.fromAsync(reyloPg(binary).stream(list)), /binary: true/);
    assert.equal(binary.totalCount, 0);
    await binary.end();
  } finally {
    await own.end();
  }
});

test("a query from another copy of the package names its SQL file on parameter and decoding errors", { skip: pgLive }, async (t) => {
  const dir = mkdtempSync(join(tmpdir(), "reylo-copy-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const outfile = join(dir, "index.mjs");
  await build({ entryPoints: [join(ROOT, "src", "index.ts")], bundle: true, platform: "node", format: "esm", outfile });
  const { defineQuery: define } = await import(pathToFileURL(outfile).href) as typeof import("../src/index.ts");
  assert.notEqual(define, defineQuery);
  const read = define<{ id: number }, unknown, "many", "postgres">({
    source: "separate.sql", dialect: "postgres", cardinality: "many", readOnly: true,
    sql: "select array[array[$1::int]] as a", params: ["id"], inputs: { id: { type: postgresType("int4"), nullable: false } }, columns: [["a", "int[]"]],
  });
  for (const on of pools(PG!)) {
    try {
      await assert.rejects(Array.fromAsync(on.db.stream(read, { id: null! })), /separate\.sql: Parameter "id" is null/);
      await assert.rejects(Array.fromAsync(on.db.stream(read, { id: 1 })), /separate\.sql: Column "a" holds an array of/);
    } finally {
      await on.end();
    }
  }
});

test("the money parameter check runs on the stream's own session, before its cursor opens", { skip: pgLive }, async () => {
  const fees = defineQuery<{ fee: string }, { amount: string }, "many", "postgres">({
    dialect: "postgres", sql: "select $1::money::numeric::text as amount from items", params: ["fee"], inputs: { fee: { type: postgresType("money") } },
    columns: [["amount", "text"]], cardinality: "many", readOnly: true,
  });
  await each("reylo_stream_money", setup, async (on) => {
    await on.say("set lc_monetary = 'C'");
    assert.equal((await Array.fromAsync(on.db.stream(fees, { fee: "1234.50" })))[0]?.amount, "1234.50");
  });
});

test("a stream fetches a page when the last one is read, and gives its connection back on a break, a throw and every error", { skip: pgLive, timeout: 60_000 }, async (t) => {
  await each("reylo_stream_pages", setup, async (on) => {
    const { db } = on, first = await pid(on);
    // Paused at a row, the stream holds the one connection, and the statement after it waits.
    const rows = db.stream(list, {}, { pageSize: 2 })[Symbol.asyncIterator]();
    assert.deepEqual((await rows.next()).value, { id: 9 });
    let ran = false;
    const queued = pid(on).then((p) => ((ran = true), p));
    assert.deepEqual((await rows.next()).value, { id: 8 });
    await delay(20);
    assert.equal(ran, false);
    await rows.return!();
    assert.equal(await queued, first);

    for await (const _ of db.stream(list, {}, { pageSize: 1 })) break;
    assert.equal(await pid(on), first);
    const failure = new Error("consumer");
    await assert.rejects(async () => {
      for await (const _ of db.stream(list, {}, { pageSize: 1 })) throw failure;
    }, (error) => error === failure);
    assert.equal(await pid(on), first);

    const bad = defineQuery<{}, unknown, "many", "postgres">({
      dialect: "postgres", source: "bad.sql", sql: "select array[array[id]] as a from items", params: [], columns: [["a", "int[]"]], cardinality: "many", readOnly: true,
    });
    await assert.rejects(Array.fromAsync(db.stream(bad, {}, { pageSize: 1 })), /bad\.sql: Column "a" holds an array of/);
    assert.equal(await pid(on), first);
    // An error in the middle of a page, whose first rows the driver has read.
    const late = defineQuery<{}, unknown, "many", "postgres">({
      dialect: "postgres", sql: "select 100 / (i-6) as n from (select generate_series(1,9) as i) s", params: [], columns: [["n", "int"]], cardinality: "many", readOnly: true,
    });
    const seen: unknown[] = [];
    await assert.rejects(async () => {
      for await (const row of db.stream(late, {}, { pageSize: 4 })) seen.push(row);
    }, { code: "22012" });
    assert.equal(seen.length, 4);
    assert.equal(await pid(on), first);
    assert.deepEqual(await Array.fromAsync(db.stream(list)), await db.run(list));
    // A statement that writes through a function its volatility hides is refused by the server.
    await on.say("create or replace function sneaky(int) returns int language sql stable as 'select $1'");
    assert.equal((await on.say("select count(*)::int as n from pg_stat_activity where state like 'idle in transaction%' and datname = current_database()"))[0].n, 0);

    // The last page is short, so the connection goes back before its rows are read.
    const page = db.stream(list, {}, { pageSize: 10 })[Symbol.asyncIterator]();
    assert.deepEqual((await page.next()).value, { id: 9 });
    assert.equal(await pid(on), first);
    assert.deepEqual((await page.next()).value, { id: 8 });
    await page.return!();

    // With no pageSize, 128 rows, and then as many as come to about 4 MB.
    if (on.name !== "pg") return;
    const wide = defineQuery<{}, string, "many", "postgres">({
      dialect: "postgres", sql: "select repeat('x', 65532) as body from generate_series(1,200)", params: [], columns: [["body", "text"]], value: true, cardinality: "many", readOnly: true,
    });
    const client = await on.pool.connect(), queries = t.mock.method(client, "query").mock;
    client.release();
    let count = 0;
    for await (const body of db.stream(wide)) {
      assert.equal(body.length, 65532);
      count++;
    }
    assert.equal(count, 200);
    const sent = queries.calls.map((call: { arguments: unknown[] }) => (call.arguments[0] as { text: string }).text);
    assert.equal(sent[0], "begin read only");
    assert.match(sent[1]!, /^declare reylo no scroll cursor for select repeat/);
    assert.deepEqual(sent.slice(2), ["fetch 128 from reylo", "fetch 64 from reylo", "fetch 64 from reylo", "rollback"]);
  });
});

test("a stream reads a schema a migration changed under it as run() does, and one the server refuses in a read-only transaction fails", { skip: pgLive, timeout: 60_000 }, async () => {
  await each("reylo_stream_drift", `${setup}; create table log(id int); create function sneaky() returns int language plpgsql stable as $$ begin execute 'insert into log values (1)'; return 1; end $$`, async (on, own) => {
    const all = defineQuery<{}, { id: number; note: string }, "many", "postgres">({ dialect: "postgres", sql: "select * from items order by id", params: [], columns: [["id", "int"], ["note", "text"]], cardinality: "many", readOnly: true });
    await own.sql.unsafe("alter table items drop column if exists extra, drop column if exists note, add column extra int, add column note text default 'a'");
    assert.deepEqual(await Array.fromAsync(on.db.stream(all, {}, { pageSize: 4 })), await on.db.run(all));
    // A function declared STABLE that writes: the engine takes its word, and the transaction doesn't.
    const writes = defineQuery<{}, { n: number }, "many", "postgres">({ dialect: "postgres", sql: "select sneaky() as n from items", params: [], columns: [["n", "int"]], cardinality: "many", readOnly: true });
    await assert.rejects(Array.fromAsync(on.db.stream(writes)), /INSERT is not allowed in a non-volatile function|read-only transaction/);
    assert.equal((await own.sql.unsafe("select count(*)::int as n from log"))[0].n, 0);
  });
});

test("an abort gives the connection back before checkout, while queued, at a row, in a blocked read and as the last page closes", { skip: pgLive, timeout: 90_000 }, async (t) => {
  await each("reylo_stream_abort", setup, async (on, own) => {
    const { db } = on;
    for (const stage of ["before", "queued", "paused", "blocked"]) {
      const controller = new AbortController(), { signal } = controller, reason = new Error(stage);
      if (stage === "before") controller.abort(reason);
      const held = stage === "queued" ? await (on.pool.connect ?? on.pool.reserve).call(on.pool) : undefined;
      const blocked = stage === "blocked" ? await pid(on) : undefined;
      const rejected = async (rows: AsyncIterator<unknown>) => {
        await assert.rejects(rows.next(), (error) => error === reason);
        assert.equal(getEventListeners(signal, "abort").length, 0);
      };
      const rows = db.stream(list, {}, { signal, pageSize: 1 })[Symbol.asyncIterator]();
      if (blocked) {
        await own.sql.begin(async (tx: any) => {
          await tx.unsafe("lock table items in access exclusive mode");
          const pending = rejected(rows), deadline = Date.now() + 5000;
          // The wait seen on the server, rather than a guess at how long the statement takes to reach it.
          while (!(await tx`select 1 where pg_backend_pid() = any(pg_blocking_pids(${blocked}))`).length) {
            assert.ok(Date.now() < deadline, "the cursor never reached the lock");
            await delay(10);
          }
          controller.abort(reason);
          await pending;
          assert.equal((await on.say("select 1 as n"))[0].n, 1);
        });
      } else if (stage === "paused") {
        await rows.next();
        controller.abort(reason);
        // The connection is free at once, though nothing has asked the stream for another row.
        assert.equal((await on.say("select 1 as n"))[0].n, 1);
        await rejected(rows);
      } else {
        const pending = rejected(rows);
        await delay(5);
        controller.abort(reason);
        await pending;
        if (stage === "before" && on.name === "pg") assert.equal(on.pool.totalCount, 0);
        await held?.release();
      }
      assert.equal((await db.run(list)).length, 9, stage);
    }
    // Aborted as the last page's connection goes back, when the server has nothing left to cancel.
    const controller = new AbortController(), lend = on.pool.connect ? "connect" : "reserve", own_ = on.pool[lend];
    const mock = t.mock.method(on.pool, lend, async (...args: unknown[]) => {
      const client = await own_.apply(on.pool, args), { release } = client;
      client.release = (...args: unknown[]) => {
        client.release = release;
        controller.abort();
        return release.apply(client, args);
      };
      return client;
    });
    await assert.rejects(Array.fromAsync(db.stream(list, {}, { signal: controller.signal })), (e) => e === controller.signal.reason);
    mock.mock.restore();
    assert.equal((await db.run(list)).length, 9);
  });
});

test("a stream reads each column by the statement's name for it, whatever the driver's transform names it", { skip: pgLive, timeout: 60_000 }, async () => {
  const own = await postgresDatabase("reylo_stream_names", "create table cam (user_id int not null, a_b bigint not null); insert into cam values (1, 2)");
  const q = defineQuery<Record<string, never>, { user_id: number; a_b: bigint }, "many", "postgres">({ dialect: "postgres", sql: "select user_id, a_b from cam", params: [], columns: [["user_id", "int"], ["a_b", "int8"]], cardinality: "many", readOnly: true });
  try {
    for (const name of ["postgres", "postgres-3"]) {
      const postgres = driver(name), sql = postgres(own.url, { max: 1, onnotice() {}, transform: postgres.camel });
      const db = reyloPostgres(sql);
      try {
        assert.deepEqual(await Array.fromAsync(db.stream(q)), [{ user_id: 1, a_b: 2n }], name);
        assert.deepEqual(await db.run(q), [{ user_id: 1, a_b: 2n }], name);
      } finally {
        await sql.end({ timeout: 1 });
      }
    }
  } finally {
    await closeSessions();
    await own.drop();
  }
});

async function types(db: Reylo) {
  const q = null! as Query<{ after: number }, { id: bigint }, "many", "postgres">;
  const one = null! as Query<{}, number, "one", "postgres">;
  const sqlite = null! as Query<{}, number, "many", "sqlite">;
  const rows: AsyncIterable<{ id: bigint }> = db.stream(q, { after: 1 });
  db.stream(q, { after: 1 }, { pageSize: 1, signal: new AbortController().signal });
  db.stream(list, {}, { pageSize: 1 });
  db.stream(list, undefined, { pageSize: 1 });
  const optional = null! as Query<{ pageSize?: number }, number, "many", "postgres">;
  db.stream(optional);
  db.stream(optional, { pageSize: 42 }, { pageSize: 2 });
  // @ts-expect-error optional parameters are still SQL parameters
  db.stream(optional, { signal: AbortSignal.timeout(1000) });
  // @ts-expect-error an option it doesn't have
  db.stream(list, {}, { size: 5 });
  // @ts-expect-error bound queries are not stream inputs
  db.stream(q.bindParams({ after: 1 }));
  // @ts-expect-error one row
  db.stream(one);
  // @ts-expect-error wrong dialect
  db.stream(sqlite);
  // @ts-expect-error required parameter
  db.stream(q);
  // @ts-expect-error wrong parameter type
  db.stream(q, { after: "1" });
  for await (const row of db.stream(q, { after: 1 })) {
    // @ts-expect-error an element, not the array or any
    row.length;
  }
  // A transaction runs on one connection, which its statements need between a stream's pages.
  // @ts-expect-error no stream() on a transaction
  await db.transaction(async (tx) => tx.stream(list));
  return rows;
}
void types;
