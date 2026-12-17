import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { DatabaseSync } from "node:sqlite";
import { Session } from "../src/analyze.ts";
import { sqlModule } from "../src/loader.ts";
import { pgLive, mysqlLive, clickhouseLive, sqlserverLive, INDEX, MODULE, postgresDatabase, mysqlDatabase, clickhouseDatabase, sqlserverDatabase, closeSessions } from "./helpers.ts";

// A query's `.readOnly`: true only where the engine is certain the statement writes nothing. Each
// statement is built into a module, as a build step builds it.

async function readOnly(url: string, sql: string): Promise<boolean> {
  const root = mkdtempSync(join(tmpdir(), "reylo-read-only-"));
  writeFileSync(join(root, "package.json"), "{}");
  writeFileSync(join(root, ".env"), `DATABASE_URL=${url}\n`);
  const file = join(root, "q.sql");
  writeFileSync(file, sql);
  const { code } = await sqlModule(file, sql);
  const out = join(root, "q.mjs");
  writeFileSync(out, code.replace(`from "reylo/module"`, `from ${JSON.stringify(MODULE)}`));
  return (await import(pathToFileURL(out).href)).default.readOnly;
}

test("on Postgres, only a SELECT that sets off nothing volatile is read-only", { skip: pgLive }, async () => {
  const db = await postgresDatabase("read_only", `create table t (id int primary key, name text);
    create sequence s;
    create function reader() returns int stable language sql as 'select 1';
    create function next_turn() returns int stable language sql as 'select nextval(''s'')::int';
    create function writer() returns int language plpgsql as $$ begin insert into t values (1, 'x'); return 1; end $$;
    create function same(text, text) returns boolean language sql immutable as 'select $1 = $2';
    create operator === (leftarg = text, rightarg = text, function = same);
    create function same_now(text, text) returns boolean language sql volatile as 'select $1 = $2';
    create operator ==== (leftarg = text, rightarg = text, function = same_now);
    create view plain_view as select id from t;
    create view writing_view as select id, writer() as w from t;
    create table guarded (id int primary key);
    alter table guarded enable row level security;
    create policy guard on guarded using (writer() = 1);
    create view next_ids as select nextval('s') as id;
    create view next_ids_again as select id from next_ids;
    create view random_view as select random() as r, id from t;
    create table sequenced (id int primary key);
    alter table sequenced enable row level security;
    create policy sequenced_guard on sequenced using (nextval('s') > 0);
    create table guarded_by_view (id int primary key);
    alter table guarded_by_view enable row level security;
    create policy view_guard on guarded_by_view using (exists (select 1 from next_ids));
    create function step(int, int) returns int volatile language sql as 'select nextval(''s'')::int';
    create aggregate writing_sum(int) (sfunc = step, stype = int);
    create function pure_step(int, int) returns int immutable language sql as 'select $1 + $2';
    create aggregate pure_sum(int) (sfunc = pure_step, stype = int);
    create view aggregate_view as select writing_sum(id) as total from t;
    create function public.timeofday() returns text volatile language sql as 'select nextval(''s'')::text';
    create function touch(t) returns int language plpgsql as $$ begin perform nextval('s'); return 1; end $$;
    create function label(t) returns text stable language sql as 'select $1.name';
    create type addr as (street text, city text);
    create table people (id int primary key, home addr);
    create function stamp(addr) returns int language plpgsql as $$ begin perform nextval('s'); return 1; end $$;
    create function next_or(a bigint default nextval('s')) returns bigint stable language sql as 'select $1';
    create view locking_view as select id from t for update;
    create view locking_inside as select id from t where id in (select id from t for share);
    create table lock_guarded (id int primary key);
    alter table lock_guarded enable row level security;
    create policy lock_guard on lock_guarded using (exists (select 1 from t for update));
    create schema other;
    create function other.id() returns text language sql as 'select ''x''::text';
    create function id(text, text) returns text language sql as 'select $1';
    create function nanoid() returns text language sql as 'select ''x''::text';
    create table keyed (id text primary key default nanoid());
    create view xid_view as select txid_current() as x;
    create view document_view as select table_to_xml('writing_view', true, false, '') as d;
    create view default_view as select next_or() as n;
    create table codings (system text, code text);
    create table profiles (id int primary key, is_admin bool);
    create function is_admin(uid int) returns boolean language sql as 'select true';`);
  try {
    const cases: [string, boolean][] = [
      ["select id from t", true],
      ["select 1", true],
      ["select id, now(), lower(name) from t where id = 1", true],
      ["select random(), gen_random_uuid()", true],
      ["with a as (select id from t) select id from a", true],
      ["select id from t where name === 'x'", true],
      ["select id from t where name ==== 'x'", false],
      ["select id from plain_view", true],
      ["select id from writing_view", false],
      ["select id from guarded", false],
      ["insert into t values (1, 'x') returning id", false],
      ["update t set name = 'y'", false],
      ["delete from t", false],
      ["with a as (delete from t returning id) select id from a", false],
      ["select id from t for update", false],
      ["select nextval('s')", false],
      ["select set_config('a.b', 'c', false)", false],
      ["select pg_advisory_lock(1)", false],
      ["select writer()", false],
      ["select reader()", true],
      ["select * into t2 from t", false],
      ["select id from next_ids", false],
      ["select id from next_ids_again", false],
      ["select r from random_view", true],
      ["select id from sequenced", false],
      ["select id from guarded_by_view", false],
      ["select writing_sum(id) from t", false],
      ["select total from aggregate_view", false],
      ["select pure_sum(id), count(*) from t", true],
      ["select public.timeofday()", false],
      // A view or a policy is read wherever the statement names it, and a name a WITH query
      // shares is the table's where that query is not in scope.
      ["select (select array_agg(w) from writing_view)[1]", false],
      ["select 1 limit (select max(w) from writing_view)", false],
      ["values ((select max(w) from writing_view))", false],
      ["select case (select max(w) from writing_view) when 1 then 'a' end", false],
      ["select count(*) filter (where exists (select 1 from writing_view)) from t", false],
      ["select row_number() over (order by (select max(w) from writing_view)) from t", false],
      ["select array[(select max(w) from writing_view)]", false],
      ["select make_interval(days => (select max(w) from writing_view))", false],
      ["select id from guarded tablesample system (100)", false],
      ["with writing_view as (select * from writing_view) select id from writing_view", false],
      ["with a as (select id from writing_view), writing_view as (select 1 as id) select id from a", false],
      ["with writing_view as (select id from t) select id from writing_view", true],
      ["select (select max(id) from plain_view) limit (select count(*) from t)", true],
      // A field selection calls a function of its name where the row has no such column.
      ["select t.touch from t", false],
      ["select (t).touch from t", false],
      ["select (p.home).stamp from people p", false],
      ["select t.label, t.name from t", true],
      ["select ('s'::regclass).nextval", false],
      ["select x.nextval from to_regclass('s') x", false],
      ["select x.pg_advisory_lock from generate_series(1, 1) x", false],
      // A column is no call where one argument can call no function of its name, and a read runs
      // no column's default.
      ["select k.id from keyed k where k.id = 'x'", true],
      // A relation's column wins over a function of its name, as Postgres reads it.
      ["select c.system, c.code from codings c", true],
      ["select p.id, p.is_admin from profiles p", true],
      ["select public.profiles.is_admin from profiles", true],
      ["select new.is_admin as new_admin, old.is_admin as old_admin from profiles old join profiles new on new.id = old.id", true],
      // SELECT INTO creates its table, from the leftmost SELECT of a set operation too.
      ["select * into t3 from t union all select * from t", false],
      // An argument a call leaves out runs its default.
      ["select next_or()", false],
      ["select n from default_view", false],
      // A view or a policy that locks the rows it reads.
      ["select id from locking_view", false],
      ["select id from locking_inside", false],
      ["select id from lock_guarded", false],
      // Labelled stable over a body that calls a volatile function, which the key's lookup reads.
      ["select id from t where id = next_turn()", false],
      // Assigns the transaction an ID, though labelled stable.
      ["select txid_current()", false],
      ["select pg_current_xact_id()", false],
      ["select x from xid_view", false],
      // Runs a query of the table it names, whatever that calls.
      ["select d from document_view", false],
    ];
    for (const [sql, expected] of cases) assert.equal(await readOnly(db.url, sql), expected, sql);
  } finally {
    await db.drop();
    await closeSessions();
  }
});

