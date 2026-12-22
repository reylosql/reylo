import assert from "node:assert/strict";
import { getEventListeners } from "node:events";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { pathToFileURL } from "node:url";
import { build } from "esbuild";
import { defineQuery, stream, where, type Query } from "../src/index.ts";
import { sqlModule } from "../src/loader.ts";
import { pg as postgresType } from "./descriptors.ts";
import { closeSessions, driver, MODULE, PG, pgLive, postgresDatabase, ROOT } from "./helpers.ts";
import { on } from "./run.ts";

const setup = "create table items(id int primary key); insert into items select generate_series(1, 9); create sequence seq";
const list = defineQuery<Record<string, never>, { id: number }, "many", "postgres">({
  dialect: "postgres", sql: "select id from items order by id desc", params: [], columns: [["id", "int"]], cardinality: "many", readOnly: true,
});

test("postgres.js cursor pages are raw, pull-driven and release the only connection", { skip: pgLive, timeout: 15000 }, async (t) => {
  const own = await postgresDatabase("reylo_js_stream", setup);
  const sql = driver("postgres")(own.url, { max: 1 });
  const read = defineQuery<{ after: number }, { id: number; label: string | null }, "many", "postgres">({
    dialect: "postgres", sql: "select id, nullif(id, 8)::text as label from items where id > $1 order by id desc", params: ["after"],
    columns: [["id", "int"], ["label", "text"]], cardinality: "many", readOnly: true,
  });
  try {
    for (const after of [9, 8, 3, 2]) {
      const rows = await Array.fromAsync(stream(sql, read, { after }, { pageSize: 3 }));
      assert.deepEqual(rows, await on(own.sql).run(read, { after }));
    }
    const late = defineQuery<{}, { n: number }, "many", "postgres">({
      dialect: "postgres", sql: "select 10 / (i-4) as n from generate_series(1,5) g(i)", params: [], columns: [["n", "int"]], cardinality: "many", readOnly: true,
    });
    const next = () => stream(sql, late, { pageSize: 2 })[Symbol.asyncIterator]();
    const rows = next();
    assert.deepEqual((await rows.next()).value, { n: -3 });
    await rows.return!();
    const all = next();
    assert.deepEqual((await all.next()).value, { n: -3 });
    assert.deepEqual((await all.next()).value, { n: -5 });
    await assert.rejects(all.next(), /division by zero/);
    assert.equal((await sql.unsafe("select 1 as n"))[0].n, 1);

    const paused = new AbortController();
    const held = stream(sql, list, { signal: paused.signal, pageSize: 2 })[Symbol.asyncIterator]();
    assert.deepEqual((await held.next()).value, { id: 9 });
    paused.abort();
    assert.equal((await sql.unsafe("select 1 as n"))[0].n, 1);
    await assert.rejects(held.next(), (e) => e === paused.signal.reason);
    assert.equal(getEventListeners(paused.signal, "abort").length, 0);
    const [{ pid }] = await sql.unsafe("select pg_backend_pid() as pid");
    await own.sql.begin(async (tx: any) => {
      await tx.unsafe("lock table items in access exclusive mode");
      const blocked = new AbortController();
      const pending = Array.fromAsync(stream(sql, list, { signal: blocked.signal }));
      const deadline = Date.now() + 5000;
      while (!(await tx`select 1 where pg_backend_pid() = any(pg_blocking_pids(${pid}))`).length) {
        assert.ok(Date.now() < deadline, "the cursor never reached the lock");
        await delay(10);
      }
      blocked.abort();
      await assert.rejects(pending, (e) => e === blocked.signal.reason);
      assert.equal((await sql.unsafe("select 1 as n"))[0].n, 1);
    });
    const reserved = await sql.reserve();
    try {
      await assert.rejects(Array.fromAsync(stream(reserved, list)), /pool/);
      const queued = new AbortController();
      const pending = Array.fromAsync(stream(sql, list, { signal: queued.signal }));
      await delay(0);
      assert.equal(sql.stats.waiting, 1);
      queued.abort();
      await assert.rejects(pending, (e) => e === queued.signal.reason);
      assert.equal(sql.stats.waiting, 0);
    } finally {
      await reserved.release();
    }
    const last = stream(sql, list, { pageSize: 10 })[Symbol.asyncIterator]();
    assert.deepEqual((await last.next()).value, { id: 9 });
    assert.equal((await sql.unsafe("select 1 as n"))[0].n, 1);
    await last.return!();
    const transformed = driver("postgres")(own.url, { max: 1, transform: { value: { from: () => "not raw" } } });
    try {
      const raw = Array.fromAsync(stream(transformed, list, { pageSize: 2 }));
      assert.deepEqual(await raw, await on(own.sql).run(list));
    } finally {
      await transformed.end();
    }
    // Abort as the empty result closes, after the server can no longer cancel the query.
    const eof = new AbortController();
    const reserve = sql.reserve;
    const mock = t.mock.method(sql, "reserve", async () => {
      const client = await reserve();
      const release = client.release;
      client.release = () => { eof.abort(); return release(); };
      return client;
    });
    await assert.rejects(Array.fromAsync(stream(sql, read, { after: 9 }, { signal: eof.signal })), (e) => e === eof.signal.reason);
    mock.mock.restore();
    await own.sql.unsafe("alter table items alter column id type text using id::text");
    for (const after of [0, 9]) {
      const changed = defineQuery<{}, { id: number }, "many", "postgres">({
        dialect: "postgres", sql: `select id from items where id::int > ${after}`, params: [], columns: [["id", "int"]], cardinality: "many", readOnly: true,
      });
      await assert.rejects(Array.fromAsync(stream(sql, changed, { pageSize: 2 })), /unchanged columns/);
    }
  } finally {
    await sql.end({ timeout: 1 });
    await own.drop();
  }
});

