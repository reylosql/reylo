// Sign-ups side by side, each of which opens a transaction, on a pool, on the one connection of a
// database that answers at once, and beside the app's own queries.
import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { createClient } from "@libsql/client";
import { betterAuth } from "better-auth";
import { organization } from "better-auth/plugins";
import pg from "pg";
import postgres from "postgres";
import { reylo as onLibsql } from "reylo/adapters/libsql";
import { reylo as onNode } from "reylo/adapters/node-sqlite";
import { reylo as onPg } from "reylo/adapters/pg";
import { reylo as onPostgres } from "reylo/adapters/postgres";
import { defineQuery } from "reylo";
import { expect, test } from "vitest";
import { dialectOf, type Handle } from "../src/dialect.ts";
import { reyloAdapter } from "../src/index.ts";
import { section, tables } from "../src/schema.ts";
import { pgDatabase } from "./shared.ts";

const options = { emailAndPassword: { enabled: true }, secret: "0123456789abcdefghijklmnopqrstuvwxyzABCD", baseURL: "http://localhost", rateLimit: { enabled: false } };

async function signUps(db: Handle, exec: (sql: string) => unknown) {
  await exec(await tables(options, dialectOf(db)));
  const auth = betterAuth({ ...options, database: reyloAdapter(db) });
  const count = defineQuery({ dialect: dialectOf(db), sql: 'select count(*) as n from "user"', params: [], cardinality: "one" } as any);
  const people = Array.from({ length: 25 }, (_, i) => `p${i}@example.com`);
  const [signed] = await Promise.all([Promise.all(people.map((email) => auth.api.signUpEmail({ body: { name: email, email, password: "password1234" } }))), ...people.map(() => db.run(count))]);
  expect(new Set(signed.map((s) => s.user.id)).size).toBe(25);
  expect(signed[0]!.user.createdAt).toBeInstanceOf(Date);
  expect(Number(((await db.run(count)) as { n: unknown }).n)).toBe(25);
  // A second sign-up under one address fails, and leaves nothing behind.
  await expect(auth.api.signUpEmail({ body: { name: "again", email: people[0]!, password: "password1234" } })).rejects.toThrow();
  expect(Number(((await db.run(count)) as { n: unknown }).n)).toBe(25);
}

test("pg", async () => {
  const pool = new pg.Pool({ connectionString: await pgDatabase("ba_flow_pg"), max: 4 });
  await signUps(onPg(pool), (sql) => pool.query(sql));
  await pool.end();
});
test("postgres.js", async () => {
  const sql = postgres(await pgDatabase("ba_flow_pjs"), { max: 4 });
  await signUps(onPostgres(sql), (text) => sql.unsafe(text));
  await sql.end();
});
test("node:sqlite", async () => {
  const file = new DatabaseSync(":memory:");
  await signUps(onNode(file), (sql) => file.exec(sql));
});
test("libsql", async () => {
  const client = createClient({ url: `file:${join(mkdtempSync(join(tmpdir(), "ba-flow-")), "a.db")}` });
  await signUps(onLibsql(client), (sql) => client.executeMultiple(sql));
});

test("the section goes first, and is written again in place", () => {
  const app = "create table a (id text references \"user\");\n";
  const first = section(app, "one;");
  expect(first).toMatch(/^-- better-auth: .*\none;\n-- better-auth: end\n\ncreate table a/);
  expect(section(`create extension citext;\n\n${first}`, "two;")).toBe(`create extension citext;\n\n${first.replace("one;", "two;")}`);
  expect(section(first, "one;")).toBe(first);
});

test("every foreign key has an index", async () => {
  const sql = await tables({ ...options, plugins: [organization({ teams: { enabled: true } })] }, "postgres");
  const keys = [...sql.matchAll(/create table "(\w+)" \(\n([^;]*)\);/g)].flatMap(([, table, body]) => [...body!.matchAll(/^ {2}"(\w+)" .* references /gm)].map(([, column]) => `"${table}" ("${column}")`));
  expect(keys.length).toBeGreaterThan(6);
  for (const key of keys) expect(sql.split(`create index`).filter((s) => s.includes(` on ${key};`))).toHaveLength(1);
});