test("on Postgres, a table a policy reads is read by a write, not written", { skip: pgLive }, async () => {
  const db = await postgresDatabase("read_only_policy", `create table members (id int primary key, note text not null unique);
    create function touch() returns trigger language plpgsql as $$ begin return new; end $$;
    create trigger touched before insert on members for each row execute function touch();
    create table docs (id int primary key);
    alter table docs enable row level security;
    create policy member on docs using (exists (select 1 from members));`);
  const root = mkdtempSync(join(tmpdir(), "reylo-read-only-"));
  writeFileSync(join(root, "package.json"), "{}");
  const session = await Session.open(root, { DATABASE_URL: db.url });
  try {
    const outcome = await session.analyze("insert into docs values (1) returning id", { store: false });
    assert.ok(outcome.ok, !outcome.ok ? outcome.message : "");
    const errors = JSON.stringify(outcome.analysis.errors);
    assert.ok(errors?.includes("docs_pkey"), `the write's own errors are named: ${errors}`);
    assert.ok(!errors.includes("members"), `a table the policy only reads is not written: ${errors}`);
  } finally {
    await session.close();
    await db.drop();
    await closeSessions();
  }
});

test("on MySQL, only a SELECT with no lock, no INTO, no variable and no function but MySQL's own is read-only", { skip: mysqlLive }, async () => {
  // A schema beside the statement's own, whose views and tables a view of this one reads.
  const elsewhere = await mysqlDatabase("read_only_elsewhere", "create table t (id int primary key); create view locking as select id from t where get_lock('b', 0) = 1;");
  const other = new URL(elsewhere.url).pathname.slice(1);
  const db = await mysqlDatabase("read_only", `create table t (id int primary key, name text); create function writer() returns int deterministic return 1; create function 2fa_verify(n int) returns int deterministic return n; create view locking_view as select get_lock('a', 0) as l, id from t; create view locking_again as select id from locking_view; create view plain_view as select id from t; create view far_plain as select id from ${other}.t; create view far_locking as select id from ${other}.locking; create view constant_view as select 1 as id;`);
  try {
    const cases: [string, boolean][] = [
      ["select id from t", true],
      ["select id, length(name) as n from t where id = 1", true],
      ["insert into t values (1, 'x')", false],
      // A WITH clause leads a write as well as a query.
      ["with x as (select 1 as id) delete from t where id in (select id from x)", false],
      ["with x as (select 1 as id) update t set name = 'y' where id in (select id from x)", false],
      ["with x as (select 1 as id) select id from x", true],
      ["select id from t for update", false],
      ["select id from t lock in share mode", false],
      ["select @a := 1", false],
      ["select get_lock('a', 0)", false],
      ["select writer()", false],
      ["select 2fa_verify(1)", false],
      // Words in strings and SQL's own keywords are no lock, INTO or assignment.
      ["select substring(name from 1 for 3) as s from t where name in ('lock', 'a:=b', \"into\")", true],
      ["select j.n from json_table('[1]', '$[*]' columns (n for ordinality)) j", true],
      ["select id from plain_view", true],
      ["select id from locking_view", false],
      ["select id from locking_again", false],
      // A table named by its schema, its own included, is one the catalog's walk does not reach.
      [`select id from ${new URL(db.url).pathname.slice(1)}.locking_view`, false],
      // A view of another schema's table reads it; one of another schema's view runs what that view calls.
      ["select id from far_plain", true],
      ["select id from far_locking", false],
      // A view that reads no table hides none.
      ["select id from constant_view", true],
      [`select id from ${other}.locking`, false],
      // The INTO of a set operation is its last SELECT's.
      ["select id from t union select id from t into @a", false],
    ];
    for (const [sql, expected] of cases) assert.equal(await readOnly(db.url, sql), expected, sql);
  } finally {
    await db.drop();
    await elsewhere.drop();
    await closeSessions();
  }
});