test("unsupported clients, cardinalities and invalid options run nothing", { skip: pgLive }, async () => {
  const pg = driver("pg");
  const pool = new pg.Pool({ connectionString: "postgres://127.0.0.1:1/postgres" });
  const client = new pg.Client();
  const old = driver("postgres-3")("postgres://127.0.0.1:1/postgres", { fetch_types: false });
  try {
    await assert.rejects(Array.fromAsync(stream(old, list)), /postgres.js 4.1/);
    assert.equal("stream" in list, false);
    assert.equal("stream" in list.bindClient(pool), false);
    await assert.rejects(Array.fromAsync(stream(client, list)), /pg Pool/);
    await assert.rejects(Array.fromAsync(stream(pool, {} as never)), /Reylo query/);
    for (const pageSize of [0, -1, 0.5, NaN, Infinity, 8193, 2 ** 32]) {
      await assert.rejects(Array.fromAsync(stream(pool, list, { pageSize })), RangeError);
    }
    const signal = new AbortController().signal;
    for (const options of [{ signal: {} }, signal, null, { size: 5 }]) {
      await assert.rejects(Array.fromAsync(stream(pool, list, options as never)), TypeError);
    }
    // @ts-expect-error a query with no parameters takes options directly, without a placeholder
    await assert.rejects(Array.fromAsync(stream(pool, list, undefined, { signal })), /without parameters/);
    for (const cardinality of ["one", "maybeOne", "none"] as const) {
      const single = defineQuery({ dialect: "postgres", sql: "select 1", params: [], cardinality, readOnly: true });
      await assert.rejects(Array.fromAsync(stream(pool, single as never)), /many-row/);
    }
    assert.equal(pool.totalCount, 0);
  } finally {
    await old.end();
    await pool.end();
  }
});

