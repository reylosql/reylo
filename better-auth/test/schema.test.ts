// The section of schema.sql that `npx auth generate` keeps.
import { mkdtemp, readFile, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { sso } from "@better-auth/sso";
import { organization } from "better-auth/plugins";
import { expect, test } from "vitest";
import { schemaFile, section, tables } from "../src/schema.ts";

const POSTGRES = { database: "postgres", type: "postgres" } as const;

test("the section goes first, and is written again in place", () => {
  const app = 'create table a (id text references "user");\n';
  const first = section(app, "one;");
  expect(first).toMatch(/^-- better-auth: .*\none;\n-- better-auth: end\n\ncreate table a/);
  expect(section(`create extension citext;\n\n${first}`, "two;")).toBe(`create extension citext;\n\n${first.replace("one;", "two;")}`);
  expect(section(first, "one;")).toBe(first);
  // As a version whose first line reads otherwise wrote it.
  expect(section(first.replace(/written by.*/, "by an older version"), "one;")).toBe(first);
});

test("a table the file makes itself is never made twice", () => {
  const made = 'create table "user" (id text);\ncreate table if not exists public.session (id text);\ncreate table users_seen (id int);\n';
  expect(() => section(made, 'create table "user" (\n);\n\ncreate table "session" (\n);\n\ncreate table "account" (\n);')).toThrow("already makes user, session, which");
  expect(() => section("create table `user` (id int);", "create table `user` (\n);")).toThrow("already makes user, which");
});

test("a plugin's tables join the section, and what the app wrote around it stays", async () => {
  const file = join(await mkdtemp(join(tmpdir(), "ba-schema-")), "schema.sql");
  const write = async (auth: object) => {
    const { code, path, overwrite } = await schemaFile(file, auth, POSTGRES);
    if (code) await writeFile(path, code);
    return { code, overwrite };
  };
  expect((await write({})).overwrite).toBe(false);
  await writeFile(file, `create extension citext;\n\n${await readFile(file, "utf8")}\ncreate table projects (id int);\n`);
  expect((await write({})).code).toBe("");
  expect((await write({ plugins: [organization()] })).overwrite).toBe(true);
  const text = await readFile(file, "utf8");
  expect(text).toMatch(/^create extension citext;\n\n-- better-auth: [^]*create table "invitation"[^]*-- better-auth: end\n\ncreate table projects \(id int\);\n$/);
  expect(text.match(/create table "user"/g)).toHaveLength(1);
});

test.each([POSTGRES, { database: "sqlite", type: "sqlite" }, { database: "sqlserver", type: "mssql" }] as const)("every foreign key has one index: $database", async (target) => {
  const sql = await tables({ plugins: [organization({ teams: { enabled: true } }), sso()] }, target);
  const keys = [...sql.matchAll(/create table "(\w+)" \(\n([^;]*)\);/g)].flatMap(([, table, body]) => [...body!.matchAll(/^ {2}"(\w+)" .* references /gm)].map(([, column]) => `"${table}" ("${column}")`));
  expect(keys).toContain('"ssoProvider" ("userId")');
  expect(keys).toContain('"invitation" ("inviterId")');
  for (const key of keys) expect(sql.split("create index").filter((s) => s.includes(` on ${key};`))).toHaveLength(1);
});

test("a default that holds a semicolon stays in its statement", async () => {
  const sql = await tables({ user: { additionalFields: { motto: { type: "string", defaultValue: "one; two" } } } }, POSTGRES);
  expect(sql.match(/^create table/gm)).toHaveLength(4);
  for (const statement of sql.split("\n\n")) expect(statement).toMatch(/^create (?:table|index) [^]*;$/);
});
