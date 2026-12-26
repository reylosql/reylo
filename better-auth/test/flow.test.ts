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
import { createPool } from "mysql2/promise";
import pg from "pg";
import postgres from "postgres";
import { defineQuery } from "reylo";
import { reylo as onClickhouse } from "reylo/adapters/clickhouse";
import { reylo as onD1 } from "reylo/adapters/d1";
import { reylo as onDurableObject } from "reylo/adapters/durable-objects";
import { reylo as onLibsql } from "reylo/adapters/libsql";
import { reylo as onMysql2 } from "reylo/adapters/mysql2";
import { reylo as onNode } from "reylo/adapters/node-sqlite";
import { reylo as onPg } from "reylo/adapters/pg";
import { reylo as onPglite } from "reylo/adapters/pglite";
import { reylo as onPostgres } from "reylo/adapters/postgres";
import { afterEach, describe, expect, test } from "vitest";
import { targetOf, type Handle } from "../src/dialect.ts";
import { reyloAdapter } from "../src/index.ts";
import { tables } from "../src/schema.ts";
import { mysqlDatabase, pgDatabase } from "./shared.ts";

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
    await exec(await tables(options, targetOf(db)));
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
    await exec(await tables(options, targetOf(db)));
    const fails = { account: { create: { before: async () => { throw new Error("no account"); } } } };
    const auth = betterAuth({ ...options, database: reyloAdapter(db), databaseHooks: fails });
    await expect(auth.api.signUpEmail(person("a@example.com"))).rejects.toThrow();
    expect(await users(db)).toBe(targetOf(db).transacts ? 0 : 1);
  });

  test("counts requests in the database, and gives an integer as a number", { timeout: 60_000 }, async () => {
    const { db, exec } = await CLIENTS[name]!();
    const counting = { ...options, rateLimit: { enabled: true, storage: "database", window: 60, max: 3 }, user: { additionalFields: { visits: { type: "number", bigint: true, required: false, input: false, defaultValue: 2 ** 40 } } } } satisfies BetterAuthOptions;
    await exec(await tables(counting, targetOf(db)));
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
    await exec(`${await tables(options, targetOf(db))}; create table seen (email text)`);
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

// Better Auth on the pool itself, as an app has it before it moves to the adapter.
describe.each(["local", "Z", "+09:00", "-03:30"])("a mysql2 pool whose timezone is %s", (timezone) => {
  const TZ = process.env.TZ;
  afterEach(() => void (TZ === undefined ? delete process.env.TZ : (process.env.TZ = TZ)));
  test("reads the dates Better Auth wrote on the pool, and writes the ones it reads there", { timeout: 60_000 }, async () => {
    process.env.TZ = "America/New_York";
    const pool = createPool({ uri: await mysqlDatabase("ba_zone"), timezone, multipleStatements: true });
    closing.push(() => pool.end());
    const db = onMysql2(pool);
    await pool.query(await tables(options, targetOf(db)));
    const [before, after] = [betterAuth({ ...options, database: pool }), betterAuth({ ...options, database: reyloAdapter(db) })];
    for (const [writes, reads] of [[before, after], [after, before]] as const) {
      const { user } = await writes.api.signUpEmail(person(writes === before ? "a@example.com" : "b@example.com"));
      const found: any = await (await reads.$context).internalAdapter.findUserById(user.id);
      expect(found.createdAt).toEqual(user.createdAt);
      expect(Math.abs(+found.createdAt - Date.now())).toBeLessThan(60_000);
    }
  });
});

test("refuses what it can't run on", () => {
  expect(() => reyloAdapter(new pg.Pool() as never)).toThrow("reyloAdapter() takes what reylo() returns");
  expect(() => reyloAdapter(onClickhouse({ query() {}, command() {}, insert() {}, exec() {} } as never) as never)).toThrow("Better Auth does not run on clickhouse");
  expect(targetOf(onD1({ prepare() {}, batch() {}, exec() {} } as never)).transacts).toBe(false);
});