test("on ClickHouse, only a SELECT that reads tables ClickHouse stores, through views that do too, and calls nothing that reaches past them is read-only", { skip: clickhouseLive }, async () => {
  const db = await clickhouseDatabase("read_only", `create table t (id UInt64, name String) engine = MergeTree order by id;
    create table remote_rows (a String) engine = URL('http://127.0.0.1:9/rows.csv', CSV);
    create view plain_view as select id, name from t;
    create view remote_view as select a from remote_rows;
    create view nested_view as select id from plain_view;
    create table flags (on UInt8) engine = MergeTree order by tuple();
    create materialized view remote_feed to remote_rows as select name as a from t`);
  try {
    const cases: [string, boolean][] = [
      ["select id, upper(name) as n from t", true],
      ["select id from plain_view", true],
      ["select id from nested_view", true],
      ["select number from numbers(3)", true],
      ["select (select max(id) from t) as m", true],
      // A table whose engine reads a URL, read itself or through a view, and a table function that does.
      ["select a from remote_rows", false],
      ["select a from remote_view", false],
      ["select count() as n from url('http://127.0.0.1:9/x.csv', CSV, 'a String')", false],
      // A materialized view is read as its target is, a URL's here.
      ["select a from remote_feed", false],
      // merge() reads tables its arguments choose, a URL's among them.
      ["select a from merge(currentDatabase(), '^remote_rows$')", false],
      // A branch the data drops today, where a subquery's answer settles the choice.
      ["select if((select count() from flags) > 0, file(name), name) as result from t", false],
      ["insert into t (id, name) values (1, 'x')", false],
      ["delete from t where id = 1", false],
    ];
    for (const [sql, expected] of cases) assert.equal(await readOnly(db.url, sql), expected, sql);
  } finally {
    await db.drop();
    await closeSessions();
  }
});