test("a Postgres import streams the same rows as .run(), with its own codecs and checks", { skip: pgLive }, async () => {
  const own = await postgresDatabase("reylo_stream_rows", setup);
  const pg = driver("pg");
  const pool = new pg.Pool({ connectionString: own.url, max: 1, types: { getTypeParser: () => () => "not raw" } });
  const dir = mkdtempSync(join(tmpdir(), "reylo-stream-"));
  writeFileSync(join(dir, "package.json"), '{"dependencies":{"pg":"*"}}');
  writeFileSync(join(dir, ".env"), `DATABASE_URL=${own.url}\n`);
  writeFileSync(join(dir, ".reylo.yaml"), "js:\n  codecs:\n    decimal: number\n    bytes: string\n");
  async function built(name: string, sql: string) {
    const file = join(dir, name + ".sql");
    writeFileSync(file, sql);
    const { code } = await sqlModule(file, sql, dir);
    const out = join(dir, name + ".mjs");
    writeFileSync(out, code.replace('from "reylo/module"', `from ${JSON.stringify(MODULE)}`));
    return (await import(pathToFileURL(out).href)).default;
  }
  try {
    const read = await built("export", `select id, id::bigint * 10000000000 as external_id, :ratio::numeric as ratio, :bytes::bytea as b,
      array[id,null] as a, jsonb_build_object('id',id,'d',1.25::numeric) as j, date '2020-01-02' as day
      from items where id > :after order by id desc`);
    assert.equal("stream" in read, false);
    assert.equal("stream" in read.bindClient(pool), false);
    const options = { pageSize: 3 };
    for (const after of [9, 8, 3, 2]) {
      const params = { after, ratio: 1.25, bytes: "AAEC" };
      const expected = await on(pool).run(read, params);
      assert.deepEqual(expected.map((row: { id: number }) => row.id), Array.from({ length: 9 - after }, (_, i) => 9 - i));
      assert.deepEqual(await Array.fromAsync(stream(pool, read, params, options)), expected);
      assert.deepEqual(await Array.fromAsync(stream(own.sql, read, params, options)), expected);
    }
    await assert.rejects(Array.fromAsync(stream(pool, read, { after: 1, ratio: 2, bytes: "%" })), /export\.sql: Parameter "bytes"/);
    const plain = await built("plain", "select id from items");
    assert.equal((await Array.fromAsync(stream(pool, plain, options))).length, 9);
    const signal = new AbortController().signal;
    for (const misplaced of [{ signal }, options, signal]) {
      await assert.rejects(Array.fromAsync(stream(pool, read, misplaced)), /after the parameters/);
    }
    const names = await built("names", "select :signal::text as message, :pageSize::int as size from items");
    const params = { signal: "ready", pageSize: 42 };
    assert.deepEqual(await Array.fromAsync(stream(pool, names, params, options)), await on(pool).run(names, params));
    for (const unsafe of [
      await built("delete", "delete from items returning id"),
      await built("cte", "with d as (delete from items returning id) select * from d"),
      await built("lock", "select id from items for update"),
      await built("volatile", "select nextval('seq') from items"),
      plain.extend(where`random() > 0`),
    ]) {
      assert.equal(unsafe.readOnly, false);
      await assert.rejects(Array.fromAsync(stream(pool, unsafe)), /read-only/);
    }
    await own.sql.unsafe("alter table items alter column id type text using '0' || id::text");
    await assert.rejects(Array.fromAsync(stream(pool, plain)), /unchanged columns/);
    await own.sql.unsafe("create type mood as enum ('happy', 'sad')");
    const custom = await built("custom", "select 'happy'::mood as mood from items");
    await assert.rejects(Array.fromAsync(stream(pool, custom)), /built-in Postgres types/);
  } finally {
    await pool.end();
    await closeSessions();
    await own.drop();
  }
});

