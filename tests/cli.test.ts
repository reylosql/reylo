// The `reylo` command, src/cli.ts: the native binary run with the command's arguments, standard
// streams and exit code, and `reylo play`, which runs in JavaScript.
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";
import type { TableType } from "../spec/index.ts";
import { mysqlDatabase, mysqlLive, pgLive, postgresDatabase, sqlserverDatabase, sqlserverLive } from "./helpers.ts";

const CLI = join(import.meta.dirname, "..", "src", "cli.ts");
const VERSION = (JSON.parse(readFileSync(join(import.meta.dirname, "..", "package.json"), "utf8")) as { version: string }).version;
// A child's environment is PATH alone, and REYLO_ENGINE_PATH where it names the engine, as on CI; without it, the child takes this checkout's cargo build.
const ENV = { PATH: process.env.PATH, ...(process.env.REYLO_ENGINE_PATH ? { REYLO_ENGINE_PATH: process.env.REYLO_ENGINE_PATH } : {}) };

function reylo(cwd: string, args: string[], options: { env?: Record<string, string>; input?: string } = {}) {
  const r = spawnSync(process.execPath, [CLI, ...args], { cwd, encoding: "utf8", input: options.input, env: { ...ENV, ...options.env } });
  return { status: r.status, out: r.stdout, err: r.stderr };
}

/** A package whose `.env` names a SQLite database of one table. */
function project(): string {
  const root = mkdtempSync(join(tmpdir(), "reylo-cli-"));
  writeFileSync(join(root, "package.json"), "{}");
  writeFileSync(join(root, ".env"), "DATABASE_URL=file:./app.db\n");
  const db = new DatabaseSync(join(root, "app.db"));
  db.exec("create table users (id integer primary key, name text not null)");
  db.close();
  return root;
}

test("the reylo command runs the binary with its arguments, standard input and exit code", () => {
  const root = project();
  const version = reylo(root, ["--version"]);
  assert.deepEqual(version, { status: 0, out: `reylo ${VERSION}\n`, err: "" });
  const typed = reylo(root, ["analyze", "-", "--format", "json"], { input: "select name from users where id = :id" });
  assert.equal(typed.status, 0, typed.err);
  const [line] = typed.out.trim().split("\n").map((l) => JSON.parse(l) as { result: TableType });
  assert.deepEqual([line!.result.columns.map((c) => c.name), line!.result.cardinality], [["name"], "at_most_one"]);
  // A statement with a diagnostic exits with 1, as the binary does.
  assert.equal(reylo(root, ["analyze", "--sql", "select nope from users"]).status, 1);
  const unknown = reylo(root, ["frobnicate"]);
  assert.equal(unknown.status, 2);
  assert.match(unknown.err, /^reylo: unknown command frobnicate\n\nUsage: reylo <command>/);
});

test("analyze compares only the endpoints of a full migration name or inclusive range", (t) => {
  const root = project();
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const dir = join(root, "reylo", "migrations");
  mkdirSync(dir, { recursive: true });
  writeFileSync(join(dir, "init.sql"), "create table items (id integer primary key, code text not null)");
  const first = "20261212000000_unique_code";
  const last = "20261213000000_remove_key";
  writeFileSync(join(dir, first + ".sql"), "create unique index code_key on items(code)");
  writeFileSync(join(dir, last + ".sql"), "drop index code_key");
  writeFileSync(join(dir, "20261214000000_broken.sql"), "drop table absent");
  mkdirSync(join(root, "q"));
  writeFileSync(join(root, "q", "lookup.sql"), "select id from items where code = :code");
  writeFileSync(join(root, "q", "same.sql"), "select 1 as n");
  const run = (name: string) => reylo(root, ["analyze", "q", "--migration", name]);
  const one = run(first);
  assert.equal(one.status, 0, one.err);
  const report = JSON.parse(one.out);
  assert.equal(report.checked, 2);
  assert.deepEqual(report.unchecked, []);
  assert.equal(report.changes.length, 1);
  assert.equal(report.changes[0].file, "q/lookup.sql");
  assert.deepEqual(report.changes[0].cardinality, { before: "many", after: "at_most_one" });
  assert.deepEqual(run(first + ".sql"), one);
  const range = run(first + ".sql.." + last);
  assert.equal(range.status, 0, range.err);
  assert.deepEqual(JSON.parse(range.out), { checked: 2, changes: [], unchecked: [] });
  const init = run("init");
  assert.equal(init.status, 1, init.err);
  const { checked, unchecked } = JSON.parse(init.out);
  assert.equal(checked, 1);
  assert.equal(unchecked[0].file, "q/lookup.sql");
  assert.ok(unchecked[0].before.length);
  assert.deepEqual(unchecked[0].after, []);
  for (const name of ["20261212000000", "unique_code", first + "..", ".." + last, last + ".." + first, first + "..20261213", first + ".." + last + "..init", "20261214000000_broken"]) {
    const bad = run(name);
    assert.equal(bad.status, 2, name);
    assert.equal(bad.out, "");
    assert.ok(bad.err.includes("reylo analyze:"));
  }
  assert.equal(reylo(root, ["analyze", "q", "--migration", first, "--format", "yaml"]).status, 2);
  const fresh = reylo(root, ["analyze", "q", "--migration", first, "--url", "file:./missing.db"]);
  assert.equal(fresh.status, 0, fresh.err);
  assert.deepEqual(JSON.parse(fresh.out), report);
  assert.equal(existsSync(join(root, "missing.db")), false);
  assert.equal(existsSync(join(root, "reylo", "reylo.lock")), false);
  const db = new DatabaseSync(join(root, "app.db"));
  assert.deepEqual(db.prepare("select name from sqlite_master").all().map(row => row.name), ["users"]);
  db.close();
});

test("analyze follows the lock before drafts, even when a draft sorts first", (t) => {
  const root = project();
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const home = join(root, "reylo");
  const dir = join(home, "migrations");
  const migrate = (...args: string[]) => {
    const run = reylo(root, ["migrate", ...args]);
    assert.equal(run.status, 0, run.err + run.out);
  };
  migrate("init");
  writeFileSync(join(home, "schema.sql"), "create table users (id integer primary key, name text not null, email text);");
  migrate("new", "add_email");
  migrate("dev");
  const locked = readdirSync(dir).find((f) => f.endsWith("_add_email.sql"))!;
  const draft = "20000101000000_add_phone.sql";
  writeFileSync(join(dir, draft), "alter table users add column phone text");
  const compare = () => reylo(root, ["analyze", "-", "--migration", locked + ".." + draft], { input: "select * from users" });
  const run = compare();
  assert.equal(run.status, 0, run.err);
  const [change] = JSON.parse(run.out).changes;
  assert.equal(change.columns.length, 2);
  for (const [i, name] of ["email", "phone"].entries()) {
    assert.equal(change.columns[i].index, i + 2);
    assert.equal(change.columns[i].before, null);
    assert.equal(change.columns[i].after.name, name);
  }
  rmSync(join(dir, "init.sql"));
  const missing = compare();
  assert.equal(missing.status, 2);
  assert.match(missing.err, /Missing locked migration init\.sql/);
  writeFileSync(join(home, "reylo.lock"), "migrations: [");
  const invalid = reylo(root, ["analyze", "--sql", "select 1", "--migration", draft, "--url", "file:./other.db"]);
  assert.equal(invalid.status, 2);
  assert.match(invalid.err, /reylo migrate history pull --url <url>/);
  assert.doesNotMatch(invalid.err, /other\.db/);
});

test("analyze refuses unsuitable migration sessions before opening a database", (t) => {
  const root = project();
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const pooler = "postgres://ep-example-pooler.us-east-1.aws.neon.tech/app";
  const compare = (url: string) => reylo(root, ["analyze", "--sql", "select 1", "--migration", "init", "--url", url]);
  for (const [url, shadow, why] of [
    [pooler, "", /pooler/i],
    ["postgres://localhost:1/app", pooler, /pooler/i],
    ["postgres://localhost:1/app", "dbname=app", /shadow_url must be a database URL/],
    ["postgres://abc123.dsql.us-east-1.on.aws/postgres", "", /Aurora DSQL/],
  ] as const) {
    writeFileSync(join(root, ".reylo.yaml"), shadow ? `shadow_url: ${shadow}\n` : "{}\n");
    const run = compare(url);
    assert.equal(run.status, 2);
    assert.match(run.err, why);
    assert.equal(run.out, "");
  }
});

for (const [dialect, open, skip] of [["MySQL", mysqlDatabase, mysqlLive], ["SQL Server", sqlserverDatabase, sqlserverLive]] as const) {
  test(`analyze leaves a query naming the ${dialect} target unchecked`, { skip }, async (t) => {
    const { url, drop } = await open("reylo_compare", "create table items (id int primary key, code int)");
    t.after(drop);
    const root = project();
    t.after(() => rmSync(root, { recursive: true, force: true }));
    const dir = join(root, "reylo", "migrations");
    mkdirSync(dir, { recursive: true });
    writeFileSync(join(dir, "init.sql"), "create table items (id int primary key, code int)");
    writeFileSync(join(dir, "20261212000000_drop_code.sql"), "alter table items drop column code");
    const db = new URL(url).pathname.slice(1);
    const table = dialect === "MySQL" ? `${db}.items` : `[${db}].dbo.items`;
    writeFileSync(join(root, "direct.sql"), `select code from ${table}`);
    writeFileSync(join(root, "other.sql"), dialect === "MySQL" ? `select i.code from (select 1 as n) x, ${table} i` : `select code from [${db}]..items`);
    writeFileSync(join(root, "local.sql"), dialect === "MySQL" ? "select i.code from items i" : "select dbo.items.code from dbo.items");
    const files = ["direct.sql", "other.sql", "local.sql"];
    if (dialect === "MySQL") {
      writeFileSync(join(root, "join.sql"), `select i.code from (select :n as n) x straight_join ${table} i on true`);
      files.push("join.sql");
    }
    const run = reylo(root, ["analyze", ...files, "--url", url, "--migration", "20261212000000_drop_code"]);
    assert.equal(run.status, 1, run.err);
    const { checked, unchecked } = JSON.parse(run.out);
    assert.equal(checked, 0);
    assert.equal(unchecked.length, files.length);
    for (const { file, before, after } of unchecked) {
      if (file === "local.sql") {
        assert.deepEqual(before, []);
        assert.ok(after.length);
      } else {
        assert.match(before[0].message, /names the database/);
        assert.deepEqual(before, after);
      }
    }
  });
}

