// Better Auth itself on the adapter: sign-ups side by side, a hook that queries the app's own
// tables, and the dates an app wrote before it moved to the adapter.
import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { PGlite } from "@electric-sql/pglite";
import { createClient } from "@libsql/client";
import { betterAuth, type BetterAuthOptions } from "better-auth";
import { drizzle } from "drizzle-orm/node-postgres";
import knex from "knex";
import { createPool as createMariadbPool } from "mariadb";
import { createPool } from "mysql2/promise";
import { createPool as createOlderPool } from "mysql2-3.15/promise";
import pg from "pg";
import postgres from "postgres";
import { defineQuery } from "reylo";
import { reylo as onClickhouse } from "reylo/adapters/clickhouse";
import { reylo as onD1 } from "reylo/adapters/d1";
import { reylo as onDurableObject } from "reylo/adapters/durable-objects";
import { reylo as onKnex } from "reylo/adapters/knex";
import { reylo as onLibsql } from "reylo/adapters/libsql";
import { reylo as onMariadb } from "reylo/adapters/mariadb";
import { reylo as onMariadbHyperdrive } from "reylo/adapters/mariadb-hyperdrive";
import { reylo as onMysql2 } from "reylo/adapters/mysql2";
import { reylo as onHyperdrive } from "reylo/adapters/mysql2-hyperdrive";
import { reylo as onNode } from "reylo/adapters/node-sqlite";
import { reylo as onPg } from "reylo/adapters/pg";
import { reylo as onPglite } from "reylo/adapters/pglite";
import { reylo as onPostgres } from "reylo/adapters/postgres";
import { afterEach, describe, expect, test } from "vitest";
import { dialectOn, targetOf, type Handle } from "../src/dialect.ts";
import { driverZone } from "../src/fields.ts";
import { reyloAdapter } from "../src/index.ts";
import { mysqlDatabase, pgDatabase, schemaOf } from "./shared.ts";

const options = { emailAndPassword: { enabled: true }, secret: "0123456789abcdefghijklmnopqrstuvwxyzABCD", baseURL: "http://localhost", rateLimit: { enabled: false }, logger: { disabled: true } } satisfies BetterAuthOptions;
const person = (email: string) => ({ body: { name: email, email, password: "password1234" } });
const define = (db: Handle, sql: string, params: string[] = [], cardinality = "one"): any => defineQuery({ dialect: targetOf(db).database, sql, params, cardinality } as any);
const users = async (db: Handle) => Number((await db.run(define(db, `select count(*) as n from ${targetOf(db).database === "mysql" ? "`user`" : '"user"'}`))).n);

const closing: (() => unknown)[] = [];
afterEach(async () => {
  for (const close of closing.splice(0)) await close();
});