test("on SQL Server, only a batch whose every statement only reads is read-only", { skip: sqlserverLive }, async () => {
  const db = await sqlserverDatabase("reylo_read_only", `create table t (id int primary key, name nvarchar(50)); create table u (id int); create table v (id int); create sequence s;
go
create view plain_view as select id from t;
go
create view locking_view as select id from t with (updlock);
go
create view secret_view with encryption as select id from t;
go
create synonym people for t;
go
create function names_of(@id int) returns table as return (select name from t where id = @id);
go
create function counted(@id int) returns int as begin return (select count(*) from t where id = @id); end
go`);
  try {
    const cases: [string, boolean][] = [
      ["select id from t", true],
      ["select id, name from t with (nolock) where id = 1", true],
      ["declare @n int = 1; select id from t where id = @n", true],
      ["insert into t (id, name) values (1, N'x')", false],
      ["with x as (select 1 as id) delete from t where id in (select id from x)", false],
      // SELECT INTO fills a table from any UNION, which nests its first arm deeper with each arm.
      ["select id into t2 from t union all select id from u union all select id from v", false],
      // A hint that holds its locks until the transaction ends.
      ["select id from t with (updlock, holdlock) where id = 1", false],
      ["select top 1 id from t with (updlock, readpast, rowlock) order by id", false],
      // A SET of an option stays on the connection after the batch.
      ["set nocount on; select id from t", false],
      ["set transaction isolation level serializable; select id from t", false],
      ["select next value for s as id", false],
      // A view, a synonym and a function read what they read; a view's hint that holds its locks
      // locks, and a body the server does not show may do anything.
      ["select id from plain_view", true],
      ["select id from people", true],
      ["select name from names_of(1)", true],
      ["select dbo.counted(1) as n", true],
      ["select id from locking_view", false],
      ["select id from secret_view", false],
    ];
    for (const [sql, expected] of cases) assert.equal(await readOnly(db.url, sql), expected, sql);
  } finally {
    await db.drop();
    await closeSessions();
  }
});

test("on MySQL, a view that reads what the session's account can't see is not read-only, and its type check keeps no lock it takes", { skip: mysqlLive }, async () => {
  // A definer's view of a schema the app's account holds no privilege on: information_schema hides
  // that schema's view, whose WHERE takes a named lock wherever MySQL folds it, its prepare included.
  const hidden = await mysqlDatabase("read_only_hidden", "create table jobs (id bigint primary key); create view claiming as select id from jobs where id = get_lock('reylo_hidden_view', 0);");
  const other = new URL(hidden.url).pathname.slice(1);
  const db = await mysqlDatabase("read_only_shown", `create table jobs (id bigint primary key); create view mixed as select j.id from jobs j join ${other}.claiming c on c.id = j.id;`);
  const own = new URL(db.url).pathname.slice(1);
  const account = `reylo_shown_${process.pid}`;
  await db.db.query(`create user '${account}'@'%'`);
  await db.db.query(`grant all on ${own}.* to '${account}'@'%'`);
  const url = new URL(db.url);
  url.username = account;
  url.password = "";
  try {
    assert.equal(await readOnly(url.href, "select id from mixed"), false);
    assert.equal(((await db.rows("select is_used_lock('reylo_hidden_view') as holder")) as { holder: unknown }[])[0]!.holder, null);
    assert.equal(await readOnly(url.href, "select id from jobs"), true);
  } finally {
    await closeSessions();
    await db.db.query(`drop user '${account}'@'%'`);
    await db.drop();
    await hidden.drop();
  }
});

test("on SQLite, a SELECT is read-only and a write is not", async () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-read-only-"));
  const path = join(root, "app.db");
  const db = new DatabaseSync(path);
  db.exec("create table t (id integer primary key, name text, data text); create virtual table docs using fts5 (body)");
  db.close();
  assert.equal(await readOnly(`file:${path}`, "select id from t"), true);
  assert.equal(await readOnly(`file:${path}`, "insert into t (name) values ('x') returning id"), false);
  // SQLite's own operators, functions and modules write nothing: JSON's arrows, a full-text search, a PRAGMA that reads the schema or checks the tables.
  for (const sql of ["select data ->> '$.a' as a, data -> 'b' as b from t", "select body from docs where docs match :q", "select t.id from t, json_each(t.data) j", "select name from pragma_table_info('t')", "select * from pragma_foreign_key_check"]) {
    assert.equal(await readOnly(`file:${path}`, sql), true, sql);
  }
  // PRAGMA optimize read as a table runs it, which may run ANALYZE; a function only the connection's SQLite has runs code the engine does not read.
  for (const sql of ["select * from pragma_optimize", "select * from pragma_optimize(0x10002)", "select load_extension('x') as e"]) {
    assert.equal(await readOnly(`file:${path}`, sql), false, sql);
  }
  await closeSessions();
});
