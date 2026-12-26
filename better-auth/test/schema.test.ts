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

test("an unended statement is ended past others and past comments, and the app's blank lines stay", () => {
  expect(added("create table b (id int);\ncreate table c (id int)", SQL, POSTGRES, false)).toMatch(/^create table b \(id int\);\ncreate table c \(id int\)\n;\n\n-- Better Auth/);
  expect(added("create table b (id int) /* mine; */\n", SQL, POSTGRES, false)).toMatch(/ \/\* mine; \*\/\n;\n\n-- Better Auth/);
  const spaced = "\n\n  create table b (id int);\n\n\n";
  for (const first of [true, false]) expect(added(spaced, SQL, POSTGRES, first)).toContain(spaced);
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
  expect(await lacking({ plugins: [username()] }, target, db)).toEqual([]);
});

/** `schemaFile` on a file that holds `text` and a database that has run `ran`. */
async function generated(auth: object, text: string | Uint8Array | undefined, ran: string) {
  const file = join(await mkdtemp(join(tmpdir(), "ba-schema-")), "schema.sql"), lite = new PGlite(), db = onPglite(lite);
  if (text !== undefined) await writeFile(file, text);
  await lite.exec(ran);
  return (await schemaFile(file, auth, targetOf(db), db)).code;
}
/** What Better Auth's tables are on an empty database. */
const all = async (auth: object = {}) => `${(await lacking(auth, targetOf(onPglite(new PGlite())), onPglite(new PGlite()))).join(";\n\n")};\n`;
const PROJECTS = 'create table projects (id int primary key, "ownerId" text references "user" (id));\n';