test("analyze compares a MySQL routine only when the call resolves on the shadow", { skip: mysqlLive }, async (t) => {
  const initial = "create function current_score() returns int deterministic return 1";
  const { url, drop } = await mysqlDatabase("reylo_compare_routine", initial);
  t.after(drop);
  const root = project();
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const dir = join(root, "reylo", "migrations");
  mkdirSync(dir, { recursive: true });
  writeFileSync(join(dir, "init.sql"), initial);
  writeFileSync(join(dir, "20261212000000_drop.sql"), "drop function current_score");
  writeFileSync(join(dir, "20261213000000_score.sql"), "create function current_score() returns varchar(10) deterministic return 'a'");
  const db = new URL(url).pathname.slice(1);
  writeFileSync(join(root, "local.sql"), "select current_score() as score");
  writeFileSync(join(root, "qualified.sql"), `select \`${db}\`.current_score() as score`);
  writeFileSync(join(root, "call.sql"), `call ${db}.refresh_score()`);
  const run = reylo(root, ["analyze", "local.sql", "qualified.sql", "call.sql", "--url", url, "--migration", "20261212000000_drop..20261213000000_score"]);
  assert.equal(run.status, 1, run.err || run.out);
  const { checked, changes, unchecked } = JSON.parse(run.out);
  assert.equal(checked, 1);
  assert.equal(changes[0].file, "local.sql");
  assert.notEqual(changes[0].columns[0].before.type.kind, changes[0].columns[0].after.type.kind);
  assert.equal(unchecked.length, 2);
  for (const { before, after } of unchecked) {
    assert.match(before[0].message, /names the database/);
    assert.deepEqual(before, after);
  }
});

test("analyze resolves Postgres names on the role's search path and compares sets of unique keys", { skip: pgLive }, async (t) => {
  const { url, sql, drop } = await postgresDatabase("reylo_compare_path");
  t.after(drop);
  const root = project();
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const dir = join(root, "reylo", "migrations");
  mkdirSync(dir, { recursive: true });
  const db = new URL(url).pathname.slice(1);
  await sql.unsafe(`alter role current_user in database ${db} set search_path = "tenant,one", public`);
  writeFileSync(join(dir, "init.sql"), `
    create schema "tenant,one";
    create table "tenant,one".items (a int not null, b int not null, c int not null);
    create unique index first_key on "tenant,one".items (a, b);
    create unique index next_key on "tenant,one".items (c);
  `);
  writeFileSync(join(dir, "20261212000000_rebuild.sql"), "drop index first_key; create unique index first_key on items (b, a)");
  writeFileSync(join(dir, "20261213000000_drop.sql"), "drop index next_key; alter table items add price int");
  const compare = (name: string) => {
    const run = reylo(root, ["analyze", "--sql", "select * from items", "--url", url, "--migration", name]);
    assert.equal(run.status, 0, run.err || run.out);
    return JSON.parse(run.out);
  };
  assert.deepEqual(compare("20261212000000_rebuild"), { checked: 1, changes: [], unchecked: [] });
  const { changes } = compare("20261213000000_drop");
  assert.equal(changes[0].columns[0].after.name, "price");
  assert.equal(changes[0].unique.before.length, 2);
  assert.equal(changes[0].unique.after.length, 1);
});

test("analyze resolves Postgres names on the login's path when the URL sets another role", { skip: pgLive }, async (t) => {
  const { url, sql, drop } = await postgresDatabase("reylo_compare_login");
  const role = `reylo_compare_active_${process.pid}`;
  const login = `reylo_compare_login_${process.pid}`;
  t.after(async () => {
    try {
      await sql.unsafe(`drop role if exists ${login}, ${role}`);
    } finally {
      await drop();
    }
  });
  const connection = new URL(url);
  const db = connection.pathname.slice(1);
  await sql.unsafe(`
    create role ${role} createdb;
    create role ${login} login noinherit;
    grant ${role} to ${login};
    alter database ${db} set search_path = public;
    alter role ${login} in database ${db} set search_path = tenant, public;
  `);
  connection.username = login;
  connection.searchParams.set("options", `-crole=${role}`);
  const root = project();
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const dir = join(root, "reylo", "migrations");
  mkdirSync(dir, { recursive: true });
  writeFileSync(join(dir, "init.sql"), "create schema tenant; create table tenant.items (id int); create table public.items (id int)");
  writeFileSync(join(dir, "20261212000000_price.sql"), "alter table tenant.items add price int");
  // Don't keep a cache database owned by this temporary role.
  const compare = () => reylo(root, ["analyze", "--sql", "select * from items", "--url", connection.href.replaceAll("+", "%20"), "--migration", "20261212000000_price"], { env: { REYLO_NO_CACHE: "1" } });
  const report = () => {
    const run = compare();
    assert.equal(run.status, 0, run.err || run.out);
    return JSON.parse(run.out);
  };
  assert.equal(report().changes[0].columns[0].after.name, "price");
  await sql.unsafe(`alter role ${login} set search_path = public`);
  assert.equal(report().changes[0].columns[0].after.name, "price");
  connection.searchParams.set("options", `-crole=${role} -csearch_path=public`);
  assert.deepEqual(report(), { checked: 1, changes: [], unchecked: [] });
  writeFileSync(join(dir, "20261212000000_price.sql"), "alter table tenant.missing add price int");
  const failed = compare();
  assert.equal(failed.status, 2);
  assert.match(failed.err, /tenant\.missing/);
  assert.equal(failed.out, "");
  assert.equal((await sql`select datname from pg_database where pg_get_userbyid(datdba) = ${role}`).length, 0);
});

test("analyze resolves Postgres names with the grants at each migration, not today's", { skip: pgLive }, async (t) => {
  const { url, sql, drop } = await postgresDatabase("reylo_compare_grants");
  const role = `reylo_compare_owner_${process.pid}`;
  const builder = `reylo_compare_builder_${process.pid}`;
  const group = `reylo_compare_team_${process.pid}`;
  t.after(async () => {
    try {
      await sql.unsafe(`drop schema if exists tenant cascade; drop role if exists ${role}, ${builder}, ${group}`);
    } finally {
      await drop();
    }
  });
  const target = new URL(url);
  target.username = role;
  await sql.unsafe(`
    create role ${role} login createdb;
    create role ${builder} login createdb;
    create role ${group};
    grant ${group} to ${role};
    alter role ${role} in database ${target.pathname.slice(1)} set search_path = tenant, public;
    create schema tenant authorization ${role};
    revoke usage on schema tenant from ${role};
  `);
  const root = project();
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const dir = join(root, "reylo", "migrations");
  mkdirSync(dir, { recursive: true });
  const init = "create schema tenant; create table tenant.items (tenant_id int); create table public.items (public_id int)";
  writeFileSync(join(dir, "init.sql"), init);
  writeFileSync(join(dir, "20261212000000_price.sql"), "alter table items add price int");
  writeFileSync(join(dir, "20261213000000_hide.sql"), "revoke usage on schema tenant from current_user");
  writeFileSync(join(dir, "20261214000000_visible.sql"), "alter table items add amount int");
  writeFileSync(join(dir, "20261215000000_restore.sql"), "grant usage on schema tenant to current_user");
  const shadow = new URL(url);
  shadow.username = builder;
  const compare = (migration: string, ...files: string[]) => {
    // Only the first two setups could leave a cache owned by a temporary role.
    const env: Record<string, string> = { SHADOW_URL: shadow.href };
    if (shadow.username === builder) env.REYLO_NO_CACHE = "1";
    const run = reylo(root, ["analyze", ...files, "--url", target.href, "--migration", migration], { env });
    assert.equal(run.status, 0, run.err || run.out);
    return JSON.parse(run.out).changes;
  };
  writeFileSync(join(root, "tenant.sql"), "select * from tenant.items");
  writeFileSync(join(root, "public.sql"), "select * from public.items");
  writeFileSync(join(root, "lookup.sql"), "select * from items");
  const check = () => {
    const price = compare("20261212000000_price", "tenant.sql", "public.sql");
    assert.deepEqual(price.map((c: { file: string }) => c.file), ["tenant.sql"]);
    assert.equal(price[0].columns[0].after.name, "price");
    const [hide] = compare("20261213000000_hide", "lookup.sql");
    assert.equal(hide.columns[0].before.name, "tenant_id");
    assert.equal(hide.columns[0].after.name, "public_id");
    assert.equal(hide.columns[1].before.name, "price");
    assert.equal(hide.columns[1].after, null);
    const [visible] = compare("20261214000000_visible", "lookup.sql");
    assert.equal(visible.columns[0].after.name, "amount");
    const [range] = compare("20261213000000_hide..20261215000000_restore", "public.sql");
    assert.equal(range.columns[0].after.name, "amount");
  };
  check();
  writeFileSync(join(root, ".reylo.yaml"), "shadow_url: ${SHADOW_URL}\n");
  check();
  // A superuser can create the database for a login without CREATEDB,
  // but mustn't run the migrations or analyze the queries in its place.
  await sql.unsafe(`alter role ${role} nocreatedb`);
  shadow.href = url;
  writeFileSync(join(dir, "init.sql"), `
    do $$ begin
      if current_user <> '${role}' or session_user <> '${role}' then raise exception 'unexpected replay login'; end if;
    end $$;
    ${init}
  `);
  check();
  const range = "20261213000000_hide..20261215000000_restore";
  for (const grantee of ["public", group]) {
    writeFileSync(join(dir, "20261213000000_hide.sql"), `grant usage on schema tenant to ${grantee}; revoke usage on schema tenant from current_user`);
    assert.deepEqual(compare("20261213000000_hide", "lookup.sql"), []);
    assert.deepEqual(compare(range, "public.sql"), []);
    assert.equal(compare(range, "tenant.sql")[0].columns[0].after.name, "amount");
  }
  assert.equal((await sql`select datname from pg_database where pg_get_userbyid(datdba) = ${role}`).length, 0);
});