/** Each driver on an empty database, and what runs a script on it. */
const CLIENTS: Record<string, () => Promise<{ db: Handle; exec: (sql: string) => unknown }>> = {
  async pg() {
    const pool = new pg.Pool({ connectionString: await pgDatabase("ba_flow_pg"), max: 4 });
    closing.push(() => pool.end());
    return { db: onPg(pool), exec: (sql) => pool.query(sql) };
  },
  async "one pg connection"() {
    const client = new pg.Client(await pgDatabase("ba_flow_client"));
    await client.connect();
    closing.push(() => client.end());
    return { db: onPg(client), exec: (sql) => client.query(sql) };
  },
  async "drizzle over pg"() {
    const pool = new pg.Pool({ connectionString: await pgDatabase("ba_flow_drizzle"), max: 4 });
    closing.push(() => pool.end());
    return { db: onPg(drizzle({ client: pool })), exec: (sql) => pool.query(sql) };
  },
  async "postgres.js"() {
    const sql = postgres(await pgDatabase("ba_flow_pjs"), { max: 4 });
    closing.push(() => sql.end());
    return { db: onPostgres(sql), exec: (text) => sql.unsafe(text) };
  },
  async pglite() {
    const lite = new PGlite();
    return { db: onPglite(lite), exec: (sql) => lite.exec(sql) };
  },
  async mysql2() {
    const pool = createPool({ uri: await mysqlDatabase("ba_flow_mysql2"), connectionLimit: 4, multipleStatements: true });
    closing.push(() => pool.end());
    return { db: onMysql2(pool), exec: (sql) => pool.query(sql) };
  },
  // It binds every number as a DOUBLE, and counts the rows an update changed.
  async "mysql2 3.15, without FOUND_ROWS"() {
    const pool = createOlderPool({ uri: await mysqlDatabase("ba_flow_older"), connectionLimit: 4, multipleStatements: true, flags: ["-FOUND_ROWS"] });
    closing.push(() => pool.end());
    return { db: onMysql2(pool), exec: (sql) => pool.query(sql) };
  },
  // Both write the values into the statement.
  async "mysql2 through Hyperdrive"() {
    const pool = createPool({ uri: await mysqlDatabase("ba_flow_hyperdrive"), connectionLimit: 4, multipleStatements: true });
    closing.push(() => pool.end());
    return { db: onHyperdrive(pool), exec: (sql) => pool.query(sql) };
  },
  async "mariadb through Hyperdrive"() {
    const pool = createMariadbPool(`${(await mysqlDatabase("ba_flow_hyperdrive2")).replace("mysql:", "mariadb:")}?allowPublicKeyRetrieval=true&multipleStatements=true&connectionLimit=4`);
    closing.push(() => pool.end());
    return { db: onMariadbHyperdrive(pool), exec: (sql) => pool.query(sql) };
  },
  async "node:sqlite"() {
    const file = new DatabaseSync(":memory:");
    return { db: onNode(file), exec: (sql) => file.exec(sql) };
  },
  async libsql() {
    const client = createClient({ url: `file:${join(mkdtempSync(join(tmpdir(), "ba-flow-")), "a.db")}` });
    return { db: onLibsql(client), exec: (sql) => client.executeMultiple(sql) };
  },
  // Neither keeps a transaction open between statements.
  async "a Durable Object"() {
    const file = new DatabaseSync(":memory:");
    const storage = {
      sql: {
        exec(sql: string, ...values: any[]) {
          if (/^\s*(?:begin|commit|rollback|savepoint)/i.test(sql)) throw new Error("not authorized");
          const rows = file.prepare(sql).all(...values);
          return { toArray: () => rows, columnNames: Object.keys(rows[0] ?? {}), raw: () => rows.map((r) => Object.values(r)) };
        },
      },
      transactionSync: <T>(f: () => T) => f(),
    };
    return { db: onDurableObject(storage), exec: (sql) => file.exec(sql) };
  },
};