test("a separately bundled query names its SQL file on parameter and decoding errors", { skip: pgLive }, async (t) => {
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
  const pg = driver("pg");
  const pool = new pg.Pool({ connectionString: PG, max: 1 });
  try {
    await assert.rejects(Array.fromAsync(stream(pool, read, { id: null! })), /separate\.sql: Parameter "id" is null/);
    assert.equal(pool.totalCount, 0);
    await assert.rejects(Array.fromAsync(stream(pool, read, { id: 1 })), /separate\.sql: Column "a" holds an array of 2 dimensions/);
  } finally {
    await pool.end();
  }
});

test("the money parameter check runs on the cursor's own session, before opening the portal", { skip: pgLive }, async (t) => {
  const own = await postgresDatabase("reylo_stream_money", setup);
  const pg = driver("pg");
  const pool = new pg.Pool({ connectionString: own.url, max: 1, connectionTimeoutMillis: 3000 });
  const fees = defineQuery<{ fee: string }, { amount: string }, "many", "postgres">({
    dialect: "postgres", sql: "select $1::money::numeric::text as amount from items", params: ["fee"], inputs: { fee: { type: postgresType("money") } },
    columns: [["amount", "text"]], cardinality: "many", readOnly: true,
  });
  try {
    const client = await pool.connect();
    await client.query("set lc_monetary = 'C'");
    const queries = t.mock.method(client, "query").mock;
    client.release();
    const rows = await Array.fromAsync(stream(pool, fees, { fee: "1234.50" }));
    assert.equal(rows[0]?.amount, "1234.50");
    assert.match(queries.calls[0]!.arguments[0].text, /::money::text/);
  } finally {
    await pool.end();
    await own.drop();
  }
});

test("a cursor fetches on demand, and returns its connection on break, throw and decode failure", { skip: pgLive }, async (t) => {
  const own = await postgresDatabase("reylo_stream_pages", setup);
  const pg = driver("pg");
  const pool = new pg.Pool({ connectionString: own.url, max: 1, connectionTimeoutMillis: 3000 });
  const pid = async () => (await pool.query("select pg_backend_pid() p")).rows[0].p;
  const Cursor: { prototype: { read(size: number, callback: unknown): void } } = createRequire(import.meta.url)("pg-cursor");
  const reads = t.mock.method(Cursor.prototype, "read").mock;
  try {
    const timed = new pg.Pool({ connectionString: own.url, max: 1, query_timeout: 3000 });
    const binary = new pg.Pool({ connectionString: own.url, max: 1, binary: true });
    try {
      await assert.rejects(Array.fromAsync(stream(binary, list)), /binary: true/);
      assert.equal(binary.idleCount, 1);
      await assert.rejects(Array.fromAsync(stream(timed, list)), /query_timeout/);
      assert.equal(timed.idleCount, 1);
      assert.equal(reads.callCount(), 0);
      assert.equal((await on(timed).run(list)).length, 9);
    } finally {
      await timed.end();
      await binary.end();
    }
    const first = await pid();
    const rows = stream(pool, list, { pageSize: 2 })[Symbol.asyncIterator]();
    assert.equal(pool.idleCount, 1);
    assert.deepEqual((await rows.next()).value, { id: 9 });
    const queued = pid();
    assert.equal(pool.waitingCount, 1);
    assert.deepEqual((await rows.next()).value, { id: 8 });
    assert.equal(reads.callCount(), 1);
    await rows.return!();
    assert.equal(await queued, first);

    for await (const row of stream(pool, list, { pageSize: 1 })) break;
    assert.equal(await pid(), first);
    const failure = new Error("consumer");
    await assert.rejects(async () => {
      for await (const row of stream(pool, list, { pageSize: 1 })) throw failure;
    }, (error) => error === failure);
    assert.equal(await pid(), first);

    const bad = defineQuery<{}, unknown, "many", "postgres">({
      dialect: "postgres", source: "bad.sql", sql: "select array[array[id]] as a from items", params: [], columns: [["a", "int[]"]], cardinality: "many", readOnly: true,
    });
    await assert.rejects(Array.fromAsync(stream(pool, bad, { pageSize: 1 })), /bad\.sql: Column "a" holds an array of 2 dimensions/);
    assert.equal(await pid(), first);
    const late = defineQuery<{}, unknown, "many", "postgres">({
      dialect: "postgres", sql: "select 100 / (i-5) as n from (select generate_series(1,9) as i) s", params: [], columns: [["n", "int"]], cardinality: "many", readOnly: true,
    });
    const seen: unknown[] = [];
    await assert.rejects(async () => {
      for await (const row of stream(pool, late, { pageSize: 2 })) seen.push(row);
    }, { code: "22012" });
    assert.equal(seen.length, 4);
    assert.deepEqual(await Array.fromAsync(stream(pool, list)), await on(pool).run(list));
    const wide = defineQuery<{}, string, "many", "postgres">({
      dialect: "postgres", sql: "select repeat('界', 21845) as body from generate_series(1,129)", params: [], columns: [["body", "text"]], value: true, cardinality: "many", readOnly: true,
    });
    reads.resetCalls();
    let count = 0;
    for await (const body of stream(pool, wide)) {
      assert.equal(Buffer.byteLength(body), 65535);
      count++;
    }
    assert.equal(count, 129);
    assert.deepEqual(reads.calls.map((call) => call.arguments[0]), [128, 63]);
  } finally {
    await pool.end();
    await own.drop();
  }
});