test("analyze resolves Postgres names after a migration switches roles", { skip: pgLive }, async (t) => {
  const { url, sql, drop } = await postgresDatabase("reylo_compare_switched");
  const login = `reylo_compare_login_${process.pid}`;
  const owner = `reylo_compare_owner_${process.pid}`;
  t.after(async () => {
    try {
      await sql.unsafe(`
        alter default privileges for role ${login} in schema public revoke select on tables from ${owner};
        drop role ${login}, ${owner};
      `);
    } finally {
      await drop();
    }
  });
  const target = new URL(url);
  target.username = login;
  await sql.unsafe(`
    create role ${login} login createdb;
    create role ${owner};
    grant ${owner} to ${login};
    alter default privileges for role ${login} in schema public grant select on tables to ${owner};
  `);
  const root = project();
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const dir = join(root, "reylo", "migrations");
  mkdirSync(dir, { recursive: true });
  writeFileSync(join(dir, "init.sql"), `
    create table public.prices (amount int);
    grant create on schema public to ${owner};
    create schema ${owner} authorization ${owner};
    set local role ${owner};
    create table ${owner}.items (id int);
    create table public.items (id int);
  `);
  // Reading prices requires the login's default SELECT grant, even when
  // an administrator created the shadow.
  writeFileSync(join(dir, "20261212000000_price.sql"), `
    set local role ${owner};
    select amount from public.prices;
    alter table items add price int;
  `);
  writeFileSync(join(root, "owner.sql"), `select * from ${owner}.items`);
  writeFileSync(join(root, "public.sql"), "select * from public.items");
  const check = () => {
    const run = reylo(root, ["analyze", "owner.sql", "public.sql", "--url", target.href, "--migration", "20261212000000_price"], { env: { SHADOW_URL: url, REYLO_NO_CACHE: "1" } });
    assert.equal(run.status, 0, run.err || run.out);
    const { changes } = JSON.parse(run.out);
    assert.deepEqual(changes.map((c: { file: string }) => c.file), ["owner.sql"]);
    assert.equal(changes[0].columns[0].after.name, "price");
  };
  const config = join(root, ".reylo.yaml");
  const checkPath = async (schema: string) => {
    await sql.unsafe(`alter role ${login} in database ${target.pathname.slice(1)} set search_path = ${schema}, public`);
    check();
    writeFileSync(config, "shadow_url: ${SHADOW_URL}\n");
    check();
    rmSync(config);
  };
  await checkPath('"$user"');
  // Neither a draft after the endpoint nor the desired schema participates
  // in this replay. Both would suppress copying the live SELECT grant.
  writeFileSync(join(dir, "20261213000000_later.sql"), `alter default privileges grant insert on tables to ${owner}`);
  writeFileSync(join(root, "reylo", "schema.sql"), `alter default privileges grant update on tables to ${owner}`);
  await checkPath('"$user"');
  // Neither name is visible on the live database. The migration runs as
  // the role that owns its schema in the replayed history.
  await sql.unsafe(`create schema ${login}; create schema ${owner}`);
  await checkPath('"$user"');
  await checkPath(owner);
});

test("analyze leaves a later Postgres extension out of both earlier endpoints", { skip: pgLive }, async (t) => {
  const { url, drop } = await postgresDatabase("reylo_compare_extension", "create extension pgcrypto; create extension hstore");
  t.after(drop);
  const root = project();
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const dir = join(root, "reylo", "migrations");
  mkdirSync(dir, { recursive: true });
  writeFileSync(join(dir, "init.sql"), "create table items (id int)");
  writeFileSync(join(dir, "20261212000000_price.sql"), "alter table items add price int");
  writeFileSync(join(dir, "20261213000000_hash.sql"), "create extension pgcrypto");
  writeFileSync(join(dir, "20261214000000_later.sql"), "select 'create extension hstore'; create extension if not exists hstore; drop table absent");
  writeFileSync(join(root, "digest.sql"), "select public.digest('data'::text, 'sha256'::text)");
  writeFileSync(join(root, "store.sql"), "select public.hstore('a'::text, 'b'::text)");
  const compare = (name: string) => {
    const run = reylo(root, ["analyze", "digest.sql", "store.sql", "--url", url, "--migration", name], { env: { REYLO_NO_CACHE: "1" } });
    assert.equal(run.status, 1, run.err || run.out);
    const report = JSON.parse(run.out);
    assert.equal(report.checked, 1);
    assert.deepEqual(report.unchecked.map((u: { file: string }) => u.file), ["digest.sql"]);
    assert.match(report.unchecked[0].before[0].message, /digest/);
    return report.unchecked[0].after;
  };
  assert.match(compare("20261212000000_price")[0].message, /digest/);
  assert.deepEqual(compare("20261213000000_hash"), []);
});

for (const baseline of ["preinstalled", "captured by init", "later replaced"]) {
  test(`analyze starts at the installed Postgres extension version (${baseline})`, { skip: pgLive }, async (t) => {
    const capture = baseline === "captured by init";
    const replace = baseline === "later replaced";
    const table = "create table items (id int)";
    const { url, sql, drop } = await postgresDatabase("reylo_compare_upgrade", "create extension pg_trgm version '1.3';" + (capture ? "create extension hstore; " + table : ""));
    t.after(drop);
    const root = project();
    t.after(() => rmSync(root, { recursive: true, force: true }));
    const dir = join(root, "reylo", "migrations");
    const run = (...args: string[]) => reylo(root, [...args, "--url", url], { env: { REYLO_NO_CACHE: "1" } });
    if (capture) {
      const init = run("migrate", "init");
      assert.equal(init.status, 0, init.err || init.out);
      const original = readFileSync(join(dir, "init.sql"), "utf8");
      assert.match(original, /create extension if not exists "?pg_trgm"?/i);
      // Pin both versions where init installs them, not before it runs.
      const installed = run("analyze", "--sql", "select similarity('a', 'b'), hstore('key'::text, 'val'::text)", "--migration", "init");
      assert.equal(installed.status, 1, installed.err || installed.out);
      const [lookup] = JSON.parse(installed.out).unchecked;
      assert.match(lookup.before[0].message, /similarity/);
      assert.deepEqual(lookup.after, []);
      assert.equal(readFileSync(join(dir, "init.sql"), "utf8"), original);
    } else {
      mkdirSync(dir, { recursive: true });
      writeFileSync(join(dir, "init.sql"), table);
    }
    const migration = "20261212000000_change";
    writeFileSync(join(dir, migration + ".sql"), replace ? "alter table items add price int" : "alter extension pg_trgm update to '1.6'");
    if (replace) writeFileSync(join(dir, "20261213000000_replace.sql"), "drop extension pg_trgm; create extension pg_trgm version '1.6'");
    const compare = () => run("analyze", "--sql", "select strict_word_similarity('a', 'b')", "--migration", migration);
    const version = async () => (await sql`select extversion from pg_extension where extname = 'pg_trgm'`)[0].extversion;
    const pending = compare();
    assert.equal(pending.status, 1, pending.err || pending.out);
    const [query] = JSON.parse(pending.out).unchecked;
    assert.match(query.before[0].message, /strict_word_similarity/);
    if (replace) assert.match(query.after[0].message, /strict_word_similarity/);
    else assert.deepEqual(query.after, []);
    assert.equal(await version(), "1.3");
    const deployed = run("migrate", capture ? "dev" : "deploy");
    assert.equal(deployed.status, 0, deployed.err || deployed.out);
    assert.equal(await version(), "1.6");
    const applied = compare();
    assert.equal(applied.status, 2, applied.err || applied.out);
    assert.match(applied.err, /version.*pg_trgm/i);
    assert.equal(applied.out, "");
    // An explicit starting version in the files needs no guess from the live one.
    const pinned = "create extension pg_trgm version '1.3'; ";
    writeFileSync(join(dir, "init.sql"), pinned + table);
    assert.deepEqual(compare(), pending);
    // A pin cannot account for a later step that picks a package default.
    if (replace) writeFileSync(join(dir, "init.sql"), pinned + "drop extension pg_trgm; create extension pg_trgm; " + table);
    else writeFileSync(join(dir, migration + ".sql"), "alter extension pg_trgm update");
    assert.deepEqual(compare(), applied);
  });
}

for (const change of ["move", "remove", "replace"]) {
  test(`analyze distinguishes an extension move from a new installation (${change})`, { skip: pgLive }, async (t) => {
    const setup = "create schema app; create extension pg_trgm with schema app version '1.3'; create table items (id int)";
    const { url, drop } = await postgresDatabase("reylo_compare_schema", setup);
    t.after(drop);
    const root = project();
    t.after(() => rmSync(root, { recursive: true, force: true }));
    const run = (...args: string[]) => reylo(root, [...args, "--url", url], { env: { REYLO_NO_CACHE: "1" } });
    const init = run("migrate", "init");
    assert.equal(init.status, 0, init.err || init.out);
    const dir = join(root, "reylo", "migrations");
    const migration = "20261212000000_schema";
    const sql = change === "move" ? "alter extension pg_trgm set schema public;"
      : "drop schema app cascade;" + (change === "replace" ? " create schema app; create extension pg_trgm with schema app version '1.6';" : "");
    writeFileSync(join(dir, migration + ".sql"), sql);
    const schema = join(root, "reylo", "schema.sql");
    writeFileSync(schema, readFileSync(schema, "utf8") + "\n" + sql);
    const fn = change === "move" ? "similarity" : "strict_word_similarity";
    const compare = () => run("analyze", "--sql", `select app.${fn}('a', 'b')`, "--migration", migration);
    const pending = compare();
    assert.equal(pending.status, 1, pending.err || pending.out);
    const [lookup] = JSON.parse(pending.out).unchecked;
    assert.equal(lookup.before.length, change === "move" ? 0 : 1);
    assert.equal(lookup.after.length, change === "replace" ? 0 : 1);
    const dev = run("migrate", "dev");
    assert.equal(dev.status, 0, dev.err || dev.out);
    const applied = compare();
    if (change === "move") {
      assert.deepEqual(applied, pending);
    } else {
      assert.equal(applied.status, 2, applied.err || applied.out);
      assert.match(applied.err, /version.*pg_trgm/i);
      assert.equal(applied.out, "");
      writeFileSync(join(dir, "init.sql"), setup);
      assert.deepEqual(compare(), pending);
    }
  });
}

