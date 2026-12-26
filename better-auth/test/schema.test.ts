// What `npx auth generate` adds to schema.sql.
import { mkdtemp, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { sso } from "@better-auth/sso";
import { PGlite } from "@electric-sql/pglite";
import { organization, username } from "better-auth/plugins";
import { reylo as onNode } from "reylo/adapters/node-sqlite";
import { reylo as onPglite } from "reylo/adapters/pglite";
import { expect, test } from "vitest";
import { targetOf } from "../src/dialect.ts";
import { added, lacking, schemaFile } from "../src/schema.ts";

const SQL = ["create table a (id int)", "create index on a (id)"], HEAD = "-- Better Auth, from `npx auth generate`";
const POSTGRES = { database: "postgres" } as const, SQLSERVER = { database: "sqlserver" } as const;

test("the app's own SQL stays as it was", () => {
  expect(added("", SQL, POSTGRES, true)).toBe(`${HEAD}\n${SQL[0]};\n\n${SQL[1]};\n`);
  expect(added("-- mine\ncreate table b (id int);\n", SQL, POSTGRES, true)).toBe(`${HEAD}\n${SQL[0]};\n\n${SQL[1]};\n\n-- mine\ncreate table b (id int);\n`);
  expect(added("create table b (id int);\n-- last\n", SQL, POSTGRES, false)).toBe(`create table b (id int);\n-- last\n\n${HEAD}\n${SQL[0]};\n\n${SQL[1]};\n`);
});

test("a last statement with no semicolon is ended before the next begins", () => {
  expect(added("create table b (id int)\n", SQL, POSTGRES, false)).toMatch(/^create table b \(id int\)\n;\n\n-- Better Auth/);
  expect(added("create table b (id int) -- mine\n", SQL, POSTGRES, false)).toMatch(/^create table b \(id int\) -- mine\n;\n\n-- Better Auth/);
  expect(added("create table b (id int); -- mine\n", SQL, POSTGRES, false)).toMatch(/ -- mine\n\n-- Better Auth/);
});

test("on SQL Server each part is a batch of its own", () => {
  const trigger = "create trigger t on orders after insert as select 1\n";
  expect(added(trigger, SQL, SQLSERVER, false)).toMatch(/^create trigger t on orders after insert as select 1\n;\nGO\n\n-- Better Auth/);
  expect(added(`create schema app;\nGO\n`, SQL, SQLSERVER, true)).toMatch(/\(id\);\nGO\n\ncreate schema app;\nGO\n$/);
});

test("a file's line endings and byte order mark stay", () => {
  const out = added("\uFEFFcreate table b (id int);\r\n", SQL, POSTGRES, true);
  expect(out.startsWith(`\uFEFF${HEAD}\r\n`)).toBe(true);
  expect(out.lastIndexOf("\uFEFF")).toBe(0);
  expect(out.replaceAll("\r\n", "")).not.toContain("\n");
});

test("the tables an app has already are left alone, and a plugin adds what they lack", async () => {
  const file = join(await mkdtemp(join(tmpdir(), "ba-schema-")), "schema.sql");
  const lite = new PGlite(), db = onPglite(lite), target = targetOf(db);
  // Made by hand, in the app's own order, with a column of its own.
  const own = `create table "user" (plan text not null, id text primary key, name text not null, email text not null unique, "emailVerified" boolean not null, image text, "createdAt" timestamptz not null, "updatedAt" timestamptz not null);\n`;
  await writeFile(file, own);
  await lite.exec(own);
  const { code, path, overwrite } = await schemaFile(file, { plugins: [username()] }, target, db);
  expect({ path, overwrite }).toEqual({ path: file, overwrite: true });
  expect(code.startsWith(own)).toBe(true);
  expect(code.match(/^alter table .*$/gm)).toEqual(['alter table "user" add column "username" text;', 'alter table "user" add column "displayUsername" text;']);
  expect(code).toMatch(/create unique index "\w+" on "user" \("username"\);/);
  await lite.exec(code.slice(own.length));
  expect((await lacking({ plugins: [username()] }, target, db)).statements).toEqual([]);
});

test.each([["postgres", () => onPglite(new PGlite())], ["sqlite", () => onNode(new DatabaseSync(":memory:"))]] as const)("every foreign key has one index: %s", async (_, open) => {
  const db = open(), { statements } = await lacking({ plugins: [organization({ teams: { enabled: true } }), sso()] }, targetOf(db), db);
  const keys = statements.flatMap((s) => [...s.matchAll(/^ {2}"(\w+)" .* references /gm)].map(([, column]) => `"${/^create table "(\w+)"/.exec(s)![1]}" ("${column}")`));
  expect(keys).toEqual(expect.arrayContaining(['"ssoProvider" ("userId")', '"invitation" ("inviterId")']));
  for (const key of keys) expect(statements.filter((s) => s.startsWith("create index") && s.endsWith(` on ${key}`))).toHaveLength(1);
});
