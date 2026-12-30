import { describe, test } from "node:test";
import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { once } from "node:events";
import { existsSync, mkdtempSync, readFileSync, realpathSync, writeFileSync } from "node:fs";
import { connect, createServer, type AddressInfo } from "node:net";
import { DatabaseSync } from "node:sqlite";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { setTimeout as sleep } from "node:timers/promises";
import { defineQuery, orderBy, sql as reyloSql, where } from "../src/index.ts";
import type { LogEntry } from "../src/log.ts";
import { replicated } from "../src/replicas.ts";
import { query, readNumber } from "../src/module.ts";
import { DatabaseSync as Sqlite } from "../src/sqlite.ts";
import { Database as Mysql } from "../src/mysql.ts";
import { Database as Postgres } from "../src/postgres.ts";
import type { Dialect } from "../src/definition.ts";
import { mysqlDatabase, mysqlLive, pgLive, postgresDatabase, ROOT } from "./helpers.ts";
import { refusingPrepares } from "./mysql-stand-in.ts";

// Reylo's own drivers: the driver's client with Reylo's methods and a tag. Each test here holds on
// all three databases but where a database has no such thing.

const int = { type: { kind: "integer", bits: 32, label: "int" } as never, kind: "int" as const, nullable: false };
const text = { type: { kind: "string", label: "text" } as never, kind: "text" as const, nullable: false };
function queries(dialect: Dialect) {
  const p = (n: number) => (dialect === "postgres" ? `$${n}` : "?");
  const marks = (sql: string) => [...sql.matchAll(/\?|\$\d/g)].map((m) => [m.index, m.index + m[0].length] as const);
  const add = `insert into t (id, name) values (${p(1)}, ${p(2)})`, get = `select id, name from t where id = ${p(1)}`;
  return {
    add: defineQuery<{ id: number; name: string }, never, "none", any>({ dialect, source: "add.sql", sql: add, marks: marks(add), params: ["id", "name"], inputs: { id: int, name: text }, columns: [], cardinality: "none" }),
    get: defineQuery<{ id: number }, { id: number; name: string }, "maybeOne", any>({ dialect, source: "get.sql", sql: get, marks: marks(get), params: ["id"], inputs: { id: int }, columns: [["id", "int"], ["name", "text"]], cardinality: "maybeOne", readOnly: true }),
  };
}

const SCHEMA = "create table t (id int primary key, name varchar(20) not null, note varchar(20))";
let n = 0;
type Open = { sql: any; close(): Promise<unknown> };
const databases: { name: string; dialect: Dialect; skip: string | false; open(options?: object): Promise<Open> }[] = [
  { name: "postgres", dialect: "postgres", skip: pgLive, async open(options) { const db = await postgresDatabase(`own${n++}`, SCHEMA); const sql = new Postgres(db.url, options); return { sql, close: async () => { await sql.end(); await db.drop(); } }; } },
  { name: "mysql", dialect: "mysql", skip: mysqlLive, async open(options) { const db = await mysqlDatabase(`own${n++}`, SCHEMA); const sql = new Mysql(db.url, options); return { sql, close: async () => { await sql.end(); await db.drop(); } }; } },
  // As through Cloudflare Hyperdrive.
  { name: "mysql, on a server that prepares nothing", dialect: "mysql", skip: mysqlLive, async open(options) { const db = await mysqlDatabase(`own${n++}`, SCHEMA), proxy = await refusingPrepares(db.url), at = new URL(db.url); at.port = String(proxy.port); const sql = new Mysql(at.href, options); return { sql, close: async () => { await sql.end(); await proxy.close(); await db.drop(); } }; } },
  { name: "sqlite", dialect: "sqlite", skip: false, async open(options) { const sql = new Sqlite(":memory:", options); sql.exec(SCHEMA); return { sql, close: async () => sql.close() }; } },
];