test("analyze keeps the same extension baseline after applying a generated Postgres migration", { skip: pgLive }, async (t) => {
  const { url, sql, drop } = await postgresDatabase("reylo_compare_generated", "create extension hstore; create table items (id int)");
  t.after(drop);
  const root = project();
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const home = join(root, "reylo");
  const dir = join(home, "migrations");
  const schema = join(home, "schema.sql");
  const migrate = (...args: string[]) => {
    const run = reylo(root, ["migrate", ...args, "--url", url], { env: { REYLO_NO_CACHE: "1" } });
    assert.equal(run.status, 0, run.err + run.out);
  };
  migrate("init");
  writeFileSync(schema, readFileSync(schema, "utf8") + "\nalter table public.items add price int;\n");
  migrate("new", "price");
  migrate("dev");
  const price = readdirSync(dir).find(f => f.endsWith("_price.sql"))!;
  // A second deployment begins with pgcrypto already installed.
  const other = await postgresDatabase("reylo_compare_provisioned", "create extension pgcrypto");
  t.after(other.drop);
  const deploy = (target = other.url) => {
    const run = reylo(root, ["migrate", "deploy", "--url", target], { env: { REYLO_NO_CACHE: "1" } });
    assert.equal(run.status, 0, run.err + run.out);
  };
  deploy();
  writeFileSync(join(root, "digest.sql"), "select public.digest('data'::text, 'sha256'::text)");
  writeFileSync(join(root, "store.sql"), "select public.hstore('a'::text, 'b'::text)");
  const preinstalled = (migration = price) => {
    const run = reylo(root, ["analyze", "digest.sql", "store.sql", "--url", other.url, "--migration", migration], { env: { REYLO_NO_CACHE: "1" } });
    assert.equal(run.status, 0, run.err || run.out);
    assert.deepEqual(JSON.parse(run.out), { checked: 2, changes: [], unchecked: [] });
  };
  preinstalled();
  const compare = () => {
    const run = reylo(root, ["analyze", "digest.sql", "store.sql", "--url", url, "--migration", price], { env: { REYLO_NO_CACHE: "1" } });
    assert.equal(run.status, 1, run.err || run.out);
    const report = JSON.parse(run.out);
    assert.equal(report.checked, 1);
    assert.deepEqual(report.unchecked.map((u: { file: string }) => u.file), ["digest.sql"]);
    assert.match(report.unchecked[0].before[0].message, /digest/);
    assert.match(report.unchecked[0].after[0].message, /digest/);
    return report;
  };
  const before = compare();
  writeFileSync(schema, readFileSync(schema, "utf8") + "\ncreate extension pgcrypto;\n");
  migrate("new", "hash");
  const hash = readdirSync(dir).find(f => f.endsWith("_hash.sql"))!;
  assert.match(readFileSync(join(dir, hash), "utf8"), /create extension if not exists pgcrypto/i);
  assert.deepEqual(compare(), before);
  preinstalled(hash);
  migrate("dev");
  assert.deepEqual(compare(), before);
  deploy();
  preinstalled();
  preinstalled(hash);
  const installed = reylo(root, ["analyze", "digest.sql", "--url", url, "--migration", hash], { env: { REYLO_NO_CACHE: "1" } });
  assert.equal(installed.status, 1, installed.err || installed.out);
  const [digest] = JSON.parse(installed.out).unchecked;
  assert.match(digest.before[0].message, /digest/);
  assert.deepEqual(digest.after, []);
  // A single deploy only fingerprints its last migration. A report
  // shared by both possible starting schemas still answers the question.
  for (const provisioned of [false, true]) {
    const batch = await postgresDatabase("reylo_compare_batch", provisioned ? "create extension pgcrypto" : "");
    try {
      deploy(batch.url);
      const [row] = await batch.sql`select fingerprint from __reylo_migrations where name = ${price}`;
      assert.match(row.fingerprint, /^pending/);
      const run = (query: string) => reylo(root, ["analyze", "--sql", query, "--url", batch.url, "--migration", price], { env: { REYLO_NO_CACHE: "1" } });
      const items = run("select * from items");
      assert.equal(items.status, 0, items.err || items.out);
      const report = JSON.parse(items.out);
      assert.equal(report.checked, 1);
      assert.equal(report.changes[0].columns[0].after.name, "price");
      const dependent = run("select public.digest('data'::text, 'sha256'::text)");
      assert.equal(dependent.status, 2, dependent.out || dependent.err);
      assert.match(dependent.err, /pgcrypto.*fingerprint/i);
      assert.equal(dependent.out, "");
    } finally {
      await batch.drop();
    }
  }
  // The same target can have started with one extension but not both.
  writeFileSync(schema, readFileSync(schema, "utf8") + "\ncreate extension citext;\n");
  migrate("new", "text");
  migrate("dev");
  deploy();
  preinstalled();
  for (const fingerprint of ["unrelated", null]) {
    await other.sql`update __reylo_migrations set fingerprint = ${fingerprint}`;
    const unknown = reylo(root, ["analyze", "digest.sql", "--url", other.url, "--migration", price], { env: { REYLO_NO_CACHE: "1" } });
    assert.equal(unknown.status, 2, unknown.out || unknown.err);
    assert.match(unknown.err, /pgcrypto.*fingerprint/i);
    assert.equal(unknown.out, "");
  }
  // The live extension and IF NOT EXISTS alone can't say when it arrived.
  const reader = new URL(url);
  reader.username = `reylo_compare_history_${process.pid}`;
  await sql.unsafe(`create role ${reader.username} login createdb`);
  try {
    const denied = reylo(root, ["analyze", "digest.sql", "--url", reader.href, "--migration", price], { env: { REYLO_NO_CACHE: "1" } });
    assert.equal(denied.status, 2, denied.out || denied.err);
    assert.match(denied.err, /extensions.*history/i);
    assert.equal(denied.out, "");
  } finally {
    await sql.unsafe(`drop role ${reader.username}`);
  }
});

test("analyze refuses an ambiguous extension when a later search path hides the original function", { skip: pgLive }, async (t) => {
  const { url, sql, drop } = await postgresDatabase("reylo_compare_digest");
  t.after(drop);
  const name = new URL(url).pathname.slice(1);
  await sql.unsafe(`alter database ${name} set search_path = app, public`);
  const root = project();
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const dir = join(root, "reylo", "migrations");
  mkdirSync(dir, { recursive: true });
  writeFileSync(join(dir, "init.sql"), `
    create schema app;
    create function app.digest(text, text) returns text language sql as $$ select $1 $$;
    create view public.hashed as select digest('data'::text, 'sha256'::text) as hash;
  `);
  writeFileSync(join(dir, "20261212000000_bytes.sql"), "drop view public.hashed; create view public.hashed as select 'data'::bytea as hash");
  writeFileSync(join(dir, "20261213000000_hash.sql"), "create extension if not exists pgcrypto with schema public");
  const run = (...args: string[]) => reylo(root, [...args, "--url", url], { env: { REYLO_NO_CACHE: "1" } });
  const compare = () => run("analyze", "--sql", "select * from public.hashed", "--migration", "20261212000000_bytes");
  const before = compare();
  assert.equal(before.status, 0, before.err);
  const [column] = JSON.parse(before.out).changes[0].columns;
  assert.equal(column.before.type.label, "text");
  assert.equal(column.after.type.label, "bytea");
  const deployed = run("migrate", "deploy");
  assert.equal(deployed.status, 0, deployed.err || deployed.out);
  assert.deepEqual(compare(), before);
  await sql.unsafe(`alter database ${name} set search_path = public`);
  const changed = compare();
  assert.equal(changed.status, 2, changed.out || changed.err);
  assert.match(changed.err, /pgcrypto.*fingerprint/i);
  assert.equal(changed.out, "");
});

test("analyze requires a checkpoint when only one extension baseline replays", { skip: pgLive }, async (t) => {
  const { url, drop } = await postgresDatabase("reylo_compare_view", "create extension pgcrypto");
  t.after(drop);
  const separate = await postgresDatabase("reylo_compare_checkpoint", "create extension pgcrypto");
  t.after(separate.drop);
  const root = project();
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const dir = join(root, "reylo", "migrations");
  mkdirSync(dir, { recursive: true });
  const init = join(dir, "init.sql");
  const view = "create view hashed as select public.digest('data'::text, 'sha256'::text) as hash";
  writeFileSync(init, `create table items (id int); ${view}`);
  const price = join(dir, "20261212000000_price.sql");
  writeFileSync(price, "alter table items add price int");
  const run = (target: string, ...args: string[]) => reylo(root, [...args, "--url", target], { env: { REYLO_NO_CACHE: "1" } });
  const deploy = (target: string) => {
    const result = run(target, "migrate", "deploy");
    assert.equal(result.status, 0, result.err || result.out);
  };
  const compare = (target = url) => run(target, "analyze", "--sql", "select * from items", "--migration", "20261212000000_price");
  deploy(separate.url);
  writeFileSync(join(dir, "20261213000000_hash.sql"), "create extension if not exists pgcrypto");
  const before = compare();
  assert.equal(before.status, 0, before.err);
  assert.equal(JSON.parse(before.out).changes[0].columns[0].after.name, "price");
  // Only the separate deployment recorded a fingerprint before the
  // conditional install. A successful replay alone isn't that evidence.
  deploy(separate.url);
  assert.deepEqual(compare(separate.url), before);
  // The same checkpoint matters when the install precedes the selected range.
  writeFileSync(join(dir, "20261213120000_tax.sql"), "alter table items add tax int");
  const later = run(separate.url, "analyze", "--sql", "select * from items", "--migration", "20261213120000_tax");
  assert.equal(later.status, 0, later.err || later.out);
  assert.equal(JSON.parse(later.out).changes[0].columns[0].after.name, "tax");
  deploy(url);
  const ambiguous = compare();
  assert.equal(ambiguous.status, 2, ambiguous.out || ambiguous.err);
  assert.match(ambiguous.err, /pgcrypto.*fingerprint.*init.sql.*digest/i);
  assert.equal(ambiguous.out, "");
  writeFileSync(join(dir, "20261214000000_more.sql"), "create extension if not exists citext; create extension if not exists hstore");
  deploy(url);
  const bounded = compare();
  assert.equal(bounded.status, 2, bounded.err || bounded.out);
  assert.match(bounded.err, /hstore.*fingerprint/);
  assert.doesNotMatch(bounded.err, /init\.sql/);
  assert.equal(bounded.out, "");
});