test("an abort releases a single-slot pool before checkout, while queued, at a yield and during a blocked read", { skip: pgLive, timeout: 30000 }, async () => {
  const own = await postgresDatabase("reylo_stream_abort", setup);
  const pg = driver("pg");
  const pool = new pg.Pool({ connectionString: own.url, max: 1, connectionTimeoutMillis: 3000 });
  const locker = new pg.Client(own.url);
  await locker.connect();
  try {
    // The server, not the OS running this test, determines whether it can detect a disconnect.
    const refusal = await own.sql.begin((tx: any) => tx.unsafe("set local client_connection_check_interval = '50ms'"))
      .then(() => undefined, (error: Error & { code: string }) => error);
    const stages = refusal ? ["before", "queued"] : ["before", "queued", "paused", "blocked"];
    for (const stage of stages) {
      const controller = new AbortController();
      const signal = controller.signal;
      const reason = new Error(stage);
      if (stage === "before") controller.abort(reason);
      const held = stage === "queued" ? await pool.connect() : undefined;
      const blocked = stage === "blocked" ? (await pool.query("select pg_backend_pid() p")).rows[0].p : undefined;
      if (blocked) await locker.query("begin; lock table items in access exclusive mode");
      const rows = stream(pool, list, { signal, pageSize: 1 })[Symbol.asyncIterator]();
      if (stage === "paused") await rows.next();
      const rejected = () => assert.rejects(rows.next(), (error) => error === reason);
      const pending = stage === "paused" ? undefined : rejected();
      if (stage === "queued") assert.equal(pool.waitingCount, 1);
      if (blocked) {
        // Observe the wait, rather than guessing how long the query takes to reach the server.
        const deadline = Date.now() + 5000;
        while (!(await own.sql`select 1 from pg_stat_activity where pid = ${blocked} and wait_event_type = 'Lock'`).length) {
          assert.ok(Date.now() < deadline, "the cursor never reached the lock");
          await delay(10);
        }
      }
      controller.abort(reason);
      if (stage === "before") assert.equal(pool.totalCount, 0);
      if (pending) await pending;
      held?.release();
      await pool.query("select 1");
      if (!pending) await rejected();
      assert.equal(getEventListeners(signal, "abort").length, 0);
      if (blocked) {
        const deadline = Date.now() + 5000;
        while ((await own.sql`select 1 from pg_stat_activity where pid = ${blocked}`).length) {
          assert.ok(Date.now() < deadline, "the backend is still waiting on the lock");
          await delay(10);
        }
        await locker.query("rollback");
      }
    }
    const signal = new AbortController().signal;
    const rows = stream(pool, list, { signal, pageSize: 1 });
    if (refusal) {
      assert.match(refusal.message, /client_connection_check_interval/);
      await assert.rejects(rows[Symbol.asyncIterator]().next(), { code: refusal.code, message: refusal.message });
      assert.equal((await on(pool).run(list)).length, 9);
    } else {
      const pid = async () => (await pool.query("select pg_backend_pid() p")).rows[0].p;
      const first = await pid();
      for await (const row of rows) break;
      assert.equal(await pid(), first);

      // A short final page must not hold a transaction while the consumer is paused.
      const last = new AbortController();
      const page = stream(pool, list, { signal: last.signal, pageSize: 10 })[Symbol.asyncIterator]();
      let reused;
      try {
        assert.deepEqual((await page.next()).value, { id: 9 });
        assert.equal(pool.idleCount, 1);
        reused = await pool.connect();
        assert.equal(reused.getTransactionStatus(), "I");
        assert.deepEqual((await page.next()).value, { id: 8 });
        last.abort();
        await assert.rejects(page.next(), (error) => error === last.signal.reason);
        assert.equal((await reused.query("select pg_backend_pid() p")).rows[0].p, first);
      } finally {
        reused?.release();
        await page.return!();
      }
    }
    assert.equal(getEventListeners(signal, "abort").length, 0);
  } finally {
    await locker.end();
    await pool.end();
    await own.drop();
  }
});