for (const { name, dialect, skip, open } of databases)
  describe(name, { skip }, () => {
    const q = queries(dialect);
    const sync = dialect === "sqlite";
    /** A test on a database of its own. */
    const on = (what: string, f: (sql: any) => Promise<void>) => test(what, async () => { const { sql, close } = await open(); try { await f(sql); } finally { await close(); } });
    /** A transaction whose callback is async where the database's is. */
    const within = (sql: any, f: (tx: any) => any) => sql.transaction(sync ? f : async (tx: any) => f(tx));
    const all = async (sql: any) => (await sql`select id, name from t order by id`).map((r: any) => ({ ...r }));

    on("runs imported queries and statements written in place", async (sql) => {
      await sql.run(q.add, { id: 1, name: "ada" });
      const id = 2, who = "o'hara \\ ?";
      const added = await sql`insert into t (id, name) values (${id}, ${who})`;
      assert.equal(added.length, 0);
      assert.equal(added.count, 1);
      assert.deepEqual(await sql.run(q.get, { id: 2 }), { id: 2, name: who });
      assert.deepEqual(await all(sql), [{ id: 1, name: "ada" }, { id: 2, name: who }]);
    });

    on("writes names, lists, inserts and updates with sql(…)", async (sql) => {
      const rows = [{ id: 1, name: "a" }, { id: 2, name: "b" }, { id: 3, name: "c" }];
      await sql`insert into ${sql("t")} ${sql(rows)}`;
      await sql`insert into t (id, name) values ${sql([[4, "d"], [5, "e"]])}`;
      await sql`update t set ${sql({ name: "z" })} where id in ${sql([1, 3])}`;
      await sql`update t set ${sql({ name: "y", note: "kept out" }, "name")} where id = ${2}`;
      assert.deepEqual((await all(sql)).map((r: any) => r.name), ["z", "y", "z", "d", "e"]);
      assert.equal((await sql`select id from t where id in ${sql([])}`).length, 0);
      const [row] = await sql`select ${sql("name")}, note from t where id = ${2}`;
      assert.deepEqual({ ...row }, { name: "y", note: null });
      await assert.rejects(async () => await sql`select * from t where id = ${undefined}`);
      await assert.rejects(async () => await sql`update t set ${sql({ name: "z", note: undefined })}`);
    });

    on("composes a statement from pieces", async (sql) => {
      await sql`insert into t ${sql([{ id: 1, name: "a" }, { id: 2, name: "b" }])}`;
      const piece = sync ? sql.fragment : sql;
      const find = async (id?: number) => (await sql`select id from t ${id === undefined ? piece`` : piece`where id = ${id}`} order by id`).map((r: any) => r.id);
      assert.deepEqual(await find(), [1, 2]);
      assert.deepEqual(await find(2), [2]);
    });

    on("commits, rolls back and nests a transaction, whose sql is the driver's too", async (sql) => {
      const given = await within(sql, (tx) => {
        const steps = [() => tx.run(q.add, { id: 1, name: "a" }), () => tx`insert into t (id, name) values (${2}, ${"b"})`];
        if (sync) return steps.forEach((s) => s()), "done";
        return steps.reduce((p, s) => p.then(s), Promise.resolve() as Promise<unknown>).then(() => "done");
      });
      assert.equal(given, "done");
      const failing = async () => within(sql, (tx) => {
        const add = tx`insert into t (id, name) values (${3}, ${"c"})`;
        if (sync) throw new Error("no");
        return add.then(() => { throw new Error("no"); });
      });
      await assert.rejects(failing, /^Error: no$/);
      if (sync) sql.transaction((tx: any) => {
        tx`insert into t (id, name) values (4, 'd')`;
        assert.throws(() => tx.transaction((inner: any) => { inner`insert into t (id, name) values (5, 'e')`; throw new Error("inner"); }), /inner/);
      });
      else await sql.transaction(async (tx: any) => {
        await tx`insert into t (id, name) values (4, 'd')`;
        await assert.rejects(tx.transaction(async (inner: any) => { await inner`insert into t (id, name) values (5, 'e')`; throw new Error("inner"); }), /inner/);
      });
      assert.deepEqual((await all(sql)).map((r: any) => r.id), [1, 2, 4]);
    });

    on("never commits a transaction a statement written in place broke", async (sql) => {
      await sql`insert into t (id, name) values (1, 'a')`;
      const run = async () => within(sql, (tx) => {
        if (sync) { tx`insert into t (id, name) values (2, 'b')`; try { tx`insert into t (id, name) values (1, 'again')`; } catch {} return; }
        return (async () => { await tx`insert into t (id, name) values (2, 'b')`; await tx`insert into t (id, name) values (1, 'again')`.catch(() => {}); })();
      });
      // On Postgres a failed statement ends its transaction; elsewhere it undoes itself alone.
      if (dialect === "postgres") await assert.rejects(run);
      else await run();
      assert.deepEqual((await all(sql)).map((r: any) => r.id), dialect === "postgres" ? [1] : [1, 2]);
    });

    if (!sync) on("runs a statement nobody awaited never, and one awaited twice once", async (sql) => {
      void sql`insert into t (id, name) values (9, 'x')`;
      const once = sql`insert into t (id, name) values (1, 'a')`;
      await Promise.all([once, once]);
      assert.deepEqual((await all(sql)).map((r: any) => r.id), [1]);
    });

    on("runs a Standard Query another tool made, in a transaction too", async (sql) => {
      const p = dialect === "postgres" ? "$1" : "?";
      const query: any = { "~standard": { version: 1, vendor: "other", query: { dialect, text: `select id, name, note from t where id = ${p}`, encode: ({ id }: any) => [dialect === "postgres" ? String(id) : id], decode: (rows: any[][]) => rows.map(([id, name, note]) => `${id} ${name} ${note}`).join() } } };
      await sql`insert into t (id, name) values (1, 'a')`;
      assert.equal(await sql.run(query, { id: 1 }), "1 a null");
      assert.equal(await within(sql, (tx) => tx.run(query, { id: 1 })), "1 a null");
      assert.deepEqual(await sql.try(query, { id: 1 }), { value: "1 a null" });
      if (sync) {
        const raw = { "~standard": { ...query["~standard"], query: { dialect, text: "select 1, 9007199254740993", encode: () => [], decode: (rows: any[][]) => rows[0] } } };
        assert.deepEqual(sql.run(raw), [1, 9007199254740993n]);
      }
      const other = { "~standard": { ...query["~standard"], query: { ...query["~standard"].query, dialect: "oracle" } } };
      await assert.rejects(async () => sql.run(other, { id: 1 }), /written for oracle/);
    });

    on("rolls back a transaction whose scope is left without a commit", async (sql) => {
      const ids = async () => (await all(sql)).map((r: any) => r.id);
      if (sync) {
        { using tx = sql.transaction(); tx`insert into t (id, name) values (1, 'a')`; tx.commit(); }
        { using tx = sql.transaction(); tx`insert into t (id, name) values (2, 'b')`; }
        assert.throws(() => { using tx = sql.transaction(); tx`insert into t (id, name) values (3, 'c')`; throw new Error("left"); }, /left/);
        { using tx = sql.transaction(); { using inner = tx.transaction(); inner`insert into t (id, name) values (4, 'd')`; } tx.run(q.add, { id: 5, name: "e" }); tx.commit(); }
        const tx = sql.transaction(); tx.rollback(); assert.throws(() => tx.commit(), /has ended/);
      } else {
        { await using tx = await sql.transaction(); await tx`insert into t (id, name) values (1, 'a')`; await tx.commit(); }
        { await using tx = await sql.transaction(); await tx`insert into t (id, name) values (2, 'b')`; }
        await assert.rejects(async () => { await using tx = await sql.transaction(); await tx`insert into t (id, name) values (3, 'c')`; throw new Error("left"); }, /left/);
        { await using tx = await sql.transaction(); { await using inner = await tx.transaction(); await inner`insert into t (id, name) values (4, 'd')`; } await tx.run(q.add, { id: 5, name: "e" }); await tx.commit(); }
        // One whose statement failed says so at its commit, where the database gave it up.
        const tx = await sql.transaction();
        await tx`insert into t (id, name) values (1, 'again')`.catch(() => {});
        if (dialect === "postgres") await assert.rejects(tx.commit());
        else await tx.rollback();
      }
      assert.deepEqual(await ids(), [1, 5]);
    });

    on("takes a transaction's options", async (sql) => {
      const write = (tx: any) => tx`insert into t (id, name) values (1, 'a')`;
      await assert.rejects(async () => sql.transaction({ readOnly: true }, sync ? write : async (tx: any) => write(tx)), /read.?only/i);
      await sql`insert into t (id, name) values (2, 'b')`;
      assert.deepEqual((await all(sql)).map((r: any) => r.id), [2]);
      await assert.rejects(async () => sql.transaction({ isolation: "serializable" }, sync ? () => {} : async () => {}), /takes no option `isolation`/);
      if (sync) return;
      await assert.rejects(sql.transaction({ isolationLevel: "serializable; drop table t" }, async () => {}), /is no isolation level/);
      await assert.rejects(sql.transaction(async (tx: any) => tx.transaction({ isolationLevel: "serializable" }, async () => {})), /part of the one around it/);
      const level = (tx: any) => (dialect === "postgres" ? tx`select current_setting('transaction_isolation') as level` : tx`select id from t`.then(() => tx`select lower(e.isolation_level) as level from performance_schema.events_transactions_current e join performance_schema.threads th using (thread_id) where th.processlist_id = connection_id()`));
      const [row] = await sql.transaction({ isolationLevel: "serializable" }, async (tx: any) => level(tx));
      assert.equal(row.level, "serializable");
      const [after] = await sql.transaction(async (tx: any) => level(tx));
      assert.equal(after.level, dialect === "postgres" ? "read committed" : "repeatable read");
    });

    if (!sync) on("runs a transaction again that lost to another", async (sql) => {
      await sql`insert into t (id, name) values (1, '0'), (2, '0')`;
      let runs = 0;
      // Each reads both rows, waits for the other to have read them too, and writes one: neither order of the two explains that.
      const both = Promise.withResolvers<void>();
      let read = 0;
      const one = (id: number) => sql.transaction({ isolationLevel: "serializable", retries: 5 }, async (tx: any) => {
        runs++;
        const rows = await tx`select name from t where id in (1, 2)`;
        if (++read === 2) both.resolve();
        await both.promise;
        await tx`update t set name = ${String(Number(rows[0].name) + 1)} where id = ${id}`;
      });
      await Promise.all([one(1), one(2)]);
      assert.equal(runs, 3);
      const failing = { runs: 0 };
      await assert.rejects(sql.transaction({ retries: 5 }, async () => { failing.runs++; throw new Error("the app's own"); }), /own/);
      assert.equal(failing.runs, 1);
    });

    if (!sync) on("rolls back and stops waiting where its signal aborts", async (sql) => {
      const started = Date.now();
      await assert.rejects(sql.transaction({ signal: AbortSignal.timeout(100) }, async (tx: any) => { await tx`insert into t (id, name) values (1, 'a')`; await new Promise((r) => setTimeout(r, 3000)); }), { name: "TimeoutError" });
      assert.ok(Date.now() - started < 1500);
      assert.deepEqual(await all(sql), []);
    });

    if (!sync) on("reserves a connection until its scope is left", async (sql) => {
      const me = (on: any) => (dialect === "postgres" ? on`select pg_backend_pid() as id` : on`select connection_id() as id`).then((r: any) => r[0].id);
      await using one = await sql.reserve();
      assert.equal(await me(one), await me(one));
      assert.equal(await one.run(q.get, { id: 1 }), null);
      await one.transaction({ isolationLevel: "serializable" }, async (tx: any) => { await tx.run(q.add, { id: 1, name: "a" }); });
      assert.deepEqual(await all(sql), [{ id: 1, name: "a" }]);
    });

    on("gives a result's rows one at a time", async (sql) => {
      await sql`insert into t ${sql(Array.from({ length: 300 }, (_, i) => ({ id: i, name: `n${i}` })))}`;
      const p = "select id, name from t order by id";
      const every = defineQuery<{}, { id: number; name: string }, "many", any>({ dialect, source: "every.sql", sql: p, params: [], columns: [["id", "int"], ["name", "text"]], readOnly: true } as any);
      const statement = () => (sync ? sql.fragment : sql)`select id, name from t order by id`;
      for (const what of [() => sql.stream(every), () => sql.stream(statement())]) {
        const seen: number[] = [];
        for await (const row of what()) seen.push(row.id);
        assert.deepEqual(seen, Array.from({ length: 300 }, (_, i) => i));
        // Left early, it gives its connection back or closes it, and the client goes on.
        for await (const row of what()) if (row.id === 2) break;
        assert.equal((await sql`select id from t where id = 7`)[0].id, 7);
      }
    });

    on("reads a whole number exactly, and names a result's columns", async (sql) => {
      const [row] = await sql`select 9007199254740993 as big, 5 as small`;
      assert.deepEqual([String(row.big), Number(row.small)], ["9007199254740993", 5]);
      assert.deepEqual((await sql`select id, name from t`).columns.map((c: any) => c.name), ["id", "name"]);
    });

    on("streams inside a transaction, on its own connection", async (sql) => {
      const every = defineQuery<{}, { id: number; name: string }, "many", any>({ dialect, source: "every.sql", sql: "select id, name from t order by id", params: [], columns: [["id", "int"], ["name", "text"]], readOnly: true } as any);
      const rows = Array.from({ length: 300 }, (_, i) => ({ id: i, name: "n" }));
      if (sync) {
        const seen = sql.transaction((tx: any) => { tx`insert into t ${tx(rows)}`; return [...tx.stream(every)].length; });
        assert.equal(seen, 300);
        return;
      }
      await sql.transaction(async (tx: any) => {
        await tx`insert into t ${tx(rows)}`;
        for (const what of [() => tx.stream(every), () => tx.stream(tx`select id, name from t order by id`)]) {
          let seen = 0;
          for await (const row of what()) { assert.equal(row.id, seen++); }
          assert.equal(seen, 300);
          for await (const row of what()) if (row.id === 3) break;
          assert.equal((await tx`select id from t where id = 5`)[0].id, 5);
        }
        // Postgres runs a statement between two pages. MySQL can't, and says so rather than wait for the loop it's made in.
        for await (const row of tx.stream(every)) {
          if (dialect === "postgres") assert.equal((await tx`select id from t where id = ${row.id}`)[0].id, row.id);
          else await assert.rejects(async () => await tx`select 1`, /A stream is still being read/);
          if (row.id === 2) break;
        }
      });
      assert.equal(Number((await sql`select count(*) as n from t`)[0].n), 300);
    });

    if (!sync) on("commits no transaction that left a write unawaited", async (sql) => {
      await assert.rejects(sql.transaction(async (tx: any) => { await tx`insert into t (id, name) values (1, 'a')`; tx`insert into t (id, name) values (${2}, 'b')`; }), /never awaited, so it never ran: insert into t \(id, name\) values \(…, 'b'\)/);
      await assert.rejects(async () => { await using tx = await sql.transaction(); void tx`delete from t`; await tx.commit(); }, /never awaited/);
      assert.deepEqual(await all(sql), []);
      // One given back, one started, and a piece written and not used are each as they should be.
      await sql.transaction(async (tx: any) => { const unused = tx`where id = 1`; void unused; await tx`insert into t ${tx([{ id: 1, name: "a" }])}`; return tx`insert into t (id, name) values (2, 'b')`; });
      await sql.transaction(async (tx: any) => [tx`insert into t (id, name) values (3, 'c')`]);
      assert.deepEqual((await all(sql)).map((r: any) => r.id), [1, 2, 3]);
    });

    on("filters a query by pieces its own tag wrote", async (sql) => {
      await sql`insert into t ${sql([{ id: 1, name: "a" }, { id: 2, name: "b" }, { id: 3, name: "c" }])}`;
      const every = defineQuery<{}, { id: number; name: string }, "many", any>({ dialect, source: "every.sql", sql: "select id, name from t", params: [], columns: [["id", "int"], ["name", "text"]], readOnly: true, outer: {} } as any) as any;
      const tag = sync ? sql.fragment : sql;
      const piece = tag`${every.$id} > ${1}`;
      assert.deepEqual((await sql.run(every.extend(where`${piece} and ${every.$name} <> ${"c"}`, orderBy`${every.$id}`))).map((r: any) => r.id), [2]);
      // And the tag takes a piece of reylo's own.
      if (dialect !== "postgres") assert.deepEqual((await sql`select id from t where ${reyloSql`id = ${3}`}`).map((r: any) => r.id), [3]);
    });

    if (!sync) on("runs a list of statements a transaction gives back", async (sql) => {
      const [added, [{ n: count }]] = await sql.transaction(async (tx: any) => [tx`insert into t (id, name) values (1, 'a')`, tx`select count(*) as n from t`]);
      assert.deepEqual([added.count, Number(count)], [1, 1]);
    });

    if (!sync) on("has the server stop what a signal aborts, and goes on", async (sql) => {
      const slow = dialect === "postgres" ? "select pg_sleep(5)" : "select count(*) from information_schema.columns a, information_schema.columns b, information_schema.columns c";
      const query = defineQuery<{}, unknown, "many", any>({ dialect, source: "slow.sql", sql: slow, params: [], columns: [["x", "text"]], readOnly: true } as any);
      const text = Object.assign([slow], { raw: [slow] });
      const soon = () => AbortSignal.timeout(150);
      // postgres.js before 4.4 has nothing to stop what a transaction runs, which rolls back once that ends.
      const stops = dialect !== "postgres" || (await sql.transaction(async (tx: any) => typeof tx.cancel === "function"));
      for (const [i, run] of [
        () => sql.run(query, {}, { signal: soon() }),
        () => sql(text).signal(soon()),
        () => sql.transaction({ signal: soon() }, async (tx: any) => tx(text)),
        () => sql.transaction({ signal: soon() }, async (tx: any) => tx.run(query)),
      ].entries()) {
        const started = Date.now();
        // postgres.js's own signal() on a statement gives the server's error.
        await assert.rejects(async () => run(), (error: any) => error.name === "TimeoutError" || (dialect === "postgres" && error.code === "57014" && error.query === slow));
        assert.ok(Date.now() - started < (i < 2 || stops ? 2500 : 6000));
      }
      const running = dialect === "postgres" ? await sql`select 1 from pg_stat_activity where query like '%pg_sleep(5)%' and state = 'active' and pid <> pg_backend_pid()` : await sql`select 1 from information_schema.processlist where info like '%columns c%' and id <> connection_id()`;
      assert.equal(running.length, 0);
      assert.equal((await Promise.all(Array.from({ length: 5 }, () => sql`select 1 as one`))).length, 5);
    });

    on("refuses a URL that is unset or another database's", async () => {
      const make: any = { postgres: Postgres, mysql: Mysql, sqlite: Sqlite }[dialect as "mysql"];
      assert.throws(() => new make(undefined), /given no (URL|path)/);
      assert.throws(() => new make("clickhouse+http://localhost"), /takes no clickhouse\+http: URL/);
    });
  });