test("analyze keeps the previous deployer's default grants on that role", { skip: pgLive }, async (t) => {
  const { url, sql, drop } = await postgresDatabase("reylo_compare_previous");
  const login = `reylo_current_${process.pid}`;
  const previous = `reylo_previous_${process.pid}`;
  const reader = `reylo_reader_${process.pid}`;
  t.after(async () => {
    try {
      await sql.unsafe(`
        drop table public.__reylo_migrations;
        alter default privileges for role ${previous} revoke select on tables from ${reader};
        alter default privileges for role ${login} revoke select on tables from ${reader};
        drop role ${login}, ${previous}, ${reader};
      `);
    } finally {
      await drop();
    }
  });
  await sql.unsafe(`
    create role ${login} login createdb;
    create role ${previous} login createdb;
    create role ${reader};
    grant ${reader} to ${login}, ${previous};
    grant ${previous} to ${login};
    create table public.__reylo_migrations (name text);
    alter table public.__reylo_migrations owner to ${previous};
    alter default privileges for role ${previous} grant select on tables to ${reader};
  `);
  const target = new URL(url);
  target.username = login;
  const root = project();
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const dir = join(root, "reylo", "migrations");
  mkdirSync(dir, { recursive: true });
  const init = join(dir, "init.sql");
  writeFileSync(init, `select 'set role ${previous}'; create table items (id int)`);
  writeFileSync(join(dir, "20261212000000_read.sql"), `set local role ${reader}; select id from items`);
  writeFileSync(join(dir, "20261213000000_later.sql"), `set role ${previous}`);
  // The previous deployer can also be the login building the shadow.
  const builder = new URL(url);
  builder.username = previous;
  const shadows = [url, "", builder.href];
  const compare = (shadow: string) => {
    const config = join(root, ".reylo.yaml");
    if (shadow) writeFileSync(config, "shadow_url: ${SHADOW_URL}\n");
    else rmSync(config, { force: true });
    return reylo(root, ["analyze", "--sql", "select id from items", "--url", target.href, "--migration", "20261212000000_read"], { env: { SHADOW_URL: shadow, REYLO_NO_CACHE: "1" } });
  };
  for (const shadow of shadows) {
    const run = compare(shadow);
    assert.equal(run.status, 2, run.err || run.out);
    assert.match(run.err, /permission denied for table items/);
  }
  // A read-only role switch must not stop a comparison.
  writeFileSync(init, `set local role ${previous}; do $$ begin perform 1; end $$; reset role; create table items (id int); grant select on items to ${reader}`);
  const readOnly = compare(builder.href);
  assert.equal(readOnly.status, 0, readOnly.err || readOnly.out);
  // The builder and the project login must each keep their defaults,
  // including when a procedure creates the table.
  writeFileSync(init, `grant create on schema public to ${previous}; set local role "${previous}"; create table items (id int)`);
  for (const shadow of shadows) {
    const run = compare(shadow);
    assert.equal(run.status, 0, run.err || run.out);
  }
  writeFileSync(init, `grant create on schema public to ${previous}; set local role ${previous}; do $$ begin create table items (id int); end $$`);
  const procedural = compare(builder.href);
  assert.equal(procedural.status, 0, procedural.err || procedural.out);
  writeFileSync(init, "create table items (id int)");
  await sql.unsafe(`alter default privileges for role ${login} grant select on tables to ${reader}`);
  for (const shadow of shadows) {
    const run = compare(shadow);
    assert.equal(run.status, 0, run.err || run.out);
    assert.deepEqual(JSON.parse(run.out), { checked: 1, changes: [], unchecked: [] });
  }
  await sql.unsafe(`alter default privileges for role ${previous} revoke select on tables from ${reader}`);
  for (const initSql of [
    `create table items (id int); set local role ${previous}; select 1`,
    `set role ${previous}; select 1; reset role; create table items (id int)`,
  ]) {
    writeFileSync(init, initSql);
    const run = compare(builder.href);
    assert.equal(run.status, 0, run.err || run.out);
  }
});

for (const scoped of [false, true]) {
  test(`analyze preserves ${scoped ? "the order of schema defaults" : "schema grant authority without inheritance"} across shadow logins`, { skip: pgLive }, async (t) => {
    const { url, sql, drop } = await postgresDatabase("reylo_compare_schema");
    const database = new URL(url).pathname.slice(1);
    const login = `reylo_schema_login_${process.pid}`;
    const builder = `reylo_schema_builder_${process.pid}`;
    const reader = `reylo_schema_reader_${process.pid}`;
    t.after(async () => {
      try {
        await sql.unsafe(`alter database ${database} owner to current_user; drop schema if exists audit cascade; drop role ${login}, ${builder}, ${reader}`);
      } finally {
        await drop();
      }
    });
    await sql.unsafe(`
      create role ${login} login createdb ${scoped ? "inherit" : "noinherit"};
      create role ${builder} login createdb;
      create role ${reader};
      grant ${builder} to ${login};
    `);
    if (scoped) await sql.unsafe(`create schema audit authorization ${login}; alter default privileges for role ${login} in schema audit grant select on tables to ${reader}`);
    const target = new URL(url);
    target.username = login;
    const shadow = new URL(url);
    shadow.username = builder;
    const root = project();
    t.after(() => rmSync(root, { recursive: true, force: true }));
    const dir = join(root, "reylo", "migrations");
    mkdirSync(dir, { recursive: true });
    const setup = scoped ? "create schema audit; create table audit.events (n int)" : `grant create on schema public to ${reader}`;
    // A default on today's audit schema cannot predate its creation in init.
    const condition = scoped ? `not has_table_privilege('${reader}', 'audit.events', 'SELECT')` : `has_schema_privilege('${reader}', 'public', 'CREATE')`;
    writeFileSync(join(dir, "init.sql"), `create table items (id int); ${setup};`);
    writeFileSync(join(dir, "20261212000000_price.sql"), `do $$ begin if ${condition} then alter table items add price int; end if; end $$`);
    for (const builderUrl of [target.href, url, shadow.href]) {
      if (builderUrl !== target.href) writeFileSync(join(root, ".reylo.yaml"), "shadow_url: ${SHADOW_URL}\n");
      const run = reylo(root, ["analyze", "--sql", "select * from items", "--url", target.href, "--migration", "20261212000000_price"], { env: { SHADOW_URL: builderUrl, REYLO_NO_CACHE: "1" } });
      assert.equal(run.status, 0, run.err || run.out);
      assert.equal(JSON.parse(run.out).changes[0]?.columns[0].after.name, "price", run.out);
    }
    if (!scoped) {
      // The login gets USAGE through PUBLIC. A separate grant to the login
      // would leave public.items first on the search path after the revoke.
      await sql.unsafe(`alter role ${login} in database ${database} set search_path = public, local_schema`);
      writeFileSync(join(dir, "init.sql"), "create table public.items (id int); create schema local_schema; create table local_schema.items (id int)");
      writeFileSync(join(dir, "20261212000000_price.sql"), `set local role ${builder}; revoke usage on schema public from public; reset role; alter table items add price int`);
      const run = reylo(root, ["analyze", "--sql", "select * from local_schema.items", "--url", target.href, "--migration", "20261212000000_price"], { env: { SHADOW_URL: shadow.href, REYLO_NO_CACHE: "1" } });
      assert.equal(run.status, 0, run.err || run.out);
      assert.equal(JSON.parse(run.out).changes[0]?.columns[0].after.name, "price", run.out);
      // A database owner can still use public through pg_database_owner.
      await sql.unsafe(`alter database ${database} owner to ${login}; revoke usage on schema public from public`);
      const [access] = await sql`select has_schema_privilege(${login}, 'public', 'USAGE') as allowed`;
      assert.equal(access.allowed, true);
      writeFileSync(join(dir, "20261212000000_price.sql"), "revoke usage on schema public from public, pg_database_owner; alter table items add price int");
      const compare = (builderUrl: string) => reylo(root, ["analyze", "--sql", "select * from local_schema.items", "--url", target.href, "--migration", "20261212000000_price"], { env: { SHADOW_URL: builderUrl, REYLO_NO_CACHE: "1" } });
      for (const builderUrl of [target.href, url]) {
        const owner = compare(builderUrl);
        assert.equal(owner.status, 0, owner.err || owner.out);
        assert.equal(JSON.parse(owner.out).changes[0]?.columns[0].after.name, "price", owner.out);
      }
      const refused = compare(shadow.href);
      assert.equal(refused.status, 2, refused.out || refused.err);
      assert.match(refused.err, /ownership.*shadow_url/i);
      assert.equal(refused.out, "");
    }
  });
}

test("analyze resolves Postgres names through a separate shadow login", { skip: pgLive }, async (t) => {
  const { url, sql, drop } = await postgresDatabase("reylo_compare_shadow_path");
  const login = `reylo_reader_${process.pid}`;
  const builder = `reylo_builder_${process.pid}`;
  t.after(async () => {
    try {
      await sql.unsafe(`drop role if exists ${login}, ${builder}`);
    } finally {
      await drop();
    }
  });
  await sql.unsafe(`
    create role ${login} login;
    create role ${builder} login createdb;
    alter role ${login} set search_path = "tenant,one", public;
    alter role ${builder} set search_path = public;
  `);
  const target = new URL(url);
  target.username = login;
  const shadow = new URL(url);
  shadow.username = builder;
  const root = project();
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const dir = join(root, "reylo", "migrations");
  mkdirSync(dir, { recursive: true });
  writeFileSync(join(root, ".reylo.yaml"), "shadow_url: ${SHADOW_URL}\n");
  writeFileSync(join(dir, "init.sql"), `
    create schema "tenant,one"; create schema other; create schema ${login};
    create table "tenant,one".items (id int); create table other.items (id int);
    create table ${login}.items (id int); create table public.items (id int);
  `);
  writeFileSync(join(dir, "20261212000000_price.sql"), `
    alter table items add price int;
    alter table "tenant,one".items add via_login int;
    alter table other.items add via_url int;
    alter table ${login}.items add via_user int;
    alter table public.items add via_shadow int;
  `);
  const check = (schema: string) => {
    const run = reylo(root, ["analyze", "--sql", "select * from items", "--url", target.href, "--migration", "20261212000000_price"], { env: { SHADOW_URL: shadow.href, REYLO_NO_CACHE: "1" } });
    assert.equal(run.status, 0, run.err || run.out);
    const { columns } = JSON.parse(run.out).changes[0];
    assert.deepEqual(columns.map((c: { after: { name: string } }) => c.after.name), ["price", schema]);
  };
  // A schema absent from the target may still appear during replay.
  check("via_login");
  await sql.unsafe(`create schema "tenant,one"; create schema ${login}`);
  check("via_shadow");
  await sql.unsafe(`alter role ${login} reset search_path`);
  check("via_shadow");
  await sql.unsafe(`grant usage on schema ${login} to public`);
  check("via_user");
  target.searchParams.set("options", "-csearch_path=other,public");
  check("via_url");
  shadow.searchParams.set("options", "-csearch_path=public");
  check("via_shadow");
});