async function types(pool: { idleCount: number; connect(): Promise<{ release(): void }>; query(sql: string): Promise<{ rows: unknown[] }> }, client: { query(sql: string): Promise<{ rows: unknown[] }> }) {
  const q = null! as Query<{ after: number }, { id: bigint }, "many", "postgres">;
  const one = null! as Query<{}, number, "one", "postgres">;
  const sqlite = null! as Query<{}, number, "many", "sqlite">;
  const rows: AsyncIterable<{ id: bigint }> = stream(pool, q, { after: 1 });
  const def = { dialect: "postgres", cardinality: "many", readOnly: true, columns: [["id", "int"]] } as const;
  const all = defineQuery({ ...def, sql: "select id from items", params: [] });
  stream(pool, all, { pageSize: 1 });
  // @ts-expect-error an inferred empty list also omits the parameters argument
  stream(pool, all, undefined, { pageSize: 1 });
  const saved = { ...def, sql: "select id from items", params: [] };
  const fromSaved = defineQuery(saved);
  stream(pool, fromSaved, { pageSize: 1 });
  // @ts-expect-error the empty array in a saved definition infers never[], not a tuple
  stream(pool, fromSaved, undefined, { pageSize: 1 });
  const filtered = defineQuery({ ...def, sql: "select id from items where id > $1", params: ["after"] });
  stream(pool, filtered, { after: 1 }, { pageSize: 1 });
  const optional = null! as Query<{ pageSize?: number }, number, "many", "postgres">;
  stream(pool, optional);
  stream(pool, optional, { pageSize: 42 }, { pageSize: 2 });
  // @ts-expect-error optional parameters are still SQL parameters
  stream(pool, optional, { signal: AbortSignal.timeout(1000) });
  // @ts-expect-error a query without parameters takes only options
  stream(pool, list, { after: 1 });
  // @ts-expect-error bound queries are not stream inputs
  stream(pool, q.bindParams({ after: 1 }));
  // @ts-expect-error not a pool
  stream(client, q, { after: 1 });
  // @ts-expect-error one row
  stream(pool, one);
  // @ts-expect-error wrong dialect
  stream(pool, sqlite);
  // @ts-expect-error required parameter
  stream(pool, q);
  // @ts-expect-error wrong parameter type
  stream(pool, q, { after: "1" });
  for await (const row of stream(pool, q, { after: 1 })) {
    // @ts-expect-error an element, not the array or any
    row.length;
  }
  return rows;
}
void types;