describe("a connection the server closed", { skip: pgLive || mysqlLive }, () => {
  for (const { name, dialect, open } of databases.filter((d) => d.dialect !== "sqlite")) {
    const pg = dialect === "postgres";
    /** Runs `f` on a client of one connection, with what closes a connection from another client. */
    const killing = (what: string, f: (sql: any, kill: (on: any) => Promise<void>) => Promise<void>) =>
      test(`${name}: ${what}`, async (t) => {
        const { sql, close } = await open(pg ? { max: 1 } : { connectionLimit: 1 }), other: any = pg ? new Postgres(process.env["REYLO_TEST_PG"]!) : new Mysql(process.env["REYLO_TEST_MYSQL"]!);
        t.after(() => Promise.all([close(), other.end()]));
        await f(sql, async (on) => {
          const [{ id }] = pg ? await on`select pg_backend_pid() as id` : await on`select connection_id() as id`;
          await (pg ? other`select pg_terminate_backend(${id})` : other.query(`kill ${Number(id)}`));
        });
      });
    const q = queries(dialect);

    killing("is no matter to a query that only reads", async (sql, kill) => {
      await sql.run(q.add, { id: 1, name: "a" });
      for (let i = 0; i < 20; i++) {
        await kill(sql);
        assert.deepEqual(await sql.run(q.get, { id: 1 }), { id: 1, name: "a" });
        await kill(sql);
        assert.deepEqual(await sql.try(q.get, { id: 1 }), { value: { id: 1, name: "a" } });
      }
    });

    killing("fails a statement it was running, and no other", async (sql, kill) => {
      const slow = sql.transaction(async (tx: any) => { await tx`insert into t (id, name) values (9, 'x')`; await kill(tx); await sleep(50); await tx`select 1 as x`; });
      await assert.rejects(slow);
      assert.equal((await sql`select id from t`).length, 0);
    });

    killing("before the commit, a transaction that may runs again", async (sql, kill) => {
      let runs = 0, inside = 0;
      await sql.transaction({ retries: 2 }, async (tx: any) => {
        assert.equal(++inside, 1);
        try {
          await tx`insert into t (id, name) values (1, 'a')`;
          if (++runs === 1) { await kill(tx); await sleep(100); }
          await tx`insert into t (id, name) values (2, 'b')`;
        } finally { inside--; }
      });
      assert.deepEqual([runs, (await sql`select id from t`).length], [2, 2]);
    });

    killing("ends a stream with an error", async (sql, kill) => {
      await sql`insert into t (id, name) values ${sql(Array.from({ length: 1000 }, (_, i) => [i, "a"]))}`;
      const again = sql; let rows = 0;
      await assert.rejects(async () => {
        const id = await again`select ${pg ? again.unsafe("pg_backend_pid()") : sql("x.id")} as id from (select 1 as id) x`; void id;
        for await (const _ of sql.stream(sql`select a.id from t a cross join t b`)) if (++rows === 200) await Promise.race([killAll(), sleep(2000)]);
      });
      async function killAll() {
        const other: any = pg ? new Postgres(process.env["REYLO_TEST_PG"]!) : new Mysql(process.env["REYLO_TEST_MYSQL"]!);
        if (pg) await other`select pg_terminate_backend(pid) from pg_stat_activity where query like 'select a.id from t a cross join%' and pid <> pg_backend_pid()`;
        else for (const { id } of await other`select id from information_schema.processlist where info like 'select a.id from t a cross join%' and id <> connection_id()`) await other.query(`kill ${Number(id)}`);
        await other.end();
      }
    });
  }
});

