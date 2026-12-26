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

// As `reylo migrate init` writes the tables of an app that has run Better Auth's own adapter.
const EXISTING = `create table account (
  id text not null,
  "accountId" text not null, -- the provider's, as (text, always)
  "providerId" text not null,
  "userId" text not null,
  "accessToken" text,
  "refreshToken" text,
  "idToken" text,
  "accessTokenExpiresAt" timestamp with time zone,
  "refreshTokenExpiresAt" timestamp with time zone,
  scope text default 'a,b (c)',
  password text,
  "createdAt" timestamp with time zone default CURRENT_TIMESTAMP not null,
  "updatedAt" timestamp with time zone not null,
  constraint account_pkey primary key (id)
);

create table public.session (id text not null, "expiresAt" timestamptz not null, token text not null, "createdAt" timestamptz not null, "updatedAt" timestamptz not null, "ipAddress" text, "userId" text not null);

alter table session add column "userAgent" text;

create table "user" (id text not null, name text not null, email text not null, "emailVerified" boolean not null, image text, "createdAt" timestamptz not null, "updatedAt" timestamptz not null, plan text not null);

create table if not exists verification (id text not null, identifier text not null, value text not null, "expiresAt" timestamptz not null, "createdAt" timestamptz not null, "updatedAt" timestamptz not null);

alter table account add constraint "account_userId_fkey" foreign key ("userId") references "user"(id) on delete cascade;

create index "account_userId_idx" on account using btree ("userId");

create index sessions_by_user on public.session using btree ("userId");

create index "verification_identifier_idx" on verification using btree (identifier);
`;

test("tables the app keeps itself stay its own, and a plugin adds only what they lack", async () => {
  const file = join(await mkdtemp(join(tmpdir(), "ba-existing-")), "schema.sql");
  await writeFile(file, EXISTING);
  expect((await schemaFile(file, {}, POSTGRES)).code).toBe("");
  const { code } = await schemaFile(file, { plugins: [organization()] }, POSTGRES);
  const [own, added] = code.split(/^-- better-auth: written.*\n/m);
  expect(own).toBe(`${EXISTING}\n`);
  expect(added!.match(/^alter table [^]*?;$/gm)).toEqual(['alter table "session" add column "activeOrganizationId" text;']);
  expect(added!.match(/^create table "(\w+)"/gm)).toHaveLength(3);
  expect(added).not.toMatch(/index "(?:session|account|verification)_/);
  await writeFile(file, code);
  expect((await schemaFile(file, { plugins: [organization()] }, POSTGRES)).code).toBe("");
});

test.each([["mysql", "mysql", "`user`"], ["sqlserver", "mssql", "[dbo].[user]"]] as const)("a column a plugin adds to the app's own table: %s", async (database, type, table) => {
  const file = join(await mkdtemp(join(tmpdir(), "ba-existing-")), "schema.sql");
  await writeFile(file, `create table ${table} (id varchar(36) not null, name varchar(255) not null, email varchar(255) not null, ${database === "mysql" ? "`emailVerified`" : "[emailVerified]"} smallint not null, image text, createdAt datetime not null, updatedAt datetime not null);\n`);
  const { code } = await schemaFile(file, { user: { additionalFields: { plan: { type: "string", required: false } } } }, { database, type });
  expect(code.match(/^alter table .*$/gm)).toEqual([expect.stringMatching(database === "mysql" ? /^alter table `user` add column `plan` / : /^alter table "user" add "plan" /)]);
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