describe.each(Object.keys(CLIENTS))("%s", (name) => {
  test("signs people up side by side, beside the app's own queries", { timeout: 60_000 }, async () => {
    const { db, exec } = await CLIENTS[name]!();
    await exec(await schemaOf(options, db));
    const auth = betterAuth({ ...options, database: reyloAdapter(db) });
    const emails = Array.from({ length: 20 }, (_, i) => `p${i}@example.com`);
    const signUp = (email: string) => auth.api.signUpEmail(person(email));
    const signed: Awaited<ReturnType<typeof signUp>>[] = [];
    // Two transactions at once on a local file are refused by libSQL's own client: "database is locked".
    if (name === "libsql") for (const email of emails) signed.push(await signUp(email));
    else signed.push(...(await Promise.all([Promise.all(emails.map(signUp)), ...emails.map(() => users(db))]))[0]);
    expect(new Set(signed.map((s) => s.user.id)).size).toBe(20);
    expect(Math.abs(+signed[0]!.user.createdAt - Date.now())).toBeLessThan(60_000);
    expect(await users(db)).toBe(20);
    await expect(auth.api.signUpEmail(person(emails[0]!))).rejects.toThrow();
    const session = await auth.api.getSession({ headers: new Headers({ authorization: "" }) });
    expect(session).toBeNull();
    expect(await users(db)).toBe(20);
  });

  test("keeps nothing of a sign-up that failed part-way", { timeout: 60_000 }, async () => {
    const { db, exec } = await CLIENTS[name]!();
    await exec(await schemaOf(options, db));
    const fails = { account: { create: { before: async () => { throw new Error("no account"); } } } };
    const auth = betterAuth({ ...options, database: reyloAdapter(db), databaseHooks: fails });
    await expect(auth.api.signUpEmail(person("a@example.com"))).rejects.toThrow();
    expect(await users(db)).toBe(targetOf(db).transacts ? 0 : 1);
  });

  test("finds the row an update leaves as it was, and none where nothing matches", { timeout: 60_000 }, async () => {
    const { db, exec } = await CLIENTS[name]!();
    await exec(await schemaOf(options, db));
    const { adapter } = await betterAuth({ ...options, database: reyloAdapter(db) }).$context;
    const { id } = await adapter.create<{ id: string }>({ model: "user", data: { name: "a", email: "a@example.com", emailVerified: false, createdAt: new Date(), updatedAt: new Date() } });
    const where = [{ field: "id", value: id }], update = { name: "a" };
    expect(await adapter.update({ model: "user", where, update })).toMatchObject({ id });
    expect(await adapter.updateMany({ model: "user", where, update })).toBe(1);
    expect(await adapter.updateMany({ model: "user", where: [{ field: "id", value: "none" }], update })).toBe(0);
    expect(await adapter.deleteMany({ model: "user", where })).toBe(1);
  });

  test("keeps the statements of one transaction apart when they run side by side", { timeout: 60_000 }, async ({ skip }) => {
    const { db, exec } = await CLIENTS[name]!();
    if (!targetOf(db).transacts) skip();
    const serial = { ...options, advanced: { database: { generateId: "serial" } } } satisfies BetterAuthOptions;
    await exec(await schemaOf(serial, db));
    const { adapter } = await betterAuth({ ...serial, database: reyloAdapter(db) }).$context;
    const emails = ["a", "b", "c", "d"].map((n) => `${n}@example.com`), now = new Date();
    await adapter.transaction(async (trx) => {
      const made = await Promise.all(emails.flatMap((email) => [
        trx.create<{ id: string; email: string }>({ model: "user", data: { name: "a", email, emailVerified: false, createdAt: now, updatedAt: now } }),
        trx.findOne({ model: "user", where: [{ field: "email", value: "none" }] }),
      ]));
      const users = made.filter((user) => user !== null) as { id: string; email: string }[];
      expect(users.map((user) => user.email)).toEqual(emails);
      expect(new Set(users.map((user) => user.id)).size).toBe(4);
      const claim = () => trx.updateMany({ model: "user", where: [{ field: "id", value: users[0]!.id }, { field: "name", value: "a" }], update: { name: "claimed" } });
      expect(await Promise.all([claim(), claim()])).toEqual([1, 0]);
    });
  });

  test("refuses an update of a row another request deleted since the transaction read it", { timeout: 60_000 }, async ({ skip }) => {
    if (!/^(?:pg$|postgres\.js|drizzle|mysql2|mariadb)/.test(name)) skip();
    const { db, exec } = await CLIENTS[name]!();
    await exec(await schemaOf(options, db));
    const { adapter } = await betterAuth({ ...options, database: reyloAdapter(db) }).$context;
    const { id } = await adapter.create<{ id: string }>({ model: "user", data: { name: "a", email: "a@example.com", emailVerified: false, createdAt: new Date(), updatedAt: new Date() } });
    const where = [{ field: "id", value: id }];
    await adapter.transaction(async (trx) => {
      expect(await trx.findOne({ model: "user", where })).toMatchObject({ id });
      await adapter.delete({ model: "user", where });
      expect(await trx.update({ model: "user", where, update: { name: "b" } })).toBeNull();
      expect(await trx.updateMany({ model: "user", where, update: { name: "b" } })).toBe(0);
    });
  });

  test("counts requests in the database, and gives an integer as a number", { timeout: 60_000 }, async () => {
    const { db, exec } = await CLIENTS[name]!();
    const counting = { ...options, rateLimit: { enabled: true, storage: "database", window: 60, max: 3 }, user: { additionalFields: { visits: { type: "number", bigint: true, required: false, input: false, defaultValue: 2 ** 40 } } } } satisfies BetterAuthOptions;
    await exec(await schemaOf(counting, db));
    const auth = betterAuth({ ...counting, database: reyloAdapter(db) });
    const { user } = await auth.api.signUpEmail(person("a@example.com"));
    expect(user.visits).toBe(2 ** 40);
    const found: any = await (await auth.$context).internalAdapter.findUserById(user.id);
    expect(found.visits).toBe(2 ** 40);
    const statuses = [];
    for (let i = 0; i < 5; i++) statuses.push((await auth.handler(new Request("http://localhost/api/auth/get-session", { headers: { "x-forwarded-for": "203.0.113.7" } }))).status);
    expect(statuses).toEqual([200, 200, 200, 429, 429]);
  });
});

describe("a hook that queries the app's own tables", () => {
  const hooked = async (name: string, when: "before" | "after") => {
    const { db, exec } = await CLIENTS[name]!();
    await exec(`${await schemaOf(options, db)}; create table seen (email text)`);
    const seen = define(db, "insert into seen (email) values ($1)", ["email"], "none");
    const databaseHooks = { user: { create: { [when]: async (user: { email: string }) => void (await db.run(seen, { email: user.email })) } } };
    const auth = betterAuth({ ...options, database: reyloAdapter(db), databaseHooks });
    return { signed: auth.api.signUpEmail(person("a@example.com")), db };
  };
  test.each(["pg", "one pg connection", "pglite"])("runs after the sign-up commits: %s", async (name) => {
    const { signed, db } = await hooked(name, "after");
    await signed;
    expect(await db.run(define(db, "select email from seen"))).toEqual({ email: "a@example.com" });
  });
  test("runs beside the transaction on a pool", async () => {
    await (await hooked("pg", "before")).signed;
  });
  test.each(["one pg connection", "pglite"])("is refused inside the transaction, never left waiting: %s", async (name) => {
    await expect((await hooked(name, "before")).signed).rejects.toThrow();
  });
});