test("postgres: a value Reylo refuses fails its query and not the transaction that caught it", { skip: pgLive }, async (t) => {
  const { sql, close } = await databases[0]!.open();
  t.after(close);
  const refused = new TypeError("refused");
  const q = query(1, { dialect: "postgres", sql: "select id, name from t", params: [], row: (v: any) => ({ id: v[0], name: v[1] }), read: [readNumber, (v: string) => { if (v === "bad") throw refused; return v; }] } as never) as never;
  await sql.transaction(async (tx: any) => {
    await tx`insert into t (id, name) values (1, 'good')`;
    assert.deepEqual(await tx.run(q), [{ id: 1, name: "good" }]);
    await tx`insert into t (id, name) values (2, 'bad')`;
    await assert.rejects(tx.run(q), (error) => error === refused);
    await tx`update t set name = 'fine' where id = 2`;
  });
  assert.deepEqual((await sql.run(q)).map((r: any) => r.name), ["good", "fine"]);
});

test("sqlite: DATABASE_URL names the file the type check reads, with the options SQLite takes from it", async () => {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), "reylo-own-sqlite-"))), cases = JSON.parse(readFileSync(join(ROOT, "engine", "core", "src", "sqlite-url-cases.json"), "utf8")) as { url: string; path: string | null }[];
  const relative = cases.filter((c) => (c.path === ":memory:" || c.path?.startsWith("/app/")) && !(process.platform === "win32" && (c.path!.includes("?") || c.url.includes("vfs=unix"))));
  assert.ok(relative.length > 15);
  const program = `import { readFileSync } from "node:fs"; const { DatabaseSync } = await import(${JSON.stringify(pathToFileURL(join(ROOT, "src", "sqlite.ts")).href)}); for (const url of JSON.parse(readFileSync("urls.json", "utf8"))) { const db = new DatabaseSync(url); console.log(JSON.stringify([url, db.location()])); db.close(); }`;
  const at = (args: string[], url?: string) => spawnSync(process.execPath, args, { cwd: dir, encoding: "utf8", env: { ...process.env, ...(url && { DATABASE_URL: url }) } });
  for (const { path } of relative) if (path !== ":memory:") writeFileSync(join(dir, path!.slice(5)), "");
  writeFileSync(join(dir, "urls.json"), JSON.stringify(relative.map((c) => c.url)));
  const opened = at(["--input-type=module", "-e", program]);
  assert.deepEqual(opened.stdout.trim().split("\n").map((line: string) => JSON.parse(line)), relative.map(({ url, path }) => [url, path === ":memory:" ? null : join(dir, path!.slice(5))]), opened.stderr);
  // The ready-made client makes no database beside the one it means, and one that only reads writes nothing.
  const own = `const { sql } = await import(${JSON.stringify(pathToFileURL(join(ROOT, "src", "sqlite.ts")).href)}); sql\`create table t (x)\`;`;
  const run = (url: string) => at(["--input-type=module", "-e", own], url);
  assert.match(run("sqlite:./none.db").stderr, /DATABASE_URL is sqlite:\.\/none\.db, and there is no file at .*none\.db: a relative path starts at the directory the app is started in/);
  assert.equal(existsSync(join(dir, "none.db")), false);
  assert.match(run("sqlite:./dev.db?mode=ro").stderr, /readonly database/);
  for (const url of ["sqlite:./dev.db", `sqlite:${join(dir, "new.db")}`]) assert.equal(run(url).stderr, "", url);
});