test("analyze ignores comments inside Postgres rows and JSON but keeps properties named comment and description", { skip: pgLive }, async (t) => {
  const { url, drop } = await postgresDatabase("reylo_compare_docs");
  t.after(drop);
  const root = project();
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const dir = join(root, "reylo", "migrations");
  mkdirSync(dir, { recursive: true });
  writeFileSync(join(dir, "init.sql"), "create table people (id int primary key, description text not null)");
  writeFileSync(join(dir, "20261212000000_doc.sql"), "comment on column people.description is 'Profile'");
  writeFileSync(join(dir, "20261213000000_rename.sql"), "alter table people rename column description to comment");
  writeFileSync(join(root, "row.sql"), "select p from people p");
  writeFileSync(join(root, "json.sql"), "select jsonb_agg(p) as people from people p");
  const compare = (name: string) => {
    const run = reylo(root, ["analyze", "row.sql", "json.sql", "--url", url, "--migration", name]);
    assert.equal(run.status, 0, run.err);
    return JSON.parse(run.out);
  };
  assert.deepEqual(compare("20261212000000_doc"), { checked: 2, changes: [], unchecked: [] });
  const { changes } = compare("20261213000000_rename");
  assert.equal(changes.length, 2);
  for (const { columns } of changes) {
    assert.match(JSON.stringify(columns[0].before), /"description"/);
    assert.match(JSON.stringify(columns[0].after), /"comment"/);
  }
});

test("analyze reports nullability changes and a lost column without changing the Postgres target", { skip: pgLive }, async (t) => {
  const { url, sql, drop } = await postgresDatabase("reylo_compare");
  t.after(drop);
  const root = project();
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const dir = join(root, "reylo", "migrations");
  mkdirSync(dir, { recursive: true });
  writeFileSync(join(dir, "init.sql"), "create table items (id int primary key, code text not null, name text)");
  writeFileSync(join(dir, "20261212000000_edit.sql"), "alter table items alter column code drop not null, drop column name; comment on column items.id is 'Identifier';");
  mkdirSync(join(root, "q"));
  writeFileSync(join(root, "q", "read.sql"), "select id, code from items");
  writeFileSync(join(root, "q", "write.sql"), "insert into items(id, code) values (:id, :code)");
  writeFileSync(join(root, "q", "broken.sql"), "select name from items");
  writeFileSync(join(root, "q", "invalid.sql"), "select missing from items");
  writeFileSync(join(root, "q", "unchanged.sql"), "select id from items");
  const run = reylo(root, ["analyze", "q", "--url", url, "--migration=20261212000000_edit.sql"]);
  assert.equal(run.status, 1, run.err);
  const { checked, changes, unchecked } = JSON.parse(run.out);
  assert.equal(checked, 3);
  assert.equal(changes.length, 2);
  for (const [change, slots] of [[changes[0], "columns"], [changes[1], "params"]]) {
    assert.equal(change[slots].length, 1);
    assert.equal(change[slots][0].index, 1);
    assert.equal(change[slots][0].before.nullable, undefined);
    assert.equal(change[slots][0].after.nullable, true);
  }
  assert.equal(unchecked[0].file, "q/broken.sql");
  assert.deepEqual(unchecked[0].before, []);
  assert.ok(unchecked[0].after.length);
  assert.equal(unchecked[1].file, "q/invalid.sql");
  assert.ok(unchecked[1].before.length && unchecked[1].after.length);
  assert.equal((await sql`select to_regclass('items') as relation`)[0]!.relation, null);
});

test("reylo run refuses SQLite parameters before running any inline SQL or file", () => {
  const root = project();
  const db = new DatabaseSync(join(root, "app.db"));
  try {
    db.exec("insert into users values (1, 'ada')");
    const inline = reylo(root, ["run", "delete from users where id = :id or :id is null"]);
    assert.equal(inline.status, 1);
    assert.match(inline.out + inline.err, /parameter ':id'/);
    writeFileSync(join(root, "seed.sql"), "delete from users; select :a, $b;");
    const file = reylo(root, ["run", "update users set name = 'changed'", "--file", "seed.sql"]);
    assert.equal(file.status, 1);
    assert.match(file.out + file.err, /seed\.sql[\s\S]*parameter ':a'/);
    for (const where of ["where id = :id", "where id = 2"]) {
      writeFileSync(join(root, "seed.sql"), `delete from users\0 ${where};`);
      const nul = reylo(root, ["run", "--file", "seed.sql"]);
      assert.equal(nul.status, 1);
      assert.match(nul.out + nul.err, /seed\.sql[\s\S]*NUL character/);
    }
    for (const format of ["json", "jsonl"]) {
      const result = reylo(root, ["run", "--format", format, "select 1", "delete from users where ? is null returning id"]);
      assert.deepEqual([result.status, result.out], [1, ""]);
      assert.match(result.err, /parameter '\?'/);
    }
    assert.deepEqual(db.prepare("select name from users").all().map((r) => r.name), ["ada"]);
    const quoted = reylo(root, ["run", "select '?1' as [@a], ':x' as a$b /* $x */ -- ?"]);
    assert.equal(quoted.status, 0, quoted.out + quoted.err);
  } finally {
    db.close();
  }
});

