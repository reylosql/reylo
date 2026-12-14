// batch() on each driver with a batch of its own, live: libSQL's Client and Transaction, Turso's
// Database, Transaction and compat Database, Drizzle over libSQL and over Turso, and Neon's neon()
// function against the test Postgres, through Neon's own client.
import { after, test } from "node:test";
import assert from "node:assert/strict";
import { existsSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { batch, count, defineQuery, orderBy, where } from "../src/index.ts";
import { lite, pg } from "./descriptors.ts";
import { driver, DRIVERS, pgLive, postgresDatabase } from "./helpers.ts";

const missing = ["@libsql/client", "@tursodatabase/database", "drizzle-orm"].find((d) => !existsSync(join(DRIVERS, d)));
const sqliteSkip = missing ? `lab/drivers is not installed (no ${missing})` : false;

const SCHEMA = "create table users (id integer primary key, email text not null unique)";
const addUser = defineQuery<{ email: string }, { id: number }, "one", "sqlite">({
  dialect: "sqlite",
  sql: "insert into users (email) values (?) returning id",
  params: ["email"],
  cardinality: "one",
  inputs: { email: { type: lite("text"), kind: "text", nullable: false } },
  columns: [["id", "int"]],
  source: "add_user.sql",
});
const countUsers = defineQuery<{}, { n: number }, "one", "sqlite">({ dialect: "sqlite", sql: "select count(*) as n from users", params: [], cardinality: "one", columns: [["n", "int"]], readOnly: true, source: "count_users.sql" });
const findUser = defineQuery<{ email: string }, { id: number; email: string }, "maybeOne", "sqlite">({
  dialect: "sqlite",
  sql: "select id, email from users where email = ?",
  params: ["email"],
  cardinality: "maybeOne",
  inputs: { email: { type: lite("text"), kind: "text", nullable: false } },
  columns: [["id", "int"], ["email", "text"]],
  readOnly: true,
  source: "find_user.sql",
});

/** Each mode the client's own batch() was given, recorded on the client. */
function modes(client: { batch(...args: any[]): any }): unknown[] {
  const seen: unknown[] = [];
  const own = client.batch.bind(client);
  client.batch = (statements: unknown[], mode?: unknown) => (seen.push(typeof mode === "object" && mode !== null ? (mode as { mode: unknown }).mode : mode), own(statements, mode));
  return seen;
}

/** The batch on `client`: each result in its query's shape, all of them or none written, and the count from `count`. */
async function exercise(client: any, count: () => Promise<number>) {
  const [a, b, n, found] = await batch(client, [addUser.bindParams({ email: "a@x" }), addUser.bindParams({ email: "b@x" }), countUsers.bindParams(), findUser.bindParams({ email: "b@x" })]);
  assert.deepEqual([a, b, n, found], [{ id: 1 }, { id: 2 }, { n: 2 }, { id: 2, email: "b@x" }]);
  // A statement that fails rolls back the ones before it.
  await assert.rejects(batch(client, [addUser.bindParams({ email: "c@x" }), addUser.bindParams({ email: "a@x" })]), /UNIQUE constraint failed: users\.email/);
  assert.equal(await count(), 2);
  assert.deepEqual(await batch(client, [1, 2].map((id) => findUser.bindParams({ email: id === 1 ? "a@x" : "z@x" }))), [{ id: 1, email: "a@x" }, null]);
}

// Each test's directory goes once every test has closed its clients, since Windows refuses to remove a file still open.
const dirs: string[] = [];
after(() => dirs.forEach((dir) => rmSync(dir, { recursive: true, force: true })));

/** A fresh SQLite file in a directory of the test's own. */
function file() {
  const dir = mkdtempSync(join(tmpdir(), "reylo-batch-"));
  dirs.push(dir);
  return join(dir, "app.db");
}

test("batch() on @libsql/client runs one transaction, a read one where every statement only reads", { skip: sqliteSkip }, async (t) => {
  const client = driver("@libsql/client").createClient({ url: `file:${file()}` });
  t.after(() => client.close());
  await client.execute(SCHEMA);
  const seen = modes(client);
  await exercise(client, async () => Number((await client.execute("select count(*) as n from users")).rows[0].n));
  assert.deepEqual(seen, ["write", "write", "read"]);
  const users = defineQuery<{}, { id: number }, "many", "sqlite">({ dialect: "sqlite", sql: "select id from users", params: [], columns: [["id", "int"]], cardinality: "many", outer: {}, readOnly: true });
  const sorted = users.extend(orderBy`id`);
  assert.deepEqual(await batch(client, [sorted.extend(count()).bindParams()]), [2]);
  assert.deepEqual(await batch(client, [sorted.extend(where`id > 1`, count()).bindParams()]), [1]);
  assert.deepEqual(seen.slice(3), ["read", "write"]);
  // On a Transaction, the batch runs in it, and goes when it rolls back.
  const tx = await client.transaction("write");
  assert.deepEqual(await batch(tx, [addUser.bindParams({ email: "t@x" }), countUsers.bindParams()]), [{ id: 3 }, { n: 3 }]);
  await tx.rollback();
  assert.deepEqual(await countUsers.run(client), { n: 2 });
  // And on a Drizzle database over the client.
  const db = driver("drizzle-orm/libsql").drizzle({ client });
  assert.deepEqual(await batch(db, [addUser.bindParams({ email: "d@x" }), findUser.bindParams({ email: "d@x" })]), [{ id: 3 }, { id: 3, email: "d@x" }]);
});

test("batch() on Turso's @tursodatabase/database runs one transaction, given a mode, on its Database, Transaction and compat Database", { skip: sqliteSkip }, async (t) => {
  const path = file();
  const db = await driver("@tursodatabase/database").connect(path);
  t.after(() => db.close());
  await db.exec(SCHEMA);
  const seen = modes(db);
  await exercise(db, async () => (await countUsers.run(db)).n);
  // Without a mode, Turso's batch commits each statement on its own.
  assert.deepEqual(seen, ["write", "write", "read"]);
  // On the Transaction transactionAsync() hands its callback, the batch runs in it, and goes when it throws.
  await assert.rejects(
    db.transactionAsync(async (tx: unknown) => {
      assert.deepEqual(await batch(tx as never, [addUser.bindParams({ email: "t@x" }), countUsers.bindParams()]), [{ id: 3 }, { n: 3 }]);
      throw new Error("roll back");
    })(),
    /roll back/,
  );
  assert.deepEqual(await countUsers.run(db), { n: 2 });
  const drizzled = driver("drizzle-orm/tursodatabase/database").drizzle({ client: db });
  assert.deepEqual(await batch(drizzled, [addUser.bindParams({ email: "d@x" }), countUsers.bindParams()]), [{ id: 3 }, { n: 3 }]);
  await db.close();
  // The compat Database, whose batch() answers at once.
  const compat = new (driver("@tursodatabase/database/compat").Database)(file());
  t.after(() => compat.close());
  compat.exec(SCHEMA);
  const compatSeen = modes(compat);
  await exercise(compat, async () => countUsers.runSync(compat).n);
  assert.deepEqual(compatSeen, ["write", "write", "read"]);
});

test("batch() refuses Turso's 2^63, as .run() does, before anything is sent", { skip: sqliteSkip }, async (t) => {
  const db = await driver("@tursodatabase/database").connect(file());
  t.after(() => db.close());
  await db.exec("create table n (v real)");
  const put = defineQuery<{ v: number }, never, "none", "sqlite">({ dialect: "sqlite", sql: "insert into n values (?)", params: ["v"], cardinality: "none", source: "put.sql" });
  await assert.rejects(batch(db, [put.bindParams({ v: 1 }), put.bindParams({ v: 2 ** 63 })]), /^TypeError: put\.sql: Parameter "v" is 2\^63 \(9223372036854775808\), which Turso's engine binds as 2\^63 - 1/);
  // Its batch refuses a number that is not finite, which .run() binds; Reylo refuses it first, naming the file.
  await assert.rejects(batch(db, [put.bindParams({ v: 1 }), put.bindParams({ v: -Infinity })]), /^TypeError: put\.sql: Parameter "v" is -Infinity, which the batch\(\) of Turso's @tursodatabase\/database refuses/);
  await put.run(db, { v: Infinity });
  assert.equal((await db.prepare("select count(*) as n from n").get()).n, 1);
});

/**
 * Neon's HTTP endpoint for `url`'s database, as Neon's client calls it (neonConfig.fetchFunction):
 * each query read with every value its text, and a transaction's in one Postgres transaction.
 */
function neonEndpoint(url: string) {
  const { Client } = driver("pg");
  const asText = { getTypeParser: () => (x: string) => x };
  return async (_endpoint: string, init: { body: string; headers: Record<string, string> }) => {
    const body = JSON.parse(init.body) as { query: string; params: unknown[] } | { queries: { query: string; params: unknown[] }[] };
    const client = new Client({ connectionString: url });
    await client.connect();
    const run = async ({ query, params }: { query: string; params: unknown[] }) => {
      const r = await client.query({ text: query, values: params, rowMode: "array", types: asText });
      return { command: r.command, rowCount: r.rowCount, rows: r.rows, rowAsArray: true, fields: r.fields.map((f: object) => ({ ...f, format: "text" })) };
    };
    try {
      if (!("queries" in body)) return Response.json(await run(body));
      await client.query(`begin${init.headers["Neon-Batch-Read-Only"] === "true" ? " read only" : ""}`);
      try {
        const results = [];
        for (const q of body.queries) results.push(await run(q));
        await client.query("commit");
        return Response.json({ results });
      } catch (e) {
        await client.query("rollback");
        throw e;
      }
    } catch (e) {
      const { message, code } = e as { message: string; code?: string };
      return Response.json({ message, code }, { status: 400 });
    } finally {
      await client.end();
    }
  };
}

test("batch() on Neon's neon() function runs one transaction() in one request, and reads each result with Reylo's decoders", { skip: pgLive }, async (t) => {
  const { url, drop } = await postgresDatabase("reylo_batch_neon", "create table accounts (id serial primary key, email text not null unique, born date not null)");
  t.after(drop);
  const neon = driver("@neondatabase/serverless");
  const endpoint = neonEndpoint(url);
  const requests: unknown[] = [];
  neon.neonConfig.fetchFunction = (to: string, init: { body: string; headers: Record<string, string> }) => (requests.push(JSON.parse(init.body)), endpoint(to, init));
  t.after(() => void (neon.neonConfig.fetchFunction = undefined));
  const sql = neon.neon(url);
  const add = defineQuery<{ email: string; born: string }, { id: number; born: string }, "one", "postgres">({
    dialect: "postgres",
    sql: "insert into accounts (email, born) values ($1, $2) returning id, born",
    params: ["email", "born"],
    cardinality: "one",
    inputs: { email: { type: pg("text"), kind: "text", nullable: false }, born: { type: pg("date"), kind: "date", nullable: false } },
    columns: [["id", "int"], ["born", "date"]],
    source: "add.sql",
  });
  const count = defineQuery<{}, { n: bigint }, "one", "postgres">({ dialect: "postgres", sql: "select count(*) as n from accounts", params: [], cardinality: "one", columns: [["n", "int8"]], readOnly: true, source: "count.sql" });
  const [a, b, n] = await batch(sql, [add.bindParams({ email: "a@x", born: "1990-01-02" }), add.bindParams({ email: "b@x", born: "2000-03-04" }), count.bindParams()]);
  assert.deepEqual([a, b, n], [{ id: 1, born: "1990-01-02" }, { id: 2, born: "2000-03-04" }, { n: 2n }]);
  assert.deepEqual(requests.map((r) => (r as { queries?: unknown[] }).queries?.length), [3]);
  // A statement that fails rolls back the ones before it, and rejects with Neon's error.
  await assert.rejects(batch(sql, [add.bindParams({ email: "c@x", born: "2001-01-01" }), add.bindParams({ email: "a@x", born: "2001-01-01" })]), (e: Error & { code?: string }) => e.name === "NeonDbError" && e.code === "23505");
  assert.deepEqual(await count.run(sql), { n: 2n });
  // A Drizzle database over the function.
  const db = driver("drizzle-orm/neon-http").drizzle({ client: sql });
  assert.deepEqual(await batch(db, [count.bindParams()]), [{ n: 2n }]);
  // A value is refused before anything is sent.
  const before = requests.length;
  await assert.rejects(batch(sql, [count.bindParams(), add.bindParams({ email: "d@x" } as never)]), /^TypeError: add\.sql: /);
  // So is one beside a money parameter, whose check of the session's lc_monetary would ask the database first.
  const pay = defineQuery<{ m: string }, { m: string }, "one", "postgres">({ dialect: "postgres", sql: "select $1::money::text as m", params: ["m"], cardinality: "one", inputs: { m: { type: pg("money"), kind: "money", nullable: false } }, columns: [["m", "text"]], source: "pay.sql" });
  await assert.rejects(batch(sql, [pay.bindParams({ m: "1.00" }), add.bindParams({ email: "d@x" } as never)]), /^TypeError: add\.sql: /);
  assert.equal(requests.length, before);
  // Reylo reads Neon's results after the transaction committed: a value it can't read rejects saying so, and the write is kept.
  await sql.query(`alter database ${new URL(url).pathname.slice(1)} set datestyle = 'SQL, DMY'`);
  await assert.rejects(batch(sql, [add.bindParams({ email: "e@x", born: "1999-09-09" })]), /^TypeError: The batch committed, and a result could not be read: add\.sql: The database wrote a date or a time as "09\/09\/1999"/);
  assert.deepEqual(await count.run(sql), { n: 3n });
});

test("batch() refuses a client whose driver runs no batch of its own, naming the ones that do", { skip: pgLive || sqliteSkip }, async (t) => {
  const { url, drop } = await postgresDatabase("reylo_batch_refused");
  t.after(drop);
  const pool = new (driver("pg").Pool)({ connectionString: url });
  t.after(() => pool.end());
  const one = defineQuery<{}, { n: number }, "one", "postgres">({ dialect: "postgres", sql: "select 1 as n", params: [], cardinality: "one", columns: [["n", "int"]] });
  await assert.rejects(batch(pool as never, [one.bindParams()]), /^TypeError: batch\(\) takes Neon's neon\(\) function; a Drizzle database over one of them, whose batch runs the statements as one\. On any other client, run each query with \.run\(\) inside the driver's own transaction\.$/);
  const local = new (driver("better-sqlite3"))(":memory:");
  t.after(() => local.close());
  await assert.rejects(batch(local as never, [countUsers.bindParams()]), /^TypeError: count_users\.sql: batch\(\) takes Turso's compat Database; @libsql\/client's Client and Transaction; Turso's @tursodatabase\/database; Cloudflare D1's database and sessions; a Drizzle database over one of them/);
});