describe("dates Better Auth wrote on the app's own client, before the app moved to the adapter", () => {
  const TZ = process.env.TZ;
  afterEach(() => void (TZ === undefined ? delete process.env.TZ : (process.env.TZ = TZ)));

  // The driver writes a Date in the zone of its own settings, the process's by default.
  test.each([undefined, "local", "Z", "+09:00", "-03:30"])("a mysql2 pool whose timezone is %s", { timeout: 60_000 }, async (timezone) => {
    process.env.TZ = "America/New_York";
    const uri = await mysqlDatabase("ba_zone");
    const pool = createPool({ uri, multipleStatements: true, ...(timezone && { timezone }) });
    closing.push(() => pool.end());
    await pool.query(await schemaOf(options, onMysql2(pool)));
    const connection = { host: new URL(uri).hostname, port: +new URL(uri).port, user: "root", database: "ba_zone", ...(timezone && { timezone }) };
    const query = knex({ client: "mysql2", connection });
    closing.push(() => query.destroy());
    const own = betterAuth({ ...options, database: pool });
    const { user: before } = await own.api.signUpEmail(person("a@example.com"));
    const handles: Handle[] = [onMysql2(pool), onKnex(query)];
    for (const [i, db] of handles.entries()) {
      const moved = betterAuth({ ...options, database: reyloAdapter(db) });
      const read = async (auth: typeof own, id: string) => ((await (await auth.$context).internalAdapter.findUserById(id)) as any).createdAt;
      expect(await read(moved as never, before.id)).toEqual(before.createdAt);
      const { user: after } = await moved.api.signUpEmail(person(`b${i}@example.com`));
      expect(await read(own, after.id)).toEqual(after.createdAt);
      expect(Math.abs(+after.createdAt - Date.now())).toBeLessThan(60_000);
    }
  });

  test("a Postgres column with no time zone is refused before anything is written, unless the process is in UTC", { timeout: 60_000 }, async () => {
    const pool = new pg.Pool({ connectionString: await pgDatabase("ba_timestamp") });
    closing.push(() => pool.end());
    const dated = { ...options, user: { additionalFields: { birthday: { type: "date", required: false } } } } satisfies BetterAuthOptions;
    const sql = await schemaOf(dated, onPg(pool));
    const at = new Date("2026-03-08T07:30:00.123Z"), birthday = new Date("2000-05-01");
    const create = async (email: string) => (await betterAuth({ ...dated, database: reyloAdapter(onPg(pool)) }).$context).adapter.create<{ createdAt: Date; birthday: Date }>({ model: "user", data: { name: "a", email, emailVerified: false, createdAt: at, updatedAt: at, birthday } });
    await pool.query(sql.replaceAll("timestamptz", "timestamp"));
    process.env.TZ = "Asia/Tokyo";
    await expect(create("a@example.com")).rejects.toThrow('what time "user"."createdAt" holds, nor 12 more');
    expect(await users(onPg(pool))).toBe(0);
    process.env.TZ = "UTC";
    expect((await create("b@example.com")).createdAt).toEqual(at);
    process.env.TZ = "Asia/Tokyo";
    // A day is one wherever the process is.
    await pool.query(`drop schema public cascade; create schema public; ${sql.replace('"birthday" timestamptz', '"birthday" date')}`);
    expect(await create("c@example.com")).toMatchObject({ createdAt: at, birthday });
  });

  test("a client whose zone changes its offset by itself is refused", async () => {
    process.env.TZ = "UTC";
    const summer = (values: Date[]) => [Object.fromEntries(values.map((d, i) => [`d${i}`, new Date(+d + (i > 2 && i < 10 ? 2 : 1) * 3_600_000).toISOString().slice(0, 19)]))];
    await expect(driverZone(async (_, values) => summer(values as Date[]))).rejects.toThrow("whose offset changes");
    process.env.TZ = "Africa/Casablanca";
    expect(await driverZone(async (_, values) => [Object.fromEntries((values as Date[]).map((d, i) => [`d${i}`, new Date(+d + 3_600_000).toISOString().slice(0, 19)]))])).toBe("+01:00");
  });
});

