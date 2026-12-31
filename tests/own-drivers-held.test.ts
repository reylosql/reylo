import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { connect, createServer, type AddressInfo } from "node:net";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { setTimeout as sleep } from "node:timers/promises";
import { defineQuery, TransactionError } from "../src/index.ts";
import { DatabaseSync as Sqlite } from "../src/sqlite.ts";
import { Database as Mysql } from "../src/mysql.ts";
import { Database as Postgres } from "../src/postgres.ts";
import { mysqlDatabase, mysqlLive, pgLive, postgresDatabase, ROOT } from "./helpers.ts";
import { refusingPrepares } from "./mysql-stand-in.ts";

// What a transaction, a stream and a reserved connection of Reylo's own drivers do beside one
// another on one connection, and where the app leaves one open.

const SCHEMA = "create table t (id int primary key, name varchar(20))";
let n = 0;
const databases = [
  { name: "postgres", skip: pgLive, async open(options: object = {}) { const db = await postgresDatabase(`held${n++}`, SCHEMA), sql: any = new Postgres(db.url, options); return { sql, url: db.url, close: async () => { await sql.end(); await db.drop(); } }; } },
  { name: "mysql", skip: mysqlLive, async open(options: object = {}) { const db = await mysqlDatabase(`held${n++}`, SCHEMA), sql: any = new Mysql(db.url, options); return { sql, url: db.url, close: async () => { await sql.end(); await db.drop(); } }; } },
];