test("the migration commands and reylo run are the binary's, with their output and exit codes", () => {
  const root = project();
  const help = reylo(root, ["--help"]);
  assert.equal(help.status, 0, help.err);
  for (const usage of ["  migrate <command>", "  db <command>", "  run <sql>", "  lsp  "]) assert.ok(help.out.includes(usage), usage);
  // Plumbing a language's tooling runs is no command of a person's; the language server is, since a person names it in an editor's settings.
  assert.doesNotMatch(help.out, /\n  engine\b/);
  const migrate = reylo(root, ["migrate", "--help"]);
  assert.equal(migrate.status, 0, migrate.err);
  assert.match(migrate.out, /^Usage: reylo migrate <command> \[flags\]\n/);
  assert.match(migrate.out, /\n  history push  /);
  assert.doesNotMatch(migrate.out, /\n  (push|reset|wipe|introspect)  /);
  const dbHelp = reylo(root, ["db", "--help"]);
  assert.equal(dbHelp.status, 0, dbHelp.err);
  assert.match(dbHelp.out, /^Usage: reylo db <command> \[flags\]\n/);
  assert.match(dbHelp.out, /\n  introspect  /);
  assert.doesNotMatch(dbHelp.out, /\n  (init|new|dev|deploy|status|lock|history)\b/);
  // The docs show each help as it is, the CLI page's Rust lines where the docs show Rust (site/lib/rust-content.ts).
  // A checkout on Windows may write a page with CRLF line endings.
  for (const page of ["migrate-cli.mdx", "cli.mdx"]) {
    const text = readFileSync(join(import.meta.dirname, "..", "site", "content", "docs", page), "utf8").replaceAll("\r\n", "\n").replace(/^<\/?Rust>\n/gm, "");
    for (const block of page === "cli.mdx" ? [help.out, migrate.out, dbHelp.out] : [migrate.out, dbHelp.out]) assert.ok(text.includes(`\`\`\`terminal\n${block}\`\`\``), `${page}: ${block.split("\n")[0]}`);
  }
  const run = reylo(root, ["run", "insert into users (name) values ('ada')", "insert into users (name) values ('grace')"]);
  assert.equal(run.status, 0, run.err);
  const db = new DatabaseSync(join(root, "app.db"));
  assert.deepEqual({ ...db.prepare("select count(*) as n from users").get() }, { n: 2 });
  db.close();
  // What a statement returns is printed under it, and a change prints its line alone.
  const rows = reylo(root, ["run", "select id, name from users order by id", "update users set name = name"]);
  assert.equal(rows.status, 0, rows.err);
  assert.equal(rows.out, "✓ select id, name from users order by id\n  id  name\n  ──  ─────\n   1  ada\n   2  grace\n  Returned 2 rows\n✓ update users set name = name\n");
  // A flag's value after an `=` is its value, so that this runs on the database it names.
  const other = join(root, "other.db");
  // A SQLite file that isn't there is refused, never made, as the migrations' commands refuse it.
  const absent = reylo(root, ["run", `--url=sqlite:${other}`, "create table here (id integer)"]);
  assert.equal(absent.status, 1);
  assert.match(absent.out + absent.err, /There's no SQLite database at /);
  assert.ok(!existsSync(other));
  new DatabaseSync(other).close();
  assert.equal(reylo(root, ["run", `--url=sqlite:${other}`, "create table here (id integer)"]).status, 0);
  const elsewhere = new DatabaseSync(other);
  assert.deepEqual({ ...elsewhere.prepare("select count(*) as n from sqlite_schema where name = 'here'").get() }, { n: 1 });
  elsewhere.close();
  // With --format json or jsonl, standard output holds every row and nothing else, each value
  // the database's own text.
  assert.equal(reylo(root, ["run", "delete from users", "insert into users (name) values ('a,b'), ('say \"hi\"')"]).status, 0);
  const query = "select id, name, null as bio from users order by id";
  assert.deepEqual(reylo(root, ["run", "--format", "json", query]), { status: 0, out: '[{"id":"1","name":"a,b","bio":null},{"id":"2","name":"say \\"hi\\"","bio":null}]\n', err: "" });
  assert.equal(reylo(root, ["run", "--format=jsonl", query]).out, '{"id":"1","name":"a,b","bio":null}\n{"id":"2","name":"say \\"hi\\"","bio":null}\n');
  assert.equal(reylo(root, ["run", "--format", "json", "select x'00ff' as b"]).out, '[{"b":"\\\\x00ff"}]\n');
  // Each statement's rows are one JSON value, a statement that returns none prints nothing, and no row is left out.
  assert.equal(reylo(root, ["run", "--format", "json", "select 1 as a", "update users set name = name", "select id from users where false"]).out, '[{"a":"1"}]\n[]\n');
  const many = reylo(root, ["run", "--format", "jsonl", "with recursive n(x) as (select 1 union all select x + 1 from n where x < 60) select x from n"]);
  assert.equal(many.out, Array.from({ length: 60 }, (_, k) => `{"x":"${k + 1}"}\n`).join(""));
  // What goes wrong is said on standard error.
  const failed = reylo(root, ["run", "--format", "json", "select nope from users"]);
  assert.deepEqual([failed.status, failed.out], [1, ""]);
  assert.match(failed.err, /^✗ select nope from users\n  no such column: nope/);
  // Two columns of one name are no JSON object; the SQL runs as it does for a table, to its end.
  const twice = reylo(root, ["run", "--format", "json", "select 1 as id, 2 as id", "insert into users (name) values ('grace')"]);
  assert.deepEqual([twice.status, twice.out], [1, ""]);
  assert.equal(twice.err, "✗ select 1 as id, 2 as id\n  It ran, but two columns are named id, and a JSON object holds one. Give one an alias.\n");
  assert.equal(reylo(root, ["run", "--format", "jsonl", "select count(*) as n from users"]).out, '{"n":"3"}\n');
  const format = reylo(root, ["run", "--format", "xml", "select 1"]);
  assert.deepEqual([format.status, format.err], [2, "reylo run: --format takes table, json or jsonl, not xml (reylo run --help)\n"]);
  assert.match(reylo(root, ["migrate", "status", "--format", "json"]).err, /^reylo migrate status doesn't take --format/);
  const missing = reylo(root, ["run", "--file", "nope.sql"]);
  assert.equal(missing.status, 1);
  assert.match(missing.err, /^reylo run: no file nope\.sql\n/);
  assert.notEqual(reylo(root, ["migrate", "sideways"]).status, 0);
  // A flag a command doesn't take is refused, never passed over: this must not run deploy.
  const flag = reylo(root, ["migrate", "deploy", "--dev"]);
  assert.equal(flag.status, 2);
  assert.match(flag.err, /^reylo migrate deploy doesn't take --dev/);
  // A command of another group is named, the words being so near each other.
  const slip = reylo(root, ["migrate", "create", "add_bio"]);
  assert.equal(slip.status, 2);
  assert.match(slip.err, /^reylo migrate has no create: it's reylo migrate new\n/);
  assert.match(reylo(root, ["migrate", "push"]).err, /^reylo migrate has no push: it's reylo migrate history push, or reylo db push\n/);
  assert.match(reylo(root, ["db", "dev"]).err, /^reylo db has no dev: it's reylo migrate dev\n/);
  // With --json, a command that isn't one is the one JSON object too.
  for (const args of [["migrate", "create", "add_bio", "--json"], ["db", "deploy", "--json"]]) {
    const r = reylo(root, args);
    assert.equal(r.status, 2, args.join(" "));
    const out = JSON.parse(r.out);
    assert.equal(out.ok, false);
    assert.equal(out.exit, 2);
    assert.match(out.error, /^reylo (migrate|db)/);
  }
  for (const [args, said] of [[["db", "reset", "--force"], /reset doesn't take --force/], [["db", "wipe", "--drop", "users"], /wipe doesn't take --drop/], [["migrate", "dev", "--drop", "users.a"], /dev doesn't take --drop/], [["migrate", "deploy", "--schema", "x"], /deploy doesn't take --schema/], [["migrate", "deploy", "-f", "x.sql"], /deploy doesn't take --file/], [["migrate", "deploy", "dev"], /deploy doesn't take dev/], [["migrate", "new", "a", "b"], /new doesn't take b/], [["migrate", "new", "a", "--strict-checks", "--no-strict-checks"], /not both/], [["migrate", "deploy", "--no-strict-checks"], /deploy doesn't take --no-strict-checks/], [["run", "--bogus", "select 1"], /run doesn't take --bogus/], [["migrate", "dev", "--dir", "db"], /dev doesn't take --dir/], [["migrate", "status", "--offline"], /status doesn't take --offline/], [["migrate", "dev", "--dry-run"], /dev doesn't take --dry-run/], [["migrate", "history", "push", "--watch"], /history push doesn't take --watch/]] as const) {
    const r = reylo(root, [...args]);
    assert.equal(r.status, 2, args.join(" "));
    assert.match(r.err, said);
  }
  assert.match(reylo(root, ["migrate", "deploy", "--help"]).out, /^Usage: reylo migrate <command> \[flags\]\n/);
  assert.match(reylo(root, ["db", "push", "--help"]).out, /^Usage: reylo db <command> \[flags\]\n/);
});

test("reylo migrate init starts a project, and needs nothing in the project file", () => {
  const root = project();
  const refused = reylo(root, ["migrate", "deploy"]);
  assert.equal(refused.status, 1);
  assert.match(refused.err, /no reylo\/ directory here: start one with reylo migrate init, or set dir in \.reylo\.yaml/);
  const init = reylo(root, ["migrate", "init"]);
  assert.equal(init.status, 0, init.err + init.out);
  assert.match(init.out, /^✓ Initialized reylo\/ from \S+\n  reylo\/\n  ├── schema\.sql +this database's schema\n  ├── migrations\/\n  │   └── init\.sql +same schema, recorded as run here\n  └── reylo\.lock +the order the migrations run in\n$/);
  assert.equal(existsSync(join(root, ".reylo.yaml")), false);
  // With no more than that, every command runs on it.
  for (const args of [["migrate", "status"], ["migrate", "deploy", "--dry-run"], ["migrate", "deploy"], ["migrate", "history", "push"], ["migrate", "history", "pull"], ["db", "introspect"]]) {
    const r = reylo(root, args);
    assert.equal(r.status, 0, `${args.join(" ")}: ${r.err}${r.out}`);
  }
  // What db introspect prints is the schema init wrote, and it writes nothing. Into a pipe it is the
  // plain SQL alone: no colour, and no spinner on stderr.
  const introspected = reylo(root, ["db", "introspect"]);
  assert.equal(introspected.out, readFileSync(join(root, "reylo", "schema.sql"), "utf8"));
  assert.doesNotMatch(introspected.out, /\x1b/);
  assert.equal(introspected.err, "");
  // A key that has gone is refused, as any key the file can't have.
  writeFileSync(join(root, ".reylo.yaml"), "migrate:\n  lock: true\n");
  assert.notEqual(reylo(root, ["migrate", "status"]).status, 0);
  // Started once, it isn't started again.
  rmSync(join(root, ".reylo.yaml"));
  const again = reylo(root, ["migrate", "init"]);
  assert.equal(again.status, 1);
  assert.match(again.out, /^✗ This project is already initialized \(reylo\/schema\.sql exists\)\n/);
});

test("a schema migrate.schema declares takes schema.sql's place, its commands run by every command but a deploy", () => {
  const root = project();
  mkdirSync(join(root, "schema"));
  writeFileSync(join(root, "schema", "tables.sql"), "create table users (id integer primary key, name text not null);\n");
  writeFileSync(join(root, "schema", "generated.sql"), "");
  // The command leaves a mark, so that a deploy is seen to run none.
  // Each command reads the same on Windows, whose $(…) runs in Reylo's own shell.
  writeFileSync(join(root, ".reylo.yaml"), "migrate:\n  schema: $(echo ran > ran && cat schema/tables.sql schema/generated.sql)\n");
  const ran = join(root, "ran");
  const init = reylo(root, ["migrate", "init"]);
  assert.equal(init.status, 0, init.err + init.out);
  assert.match(init.out, /^✓ Initialized reylo\/ from \S+\n  reylo\/\n  ├── migrations\/\n  │   └── init\.sql +same schema, recorded as run here\n  └── reylo\.lock +the order the migrations run in\n/);
  assert.match(init.out, /The schema migrate\.schema names isn't checked against init\.sql yet/);
  assert.ok(!existsSync(join(root, "reylo", "schema.sql")), "init writes no schema.sql beside the declared one");
  assert.ok(!existsSync(ran), "init doesn't read the schema");
  // A change the command's output makes is the next migration's.
  writeFileSync(join(root, "schema", "generated.sql"), "create table posts (id integer primary key, title text not null);\n");
  const created = reylo(root, ["migrate", "new", "add_posts"]);
  assert.equal(created.status, 0, created.err + created.out);
  const [file] = readdirSync(join(root, "reylo", "migrations")).filter((f) => f.endsWith("_add_posts.sql"));
  assert.match(readFileSync(join(root, "reylo", "migrations", file!), "utf8"), /create table posts/i);
  const dev = reylo(root, ["migrate", "dev"]);
  assert.equal(dev.status, 0, dev.err + dev.out);
  const status = reylo(root, ["migrate", "status"]);
  assert.equal(status.status, 0, status.err + status.out);
  assert.match(status.out, /The migrations match migrate\.schema/);
  // A schema ahead of its migrations is the dry run's to refuse; a deploy runs no command, and runs.
  writeFileSync(join(root, "schema", "generated.sql"), "create table posts (id integer primary key, title text not null, body text);\n");
  rmSync(ran);
  const deploy = reylo(root, ["migrate", "deploy"]);
  assert.equal(deploy.status, 0, deploy.err + deploy.out);
  assert.ok(!existsSync(ran), "a deploy runs no command of migrate.schema's");
  const dry = reylo(root, ["migrate", "deploy", "--dry-run"]);
  assert.equal(dry.status, 1, dry.err + dry.out);
  assert.match(dry.out, /The schema is ahead of the migrations/);
  assert.ok(existsSync(ran));
  // The schema has one source: a schema.sql beside the key is refused by every command.
  writeFileSync(join(root, "reylo", "schema.sql"), "");
  const both = reylo(root, ["migrate", "status"]);
  assert.notEqual(both.status, 0);
  assert.match(both.err + both.out, /\.reylo\.yaml sets migrate\.schema, and reylo\/schema\.sql is here too/);
  rmSync(join(root, "reylo", "schema.sql"));
  // A command that fails, or prints nothing, is said so, by the key that runs it.
  writeFileSync(join(root, ".reylo.yaml"), "migrate:\n  schema: $(cat schema/missing.sql)\n");
  const failed = reylo(root, ["migrate", "new", "x"]);
  assert.equal(failed.status, 1);
  assert.match(failed.err + failed.out, /"migrate\.schema" runs `cat schema\/missing\.sql`, which exited with code 1/);
  writeFileSync(join(root, "schema", "empty.sql"), "");
  writeFileSync(join(root, ".reylo.yaml"), "migrate:\n  schema: $(cat schema/empty.sql)\n");
  const empty = reylo(root, ["migrate", "new", "x"]);
  assert.match(empty.err + empty.out, /which printed nothing/);
  // A schema of no SQL, as a variable set empty makes, is refused rather than read as dropping every table.
  writeFileSync(join(root, ".reylo.yaml"), "migrate:\n  schema: ${SCHEMA_SQL:-}\n");
  const blank = reylo(root, ["migrate", "new", "x"]);
  assert.equal(blank.status, 1);
  assert.match(blank.err + blank.out, /"migrate\.schema" declares no SQL/);
});

test("a deploy holds a migrate.schema of plain SQL to the lock, as it holds schema.sql", () => {
  const root = project();
  writeFileSync(join(root, ".reylo.yaml"), "migrate:\n  schema: create table users (id integer primary key, name text not null);\n");
  for (const args of [["migrate", "init"], ["migrate", "dev"]]) {
    const r = reylo(root, args);
    assert.equal(r.status, 0, `${args.join(" ")}: ${r.err}${r.out}`);
  }
  // A table added to the schema with no migration is refused, as an edit to schema.sql is.
  writeFileSync(join(root, ".reylo.yaml"), "migrate:\n  schema: |\n    create table users (id integer primary key, name text not null);\n    create table posts (id integer primary key);\n");
  const deploy = reylo(root, ["migrate", "deploy"]);
  assert.equal(deploy.status, 1, deploy.err + deploy.out);
  assert.match(deploy.out, /The schema changed since the lock was written/);
});

/** Every command that reads or writes the lock. */
const LOCK_COMMANDS = [["migrate", "init"], ["migrate", "new", "x"], ["migrate", "status"], ["migrate", "dev"], ["migrate", "deploy"], ["migrate", "deploy", "--dry-run"], ["migrate", "lock"], ["migrate", "history", "push"], ["migrate", "history", "pull"], ["db", "push"], ["db", "reset"]];

/** A project `reylo migrate init` started, with its lock moved to its name before 0.8.0, and what each command must leave of it. */
function oldLockProject() {
  const root = project();
  assert.equal(reylo(root, ["migrate", "init"]).status, 0);
  const lock = readFileSync(join(root, "reylo", "reylo.lock"), "utf8");
  rmSync(join(root, "reylo", "reylo.lock"));
  writeFileSync(join(root, "reylo", "reylo-lock.yaml"), lock);
  const files = () => readdirSync(join(root, "reylo"), { recursive: true }).map(String).filter((f) => !f.startsWith(".cache")).sort();
  return { root, lock, files };
}

test("every command that reads or writes the lock refuses it under its old name, rather than run with no lock", () => {
  const { root, files } = oldLockProject();
  const before = files();
  for (const args of LOCK_COMMANDS) {
    const r = reylo(root, args);
    assert.equal(r.status, 1, `${args.join(" ")}: ${r.err}${r.out}`);
    assert.match(r.out, /^✗ The lock still has its old name, reylo\/reylo-lock\.yaml\n[\s\S]*\n  Rename it in git:\n    git mv reylo\/reylo-lock\.yaml reylo\/reylo\.lock\n  Rename it in jj:\n    mv reylo\/reylo-lock\.yaml reylo\/reylo\.lock\n\nNothing was changed\.\n$/, args.join(" "));
    assert.deepEqual(files(), before, args.join(" "));
  }
  const json = JSON.parse(reylo(root, ["migrate", "deploy", "--json"]).out) as { ok: boolean; problems: { code: string; fixes: { commands: string[] }[] }[] };
  assert.equal(json.ok, false);
  assert.deepEqual(json.problems.map((p) => [p.code, p.fixes[0]!.commands]), [["lock-old-name", ["git mv reylo/reylo-lock.yaml reylo/reylo.lock"]]]);
  // Renamed, it is the lock.
  renameSync(join(root, "reylo", "reylo-lock.yaml"), join(root, "reylo", "reylo.lock"));
  const status = reylo(root, ["migrate", "status"]);
  assert.equal(status.status, 0, status.err + status.out);
});

test("every command that reads or writes the lock refuses a project that holds it under both names", () => {
  const { root, lock, files } = oldLockProject();
  writeFileSync(join(root, "reylo", "reylo.lock"), lock);
  const before = files();
  for (const args of LOCK_COMMANDS) {
    const r = reylo(root, args);
    assert.equal(r.status, 1, `${args.join(" ")}: ${r.err}${r.out}`);
    assert.match(r.out, /^✗ Both reylo\/reylo-lock\.yaml and reylo\/reylo\.lock exist\n[\s\S]*\n    git rm reylo\/reylo-lock\.yaml\n  Delete reylo\/reylo-lock\.yaml in jj:\n    rm reylo\/reylo-lock\.yaml\n\nNothing was changed\.\n$/, args.join(" "));
    assert.deepEqual(files(), before, args.join(" "));
  }
  assert.equal((JSON.parse(reylo(root, ["migrate", "status", "--json"]).out) as { problems: { code: string }[] }).problems[0]!.code, "lock-old-name");
});

test("reylo migrate init starts no project in the home directory, and passes over a package.json there", () => {
  const home = project();
  const refused = reylo(home, ["migrate", "init"], { env: { HOME: home, USERPROFILE: home } });
  assert.equal(refused.status, 1);
  assert.match(refused.err, /^reylo migrate: init won't write into your home directory: run it in your project's directory\n/);
  assert.equal(existsSync(join(home, "reylo")), false);
  // Below it, with no package.json of its own, a directory is its own project.
  const scratch = join(home, "scratch");
  mkdirSync(scratch);
  const init = reylo(scratch, ["migrate", "init", `--url=sqlite:${join(scratch, "dev.db")}`], { env: { HOME: home, USERPROFILE: home } });
  assert.equal(init.status, 0, init.err + init.out);
  assert.equal(existsSync(join(scratch, "reylo", "schema.sql")), true);
  assert.equal(existsSync(join(home, "reylo")), false);
});

test("reylo generate names its generators via -g, and needs the file to write", () => {
  const help = reylo(project(), ["generate", "--help"]);
  assert.equal(help.status, 0, help.err);
  assert.match(help.out, /^Usage: reylo generate \[<file\.sql \| directory \| 'glob'> \.\.\.\]\n {22}\[-g <name>\]\.\.\. \[--url <url>\]\n {7}reylo generate \[<file\.sql \| directory \| 'glob'> \.\.\.\]\n {22}-g <typescript \| rust-sqlx> --out <file> \[--url <url>\]\n {7}reylo generate \[<file\.sql \| directory \| 'glob'> \.\.\.\]/);
  assert.match(help.out, /\n  -g typescript {2,}/);
  assert.match(help.out, /\n  -g rust-sqlx {2,}/);
  const bare = reylo(project(), ["generate"]);
  assert.equal(bare.status, 2);
  assert.match(bare.err, /^reylo generate: no generators configured under `generators:` in /);
  const unknown = reylo(project(), ["generate", "-g", "kotlin"]);
  assert.equal(unknown.status, 2);
  assert.equal(unknown.err, "reylo generate: no generator kotlin: use typescript or rust-sqlx (reylo generate --help)\n");
  // Pre-`-g` positional generator spelling gives a migration hint.
  const oldTs = reylo(project(), ["generate", "typescript", ".", "--out", "q.ts"]);
  assert.equal(oldTs.status, 2);
  assert.match(oldTs.err, /`reylo generate typescript` is now `reylo generate -g typescript`/);
  const out = reylo(project(), ["generate", ".", "-g", "rust-sqlx"]);
  assert.equal(out.status, 2);
  assert.equal(out.err, "reylo generate: name the file to write with --out, as --out src/queries.rs (reylo generate --help)\n");
  // Combining -g with -- <command> or combining a built-in with another -g is refused.
  const mixed = reylo(project(), ["generate", "-g", "zod", "--", "node", "gen.ts"]);
  assert.equal(mixed.status, 2);
  assert.match(mixed.err, /cannot be combined with -g/);
  const multiBuiltin = reylo(project(), ["generate", "-g", "typescript", "-g", "zod", "--out", "q.ts"]);
  assert.equal(multiBuiltin.status, 2);
  assert.match(multiBuiltin.err, /built-in generator `typescript` cannot be combined/);
  // The TypeScript generator runs natively inside the reylo binary (engine/cli/src/ts_generate.rs).
  const typescript = reylo(project(), ["generate", "-g", "typescript", "--help"]);
  assert.equal(typescript.status, 0, typescript.err);
  assert.match(typescript.out, /^Usage: reylo generate <file\.sql \| directory \| 'glob'> \.\.\. -g typescript/);
});

test("reylo play is the playground's server, in JavaScript", () => {
  const help = reylo(project(), ["play", "--help"]);
  assert.equal(help.status, 0, help.err);
  assert.match(help.out, /^Usage: reylo play \[--port <n>\] \[--no-open\]/);
});

test("the reylo command names a binary it cannot find", () => {
  const missing = reylo(project(), ["--version"], { env: { REYLO_ENGINE_PATH: join(tmpdir(), "no-such-reylo") } });
  assert.equal(missing.status, 1);
  assert.match(missing.err, /^reylo: REYLO_ENGINE_PATH names .*no-such-reylo, which doesn't exist/);
});

test("a signal that stops the reylo command stops the binary, and the command reports it as a shell does", { skip: process.platform === "win32" && "Windows has no signals to pass on" }, async () => {
  // The engine's program waits on its standard input, so it ends only when the signal reaches it.
  const child = spawn(process.execPath, [CLI, "engine", "sqlite"], { env: ENV, stdio: ["pipe", "pipe", "inherit"] });
  const lines = createInterface({ input: child.stdout! });
  const answered = new Promise<string>((done) => lines.once("line", done));
  child.stdin!.write(`${JSON.stringify({ op: "ping" })}\n`);
  assert.match(await answered, /"status":"ok"/);
  const ended = new Promise<number | null>((done) => child.once("exit", (code) => done(code)));
  child.kill("SIGTERM");
  assert.equal(await ended, 128 + 15);
});