test("mysql: a URL's TLS settings are read as the type check reads them", () => {
  const of = (query: string, options?: object) => { const sql: any = new Mysql(`mysql://root@h.example/app${query}`, options); const { ssl, socketPath, database, multipleStatements } = sql.pool.config.connectionConfig; return { ssl: ssl && { reject: ssl.rejectUnauthorized, name: !!ssl.verifyIdentity }, socketPath, database, multipleStatements }; };
  const required = { reject: false, name: false }, ca = { reject: true, name: false }, full = { reject: true, name: true };
  for (const [query, ssl] of [["", false], ["?ssl-mode=DISABLED", false], ["?ssl-mode=preferred", false], ["?ssl-mode=REQUIRED", required], ["?sslmode=require", required], ["?ssl_mode=VERIFY_CA", ca], ["?ssl-mode=verify-identity", full], ["?sslaccept=strict", full], ["?sslaccept=accept_invalid_certs", required], [`?ssl=${encodeURIComponent('{"rejectUnauthorized":false}')}`, required]] as const)
    assert.deepEqual(of(query).ssl, ssl, query);
  assert.deepEqual(of("?ssl-mode=REQUIRED&multipleStatements=true&socket=/tmp/my.sock"), { ssl: required, socketPath: "/tmp/my.sock", database: "app", multipleStatements: true });
  assert.deepEqual(((sql: any) => sql.pool.config.connectionConfig.ssl.rejectUnauthorized)(new Mysql({ uri: "mysql://root@h.example/app?ssl-mode=REQUIRED" })), false);
  assert.deepEqual(of("?ssl-mode=REQUIRED", { ssl: undefined }).ssl, required);
  // The app's own options come first.
  assert.deepEqual(of("?ssl-mode=REQUIRED", { ssl: { rejectUnauthorized: true } }).ssl, ca);
  assert.throws(() => of("?ssl-mode=sometimes"), /ssl-mode=sometimes is none of/);
  // The last of two, and none that would be connected without.
  assert.deepEqual(of('?ssl-mode=REQUIRED&ssl={"rejectUnauthorized":true}').ssl, full);
  assert.deepEqual(of("?ssl=true").ssl, full);
  for (const query of ["?sslMode=VERIFY_IDENTITY", "?tls=true", "?ssl_verify_cert=true", "?useSSL=true"]) assert.throws(() => of(query), /is no setting mysql2 or Reylo reads/, query);
  assert.throws(() => new (Mysql as any)("mysqls://root@h.example/app"), /takes no mysqls: URL/);
  assert.throws(() => new (Mysql as any)("mysql://root@h.example/app", { replicas: ["mysqls://root@h.example/app"] }), /takes no mysqls: URL/);
  // No error holds a password.
  for (const url of ["mysql://root:hunter2#x/y@h.example/app", "mysql://root:hun ter2@[bad/app", '"mysql://root:hunter2@h/app"']) assert.throws(() => new (Mysql as any)(url), (e: any) => !`${e.message} ${e.input ?? ""} ${e.stack}`.includes("hun"), url);
  // Those postgres.js reads that no URL is.
  for (const url of ["postgres://user:pass@/app?host=/cloudsql/project:region:db", "postgres://u:p@h1:5432,h2:5433/app", "postgres://h1:5432,h2/app", "postgres://[::1]:5432/app", "postgres://h/app?user=me@server", "postgres://u:p#ss@h/app"]) assert.doesNotThrow(() => new (Postgres as any)(url), url);
  for (const url of ["postgres://root:hunter2#x/y@h.example/app", "postgres://root:12/hunter2@h.example/app", "postgres://root:hunter2?x@h.example/app"]) assert.throws(() => new (Postgres as any)(url), (e: any) => /can't be read/.test(e.message) && !`${e.message} ${e.input ?? ""}`.includes("hunter2"), url);
});

test("the sql a Worker's requests would share is refused, and a client of a request's own is not", () => {
  const run = (code: string) => execFileSync(process.execPath, ["--input-type=module", "-e", `Object.defineProperty(globalThis, "navigator", { value: { userAgent: "Cloudflare-Workers" } }); ${code}`], { cwd: new URL("..", import.meta.url), encoding: "utf8" }).trim();
  for (const name of ["postgres", "mysql"])
    assert.match(run(`const { sql, Database } = await import("./src/${name}.ts"); new Database("${name}://h.example/app"); try { sql.options ?? sql.pool; console.log("shared"); } catch (e) { console.log(e.message); } process.exit(0);`), /^On Cloudflare Workers .* new Database\(env\.HYPERDRIVE\.connectionString\)/);
});

test("mysql: a signal stops nothing by an id the server doesn't know the connection by, as behind a proxy", { skip: mysqlLive }, async (t) => {
  const { sql, close } = await databases[1]!.open();
  t.after(close);
  const other = await sql.reserve(), mine = await sql.reserve();
  const theirs = other`select sleep(0.6) as x`.execute();
  mine.connection.threadId = other.connection.threadId;
  const from = Date.now();
  await assert.rejects(mine`select sleep(5) as x`.signal(AbortSignal.timeout(100)), { name: "TimeoutError" });
  assert.ok(Date.now() - from < 500);
  // 1 where it was stopped.
  assert.equal(Number((await theirs)[0].x), 0);
  await assert.rejects(async () => await mine`select 1 as x`);
  other.release();
  assert.equal((await sql`select 1 as x`)[0].x, 1);
});

test("a call reads no clock or random number that Next.js refuses in a page it prerenders", async (t) => {
  for (const { name, dialect, open, skip } of databases) {
    if (skip) continue;
    const { sql, close } = await open(), q = queries(dialect);
    const refuse = (what: string) => () => { throw new Error(`${name} reads ${what}`); };
    // As the page makes the call: what follows its answer is no part of the prerender.
    for (const call of [() => sql.run(q.get, { id: 1 }), () => sql.try(q.get, { id: 1 }), () => sql`select id from t`.then?.(() => {}), () => (dialect === "sqlite" ? undefined : sql.transaction(async (tx: any) => tx.run(q.get, { id: 1 })))]) {
      const mocks = [t.mock.method(Date, "now", refuse("Date.now()")), t.mock.method(Math, "random", refuse("Math.random()"))];
      let made: unknown;
      try { made = call(); } finally { for (const { mock } of mocks) mock.restore(); }
      await made;
    }
    await close();
  }
});

test("a URL may be a URL object", { skip: pgLive || mysqlLive }, async () => {
  for (const { dialect, name, open } of databases.filter((d) => d.dialect !== "sqlite" && !d.name.includes(","))) {
    const { close } = await open();
    const sql: any = dialect === "postgres" ? new (Postgres as any)(new URL(process.env["REYLO_TEST_PG"]!)) : new (Mysql as any)(new URL(process.env["REYLO_TEST_MYSQL"]!));
    assert.equal((await sql`select 1 as x`)[0].x, 1, name);
    await sql.end();
    await close();
  }
});

describe("replicas", () => {
  /** Methods that say where they ran, on a primary at 5 and a replica whose connections are at `at`, one after another. */
  const pool = (at: number[], stale = false) => {
    const ran: string[] = [];
    const methods = (where: string) => ({
      run: async () => (ran.push(where), where),
      try: async () => (ran.push(where), { value: where }),
      transaction: async (f: (tx: unknown) => unknown) => (ran.push(where), f(where)),
      stream: async function* () { ran.push(where); yield where; },
    });
    let n = 0, open = 0;
    const lease = async () => { const i = n++; open++; return { client: { at: at[i % at.length] }, methods: methods(`replica ${i}`), release: () => void open-- } as never; };
    const progress = { position: async () => "5", reached: async (c: any, position: string) => (ran.push("asked"), c.at >= Number(position)) };
    return { ran, left: () => open, db: replicated({} as never, methods("primary"), [{ client: {} as never, methods: methods("a pool"), lease }], progress, stale) };
  };
  const reads = { readOnly: true }, collect = async (rows: AsyncIterable<unknown>) => { const all = []; for await (const row of rows) all.push(row); return all; };

  test("the connection that is asked is the one that is read on", async () => {
    const { db, ran, left } = pool([5]);
    assert.deepEqual([await db["run"](reads), await db["transaction"](async (on: unknown) => on, reads), await collect(db["stream"](reads))], ["replica 0", "replica 1", ["replica 2"]]);
    assert.deepEqual([ran, left()], [["asked", "replica 0", "asked", "replica 1", "asked", "replica 2"], 0]);
  });
  test("one that is behind answers nothing", async () => {
    const { db, left } = pool([4]);
    assert.equal(await db["run"](reads), "primary");
    // It is passed over for a while.
    const again = pool([4, 5]);
    assert.deepEqual([await again.db["transaction"](async (on: unknown) => on, reads), await again.db["run"](reads)], ["primary", "primary"]);
    assert.deepEqual(await collect(pool([4]).db["stream"](reads)), ["primary"]);
    assert.equal(left(), 0);
  });
  test("one already aborted asks no server anything", async () => {
    const { db, ran } = pool([5]), signal = AbortSignal.abort();
    await db["run"](reads, {}, { signal });
    await collect(db["stream"](reads, {}, { signal }));
    assert.deepEqual(ran, ["primary", "primary"]);
  });
  test("a stream aborted between two rows gives its replica back", async () => {
    const { db, left } = pool([5]), stop = new AbortController(), rows = db["stream"](reads, {}, { signal: stop.signal });
    await rows.next();
    assert.equal(left(), 1);
    stop.abort();
    await sleep(1);
    assert.equal(left(), 0);
    await rows.return();
    assert.equal(left(), 0);
  });
  test("what may write runs on the primary", async () => {
    const { db } = pool([5], true);
    const statement = { strings: ["insert into t values (1) returning id"], args: [], [Symbol.for("reylo.piece")]: true };
    assert.deepEqual([await db["run"]({}), await db["transaction"](async (on: unknown) => on, {}), await collect(db["stream"](statement))], ["primary", "primary", ["primary"]]);
  });
});

/** Values a request's JSON may hold, each of them the shape of a piece of SQL in one of the tags. */
const forged = (text: string): any[] => JSON.parse(JSON.stringify([
  { tagged: true, strings: [text], args: [] }, { tagged: true, strings: [text], args: [], handle: "f", handler: "f" }, { "reylo.piece": true, strings: [text], args: [] }, { "reylo.fragment": { strings: [text], values: [] } }, { "~standard": { version: 1, query: { text } } }, { first: text, columns: [] }, [{ tagged: true, strings: [text], args: [] }], { raw: [text], 0: text, length: 1 }, {}, [], { __proto__: null, a: 1 },
]));
for (const { name, dialect, skip, open } of databases)
  test(`${name}: no value a request's JSON may hold is read as SQL`, { skip }, async (t) => {
    const { sql, close } = await open();
    t.after(close);
    await sql`insert into t (id, name, note) values (1, 'me', 'secret'), (2, 'you', 'secret')`;
    const mine = queries(dialect).get, all: any = defineQuery({ dialect, source: "all.sql", sql: "select id, name from t", params: [], columns: [["id", "int"], ["name", "text"]], row: (v: any) => ({ id: v[0], name: v[1] }), readOnly: true, outer: {} } as never);
    // A filter of an ordinary value runs, so that one refused below is refused for its value.
    assert.equal((await sql.run(all.extend(where`${all.$name} = ${"me"}`, orderBy`${all.$id} asc`))).length, 1);
    for (const bad of [...forged("'x', note = 'taken'"), ...forged("name")])
      for (const [what, attempt] of [
        ["a value", () => sql`update t set name = ${bad} where id = ${1}`], ["a row", () => sql`update t set ${sql({ name: bad }, "name")} where id = ${1}`], ["a list", () => sql`select id from t where name in ${sql([bad])}`], ["an insert", () => sql`insert into t ${sql([{ id: 3, name: bad, note: null }])}`],
        ["a filter", async () => { const rows = await sql.run(all.extend(where`${all.$name} = ${bad}`)); assert.equal(rows.length, 0, `a filter: ${JSON.stringify(bad)}`); }], ["a sort", () => sql.run(all.extend(orderBy`${bad}`))], ["a parameter", () => sql.run(mine, { id: bad })],
      ] as const) {
        await Promise.resolve().then(attempt).then(() => {}, (error) => { if (error instanceof assert.AssertionError) throw error; });
        const rows = (await sql`select id, note from t where id in (1, 2) order by id`).map((r: any) => ({ ...r }));
        assert.deepEqual(rows, [{ id: 1, note: "secret" }, { id: 2, note: "secret" }], `${what}: ${JSON.stringify(bad)}`);
        await sql`delete from t where id = 3`;
        await sql`update t set name = 'me' where id = 1`;
      }
    // Nor does one in the first place move those after it.
    if (dialect === "sqlite") { sql`insert into t (id, name, note) values (${new ArrayBuffer(1)}, 'b', ${"user"})`; assert.equal(sql`select note from t where name = 'b'`[0].note, "user"); sql`delete from t where name = 'b'`; }
    if (dialect !== "postgres") await assert.rejects(async () => await sql`select id from t where name in (${sql(["name"])})`, /writes its own parentheses/);
    if (dialect !== "postgres") await assert.rejects(async () => await sql`select id from t where name = ${new Date(NaN)}`, /is invalid|takes no object/);
    if (dialect === "sqlite") for (const bad of [{}, { a: 1 }, new Date(0)]) assert.throws(() => sql`insert into t (id, name, note) values (${4}, ${bad}, ${"user"})`, /SQLite takes no/), assert.throws(() => sql`select ${bad} as a, ${"user"} as b`, /SQLite takes no/);
    if (dialect === "postgres") for (const pageSize of ["1; drop table t", 0, 1.5, 2 ** 31]) await assert.rejects(async () => { for await (const _ of sql.stream(sql`select 1 as x`, { pageSize })); }, RangeError);
  });

test("mysql: a stream finds out that nothing is prepared, and refuses a value inside quotes all the same", { skip: mysqlLive }, async (t) => {
  const { sql, close } = await databases.find((d) => d.name.endsWith("prepares nothing"))!.open();
  t.after(close);
  const [first, read] = await Promise.allSettled([sql`select ${1} as x`, (async () => { for await (const _ of sql.stream(sql`select id from t where name like '%${" or 1=1 -- "}%'`)); })()]);
  assert.equal(first.status, "fulfilled");
  assert.match(String((read as PromiseRejectedResult).reason), /inside a string/);
  // An error, and the log, name the statement without its values.
  const quiet = (e: any) => !JSON.stringify([e.sql, e.message]).includes("hunter2");
  await assert.rejects(async () => await sql`select nope from t where name = ${"hunter2"}`, quiet);
  await assert.rejects(async () => { for await (const _ of sql.stream(sql`select nope from t where name = ${"hunter2"}`)); }, quiet);
  const seen: string[] = [], logged = await databases.find((d) => d.name.endsWith("prepares nothing"))!.open({ log: ({ sql, error }: LogEntry) => seen.push(sql, String((error as any)?.sql)) });
  await logged.sql`select id from t where name = ${"hunter2"}`;
  await logged.sql`select nope from t where name = ${"hunter2"}`.catch(() => {});
  await logged.close();
  assert.ok(seen.length >= 4 && !seen.join().includes("hunter2"), seen.join("\n"));
});

test("postgres: a filtered query's rows are read by one reader, whatever its values", { skip: pgLive }, async (t) => {
  const { sql, close } = await databases[0]!.open({ max: 1 });
  t.after(close);
  await sql`insert into t ${sql(Array.from({ length: 40 }, (_, i) => ({ id: i, name: `n${i}` })))}`;
  const all: any = defineQuery({ dialect: "postgres", source: "all.sql", sql: "select id, name from t", params: [], columns: [["id", "int"], ["name", "text"]], row: (v: any) => ({ id: v[0], name: v[1] }), readOnly: true, outer: {} } as never);
  const page = (from: number) => sql.run(all.extend(where`${all.$id} >= ${from}`, orderBy`${all.$id} asc`));
  assert.deepEqual((await page(20)).length, 20);
  // postgres.js compiles a reader with Function, once for each set of columns it is given.
  const compiled = t.mock.method(globalThis, "Function");
  for (let i = 0; i < 5; i++) assert.deepEqual((await page(i))[0], { id: i, name: `n${i}` });
  assert.equal(compiled.mock.callCount(), 0);
  // An empty result has no row to miss a column of.
  await sql`alter table t rename column name to title`;
  await sql`alter table t rename column id to key`;
  await sql`delete from t`;
  assert.deepEqual(await sql.run(defineQuery({ dialect: "postgres", source: "star.sql", sql: "select * from t", params: [], columns: [["id", "int"], ["name", "text"]], row: (v: any) => ({ id: v[0], name: v[1] }), readOnly: true } as never)), []);
});

test("postgres: with a log, an error's values are in nothing that prints it", { skip: pgLive }, async (t) => {
  const seen: LogEntry[] = [], { sql, close } = await databases[0]!.open({ log: (entry: LogEntry) => seen.push(entry) });
  t.after(close);
  const error: any = await sql`select nope from t where name = ${"hunter2"}`.then(() => {}, (e: unknown) => e);
  assert.equal(error.code, "42703");
  const { inspect } = await import("node:util");
  assert.ok(![JSON.stringify(error), inspect(error)].some((text) => text.includes("hunter2")));
  assert.deepEqual(seen.at(-1)!.values, ["hunter2"]);
});

test("mysql: where nothing is prepared, a value never leaves the place it was written in", { skip: mysqlLive }, async (t) => {
  const { sql, close } = await databases.find((d) => d.name.endsWith("prepares nothing"))!.open();
  t.after(close);
  const hostile = "x' or 1=1 -- \\' ? /* 中";
  await sql`insert into t (id, name) values (${1}, ${"?"})`;
  // A question mark of the statement's own, in a string, a name and a comment.
  const [row] = await sql`select 'why?' as \`a?\`, ${hostile} as v, 0.1 + ${0.2} as f, name /* ? */ from t where id = ${1} -- ?`;
  assert.deepEqual({ ...row }, { "a?": "why?", v: hostile, f: 0.1 + 0.2, name: "?" });
  for (const inside of [() => sql`select 'a ${hostile} b'`, () => sql`select "${hostile}"`, () => sql`select 1 /* ${hostile} */`, () => sql`select 1 -- ${hostile}`, () => sql`select 'it\\'s', ${hostile}`])
    await assert.rejects(async () => await inside(), /A value stands inside a string/);
  // A query's text comes from the build, which found its placeholders.
  assert.deepEqual(await sql.run(queries("mysql").get, { id: 1 }), { id: 1, name: "?" });
  const rows: unknown[] = [];
  for await (const r of sql.stream(sql`select name, ${1.5} as f from t`)) rows.push({ ...r });
  assert.deepEqual(rows, [{ name: "?", f: 1.5 }]);
});

for (const { name, dialect, skip, open } of databases)
  test(`${name}: logs each statement with what came of it`, { skip }, async (t) => {
    const seen: LogEntry[] = [], log = (entry: LogEntry) => void seen.push(entry);
    const { sql, close } = await open({ log }), { sql: other, close: closeOther } = await open();
    t.after(() => Promise.all([close(), closeOther()]));
    const q = queries(dialect), bound = (value: number) => [value];
    await sql.run(q.add, { id: 1, name: "a" });
    await sql`select id from t where id = ${1}`;
    await assert.rejects(async () => await sql`select nope from t`);
    await assert.rejects(async () => await sql`select id, nope2 from t where id = ${5}`);
    await other`select id from t where id = ${7}`;
    if (dialect === "sqlite") sql.transaction((tx: any) => tx`select 1 as x`); else await sql.transaction(async (tx: any) => tx`select 1 as x`);
    const of = (text: RegExp) => seen.filter((e) => text.test(e.sql));
    assert.equal(of(/^insert into t/).length, 1);
    const [read] = of(/^select id from t/);
    assert.deepEqual([read!.values.map(Number), read!.rows, read!.error], [bound(1), 1, undefined]);
    assert.ok(read!.ms >= 0 && read!.ms < 5000);
    for (const [text, values] of [[/nope /, []], [/nope2/, bound(5)]] as const) {
      const [failed, ...more] = of(text);
      assert.match(String((failed!.error as Error).message), /nope/);
      assert.deepEqual([failed!.values.map(Number), more], [values, []]);
    }
    assert.ok(of(/^begin/).length && of(/^commit/).length);
    assert.equal(seen.some((e) => e.values.map(Number).includes(7)), false);
  });

describe("connections let themselves go", { skip: pgLive || mysqlLive }, () => {
  for (const name of ["postgres", "mysql"] as const) {
    /** How many connections the server has open on the database, asked on another. */
    const counting = async (f: (url: string, open: () => Promise<number>) => Promise<void>) => {
      const db = name === "postgres" ? await postgresDatabase(`own${n++}`, SCHEMA) : await mysqlDatabase(`own${n++}`, SCHEMA);
      const base = new URL(db.url).pathname.slice(1);
      const count = async () => (name === "postgres" ? Number((await (db as any).sql.unsafe(`select count(*) as n from pg_stat_activity where datname = '${base}' and pid <> pg_backend_pid()`))[0].n) : Number((await (db as any).db.query(`select count(*) as n from information_schema.processlist where db = '${base}' and id <> connection_id()`))[0][0].n));
      try { await f(db.url, count); } finally { await db.drop(); }
    };
    const make: any = name === "postgres" ? Postgres : Mysql;
    const busy = (sql: any) => Promise.all(Array.from({ length: 4 }, () => sql`select 1`));
    const until = async (open: () => Promise<number>, want: number) => { for (let i = 0; i < 60 && (await open()) !== want; i++) await sleep(50); return open(); };

    test(`${name}: as a scope is left, by a return or an error`, () => counting(async (url, open) => {
      { await using sql = new make(url); await busy(sql); assert.ok((await open()) >= 1); }
      assert.equal(await until(open, 0), 0);
      await assert.rejects(async () => { await using sql = new make(url); await busy(sql); throw new Error("left"); }, /left/);
      assert.equal(await until(open, 0), 0);
    }));

    test(`${name}: once idle, where nobody closed them`, () => counting(async (url, open) => {
      const sql = new make(url, name === "postgres" ? { idle_timeout: 0.3 } : { idleTimeout: 300 });
      await busy(sql);
      assert.ok((await open()) >= 1);
      assert.equal(await until(open, 0), 0);
      assert.equal((await sql`select 1 as one`)[0].one, 1);
      await sql.end();
    }));

    test(`${name}: as a reserved one's scope is left`, () => counting(async (url) => {
      await using sql = new make(url, name === "postgres" ? { max: 1 } : { connectionLimit: 1 });
      for (let i = 0; i < 3; i++) { await using one = await sql.reserve(); await one`select 1`; }
      assert.equal((await sql`select 1 as one`)[0].one, 1);
    }));
  }
});

test("a SQLite write waits for another connection's", async () => {
  const file = join(mkdtempSync(join(tmpdir(), "reylo-")), "app.db");
  using one = new Sqlite(file, { timeout: 200 });
  one.exec(SCHEMA);
  using other = new Sqlite(file);
  other.exec("begin immediate");
  const started = Date.now();
  assert.throws(() => one`insert into t (id, name) values (1, 'a')`, /locked/);
  assert.ok(Date.now() - started >= 150);
  other.exec("rollback");
});

test("each stands in for its driver", { skip: pgLive || mysqlLive }, async () => {
  const pg = await postgresDatabase(`own${n++}`, SCHEMA), my = await mysqlDatabase(`own${n++}`, SCHEMA);
  const sql = Postgres(pg.url);
  const [{ n: count }] = await sql.begin(async (tx) => { await tx`insert into t (id, name) values (1, 'a')`; return tx`select count(*)::int as n from t`; }) as any;
  assert.equal(count, 1);
  const reserved = await sql.reserve();
  assert.equal((await reserved.run(queries("postgres").get, { id: 1 }) as any).name, "a");
  reserved.release();
  await sql.end();
  for (const id of [1, 2]) {
    const pool = Mysql(my.url);
    const [rows, fields] = await pool.query("select 1 as one");
    assert.deepEqual([(rows as any)[0].one, fields[0]!.name], [1, "one"]);
    const connection = await pool.getConnection();
    await connection.beginTransaction();
    await connection.execute("insert into t (id, name) values (?, ?)", [id, "a"]);
    await connection.commit();
    connection.release();
    await pool.end();
  }
  const db = new Sqlite(":memory:");
  db.exec(SCHEMA);
  db.prepare("insert into t (id, name) values (?, ?)").run(1, "a");
  assert.equal(db.prepare("select name from t").get()?.["name"], "a");
  assert.ok(db instanceof DatabaseSync && db instanceof Sqlite);
  assert.ok((await db.backup(join(mkdtempSync(join(tmpdir(), "reylo-")), "copy.db"))) > 0);
  db.close();
  await Promise.all([pg.drop(), my.drop()]);
});

test("a replica is sent a read behind the check that it has caught up", { skip: pgLive }, async () => {
  const pg = await postgresDatabase(`own${n++}`, SCHEMA), at = new URL(pg.url);
  // The primary stands in for a replica that is behind: it says it is none, so the primary answers.
  const sent: string[] = [];
  const proxy = createServer((from) => {
    const to = connect(Number(at.port), at.hostname);
    from.on("data", (data) => { sent.push(data.toString("latin1")); to.write(data); }).on("close", () => to.destroy());
    to.on("data", (data) => from.write(data)).on("close", () => from.destroy());
  }).listen(0, "127.0.0.1");
  await once(proxy, "listening");
  const replica = new URL(pg.url);
  replica.host = `127.0.0.1:${(proxy.address() as AddressInfo).port}`;
  const sql = new Postgres(pg.url, { replicas: [replica.href] });
  await sql`insert into t (id, name) values (1, 'a')`;
  for (let i = 0; i < 3; i++) assert.deepEqual(await sql.run(queries("postgres").get, { id: 1 }), { id: 1, name: "a" });
  await sql.end();
  proxy.close();
  const all = sent.join(""), check = all.indexOf("pg_last_wal_replay_lsn() >="), read = all.indexOf("from t where id");
  assert.ok(all.indexOf("pg_sleep") >= 0 && check > all.indexOf("pg_sleep") && read > check);
  await pg.drop();
});

test("a script ends when its work does", { skip: pgLive || mysqlLive }, async () => {
  const pg = await postgresDatabase(`own${n++}`, SCHEMA), my = await mysqlDatabase(`own${n++}`, SCHEMA);
  for (const [module, url] of [["postgres", pg.url], ["mysql", my.url]] as const) {
    const code = `import { sql } from ${JSON.stringify(new URL(`../src/${module}.ts`, import.meta.url).href)}; await sql\`select 1\`; const [row] = await sql\`select 2 as two\`; console.log(row.two);`;
    const out = execFileSync(process.execPath, ["--input-type=module", "-e", code], { env: { ...process.env, DATABASE_URL: url }, timeout: 15000, encoding: "utf8" });
    assert.equal(out.trim(), "2");
    // One that closes its connections exits as cleanly.
    execFileSync(process.execPath, ["--input-type=module", "-e", `${code} await sql.end();`], { env: { ...process.env, DATABASE_URL: url }, timeout: 15000 });
  }
  await Promise.all([pg.drop(), my.drop()]);
});