for (const { name, skip, open } of databases) {
  const pg = name === "postgres", one = pg ? { max: 1 } : { connectionLimit: 1 };
  /** A test on a database of its own, which fails rather than waits where something never settles. */
  const on = (what: string, f: (sql: any, url: string) => Promise<void>, options?: object) =>
    test(`${name}: ${what}`, { skip, timeout: 10_000 }, async (t) => {
      const { sql, url, close } = await open(options);
      let failed = false;
      t.after(() => Promise.race([close(), sleep(failed ? 200 : 3000)]));
      try { await f(sql, url); } catch (error) { failed = true; throw error; }
    });
  const ids = async (sql: any) => (await sql`select id from t order by id`).map((r: any) => r.id);
  const many = (sql: any) => sql`insert into t ${sql(Array.from({ length: 600 }, (_, i) => ({ id: 1000 + i, name: "a" })))}`;

  on("a statement beside a transaction inside its own keeps its work when that one fails", async (sql) => {
    await sql`insert into t values (1, 'taken')`;
    for (const holder of [(f: any) => sql.transaction(f), async (f: any) => { using r = await sql.reserve(); await f(r); }]) {
      await sql`delete from t where id > 1`;
      await holder(async (tx: any) => {
        const inner = tx.transaction(async (inner: any) => { await sleep(20); await inner`insert into t values (1, 'again')`; });
        const beside = tx`insert into t values (2, 'kept')`.execute();
        await assert.rejects(inner);
        await beside;
      });
      assert.deepEqual(await ids(sql), [1, 2]);
    }
  });

  on("a stream in a transaction is of that transaction, whichever client wrote its statement", async (sql) => {
    const holders = [(f: any) => sql.transaction(f), async (f: any) => { using r = await sql.reserve(); await r.transaction(f); }];
    for (const holder of holders) {
      await assert.rejects(holder(async (tx: any) => {
        await tx`insert into t values (1, 'here')`;
        const seen = [];
        for await (const row of tx.stream(sql`select id from t`)) seen.push(row.id);
        assert.deepEqual(seen, [1]);
        // A cursor of Reylo's own, on a reserved connection, takes no write.
        if (pg && holder === holders[0]) for await (const _ of tx.stream(sql`insert into t values (2, 'too') returning id`));
        throw new Error("undone");
      }), /undone/);
      assert.deepEqual(await ids(sql), []);
    }
  }, { ...one, ...(pg ? { max: 2 } : { connectionLimit: 2 }) });

  on("a stream keeps what its statement asked for", async (sql) => {
    await many(sql);
    const text = () => sql`select id, name from t order by id`;
    for (const holder of [(f: any) => f(sql), (f: any) => sql.transaction(f), async (f: any) => { using r = await sql.reserve(); await f(r); }, async (f: any) => { using r = await sql.reserve(); await r.transaction(f); }]) await holder(async (c: any) => {
      let first: any;
      for await (const row of c.stream(c === sql ? text().values() : c`select id, name from t order by id`.values())) first ??= row;
      assert.deepEqual(first, [1000, "a"]);
      await assert.rejects(async () => { for await (const _ of c.stream(c`select id from t`.signal(AbortSignal.abort()))); }, (error: any) => error.name === "AbortError" || error.code === "57014");
      if (pg) return;
      const stopped = new AbortController();
      await assert.rejects(async () => { for await (const _ of c.stream(c`select id from t`.signal(stopped.signal))) stopped.abort(); }, { name: "AbortError" });
    }).catch((error: any) => { if (!pg || error.code !== "25P02") throw error; });
  });

  on("a stream aborted between two of its rows gives its connection back then", async (sql) => {
    await many(sql);
    const stop = new AbortController(), rows = sql.stream(sql`select id from t order by id`, { signal: stop.signal })[Symbol.asyncIterator]();
    assert.equal((await rows.next()).value.id, 1000);
    stop.abort();
    assert.equal((await Promise.race([sql`select 1 as one`, sleep(3000, [{ one: "still held" }])]))[0].one, 1);
    await assert.rejects(rows.next(), { name: "AbortError" });
    // As on a connection the app holds, in a transaction there and out of one, and by the statement's own signal.
    const holds = async (c: any) => {
      for (const own of [false, true]) {
        const again = new AbortController(), text = c`select id from t order by id`;
        const held = (own ? c.stream(text.signal(again.signal)) : c.stream(text, { signal: again.signal }))[Symbol.asyncIterator]();
        await held.next();
        again.abort();
        assert.equal((await Promise.race([c`select 1 as one`, sleep(3000, [{ one: "still held" }])]))[0].one, 1);
        if (pg) assert.equal((await c`select 1 from pg_cursors where name like 'reylo%'`).length, 0);
        await assert.rejects(held.next(), { name: "AbortError" });
      }
    };
    await holds(sql);
    { using r = await sql.reserve(); await holds(r); if (pg) await r.transaction(holds); }
    // Nor does closing wait for a loop that never asks for its next row.
    const last = new AbortController(), left = sql.stream(sql`select id from t order by id`, { signal: last.signal })[Symbol.asyncIterator]();
    await left.next();
    last.abort();
    assert.equal(await Promise.race([sql.close().then(() => "closed"), sleep(3000, "still open")]), "closed");
  }, one);

  on("closing waits for what was asked before it, on a pool that has yet to connect", async (_, url) => {
    const make = (): any => (pg ? new Postgres(url) : new Mysql(url));
    for (const ask of [(sql: any) => sql`select 1 as one`, ...(pg ? [] : [(sql: any) => sql.query("select 1 as one").then(([rows]: any) => rows)])]) {
      const sql = make(), asked = ask(sql).then((r: any) => r);
      const closed = sql.close();
      assert.equal((await asked)[0].one, 1);
      await closed;
    }
  });

  on("closing waits for what is choosing between the primary and a replica", async (sql, url) => {
    const all: any = defineQuery({ dialect: name, source: "all.sql", sql: "select 1 as one union all select 2", params: [], marks: [], columns: [["one", "int"]], readOnly: true } as never);
    const others = async () => (pg ? await sql`select 1 from pg_stat_activity where datname = current_database() and pid <> pg_backend_pid()` : await sql`select 1 from information_schema.processlist where db = database() and id <> connection_id()`).length, before = await others();
    const asks: ((sql: any) => Promise<number>)[] = [async (sql) => (await sql.run(all)).length, async (sql) => (await sql.try(all)).value.length, async (sql) => { let rows = 0; for await (const _ of sql.stream(all)) rows++; return rows; }, async (sql) => (await sql.transaction({ readOnly: true }, (tx: any) => tx.run(all))).length];
    await Promise.all([false, true].flatMap((staleReads) => [false, true].flatMap((warm) => ["end", "close"].flatMap((how) => asks.map(async (ask, i) => {
      const options = { replicas: [url], staleReads }, own: any = pg ? new Postgres(url, options) : new Mysql(url, options);
      if (warm) await own.run(all);
      const asked = ask(own), closed = own[how]();
      let done = false;
      const answer = asked.catch((error: Error) => error.message).finally(() => (done = true));
      await closed;
      await sleep(1);
      assert.equal(done, true);
      assert.equal(await answer, 2, `${how}, ${warm ? "warm" : "cold"}, ${staleReads ? "stale" : "checked"}, ${i}`);
    })))));
    // Nothing is left open on either server.
    await sleep(100);
    assert.equal(await others(), before);
  });

  on("a client with a replica that ends takes nothing new, and sees through what it took", async (_, url) => {
    const all: any = defineQuery({ dialect: name, source: "all.sql", sql: "select 1 as one union all select 2", params: [], marks: [], columns: [["one", "int"]], readOnly: true } as never), at = new URL(url);
    // A server that takes a connection and says nothing.
    const mute = createServer(() => {}).listen(0, "127.0.0.1");
    await new Promise((done) => mute.once("listening", done));
    at.port = String((mute.address() as AddressInfo).port);
    const silent = { replicas: [at.href], ...(pg ? { connect_timeout: 1 } : { connectTimeout: 1000 }) };
    try {
      for (const staleReads of [false, true]) {
        const sql: any = pg ? new Postgres(url, { ...silent, staleReads }) : new Mysql(url, { ...silent, staleReads }), asked = sql.run(all), ended = sql.end();
        // postgres.js hears of an end a moment after it is asked for.
        await sleep(5);
        const asks: (() => unknown)[] = [() => sql`select 1`, () => sql.run(all), () => sql.try(all), () => sql.transaction(async () => {}), () => sql.transaction({ readOnly: true }, async () => {}), () => sql.stream(all)[Symbol.asyncIterator]().next(), ...(pg ? [() => sql.reserve()] : [() => sql.query("select 1"), () => sql.execute("select 1"), () => sql.getConnection()])];
        const late = await Promise.allSettled(asks.map(async (ask) => await ask()));
        assert.deepEqual(late.map((one) => one.status), late.map(() => "rejected"));
        assert.equal((await asked).length, 2);
        await ended;
      }
      if (!pg) return;
      // One deadline, whatever is still choosing.
      const sql: any = new Postgres(url, { max: 1, replicas: [url] }), slow = sql`select pg_sleep(3)`.execute(), asked = sql.run(all);
      await sleep(50);
      const from = performance.now();
      await Promise.all([sql.end({ timeout: 0.5 }), assert.rejects(slow), assert.rejects(asked)]);
      assert.ok(performance.now() - from < 900);
    } finally {
      mute.close();
    }
  });

  on("a client that ends sees through every call it took, however many are choosing", async (_, url) => {
    const all: any = defineQuery({ dialect: name, source: "all.sql", sql: "select 1 as one union all select 2", params: [], marks: [], columns: [["one", "int"]], readOnly: true } as never);
    for (const options of [{}, one]) {
      const sql: any = pg ? new Postgres(url, { replicas: [url], ...options }) : new Mysql(url, { replicas: [url], ...options });
      const read = async () => { let rows = 0; for await (const _ of sql.stream(all)) rows++, await sleep(5); return rows; };
      const asked = Promise.allSettled([read(), sql.run(all), read(), sql.transaction({ readOnly: true }, async (tx: any) => (await tx.run(all)).length), sql.run(all)]);
      await sql.end();
      assert.deepEqual((await asked).map((one: any) => (Array.isArray(one.value) ? one.value.length : (one.value ?? one.reason.message))), [2, 2, 2, 2, 2]);
    }
  });

  /** A replica made of the server itself: functions its sessions find before Postgres's own say that it is one, and that it has all there is, flushed or not. */
  const standby = async (sql: any, url: string) => {
    await sql.unsafe(`create schema if not exists s; create or replace function s.pg_is_in_recovery() returns boolean language sql as 'select true'; create or replace function s.pg_last_wal_replay_lsn() returns pg_lsn language sql as 'select pg_current_wal_insert_lsn()'`);
    const own = new URL(url);
    own.searchParams.set("search_path", "s,pg_catalog,public");
    return own;
  };
  const where: any = defineQuery({ dialect: "postgres", source: "where.sql", sql: "select current_setting('search_path') as at from generate_series(1, 300)", params: [], marks: [], columns: [["at", "text"]], readOnly: true } as never), onReplica = "s,pg_catalog,public";

  if (pg) on("a replica that falls silent holds up no end", async (sql, url) => {
    const replica = await standby(sql, url), to = Number(replica.port), sockets = new Set<{ destroy(): void }>();
    let unheard: (() => void) | undefined;
    const proxy = createServer((client) => {
      const server = connect(to, replica.hostname);
      sockets.add(client).add(server);
      client.on("data", (d) => (unheard ? unheard() : server.write(d))).on("error", () => {}).on("close", () => server.destroy());
      server.on("data", (d) => unheard || client.write(d)).on("error", () => {}).on("close", () => client.destroy());
    }).listen(0, "127.0.0.1");
    await new Promise((done) => proxy.once("listening", done));
    replica.port = String((proxy.address() as AddressInfo).port);
    const own: any = new Postgres(url, { replicas: [replica.href] });
    try {
      assert.equal((await own.run(where))[0].at, onReplica);
      const asked = new Promise<void>((done) => (unheard = done)), read = own.run(where);
      await asked;
      const ended = own.end().then(() => "ended");
      assert.notEqual((await read)[0].at, onReplica);
      assert.equal(await Promise.race([ended, sleep(1000, "still open")]), "ended");
    } finally {
      void own.end({ timeout: 0 });
      for (const socket of sockets) socket.destroy();
      proxy.close();
    }
  });

  if (pg) on("what runs on a replica holds no connection another call of an ending client needs", async (sql, url) => {
    const replicas = [(await standby(sql, url)).href];
    const holders = [
      (own: any, f: () => Promise<number>) => own.transaction({ readOnly: true }, async (tx: any) => { assert.equal((await tx.run(where))[0].at, onReplica); return f(); }),
      async (own: any, f: () => Promise<number>) => { let rows = 0; for await (const row of own.stream(where)) { assert.equal(row.at, onReplica); rows ||= await f(); } return rows; },
    ];
    await Promise.all(holders.map(async (holder) => {
      const own: any = new Postgres(url, { max: 1, replicas });
      let ended: Promise<void> | undefined;
      // The replica's one connection is taken, so the read falls back on the primary once the client is ending.
      try {
        const rows = await holder(own, async () => { const read = own.run(where); ended = own.end(); return (await read).length; });
        assert.equal(rows, 300);
        await ended;
      } finally { void own.end({ timeout: 0 }); }
    }));
  });

  if (pg) on("a loop left between two rows on a replica that is gone holds up no end", async (sql, url) => {
    const own: any = new Postgres(url, { replicas: [(await standby(sql, url)).href] }), rows = own.stream(where)[Symbol.asyncIterator]();
    // A loop nobody finishes holds its process open, as on postgres.js alone.
    try {
      assert.equal((await rows.next()).value.at, onReplica);
      const ended = own.end().then(() => "ended");
      assert.ok((await sql`select pg_terminate_backend(pid) from pg_stat_activity where datname = current_database() and pid <> pg_backend_pid() and state <> 'idle'`).length);
      assert.equal(await Promise.race([ended, sleep(3000, "still open")]), "ended");
    } finally { void own.end({ timeout: 0 }); }
  });

  if (!pg) on("a server that once numbered its transactions, and no longer does, says nothing of how far it is", async (sql, url) => {
    if ((await sql`select @@global.gtid_mode as mode`)[0].mode === "OFF") await sql.query("set global gtid_purged = concat('+', uuid(), ':1')");
    const read: any = defineQuery({ dialect: "mysql", source: "r.sql", sql: "select 1 as x", params: [], marks: [], columns: [["x", "int"]], readOnly: true } as never), own: any = new Mysql(url, { replicas: [url] });
    try { assert.equal(Number((await own.run(read))[0].x), 1); } finally { await own.end(); }
  });

  on("a reserved connection is itself after a transaction on it", async (sql) => {
    using r = await sql.reserve();
    await r.transaction(async (tx: any) => {
      await tx`insert into t values (1, 'a')`;
      await assert.rejects(tx.transaction(async (inner: any) => { await inner`insert into t values (2, 'b')`; throw new Error("undone"); }), /undone/);
      await tx`insert into t values (3, 'c')`;
    });
    await r`insert into t values (4, 'd')`;
    if (pg) assert.equal(r.commit, undefined);
    // One asked for while a transaction is open on it waits for its end, and is no part of it.
    const failing = r.transaction(async (tx: any) => { await tx`insert into t values (5, 'e')`; await sleep(30); throw new Error("undone"); });
    const beside = r`insert into t values (6, 'f')`.execute();
    await assert.rejects(failing, /undone/);
    await beside;
    assert.deepEqual(await ids(r), [1, 3, 4, 6]);
  });

  on("a transaction left open inside another ends with it", async (sql) => {
    // By an error, which is the one the app sees.
    await assert.rejects(sql.transaction(async (tx: any) => { await tx`insert into t values (1, 'a')`; const inner = await tx.transaction(); await inner`insert into t values (2, 'b')`; throw new Error("the app's own"); }), /the app's own/);
    // By a return, which would commit what nobody did.
    await assert.rejects(sql.transaction(async (tx: any) => { const inner = await tx.transaction(); await inner`insert into t values (3, 'c')`; }), (e: Error) => e instanceof TransactionError && /never ended/.test(e.message));
    // And what would wait for it says so.
    await sql.transaction(async (tx: any) => {
      const inner = await tx.transaction();
      await assert.rejects(async () => await tx`select 1 as x`, /has not ended/);
      await assert.rejects(async () => await tx.transaction(async () => {}), /has not ended/);
      await inner.commit();
      await tx`insert into t values (4, 'd')`;
    });
    { await using tx = await sql.transaction(); await tx`insert into t values (5, 'e')`; await tx.transaction(); }
    assert.deepEqual(await ids(sql), [4]);
  }, one);

  on("a transaction ends once", async (sql) => {
    const tx = await sql.transaction();
    await tx`insert into t values (1, 'a')`;
    await tx.rollback();
    await tx.rollback();
    await assert.rejects(tx.commit(), /rolled back already/);
    const kept = await sql.transaction();
    await kept.commit();
    await kept.commit();
    await assert.rejects(kept.rollback(), /committed already/);
    assert.deepEqual(await ids(sql), []);
  }, one);

  on("a loop over a stream runs others beside it, or is told it can't", async (sql) => {
    await many(sql);
    const loop = async (on: any, beside = true) => { let rows = 0; for await (const _ of on.stream(on`select id from t`)) if (++rows % 200 === 0 && beside) await on`select 1 as x`; return rows; };
    using r = await sql.reserve();
    assert.equal(await loop(r, false), 600);
    let rows = 0;
    await assert.rejects(async () => { for await (const _ of r.stream(r`select id from t`)) if (++rows === 300) await r`select 1 as x`; }, /still being read/);
    assert.equal(rows, 300);
    assert.equal(await r.transaction((tx: any) => loop(tx, pg)), 600);
    if (!pg) await r.transaction(async (tx: any) => {
      for (const beside of [() => tx`select 1 as x`, () => tx.query("select 1 as x"), () => tx.transaction(async () => {})]) await assert.rejects(async () => { for await (const _ of tx.stream(tx`select id from t`)) await beside(); }, /still being read/);
      await tx`insert into t values (1, 'a')`;
    });
    // One left open where its transaction ends goes with it, and tells whoever reads it still.
    const [open, late] = await r.transaction(async (tx: any) => { const rows = tx.stream(tx`select id from t`)[Symbol.asyncIterator](); await rows.next(); return [rows, tx.stream(tx`select id from t`)[Symbol.asyncIterator]()].map((it) => () => it.next()); });
    await assert.rejects(open(), /ended before the stream did/);
    await assert.rejects(late(), /has ended/);
  }, one);

  on("a stream beside a transaction waits for it, and it for the stream", async (sql) => {
    await many(sql);
    await sql.transaction(async (tx: any) => {
      const inner = tx.transaction(async (inner: any) => { await inner`insert into t values (1, 'a')`; });
      let rows = 0;
      const read = (async () => { for await (const _ of tx.stream(tx`select id from t where id >= 1000`)) rows++; })();
      await Promise.all([read, inner]);
      if (pg) await Promise.all([(async () => { for await (const _ of tx.stream(tx`select id from t where id >= 1000`)) rows++; })(), tx.transaction(async (inner: any) => { await inner`insert into t values (2, 'b')`; })]);
      assert.equal(rows, pg ? 1200 : 600);
    });
    assert.deepEqual((await ids(sql)).slice(0, 2), pg ? [1, 2] : [1, 1000]);
  }, one);

  on("the driver's own methods keep a transaction's order, and end with it", async (sql) => {
    await sql`insert into t values (1, 'taken')`;
    const own = (on: any, text: string) => (pg ? on.unsafe(text) : on.query(text));
    let kept: any;
    await sql.transaction(async (tx: any) => {
      const inner = tx.transaction(async (inner: any) => { await sleep(20); await own(inner, "insert into t values (1, 'again')"); });
      const beside = pg ? tx.batch([tx`insert into t values (2, 'b')`, tx`insert into t values (3, 'c')`]) : Promise.all([tx.query("insert into t values (2, 'b')"), tx.execute("insert into t values (3, 'c')")]);
      await assert.rejects(inner);
      await beside;
      kept = tx;
    });
    assert.deepEqual(await ids(sql), [1, 2, 3]);
    await assert.rejects(async () => await own(kept, "insert into t values (4, 'd')"), /has ended/);
    const r = await sql.reserve();
    r.release();
    await assert.rejects(async () => await own(r, "insert into t values (5, 'e')"), { message: /given back/, code: "UNSAFE_TRANSACTION" });
    if (!pg) await assert.rejects(async () => await sql.transaction(async (tx: any) => tx.rollback()), /would end this transaction/);
    assert.deepEqual(await ids(sql), [1, 2, 3]);
  }, one);

  on("a statement stopped before its turn says so at once", async (sql) => {
    // postgres.js fails the transaction of a statement that failed, caught or not.
    const within = (f: (tx: any) => Promise<void>) => (pg ? assert.rejects(sql.transaction(f)) : sql.transaction(f));
    await within(async (tx: any) => { await assert.rejects(async () => await tx`select 1 as x`.signal(AbortSignal.abort())); });
    await within(async (tx: any) => {
      const inner = tx.transaction(async () => { await sleep(150); }), from = Date.now();
      await assert.rejects(async () => await tx`select 1 as x`.signal(AbortSignal.timeout(30)));
      assert.ok(Date.now() - from < 120);
      await inner;
    });
    await sql.transaction(async (tx: any) => {
      const inner = tx.transaction(async () => { await sleep(80); });
      await assert.rejects(tx.transaction({ signal: AbortSignal.timeout(30) }, async () => {}), { name: "TimeoutError" });
      await inner;
      await tx`insert into t values (1, 'a')`;
    });
    assert.deepEqual(await ids(sql), [1]);
  }, one);

  on("an abort ends what is nested, whatever its own code still does", async (sql) => {
    const from = Date.now();
    await assert.rejects(sql.transaction({ signal: AbortSignal.timeout(50) }, async (tx: any) => { await tx`insert into t values (1, 'a')`; await tx.transaction(async (inner: any) => { await sleep(600); await inner`insert into t values (2, 'b')`; }); }), { name: "TimeoutError" });
    await assert.rejects(sql.transaction({ signal: AbortSignal.timeout(50) }, async (tx: any) => { const inner = await tx.transaction(); await sleep(600); await inner.commit(); }), { name: "TimeoutError" });
    // Whatever was opened after it, and though the function itself is over.
    const slow = (tx: any) => tx.transaction(async () => { await sleep(600); });
    await assert.rejects(sql.transaction({ signal: AbortSignal.timeout(50) }, async (tx: any) => { await Promise.all([slow(tx), tx.transaction()]); }), { name: "TimeoutError" });
    await assert.rejects(sql.transaction({ signal: AbortSignal.timeout(50) }, async (tx: any) => { void slow(tx).catch(() => {}); }), { name: "TimeoutError" });
    await assert.rejects(sql.transaction(async (tx: any) => { void slow(tx).catch(() => {}); throw new Error("the app's own"); }), /the app's own/);
    assert.ok(Date.now() - from < 550);
    // The error is the abort's where the scope of a transaction handed over is left by it.
    await assert.rejects(async () => { await using tx = await sql.transaction({ signal: AbortSignal.timeout(50) }); await tx`select 1 as x`; await sleep(100); await tx`select 1 as x`; }, (e: Error) => e.name !== "SuppressedError");
    await sleep(600);
    assert.deepEqual(await ids(sql), []);
  }, one);

  on("a reserved connection goes back with what is open on it ended, and after what it was asked", async (sql) => {
    await assert.rejects(async () => { using r = await sql.reserve(); const tx = await r.transaction(); await tx`insert into t values (1, 'a')`; throw new Error("the app's own"); }, /the app's own/);
    let work: Promise<unknown> | undefined;
    await assert.rejects(async () => { using r = await sql.reserve(); work = r.transaction(async (tx: any) => { await tx`insert into t values (2, 'b')`; await sleep(40); await tx`insert into t values (3, 'c')`; }); await sleep(10); throw new Error("the app's own"); }, /the app's own/);
    await work;
    { const r = await sql.reserve(); await r.transaction(async (tx: any) => { r.release(); await tx`insert into t values (4, 'd')`; }); }
    assert.deepEqual(await ids(sql), [2, 3, 4]);
  }, one);

  on("two asked for together don't wait for each other", async (sql) => {
    await sql.transaction(async (tx: any) => {
      const [inner, beside] = await Promise.allSettled([tx.transaction(), tx`select 1 as x`]);
      assert.equal(beside.status, "rejected");
      await (inner as PromiseFulfilledResult<any>).value.rollback();
    });
    await assert.rejects(sql.transaction(async (tx: any) => { void tx.transaction().catch(() => {}); }), /never ended/);
    assert.equal((await sql`select 1 as x`)[0].x, 1);
  }, one);

  on("an abort lands on the transaction it is of, however it ends", async (sql) => {
    const c = new AbortController();
    const waiting = sql.transaction({ signal: c.signal }, async (tx: any) => { setTimeout(() => c.abort(), 30); await tx`select ${pg ? 1 : tx("x.y")} as x from (select 1 as y) x`; await sleep(60); });
    await assert.rejects(waiting, { name: "AbortError" });
    for (let i = 0; i < 20; i++) {
      const c = new AbortController();
      const racing = sql.transaction({ signal: c.signal }, async (tx: any) => { await tx`select 1 as x`; c.abort(); return "done"; });
      const next = sql`select ${pg ? sql.unsafe("pg_sleep(0.03)") : sql.raw?.("") ?? 1} as x`;
      await racing.catch(() => {});
      await next;
    }
  }, one);

  on("a signal is heard while every connection is taken", async (sql) => {
    using _ = await sql.reserve();
    const read = { signal: AbortSignal.timeout(50) };
    await assert.rejects(sql.transaction(read, async () => {}), { name: "TimeoutError" });
    await assert.rejects(async () => await sql`select 1 as x`.signal(AbortSignal.timeout(50)));
    await assert.rejects(async () => { for await (const _ of sql.stream(sql`select 1 as x`, { signal: AbortSignal.timeout(50) })); }, { name: "TimeoutError" });
  }, one);

  on("a connection given back twice is lent once, with nothing left on it", async (sql) => {
    const r = await sql.reserve();
    await (pg ? r.unsafe("begin") : r.query("begin"));
    await r`insert into t values (1, 'a')`;
    r.release();
    r.release();
    const [a, b] = [sql.transaction(async (tx: any) => { await tx`insert into t values (2, 'b')`; await sleep(30); throw new Error("undone"); }), sql.transaction(async (tx: any) => { await tx`insert into t values (3, 'c')`; })];
    await assert.rejects(a, /undone/);
    await b;
    assert.deepEqual(await ids(sql), [3]);
    await assert.rejects(async () => await r`select 1 as x`);
    // postgres.js takes one on a pool of one connection.
    if (!pg) await assert.rejects(async () => await sql`begin`, /sql\.transaction\(\)/);
  }, one);

  on("the app's own lost connection is no reason to run a transaction again", async (sql) => {
    let runs = 0;
    const own = Object.assign(new Error("read ECONNRESET"), { code: "ECONNRESET" });
    await assert.rejects(sql.transaction({ retries: 3 }, async (tx: any) => { runs++; await tx`select 1 as x`; throw own; }), own);
    assert.equal(runs, 1);
  });

  on("closing waits for what is open", async (sql) => {
    const work = sql.transaction(async (tx: any) => { await tx`insert into t values (1, 'a')`; await sleep(80); await tx`insert into t values (2, 'b')`; return "done"; });
    await sleep(20);
    const [ended] = await Promise.all([work, sql.end()]);
    assert.equal(ended, "done");
    await assert.rejects(async () => await sql.transaction(async () => {}));
  });

  on("a replica that says nothing is passed over", async (sql, url) => {
    const { defineQuery } = await import("../src/index.ts");
    const sockets: { destroy(): void }[] = [], silent = createServer((c) => { const s = connect(Number(new URL(url).port), "127.0.0.1"); let quiet = false; c.on("data", (d) => quiet || s.write(d)); s.on("data", (d) => quiet || c.write(d)); sockets.push(c, s); hush.push(() => (quiet = true)); c.on("error", () => {}); s.on("error", () => {}); }), hush: (() => void)[] = [];
    await new Promise<void>((done) => silent.listen(0, "127.0.0.1", done));
    const at = new URL(url); at.port = String((silent.address() as AddressInfo).port);
    const both: any = pg ? new Postgres(url, { replicas: [at.href], staleReads: false }) : new Mysql(url, { replicas: [at.href], staleReads: false });
    const read: any = defineQuery({ dialect: name as "mysql", source: "r.sql", sql: "select 1 as x", params: [], columns: [["x", "int"]], row: (v: any) => ({ x: v[0] }), cardinality: "one", readOnly: true } as never);
    if (pg) assert.equal(Number((await both.run(read)).x), 1);
    hush.forEach((f) => f());
    const from = Date.now();
    assert.deepEqual((await Promise.all(Array.from({ length: 30 }, () => both.run(read)))).map((r) => Number(r.x)), Array(30).fill(1));
    assert.ok(Date.now() - from < 2500, `${Date.now() - from} ms`);
    // Nor is it waited for as the client closes.
    await Promise.race([both.end(), sleep(1500).then(() => assert.fail("end() waits for a replica that says nothing"))]);
    sockets.forEach((s) => s.destroy());
    silent.close();
  });
}

test("postgres: a savepoint's failure is its own, and everything postgres.js makes a query with is in order", { skip: pgLive, timeout: 15_000 }, async (t) => {
  const { sql, close } = await databases[0]!.open({ max: 1, types: { upper: { to: 25, from: [], serialize: (x: string) => x.toUpperCase(), parse: (x: string) => x } } });
  t.after(close);
  const ids = async () => (await sql`select id from t order by id`).map((r: any) => r.id);
  await sql.transaction(async (tx: any) => {
    await tx`insert into t values (1, ${tx.typed.upper("a")})`;
    await tx.savepoint(async (sp: any) => { await sp`insert into t values (1, 'again')`; }).catch(() => {});
    await tx.savepoint(async (sp: any) => { await sp`insert into t values (2, 'b')`; throw new Error("the app's own"); }).catch(() => {});
    await tx`insert into t values (3, 'c')`;
    const inner = tx.transaction(async () => { await sleep(20); throw new Error("undone"); });
    const joined = tx``.join([tx`insert into t values (4, 'd')`]).execute();
    await assert.rejects(inner, /undone/);
    await joined;
  });
  assert.deepEqual(await ids(), [1, 3, 4]);
  assert.equal((await sql`select name from t where id = 1`)[0].name, "A");
  await assert.rejects(sql.transaction(async (tx: any) => { tx.batch([tx`insert into t values (5, 'e')`]); }), /never awaited/);
  const from = Date.now();
  await assert.rejects(sql.transaction({ signal: AbortSignal.timeout(50) }, (tx: any) => tx.savepoint(async (sp: any) => { await sleep(500); await sp`insert into t values (6, 'f')`; })), { name: "TimeoutError" });
  assert.ok(Date.now() - from < 400);
  assert.deepEqual(await ids(), [1, 3, 4]);
});

test("postgres: begin() and savepoint() are postgres.js's own, and end what is left open in them", { skip: pgLive, timeout: 15_000 }, async (t) => {
  const { sql, close } = await databases[0]!.open();
  t.after(close);
  await sql.begin(async (tx: any) => {
    await tx.savepoint(async () => { await tx`insert into t values (1, 'a')`; });
    await assert.rejects(tx.savepoint(async (sp: any) => { await sp`insert into t values (1, 'again')`; }), { code: "23505" });
    await assert.rejects(async () => await tx.begin("read only", async () => {}), /NESTED_TRANSACTION_MODE|transaction mode/);
    const rows = tx.stream(tx`select generate_series(1, 600) as x`)[Symbol.asyncIterator]();
    await rows.next();
    const written = tx`insert into t values (2, 'b')`.execute();
    await tx.savepoint(async (sp: any) => { await sp`insert into t values (3, 'c')`; });
    await written;
  });
  await assert.rejects(sql.begin(async (tx: any) => { const inner = await tx.transaction(); await inner`insert into t values (4, 'd')`; }), /never ended/);
  await sql.transaction(async (tx: any) => { await tx.savepoint(async (sp: any) => { await assert.rejects(async () => await tx.transaction(async () => {}), /savepoint of this transaction/); await sp`insert into t values (5, 'e')`; }); });
  assert.deepEqual((await sql`select id from t order by id`).map((r: any) => r.id), [1, 2, 3, 5]);
});

test("mysql: what the driver's own methods failed with counts, and a stream's signal stops the server", { skip: mysqlLive, timeout: 15_000 }, async (t) => {
  const { sql, close } = await databases[1]!.open();
  t.after(close);
  await sql`insert into t values (1, 'a'), (2, 'b')`;
  const go = Promise.withResolvers<void>(), other = sql.transaction(async (tx: any) => { for (let i = 0; i < 20; i++) await tx`insert into t values (${100 + i}, 'heavy')`; await tx`update t set name = 'x' where id = 2`; await go.promise; await tx`update t set name = 'x' where id = 1`; });
  await sleep(50);
  await assert.rejects(sql.transaction(async (tx: any) => { await tx`update t set name = 'mine' where id = 1`; setTimeout(go.resolve, 100); await tx.query("update t set name = 'mine' where id = 2").catch(() => {}); await tx`insert into t values (9, 'lost')`; }));
  await other;
  assert.equal((await sql`select id from t where id = 9`).length, 0);
  await sql.transaction(async (tx: any) => {
    const from = Date.now();
    await assert.rejects(async () => { for await (const _ of tx.stream(tx`select a.id, sleep(0.05) as x from t a cross join t b`, { signal: AbortSignal.timeout(100) })); }, { name: "TimeoutError" });
    await tx`insert into t values (10, 'j')`;
    assert.ok(Date.now() - from < 1500);
  });
  for (let i = 0; i < 15; i++) { using r = await sql.reserve(); await r`select 1 as x`; }
});

test("mysql: a transaction MySQL gave up is over for a stream too", { skip: mysqlLive, timeout: 15_000 }, async (t) => {
  const { sql, close } = await databases[1]!.open();
  t.after(close);
  await sql`insert into t values (1, 'a'), (2, 'b')`;
  const go = Promise.withResolvers<void>(), other = sql.transaction(async (tx: any) => { for (let i = 0; i < 20; i++) await tx`insert into t values (${100 + i}, 'heavy')`; await tx`update t set name = 'x' where id = 2`; await go.promise; await tx`update t set name = 'x' where id = 1`; });
  await sleep(50);
  await assert.rejects(sql.transaction(async (tx: any) => {
    await tx`update t set name = 'mine' where id = 1`;
    setTimeout(go.resolve, 100);
    await assert.rejects(async () => { for await (const _ of tx.stream(tx`select id from t where id = 2 for update`)); }, { errno: 1213 });
    await tx`insert into t values (9, 'lost')`;
  }));
  await other;
  assert.equal((await sql`select id from t where id = 9`).length, 0);
});

test("mysql: a loop left between two rows of a connection that died holds up no close", { skip: mysqlLive, timeout: 10_000 }, async (t) => {
  const { sql, url, close } = await databases[1]!.open({ connectionLimit: 1 }), other: any = new Mysql(url);
  t.after(async () => { await other.end(); await close(); });
  await sql`insert into t ${sql(Array.from({ length: 600 }, (_, i) => ({ id: i, name: "a" })))}`;
  const [{ id }] = await sql`select connection_id() as id`, rows = sql.stream(sql`select id from t order by id`)[Symbol.asyncIterator]();
  await rows.next();
  await other.query(`kill ${id}`);
  await sleep(50);
  assert.equal(await Promise.race([sql.close().then(() => "closed"), sleep(3000, "still open")]), "closed");
});

test("mysql: closing waits for a stream that is choosing its server, and for no replica that is gone", { skip: mysqlLive, timeout: 15_000 }, async (t) => {
  const { sql: other, url, close } = await databases[1]!.open();
  t.after(close);
  await other`insert into t ${other(Array.from({ length: 600 }, (_, i) => ({ id: i, name: "a" })))}`;
  const all: any = defineQuery({ dialect: "mysql", source: "all.sql", sql: "select id, connection_id() as at from t order by id", params: [], marks: [], columns: [["id", "int"], ["at", "int"]], readOnly: true } as never);
  for (const staleReads of [false, true]) {
    const sql: any = new Mysql(url, { replicas: [url], staleReads });
    await sql`select 1`;
    await sql.run(all);
    const rows = sql.stream(all)[Symbol.asyncIterator](), first = rows.next(), closed = sql.close().then(() => "closed");
    assert.equal((await first).value.id, 0);
    if (staleReads) await other.query(`kill ${(await rows.next()).value.at}`);
    else await rows.return();
    assert.equal(await Promise.race([closed, sleep(3000, "still open")]), "closed");
  }
});

test("mysql: closing waits for a statement the server refused to prepare, which then goes as text", { skip: mysqlLive, timeout: 10_000 }, async (t) => {
  const { sql: other, url, close } = await databases[1]!.open(), proxy = await refusingPrepares(url), at = new URL(url);
  t.after(async () => { await proxy.close(); await close(); });
  at.port = String(proxy.port);
  const add: any = defineQuery({ dialect: "mysql", source: "add.sql", sql: "insert into t values (?, 'a')", params: ["id"], marks: [[22, 23]], columns: [], cardinality: "none" } as never);
  let id = 0;
  for (const write of [(sql: any) => sql.run(add, { id: ++id }), (sql: any) => sql.try(add, { id: ++id }), (sql: any) => sql`insert into t values (${++id}, 'a')`]) {
    const sql: any = new Mysql(at.href, { replicas: [url] });
    await sql.query("select 1");
    const put = write(sql).then((r: unknown) => r);
    await sql.close();
    await put;
  }
  assert.equal((await other`select id from t`).length, 3);
});

test("mysql: a stream on a connection that died fails", { skip: mysqlLive, timeout: 10_000 }, async (t) => {
  const { sql, close } = await databases[1]!.open();
  t.after(close);
  await assert.rejects(sql.transaction(async (tx: any) => {
    const [{ id }] = await tx`select connection_id() as id`;
    await sql.query(`kill ${id}`);
    await sleep(50);
    for await (const _ of tx.stream(tx`select 1 as x`));
  }));
});

test("sqlite: what a statement undid whole, or left open, is not committed", () => {
  const sql: any = new Sqlite(":memory:");
  sql.exec(`${SCHEMA}; insert into t values (1, 'a')`);
  const ids = () => sql`select id from t order by id`.map((r: any) => r.id);
  assert.throws(() => sql.transaction((tx: any) => { tx`insert into t values (2, 'b')`; try { tx`insert or rollback into t values (1, 'again')`; } catch {} tx`insert into t values (3, 'c')`; }), TransactionError);
  assert.throws(() => sql.transaction((tx: any) => { tx`insert into t values (4, 'd')`; const inner = tx.transaction(); inner`insert into t values (5, 'e')`; }), /has not ended/);
  assert.throws(() => { using tx = sql.transaction(); tx`insert into t values (6, 'f')`; tx.transaction(); throw new Error("the app's own"); }, /the app's own/);
  { using tx = sql.transaction({ readOnly: true }); const inner = tx.transaction(); assert.throws(() => tx.commit(), /has not ended/); assert.throws(() => inner`insert into t values (7, 'g')`, /readonly/); }
  assert.deepEqual(ids(), [1]);
  // node:sqlite's own methods are calls of the transaction's too, and what was left open in one is over with it.
  let left: any, put: any;
  assert.throws(() => sql.transaction((tx: any) => { put = tx.prepare("insert into t values (?, 'p')"); put.run(20); try { tx.exec("insert or rollback into t values (1, 'again')"); } catch {} put.run(21); }), TransactionError);
  assert.throws(() => put.run(22), /has ended/);
  assert.throws(() => sql.transaction((tx: any) => { left = tx.transaction(); }), /has not ended/);
  assert.throws(() => left`insert into t values (23, 'l')`, /has ended/);
  sql`insert into t values (8, 'h')`;
  const rows = sql.transaction((tx: any) => tx.stream(tx.fragment`select id from t`));
  assert.throws(() => [...rows], /has ended/);
  assert.deepEqual(ids(), [1, 8]);
});

test("sqlite: a read-only transaction stays one when an earlier one is ended again", () => {
  const sql: any = new Sqlite(":memory:");
  sql.exec(SCHEMA);
  const first = sql.transaction({ readOnly: true });
  first.commit();
  const second = sql.transaction({ readOnly: true });
  for (const end of ["commit", "rollback"]) assert.throws(() => first[end](), /ended/);
  assert.throws(() => second`insert into t values (1, 'a')`, /readonly/);
  second.rollback();
  sql`insert into t values (1, 'a')`;
});

test("sqlite: a database closed and opened again runs what it ran before", async () => {
  const { reylo } = await import("../src/adapters/node-sqlite.ts"), { DatabaseSync } = await import("node:sqlite");
  const q: any = defineQuery({ dialect: "sqlite", source: "one.sql", sql: "select 1 as one", params: [], marks: [], columns: [["one", "int"]], readOnly: true } as never), sql: any = new Sqlite(":memory:"), own: any = new DatabaseSync(":memory:"), db: any = reylo(own);
  for (let i = 0; i < 3; i++) {
    assert.deepEqual([sql`select 1 as one`[0].one, sql.run(q)[0].one, db.run(q)[0].one], [1, 1, 1]);
    for (const c of [sql, own]) c.close(), c.open();
  }
  // A trigger that raises the same words is no such thing, and its write runs once.
  for (const c of [sql, own]) c.exec("create table bills (n int); create trigger late after insert on bills begin select raise(fail, 'statement has been finalized') where new.n > 1; end");
  const add: any = defineQuery({ dialect: "sqlite", source: "add.sql", sql: "insert into bills values (?)", params: ["n"], marks: [[27, 28]], columns: [], cardinality: "none" } as never);
  for (const [c, put] of [[sql, (n: number) => sql`insert into bills values (${n})`], [sql, (n: number) => sql.run(add, { n })], [own, (n: number) => db.run(add, { n })]] as const) {
    c.exec("delete from bills");
    put(1);
    assert.throws(() => put(2), /finalized/);
    assert.equal(Number(c.prepare("select count(*) as n from bills").get().n), 2);
  }
  // What ends a scope is no bound function, which `using` refuses on Node 24.
  assert.doesNotMatch(sql[Symbol.dispose].name, /^bound /);
  { using scoped: any = sql; assert.equal(scoped.isOpen, true); }
  assert.equal(sql.isOpen, false);
});

test("postgres: DATABASE_URL alone names the ready-made client's server", { skip: pgLive }, async () => {
  const db = await postgresDatabase(`held${n++}`, SCHEMA), url = new URL(db.url), file = pathToFileURL(join(ROOT, "src", "postgres.ts")).href;
  try {
    const ask = (DATABASE_URL: string, env: Record<string, string>) => spawnSync(process.execPath, ["--input-type=module", "-e", `const { sql } = await import(${JSON.stringify(file)}); const { host, port, user, database } = sql.options; console.log(JSON.stringify([host[0], port[0], user, database])); await sql.close();`], { encoding: "utf8", env: { ...process.env, ...env, DATABASE_URL } }).stdout.trim();
    const wrong = { PGHOST: "elsewhere.example", PGPORT: "1", PGUSER: "nobody", PGDATABASE: "other", USER: "me" };
    for (const [at, named] of [["postgres://h.example", ["h.example", 5432, "me", "me"]], ["postgres://ann@h.example/app", ["h.example", 5432, "ann", "app"]], ["postgres://ann@h.example:6000", ["h.example", 6000, "ann", "ann"]], ["postgres:///app?user=bob&user=ann", ["localhost", 5432, "ann", "app"]], ["postgres://ann:pw@[::1]/app", ["::1", 5432, "ann", "app"]], ["postgres://h.example/app?port=6001&user=ann", ["h.example", 6001, "ann", "app"]]] as const) assert.deepEqual(JSON.parse(ask(at, wrong)), named, at);
    assert.ok(url.port);
  } finally {
    await db.drop();
  }
});