test("a list is stored as one, on a driver that writes documents itself", { timeout: 60_000 }, async () => {
  const listed = { ...options, user: { additionalFields: { tags: { type: "string[]", required: false }, sizes: { type: "number[]", required: false } } } } satisfies BetterAuthOptions;
  for (const name of ["postgres.js", "pg", "pglite"]) {
    const { db, exec } = await CLIENTS[name]!();
    await exec(await schemaOf(listed, db));
    const { adapter } = await betterAuth({ ...listed, database: reyloAdapter(db) }).$context;
    const user = await adapter.create({ model: "user", data: { name: "a", email: "a@example.com", emailVerified: false, tags: ["x", "y"], sizes: [1, 2], createdAt: new Date(), updatedAt: new Date() } });
    expect(user).toMatchObject({ tags: ["x", "y"], sizes: [1, 2] });
    expect(await db.run(define(db, `select tags->>1 as tag, jsonb_typeof(sizes) as sizes from "user"`))).toEqual({ tag: "y", sizes: "array" });
  }
});

test("a transaction SQLite undoes by itself stays undone, and its error is the one thrown", async () => {
  const { db, exec } = await CLIENTS["node:sqlite"]!();
  await exec(`${await schemaOf(options, db)}; create trigger full before insert on "session" begin select raise(rollback, 'disk is full'); end`);
  const { adapter } = await betterAuth({ ...options, database: reyloAdapter(db) }).$context;
  const now = new Date();
  const user = (trx: Pick<typeof adapter, "create">, email: string) => trx.create<{ id: string }>({ model: "user", data: { name: "a", email, emailVerified: false, createdAt: now, updatedAt: now } });
  const session = (trx: Pick<typeof adapter, "create">, userId: string) => trx.create({ model: "session", data: { userId, token: "t", expiresAt: now, createdAt: now, updatedAt: now } });
  await expect(adapter.transaction(async (trx) => session(trx, (await user(trx, "a@example.com")).id))).rejects.toThrow("disk is full");
  await expect(adapter.transaction(async (trx) => {
    await session(trx, (await user(trx, "b@example.com")).id).catch(() => {});
    await user(trx, "c@example.com");
  })).rejects.toThrow("SQLite rolled this transaction back");
  await expect(adapter.transaction(async (trx) => void (await session(trx, (await user(trx, "d@example.com")).id).catch(() => {})))).rejects.toThrow("SQLite rolled this transaction back");
  expect(await users(db)).toBe(0);
  await adapter.transaction((trx) => user(trx, "e@example.com"));
  expect(await users(db)).toBe(1);
});

test("a commit SQLite fails and undoes keeps its error", async () => {
  const file = new DatabaseSync(":memory:"), exec = file.exec.bind(file);
  file.exec(await schemaOf(options, onNode(file)));
  const { adapter } = await betterAuth({ ...options, database: reyloAdapter(onNode(file)) }).$context;
  file.exec = (sql) => (sql === "commit" ? (exec("rollback"), (() => { throw new Error("disk I/O error"); })()) : exec(sql));
  const user = { model: "user", data: { name: "a", email: "a@example.com", emailVerified: false, createdAt: new Date(), updatedAt: new Date() } };
  await expect(adapter.transaction((trx) => trx.create(user))).rejects.toThrow("disk I/O error");
  file.exec = exec;
  await adapter.transaction((trx) => trx.create(user));
  expect(await users(onNode(file))).toBe(1);
});

test("a statement waits its turn only on a connection that answers at once", async () => {
  const turns = async (db: Handle) => dialectOn(targetOf(db), db).createAdapter().supportsMultipleConnections;
  expect(await turns((await CLIENTS["node:sqlite"]!()).db)).toBe(false);
  expect(await turns((await CLIENTS.libsql!()).db)).toBe(true);
  expect(await turns(onD1({ prepare() {}, batch() {}, exec() {} } as never))).toBe(true);
});

test("refuses what it can't run on", () => {
  expect(() => reyloAdapter(new pg.Pool() as never)).toThrow("reyloAdapter() takes what reylo() returns");
  expect(() => reyloAdapter({ run() {} })).toThrow("install the same version of both");
  expect(() => reyloAdapter(onClickhouse({ query() {}, command() {}, insert() {}, exec() {} } as never) as never)).toThrow("Better Auth does not run on clickhouse");
  expect(targetOf(onD1({ prepare() {}, batch() {}, exec() {} } as never)).transacts).toBe(false);
});