test("a table the database has and the file doesn't make is added whole", async () => {
  const core = await all();
  // As after Better Auth's own `auth migrate`, or on another branch.
  const code = await generated({ plugins: [organization()] }, PROJECTS, core);
  expect(code.endsWith(`\n\n${PROJECTS}`)).toBe(true);
  expect(code.match(/^create table "\w+"/gm)).toHaveLength(7);
  expect(code).not.toMatch(/^alter/m);
  expect(code).toMatch(/create table "session" \([^;]*"activeOrganizationId" text/);
  await new PGlite().exec(code);
});

test("what adds to the file's tables follows the tables it refers to", async () => {
  const teams = { id: "crew", schema: { crew: { fields: { name: { type: "string" } } }, user: { fields: { crewId: { type: "string", required: false, references: { model: "crew", field: "id" } } } } } };
  const core = await all(), code = await generated({ plugins: [teams] }, core, core);
  expect(code.startsWith(core)).toBe(true);
  expect(code.indexOf('create table "crew"')).toBeLessThan(code.indexOf('alter table "user" add column "crewId"'));
  expect(code).toMatch(/create index "user_crewId_idx" on "user" \("crewId"\);\n$/);
  await new PGlite().exec(code);
});

test("reads which tables the file makes as Postgres does", async () => {
  const core = await all();
  // Commented out, in another schema, and under another name: none is Better Auth's.
  const others = `/* create table "user" (id text); */\n-- create table account (id text);\ncreate schema billing;\ncreate table billing.account (id int);\ncreate table "User" (id int);\n`;
  expect((await generated({}, others, others)).match(/^create table "\w+" \($/gm)).toEqual(['create table "user" (', 'create table "session" (', 'create table "account" (', 'create table "verification" (']);
  // Each of these is.
  for (const written of ["create table user", "create unlogged table User", "CREATE TABLE IF NOT EXISTS public.\"user\"", 'create table "public" . "user"']) {
    expect(await generated({}, core.replace('create table "user"', written), core)).toBe("");
  }
});

test("refuses a file it can't add to, saying what to do", async () => {
  const core = await all();
  await expect(generated({}, core, "")).rejects.toThrow("has user.id, which the database lacks");
  await expect(generated({}, undefined, "create table orders (id int)")).rejects.toThrow("reylo migrate init");
  expect(await generated({}, undefined, "")).toContain('create table "user"');
  await expect(generated({}, Uint8Array.of(0x2d, 0x2d, 0xe9, 0x0a), "")).rejects.toThrow("is not UTF-8");
});

test("refuses a table the file and the database disagree on", async () => {
  const core = await all(), named = { plugins: [username()] }, withNames = await all(named);
  // The database is on another branch: its column would be left out of the file without a word.
  await expect(generated(named, core, withNames)).rejects.toThrow("The database has user.username, which");
  await expect(generated({ plugins: [organization()] }, core, await all({ plugins: [organization()] }))).rejects.toThrow("The database has session.activeOrganizationId, which");
  // The file has a column moved into its table by hand, and no migration has run.
  await expect(generated(named, withNames, core)).rejects.toThrow("has user.username, which the database lacks");
  // Another table's column, a comment and a string are not the user's.
  const misleading = `${core}create table handles (username text); -- username\ncomment on table "user" is 'username';\n`;
  await expect(generated(named, misleading, withNames)).rejects.toThrow("The database has user.username, which");
  expect((await generated(named, misleading, `${core}create table handles (username text);`)).match(/^alter table .*$/gm)).toEqual(['alter table "user" add column "username" text;', 'alter table "user" add column "displayUsername" text;']);
});

test("tells a column from the words around it", async () => {
  const core = await all(), texts = { user: { additionalFields: { text: { type: "string", required: false }, key: { type: "string", required: false } } } };
  expect((await generated(texts, core, core)).match(/^alter table .*$/gm)).toEqual(['alter table "user" add column "text" text;', 'alter table "user" add column "key" text;']);
  // Better Auth adds the primary key of itself, beside the fields it names.
  await expect(generated({}, core.replace(/(create table "user" \()\n {2}"id"[^\n]*/, "$1"), core)).rejects.toThrow("The database has user.id, which");
});

test("refuses tables in a schema of their own, which Better Auth can't read back", async () => {
  await expect(generated({ user: { modelName: "auth.user" } }, "create schema auth;\n", "")).rejects.toThrow("can't find auth.user in the database");
});

test("a table of the same name in another schema is another table", async () => {
  const core = await all(), billing = "create schema billing;\ncreate table billing.account (id int);\n";
  expect((await generated({}, billing, `${core}${billing}`)).match(/^create table "\w+" \($/gm)).toHaveLength(4);
});

test("reads strings and comments as what they are", async () => {
  const core = await all(), wild = `create table files (type text default 'image/*', note text default 'it''s; create table account (');\n`;
  expect(await generated({}, `${wild}${core}`, `${wild}${core}`)).toBe("");
});

test("a table SQLite has in another case is named", async () => {
  const file = join(await mkdtemp(join(tmpdir(), "ba-schema-")), "schema.sql"), sqlite = new DatabaseSync(":memory:"), db = onNode(sqlite);
  await writeFile(file, "create table User (id text primary key);\n");
  sqlite.exec("create table User (id text primary key)");
  await expect(schemaFile(file, {}, targetOf(db), db)).rejects.toThrow('modelName: "User"');
});

test("a column that would fill the app's rows with values nobody chose stops the run", async () => {
  const core = await all(), row = `${core}insert into "user" values ('1', 'a', 'a@example.com', true, null);`;
  await expect(generated({ user: { additionalFields: { plan: { type: "string" } } } }, core, row)).rejects.toThrow("plan");
});

test.each([["postgres", () => onPglite(new PGlite())], ["sqlite", () => onNode(new DatabaseSync(":memory:"))]] as const)("every foreign key has one index: %s", async (_, open) => {
  const db = open(), statements = await lacking({ plugins: [organization({ teams: { enabled: true } }), sso()] }, targetOf(db), db);
  const keys = statements.flatMap((s) => [...s.matchAll(/^ {2}"(\w+)" .* references /gm)].map(([, column]) => `"${/^create table "(\w+)"/.exec(s)![1]}" ("${column}")`));
  expect(keys).toEqual(expect.arrayContaining(['"ssoProvider" ("userId")', '"invitation" ("inviterId")']));
  for (const key of keys) expect(statements.filter((s) => s.startsWith("create index") && s.endsWith(` on ${key}`))).toHaveLength(1);
});
