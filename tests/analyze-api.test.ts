// The root module's `analyze`: each statement's descriptor in Reylo Type Defs, the same as
// `reylo analyze` prints for it, from the database the project names or the one the caller does.
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { build } from "esbuild";
import { descriptor } from "../src/descriptor.ts";
import { engine, Unreachable, type Analysis } from "../src/engine.ts";
import type { Dialect as Database } from "../src/project.ts";
import { analyze, type TypeDefs } from "../src/index.ts";
import { nativeBinary } from "../src/native.ts";
import { clickhouseDatabase, clickhouseLive, mysqlAccount, mysqlDatabase, mysqlLive, pgLive, postgresDatabase, ROOT, sqlserverDatabase, sqlserverLive } from "./helpers.ts";

type StatementDescriptor = TypeDefs.StatementDescriptor;

/** What `reylo analyze --url <url> --sql <sql>` prints for one statement, run from a directory of its own. */
function cli(url: string, sql: string): StatementDescriptor {
  const cwd = mkdtempSync(join(tmpdir(), "reylo-analyze-cli-"));
  writeFileSync(join(cwd, "package.json"), "{}");
  const env = Object.fromEntries(Object.entries(process.env).filter(([name]) => name !== "DATABASE_URL" && name !== "REYLO_CONFIG"));
  const run = spawnSync(nativeBinary(), ["analyze", "--url", url, "--sql", sql, "--format", "json"], { cwd, env, encoding: "utf8" });
  assert.ok(run.status === 0 || run.status === 1, run.stderr);
  const { file: _, ...descriptor } = JSON.parse(run.stdout.trim().split("\n")[0]!);
  return descriptor;
}

/** A descriptor but the reads of its plan, which the command line makes for its warnings and the API doesn't make. */
function unplanned(d: StatementDescriptor): StatementDescriptor {
  if (!d.capabilities) return d;
  const { reads: _, ...capabilities } = d.capabilities;
  return { ...d, capabilities };
}

/** Each statement's descriptor from the API, checked against the command line's for it. */
async function same(url: string, statements: string[]): Promise<StatementDescriptor[]> {
  const found = await Promise.all(statements.map((sql) => analyze({ url, sql })));
  for (const [i, sql] of statements.entries()) assert.deepEqual(found[i], unplanned(cli(url, sql)), sql);
  return found;
}

function sqliteFile(setup: string): string {
  const file = join(mkdtempSync(join(tmpdir(), "reylo-analyze-api-")), "app.db");
  const db = new DatabaseSync(file);
  db.exec(setup);
  db.close();
  return file;
}

test("analyze returns a SQLite statement's descriptor in Reylo Type Defs, as reylo analyze prints it", async () => {
  const url = `file:${sqliteFile("create table users (id integer primary key, name text not null, email text)")}`;
  const [user, count, broken, untyped] = await same(url, ["-- One user, by id\nselect id, name, email from users where id = :id", "select count(*) as n from users", "select 'é🙂' as x, nope from users", "select 'é🙂' as x, :v as v, :w as w"]);
  const { result, ...rest } = user!;
  assert.deepEqual(rest, {
    $schema: "https://reylo.dev/typedefs/preview.json",
    dialect: { name: "sqlite", version: user!.dialect.version },
    sql: "-- One user, by id\nselect id, name, email from users where id = ?",
    kind: "select",
    comment: "One user, by id",
    params: [{ name: "id", type: { kind: "integer", bits: 64 } }],
    capabilities: { tables: { users: "read" } },
    diagnostics: [],
  });
  assert.equal(result.kind, "table");
  assert.equal(result.cardinality, "at_most_one");
  assert.deepEqual(result.columns.map((c) => [c.name, c.nullable ?? false]), [["id", false], ["name", false], ["email", true]]);
  assert.match(user!.dialect.version, /^3\.\d+\.\d+$/);
  assert.equal(count!.result.cardinality, "one");
  // A diagnostic's place counts UTF-16 units of the statement as written, past characters of two
  // to four bytes.
  assert.deepEqual(broken!.diagnostics.map((d) => [d.message, "select 'é🙂' as x, nope from users".slice(d.start, d.end)]), [["no such column: nope", "nope"]]);
  assert.deepEqual(broken!.result.columns, []);
  // A parameter nothing types is an error at its first use, as under the project file's default,
  // `allow_untyped_params: false`.
  assert.deepEqual(untyped!.diagnostics.map((d) => [d.message, "select 'é🙂' as x, :v as v, :w as w".slice(d.start, d.end)]), ["v", "w"].map((n) => [`Nothing in the statement gives the parameter :${n} a type; cast it, as in :${n}::text, or set allow_untyped_params: true in .reylo.yaml.`, `:${n}`]));
  // Plain data: JSON carries all of it.
  assert.deepEqual(JSON.parse(JSON.stringify(user)), user);
});

test("analyze rejects a URL of no database it reads, and a database it cannot reach", async () => {
  await assert.rejects(analyze({ url: "redis://localhost", sql: "select 1" }), /Cannot tell the database from the URL/);
  await assert.rejects(analyze({ url: "postgres://postgres@127.0.0.1:1/none", sql: "select 1" }), /^Error: Cannot reach the database/);
  await assert.rejects(analyze({ url: "file:app.db" } as never), TypeError);
});

test("analyze reads Postgres, its server's version, comments and the server's own error codes", { skip: pgLive }, async () => {
  const db = await postgresDatabase("reylo_analyze_api", "create type role as enum ('admin', 'member'); create table users (id int8 primary key, email varchar(255) not null, bio text, role role); comment on column users.bio is 'Shown on the profile page'");
  try {
    const [user, missing] = await same(db.url, ["select id, email, bio from users where id = :id", "select emial from users"]);
    const [{ server_version }] = await db.sql`show server_version`;
    assert.deepEqual(user!.dialect, { name: "postgres", version: server_version.split(" ")[0] });
    assert.equal(user!.sql, "select id, email, bio from users where id = $1");
    // An enum type is the same in every descriptor, whichever labels the statement leaves.
    const [listed, admins] = await same(db.url, ["select id, email from users order by id", "select role from users where role = 'admin'"]);
    assert.deepEqual(admins!.result.columns[0]!.type, { kind: "enum", type: { kind: "string" }, values: [{ value: "admin" }, { value: "member" }], label: "public.role" });
    // Rows that can be many say which columns identify them.
    assert.deepEqual([listed!.result.cardinality, listed!.result.unique], ["many", [["id"]]]);
    assert.deepEqual(user!.result.columns.map((c) => [c.name, c.type.kind, c.nullable ?? false, c.comment]), [["id", "integer", false, undefined], ["email", "string", false, undefined], ["bio", "string", true, "Shown on the profile page"]]);
    assert.deepEqual(missing!.diagnostics.map((d) => [d.code, "select emial from users".slice(d.start, d.end)]), [["42703", "emial"]]);
  } finally {
    await db.forceDrop();
  }
});

test("analyze says what a SQLite statement may do: the tables it reaches, through views, foreign keys and triggers", async () => {
  const url = `file:${sqliteFile(`
    create table users (id integer primary key autoincrement, name text not null);
    create table posts (id integer primary key, author_id integer not null references users on delete cascade, title text not null);
    create table likes (post_id integer not null references posts, at text);
    create table audit (what text);
    create view titles as select p.title, u.name from posts p join users u on u.id = p.author_id;
    create trigger audit_likes after insert on likes begin insert into audit (what) values ('like'); end;
    create table events (id integer primary key, autoincrement_hint text);
    create virtual table docs
using fts5(body);
  `)}`;
  const [read, view, inserted, deleted, triggered, begin, pragma, ddl, event, search, quoted, commented, indexed] = await same(url, [
    "select id, name from users where id = :id",
    "select title, name from titles",
    "insert into users (name) values (:name) returning id",
    "delete from users where id = :id",
    "insert into likes (post_id) values (:post)",
    "begin",
    "pragma foreign_keys = on",
    "create table more (id integer primary key)",
    "insert into events (autoincrement_hint) values (:hint)",
    "select body from docs",
    `pragma "user_version"`,
    "pragma user_version -- was = 3",
    "insert into docs (body) values (:body)",
  ]);
  assert.deepEqual(read!.capabilities, { tables: { users: "read" } });
  // A view reads the tables it is made of.
  assert.deepEqual(view!.capabilities, { tables: { posts: "read", titles: "read", users: "read" } });
  // An AUTOINCREMENT table's insert counts in sqlite_sequence.
  assert.deepEqual(inserted!.capabilities, { tables: { sqlite_sequence: "write", users: "write" } });
  // A foreign key's ON DELETE CASCADE deletes from the table that refers, whose own key's check reads the next.
  assert.deepEqual(deleted!.capabilities, { tables: { likes: "read", posts: "write", users: "write" } });
  // A trigger's body is not read: any table.
  assert.deepEqual(triggered!.capabilities, { tables: "unknown", ddl: true, session: true, external: true });
  assert.deepEqual(begin!.capabilities, { tables: {}, transaction: true });
  assert.deepEqual(pragma!.capabilities, { tables: {}, ddl: true, session: true });
  assert.deepEqual(ddl!.capabilities, { tables: "unknown", ddl: true });
  // What SQLite holds of each table decides, whatever its DDL's text spells: a column named like
  // the keyword is no AUTOINCREMENT, and a built-in module is one wherever its USING is written (at the start of a line here).
  assert.deepEqual(event!.capabilities, { tables: { events: "write" } });
  assert.deepEqual(search!.capabilities, { tables: { docs: "read" } });
  // A write to one also writes the tables that hold its index, which the statement does not name.
  assert.deepEqual(indexed!.capabilities, { tables: "unknown" });
  // A PRAGMA is the one SQLite reads, quoted or not, and a comment gives it no value.
  assert.deepEqual(quoted!.capabilities, { tables: {} });
  assert.deepEqual(commented!.capabilities, { tables: {} });
});

test("analyze says what a SQL Server batch may do: the tables it reaches, and what it does beyond their rows", { skip: sqlserverLive }, async () => {
  const db = await sqlserverDatabase("reylo_analyze_api_capabilities", `
    create table users (id int primary key, email nvarchar(100) not null);
    create table posts (id int primary key, author_id int not null references users (id) on delete cascade, title nvarchar(100));
    create table jobs (id int primary key, done bit not null default 0);
    create table audit (what nvarchar(100));
    create sequence tickets as int start with 1;
    create table queue (id int primary key, ticket int not null default (next value for tickets));
    create table prices (id int primary key, amount int, valid_from datetime2 generated always as row start, valid_to datetime2 generated always as row end, period for system_time (valid_from, valid_to)) with (system_versioning = on (history_table = dbo.prices_history));
    go
    create view titles as select p.title, u.email from dbo.posts p join dbo.users u on u.id = p.author_id;
    go
    create view locked_jobs as select id from dbo.jobs with (updlock);
    go
    create trigger jobs_audit on jobs after update as insert into dbo.audit (what) values ('job');
    go
    create synonym people for dbo.users;
    go
    create function post_count(@u int) returns int as begin return (select count(*) from dbo.posts where author_id = @u); end
    go
    create view secret with encryption as select id from dbo.users;
    go
    create view counted with schemabinding as select author_id, count_big(*) as n from dbo.posts group by author_id;
    go
    create unique clustered index ix_counted on counted (author_id);
    go
    create schema sec;
    go
    create function sec.allowed(@id int) returns table with schemabinding as return select 1 as ok from dbo.audit where @id > 0;
    go
    create table notes (id int primary key);
    go
    create security policy sec.notes_policy add filter predicate sec.allowed(id) on dbo.notes with (state = on);
    go
    create table members (id int primary key, email nvarchar(100) null);
    go
    create unique index ux_members_email on members (email) where email is not null;
    go
    create function member_count() returns int as begin return (select count(*) from dbo.members); end
    go
    alter table members add total as dbo.member_count();
    go
    create table boxes (id int primary key);
    go
    create function box_count() returns int as begin return (select count(*) from dbo.boxes with (updlock)); end
    go
    alter table boxes add n as dbo.box_count();
    go
    create table spots (id int primary key, g geography);
    go
    create view places as select id, g.STDistance(g) as d from dbo.spots;
    go
    create table docs (id int primary key, doc xml);
    go
    create view doc_ids as select id, doc.value('(/a/@id)[1]', 'int') as aid from dbo.docs;
    go
    create function as_owner(@u int) returns int with execute as owner as begin return (select count(*) from dbo.posts where author_id = @u); end
    go
    create table person (id int primary key) as node;
    go
    create table likes (since int) as edge;
    go
    alter table likes add constraint ec_likes connection (person to person) on delete cascade;
    go
  `);
  try {
    const [read, view, locked, triggered, cascaded, ticket, synonym, called, secret, history, deleted, filtered, set, begin, made, builtIn, otherDatabase, cycle, lockedCycle, methods, xmlMethods, owner, graph, aliased, hinted] = await same(db.url, [
      "select id, email from users where id = :id",
      "select title, email from titles",
      "select id from locked_jobs",
      "update jobs set done = 1 where id = :id",
      "delete from users where id = :id",
      "insert into queue (id) values (:id)",
      "select id from people",
      "select dbo.post_count(id) as n from users",
      "select id from secret",
      "update prices set amount = 1 where id = :id",
      "delete from posts where id = :id",
      "select id from notes",
      "set nocount on; select id from users",
      "begin tran; update audit set what = 'x'; commit",
      "select id into users_copy from users",
      "select value from string_split('a,b', ',')",
      "select number from master.dbo.spt_values",
      "select id, total from members where email = :e",
      "select id, n from boxes",
      "select id, d from places",
      "select id, aid from doc_ids",
      "select dbo.as_owner(1) as n",
      "delete from person where $node_id = :n",
      "update audit set what = :w from audit as audit",
      "with q as (select id from users) select id from q with (updlock)",
    ]);
    const tables = (t: Record<string, string>) => Object.fromEntries(Object.entries(t).map(([n, a]) => [`dbo.${n}`, a]));
    assert.deepEqual(read!.capabilities, { tables: tables({ users: "read" }) });
    // A view reads the tables it is made of, and a hint in its body that holds its locks locks them.
    assert.deepEqual(view!.capabilities, { tables: tables({ posts: "read", titles: "read", users: "read" }) });
    assert.deepEqual(locked!.capabilities, { tables: tables({ jobs: "readlock", locked_jobs: "read" }) });
    // A trigger's code is not read: any table, and anything at all.
    assert.deepEqual(triggered!.capabilities, { tables: "unknown", ddl: true, transaction: true, session: true, external: true });
    // ON DELETE CASCADE deletes from the table that refers, and so keeps up the indexed view over it.
    assert.deepEqual(cascaded!.capabilities, { tables: tables({ counted: "write", posts: "write", users: "write" }) });
    // A default that takes a sequence's next value writes the sequence.
    assert.deepEqual(ticket!.capabilities, { tables: tables({ queue: "write", tickets: "write" }) });
    assert.deepEqual(synonym!.capabilities, { tables: tables({ users: "read" }) });
    assert.deepEqual(called!.capabilities, { tables: tables({ posts: "read", users: "read" }) });
    // A body the server does not show may do anything a view may: read any table, or another server's.
    assert.deepEqual(secret!.capabilities, { tables: "unknown", external: true });
    // A system-versioned table keeps its old rows in its history table.
    assert.deepEqual(history!.capabilities, { tables: tables({ prices: "write", prices_history: "write" }) });
    // A write keeps up an indexed view over its table, and checks the key its foreign key refers to.
    assert.deepEqual(deleted!.capabilities, { tables: tables({ counted: "write", posts: "write", users: "read" }) });
    // A security policy's predicate reads what it reads, on every read of the table it filters.
    assert.deepEqual(filtered!.capabilities, { tables: tables({ audit: "read", notes: "read" }) });
    assert.deepEqual(set!.capabilities, { tables: tables({ users: "read" }), session: true });
    assert.deepEqual(begin!.capabilities, { tables: tables({ audit: "write" }), transaction: true });
    assert.deepEqual(made!.capabilities, { tables: tables({ users: "read", users_copy: "write" }), ddl: true });
    assert.deepEqual(builtIn!.capabilities, { tables: {} });
    assert.deepEqual(otherDatabase!.capabilities, { tables: "unknown", external: true });
    // A filtered index, and a computed column whose function reads its own table, read it once.
    assert.deepEqual(cycle!.capabilities, { tables: tables({ members: "read" }) });
    // A function a computed column calls that locks its own table locks it, through the cycle.
    assert.deepEqual(lockedCycle!.capabilities, { tables: tables({ boxes: "readlock" }) });
    // A column's method, which the catalog records as a name, reads nothing.
    assert.deepEqual(methods!.capabilities, { tables: tables({ places: "read", spots: "read" }) });
    assert.deepEqual(xmlMethods!.capabilities, { tables: tables({ doc_ids: "read", docs: "read" }) });
    // `execute as` names whom a function runs as, and executes nothing.
    assert.deepEqual(owner!.capabilities, { tables: tables({ posts: "read" }) });
    // A graph edge constraint's ON DELETE CASCADE deletes the edges.
    assert.deepEqual(graph!.capabilities, { tables: tables({ likes: "write", person: "write" }) });
    // An alias spelled as its table's name still names the table the statement writes.
    assert.deepEqual(aliased!.capabilities, { tables: tables({ audit: "write" }) });
    // A hint on a WITH query's name holds the locks of the tables it reads.
    assert.deepEqual(hinted!.capabilities, { tables: tables({ users: "readlock" }) });
    // A login that may not see every definition sees no security policy and no body: any table,
    // and anything a body may reach.
    const reader = new URL(db.url);
    reader.password = "Pw-Reader-2026x";
    reader.username = await db.login(reader.password);
    await db.pool.request().batch(`grant select on users to [${reader.username}]`);
    const [unseen] = await same(reader.href, ["select id from users"]);
    assert.deepEqual(unseen!.capabilities, { tables: "unknown", external: true });
  } finally {
    await db.drop();
  }
});

/** Which of `names`, each a table of one row whose marker is 1, a statement changes, in a transaction it rolls back. */
async function changedBy(db: Awaited<ReturnType<typeof sqlserverDatabase>>, sql: string, names: string[]): Promise<string[]> {
  const tx = new db.mssql.Transaction(db.pool);
  await tx.begin();
  try {
    await tx.request().query(sql);
    const { recordset } = await tx.request().query(names.map((t) => `select '${t}' as name where not exists (select 1 from ${t} where marker = 1)`).join(" union all "));
    return recordset.map((r: { name: string }) => r.name);
  } finally {
    await tx.rollback();
  }
}

test("analyze names the tables a SQL Server write changes, through the WITH query or the FROM item its target names", { skip: sqlserverLive }, async () => {
  const names = ["dbo.bans", "dbo.bill", "dbo.customers", "sales.customers"];
  const db = await sqlserverDatabase("reylo_analyze_api_scope", `create schema sales\ngo\n${names.map((t) => `create table ${t} (id int primary key, marker int not null); insert into ${t} values (1, 1);`).join("\n")}`);
  const statements: [string, Record<string, string>][] = [
    // A WITH query sees those before it alone: in `first`, a later one's name is the table's.
    ["with first as (select id, marker from customers), customers as (select id, marker from dbo.bill) update first set marker = marker + 1 where id = 1", { "dbo.bill": "read", "dbo.customers": "write" }],
    ["with first as (select id, marker from customers), customers as (select id, marker from first) delete from customers", { "dbo.customers": "write" }],
    ["with customers as (select id, marker from dbo.bill), last as (select id, marker from customers) update last set marker = 0", { "dbo.bill": "write" }],
    ["with customers as (select id, marker from dbo.bill) update dbo.customers set marker = 0", { "dbo.bill": "read", "dbo.customers": "write" }],
    ["with customers as (select id, marker from dbo.customers) update customers set marker = 0", { "dbo.customers": "write" }],
    // A recursive one's own name is itself, though a table has that name.
    ["with bans as ((select 1 as id union all select id + 1 from bans where id < 3)) delete from customers where id in (select id from bans)", { "dbo.customers": "write" }],
    // The FROM's names come before a WITH query's and the default schema's.
    ["with customers as (select id, marker from dbo.bill) delete customers from dbo.customers", { "dbo.bill": "read", "dbo.customers": "write" }],
    ["update customers set marker = 0 from sales.customers join dbo.bans b on b.id = sales.customers.id", { "dbo.bans": "read", "sales.customers": "write" }],
    ["update customers set marker = 0 from sales.customers c", { "dbo.customers": "write", "sales.customers": "read" }],
    // `C` is no table, so the target is the alias alone.
    ["update C set marker = 0 from customers c", { "dbo.customers": "write" }],
    ["declare @t table (id int, marker int); update C set marker = 0 from @t c", {}],
    // The statement sees those inside a parenthesized join.
    ["update customers set marker = 0 from (dbo.bill as customers join dbo.bans b on b.id = customers.id)", { "dbo.bans": "read", "dbo.bill": "write" }],
    ["delete x from (dbo.bans b join (dbo.bill as x join customers c on c.id = x.id) on b.id = x.id)", { "dbo.bans": "read", "dbo.bill": "write", "dbo.customers": "read" }],
  ];
  try {
    const found = await same(db.url, statements.map(([sql]) => sql));
    for (const [i, [sql, tables]] of statements.entries()) {
      assert.deepEqual(found[i]!.capabilities, { tables }, sql);
      assert.deepEqual(await changedBy(db, sql, names), names.filter((name) => tables[name] === "write"), sql);
    }
  } finally {
    await db.drop();
  }
});

test("analyze names both tables a SQL Server write may change where its FROM spells the target in another case", { skip: sqlserverLive }, async () => {
  const names = ["dbo.bans", "dbo.bill", "dbo.customers"];
  const setup = names.map((t) => `create table ${t} (id int primary key, marker int not null); insert into ${t} values (1, 1);`).join("\n");
  const statements = ["update customers set marker = 0", "delete customers"].map((write) => `${write} from (dbo.bill as Customers join dbo.bans b on b.id = Customers.id)`);
  // The alias is the target where the database ignores case, and the table where it doesn't.
  for (const [collation, target] of [["Latin1_General_100_CI_AS", "dbo.bill"], ["Latin1_General_100_CS_AS", "dbo.customers"]] as const) {
    const db = await sqlserverDatabase("reylo_analyze_api_case", setup, {}, collation);
    try {
      for (const { sql, capabilities } of await same(db.url, statements)) {
        assert.deepEqual(capabilities, { tables: { "dbo.bans": "read", "dbo.bill": "write", "dbo.customers": "write" } }, `${collation}: ${sql}`);
        assert.deepEqual(await changedBy(db, sql, names), [target], `${collation}: ${sql}`);
      }
    } finally {
      await db.drop();
    }
  }
});

// In `first`, `customers` is the table to some databases and the WITH query after it to others. Each server says which, by the row it returns.
const FORWARD = "with first as (select id from customers), customers as (select id from bill) select id from first";
const TWO_TABLES = "create table customers (id int primary key); insert into customers values (1); create table bill (id int primary key); insert into bill values (2);";
type Scoped = { url: string; rows: () => Promise<readonly object[]>; drop: () => Promise<unknown> };
const SCOPES: [string, string | false, () => Promise<Scoped>][] = [
  ["SQLite", false, async () => {
    const file = sqliteFile(TWO_TABLES);
    const db = new DatabaseSync(file);
    return { url: `file:${file}`, rows: async () => db.prepare(FORWARD).all(), drop: async () => db.close() };
  }],
  ["Postgres", pgLive, async () => {
    const db = await postgresDatabase("reylo_analyze_api_forward", TWO_TABLES);
    return { url: db.url, rows: () => db.sql.unsafe(FORWARD), drop: db.forceDrop };
  }],
  ["MySQL", mysqlLive, async () => {
    const db = await mysqlDatabase("reylo_analyze_api_forward", TWO_TABLES);
    return { url: db.url, rows: () => db.rows(FORWARD), drop: db.drop };
  }],
  ["SQL Server", sqlserverLive, async () => {
    const db = await sqlserverDatabase("reylo_analyze_api_forward", TWO_TABLES);
    return { url: db.url, rows: async () => (await db.pool.request().query(FORWARD)).recordset, drop: db.drop };
  }],
  ["ClickHouse", clickhouseLive, async () => {
    const db = await clickhouseDatabase("reylo_analyze_api_forward", TWO_TABLES.replaceAll("primary key)", ") engine = MergeTree order by id").replaceAll("; ", ";\n"));
    return { url: db.url, rows: async () => (await db.client.query({ query: FORWARD, format: "JSONEachRow" })).json(), drop: db.drop };
  }],
];
for (const [name, skip, made] of SCOPES) {
  test(`analyze names the tables ${name} reads where a WITH query names a later one`, { skip }, async () => {
    const db = await made();
    try {
      const [found] = await same(db.url, [FORWARD]);
      const tables = Object.keys(found!.capabilities!.tables).map((table) => table.split(".").at(-1));
      const [row] = (await db.rows()) as { id: number }[];
      assert.deepEqual(tables, row!.id === 1 ? ["bill", "customers"] : ["bill"]);
    } finally {
      await db.drop();
    }
  });
}

test("analyze says what a SQLite statement reaches past the tables it names: a PRAGMA read as a table, a module that reads every page, a function of the host's", async () => {
  const url = `file:${sqliteFile(`
    create table t (id integer primary key, name text, data text);
    create index t_name on t (name);
    create virtual table docs using fts5(body);
  `)}`;
  const [optimize, optimized, checked, info, stat, arrow, search, extension] = await same(url, [
    "select * from pragma_optimize",
    "select * from pragma_optimize(0x10002)",
    "select * from pragma_foreign_key_check",
    "select name from pragma_table_info('t')",
    "select name, pageno from dbstat",
    "select data ->> '$.a' as a from t",
    "select body from docs where docs match :q",
    "select load_extension('x') as e",
  ]);
  // A PRAGMA read as a table runs the PRAGMA: optimize may run ANALYZE, which writes sqlite_stat1, and a check reads every table.
  assert.deepEqual(optimize!.capabilities, { tables: "unknown", ddl: true });
  assert.deepEqual(optimized!.capabilities, { tables: "unknown", ddl: true });
  assert.deepEqual(checked!.capabilities, { tables: "unknown" });
  assert.deepEqual(info!.capabilities, { tables: {} });
  // dbstat reads every table's pages.
  assert.deepEqual(stat!.capabilities, { tables: "unknown" });
  // SQLite's own operators and modules reach no further than the tables the statement names.
  assert.deepEqual(arrow!.capabilities, { tables: { t: "read" } });
  assert.deepEqual(search!.capabilities, { tables: { docs: "read" } });
  // A function only the connection's SQLite has runs code the engine does not read.
  assert.deepEqual(extension!.capabilities, { tables: "unknown", ddl: true, session: true, external: true });
});

test("analyze says a SQLite write runs the functions its tables' schemas call, through a foreign key's action too", async () => {
  const file = join(mkdtempSync(join(tmpdir(), "reylo-analyze-api-")), "app.db");
  const db = new DatabaseSync(file);
  db.function("slugify", { deterministic: true }, (name) => String(name).toLowerCase());
  db.exec(`
    create table parent (id integer primary key);
    create table child (id integer primary key, name text, parent_id integer references parent on delete cascade);
    create index child_slug on child (slugify(name));
    create table ids (id text default (app_id()), n integer);
  `);
  db.close();
  const [cascaded, deleted, read, defaulted] = await same(`file:${file}`, [
    "delete from parent where id = :id",
    "delete from child where id = :id",
    "select name from child where name = :name",
    "insert into ids (n) values (:n)",
  ]);
  const unread = { tables: "unknown", ddl: true, session: true, external: true };
  // Deleting a row finds its index entry, whose key calls the application's slugify.
  assert.deepEqual(deleted!.capabilities, unread);
  assert.deepEqual(cascaded!.capabilities, unread);
  assert.deepEqual(read!.capabilities, { tables: { child: "read" } });
  // A DEFAULT that calls a function no SQLite here has still lets the INSERT prepare.
  assert.deepEqual(defaulted!.diagnostics, []);
  assert.deepEqual(defaulted!.capabilities, unread);
});

test("analyze says a SQLite delete runs the defaults and CHECKs of the rows a key's action updates, its own table's too", async () => {
  const file = join(mkdtempSync(join(tmpdir(), "reylo-analyze-api-")), "app.db");
  const db = new DatabaseSync(file);
  db.function("app_valid", { deterministic: true }, (data) => (data === null ? 0 : 1));
  db.exec(`
    create table node (id integer primary key, parent_id integer default (app_root()) references node (id) on delete set default);
    create table parent (id integer primary key);
    create table child (id integer primary key, parent_id integer references parent on delete cascade, data text check (app_valid(data)));
    create table logs (what text);
    create table audit (what text);
    create trigger audited after insert on logs begin insert into audit (what) values (new.what); end;
  `);
  db.close();
  const [reset, cascaded, triggered] = await same(`file:${file}`, ["delete from node where id = :id", "delete from parent where id = :id", "insert into logs (what) select name from dbstat"]);
  // Deleting a node sets its children's parent_id to the default, which calls app_root().
  assert.deepEqual(reset!.capabilities, { tables: "unknown", ddl: true, session: true, external: true });
  // A delete that cascades runs no CHECK of the rows it deletes.
  assert.deepEqual(cascaded!.capabilities, { tables: { child: "write", parent: "write" } });
  // A trigger on the table written runs code the engine does not read, though dbstat's read names no table.
  assert.deepEqual(triggered!.capabilities, { tables: "unknown", ddl: true, session: true, external: true });
});

test("analyze says what a Postgres statement may do: the tables it reaches, and what it does beyond their rows", { skip: pgLive }, async () => {
  const db = await postgresDatabase("reylo_analyze_api_capabilities", `
    create table users (id int8 primary key generated always as identity, email text not null);
    create table posts (id int8 primary key generated always as identity, author_id int8 not null references users on delete cascade, title text not null);
    create table jobs (id int8 primary key, done bool not null default false);
    create table audit (what text);
    create view titles as select p.title, u.email from posts p join users u on u.id = p.author_id;
    create function log_job() returns trigger language plpgsql as $$ begin insert into audit (what) values ('job'); return new; end $$;
    create trigger jobs_audit after update on jobs for each row execute function log_job();
    create sequence tickets;
    create schema a;
    create table a.b (id int primary key);
    create table "a.b" (id int primary key, note text);
    create trigger dotted_audit after insert on "a.b" for each row execute function log_job();
    create sequence fallback;
    create table owners (id int8 primary key);
    create table pets (id int8 primary key, owner_id int8 default nextval('fallback') references owners on update set default);
    create table queue (id int8 primary key, ticket int8 default nextval('tickets'), note text);
    create sequence dom_ids;
    create domain dom_id as int8 default nextval('dom_ids');
    create table dommed (id dom_id, note text);
    create table domless (id dom_id default 1, note text);
    create schema auth;
    create function auth.email() returns text stable language sql as 'select ''x''::text';
    create table slots (id int8 primary key, remaining int8 not null);
    create table bookings (slot_id int8 not null);
    alter table bookings enable row level security;
    create policy booked on bookings for insert with check ((select remaining > 0 from slots s where s.id = slot_id for update));
    create view document as select table_to_xml('audit', true, false, '') as d;
    create table legacy (id int8 default nextval(('public.tickets'::text)::regclass), note text);
    create table counters (id int8 primary key, nextval int8, stamp int8);
    create view open_jobs as select id from jobs where not done for update;
    create function audited() returns int language plpgsql as $$ begin insert into audit (what) values ('read'); return 1; end $$;
    create view audited_jobs as select id, audited() as a from jobs;
    create function stamp(jobs) returns int language plpgsql as $$ begin insert into audit (what) values ('stamp'); return 1; end $$;
    create table hubs (id int8 primary key);
    create table spokes (id int8 primary key, hub_id int8 references hubs on delete cascade);
    alter table hubs add column spoke_id int8 references spokes on delete cascade;
    create view hub_names as select id from hubs;
  `);
  try {
    const [read, view, inserted, deleted, locked, triggered, ticket, set, begin, notify, ddl, dottedRead, dottedWrite, schemaWrite, rehomed, retried, merged, domained, lockingView, hidden, shadowed, stamped, jobs, called, xid, into, domless, qualified, booked, document, scalar, legacy, counter, returned, crossed] = await same(db.url, [
      "select id, email from users where id = :id",
      "select title, email from titles",
      "insert into users (email) values (:email) returning id",
      "delete from users where id = :id",
      "select id from jobs where not done for update",
      "update jobs set done = true where id = :id",
      "select nextval('tickets') as n",
      "select set_config('app.user', :user::text, false)",
      "begin",
      "select pg_notify('jobs', :what::text)",
      "create table more (id int primary key)",
      `select id from "a.b"`,
      `insert into "a.b" (id) values (:id)`,
      "insert into a.b (id) values (:id)",
      "update owners set id = :id where id = :old",
      "update queue set (ticket, note) = (default, 'retry') where id = :id",
      "merge into queue q using (select :id::int8 as id) s on q.id = s.id when matched then update set ticket = default",
      "insert into dommed (note) values (:note)",
      "select id from open_jobs",
      "values ((select max(a) from audited_jobs))",
      "with audited_jobs as (select * from audited_jobs) select id from audited_jobs",
      "select j.stamp from jobs j",
      "select id from jobs",
      "select ('tickets'::regclass).nextval",
      "select txid_current()",
      "select * into jobs_copy from jobs union all select * from jobs",
      "insert into domless (note) values (:note)",
      "select u.email from users u",
      "insert into bookings (slot_id) values (:slot::int8)",
      "select d from document",
      "select x.pg_terminate_backend from unnest(array[1]) x",
      "insert into legacy (note) values (:note)",
      "select c.nextval, nextval('tickets') as n from counters c",
      "insert into counters (id, stamp) values (:id, 1) on conflict (id) do update set stamp = excluded.stamp + counters.nextval",
      "with gone as (delete from spokes where id = :id returning hub_id) select h.id from hub_names h join gone on gone.hub_id = h.id",
    ]);
    assert.deepEqual(read!.capabilities, { tables: { "public.users": "read" } });
    // A view reads the tables it is made of.
    assert.deepEqual(view!.capabilities, { tables: { "public.posts": "read", "public.titles": "read", "public.users": "read" } });
    // An identity column's sequence is written by the insert.
    assert.deepEqual(inserted!.capabilities, { tables: { "public.users": "write", "public.users_id_seq": "write" } });
    // ON DELETE CASCADE deletes from the table that refers, and the key's check locks the rows it reads.
    assert.deepEqual(deleted!.capabilities, { tables: { "public.posts": "write", "public.users": "write" } });
    assert.deepEqual(locked!.capabilities, { tables: { "public.jobs": "readlock" } });
    // A trigger's body is not read: any table, and anything a function may do but end the transaction.
    assert.deepEqual(triggered!.capabilities, { tables: "unknown", ddl: true, session: true, external: true });
    assert.deepEqual(ticket!.capabilities, { tables: { "public.tickets": "write" } });
    assert.deepEqual(set!.capabilities, { tables: {}, session: true });
    assert.deepEqual(begin!.capabilities, { tables: {}, transaction: true });
    assert.deepEqual(notify!.capabilities, { tables: {}, external: true });
    // DDL sets off any event trigger, whose code is not read.
    assert.deepEqual(ddl!.capabilities, { tables: "unknown", ddl: true, session: true, external: true });
    // A dot inside a quoted name is part of it: "a.b" is its own table, never the table b of the schema a, so its write sets off its trigger.
    assert.deepEqual(dottedRead!.capabilities, { tables: { 'public."a.b"': "read" } });
    assert.deepEqual(dottedWrite!.capabilities, { tables: "unknown", ddl: true, session: true, external: true });
    assert.deepEqual(schemaWrite!.capabilities, { tables: { "a.b": "write" } });
    // ON UPDATE SET DEFAULT runs the referring column's default, which writes its sequence.
    assert.deepEqual(rehomed!.capabilities, { tables: { "public.fallback": "write", "public.owners": "write", "public.pets": "write" } });
    // A DEFAULT in a row of an UPDATE's or in a MERGE's UPDATE runs the column's default too.
    assert.deepEqual(retried!.capabilities, { tables: { "public.queue": "write", "public.tickets": "write" } });
    assert.deepEqual(merged!.capabilities, { tables: { "public.queue": "write", "public.tickets": "write" } });
    // A column with no default of its own takes its domain's, which writes its sequence.
    assert.deepEqual(domained!.capabilities, { tables: { "public.dom_ids": "write", "public.dommed": "write" } });
    // A view that locks the rows it reads locks them for a read of it.
    assert.deepEqual(lockingView!.capabilities, { tables: { "public.jobs": "readlock", "public.open_jobs": "readlock" } });
    // A view read in any clause, or under a WITH query's name where that query is not in scope, runs what it calls.
    const unread = { tables: "unknown", ddl: true, session: true, external: true };
    assert.deepEqual(hidden!.capabilities, unread);
    assert.deepEqual(shadowed!.capabilities, unread);
    // A field selection calls the function of its name, and a table a function takes the rows of is read alone where none is called.
    assert.deepEqual(stamped!.capabilities, unread);
    assert.deepEqual(jobs!.capabilities, { tables: { "public.jobs": "read" } });
    assert.deepEqual(called!.capabilities, { tables: "unknown" });
    assert.deepEqual(xid!.capabilities, { tables: {} });
    // SELECT INTO creates its table, from the leftmost SELECT of a set operation too.
    assert.equal(into!.kind, "other");
    assert.deepEqual(into!.capabilities, unread);
    assert.deepEqual(domless!.capabilities, { tables: { "public.domless": "write" } });
    // A column is no call of a function of its name that takes no row, as auth.email() is.
    assert.deepEqual(qualified!.capabilities, { tables: { "public.users": "read" } });
    // A write runs the WITH CHECK of the policies of its table, which here locks the slot it reads.
    assert.deepEqual(booked!.capabilities, { tables: { "public.bookings": "write", "public.slots": "readlock" } });
    // A view that runs a query of a table it names in text may run anything.
    assert.deepEqual(document!.capabilities, unread);
    // A function in FROM that returns one value is that value under its alias, which column notation passes to the function of its name.
    assert.deepEqual(scalar!.capabilities, { tables: {}, external: true });
    // A default that names its sequence in text writes one the catalog cannot say ahead of the run.
    assert.deepEqual(legacy!.capabilities, { tables: "unknown" });
    // A column of the name is no call of the sequence function.
    assert.deepEqual(counter!.capabilities, { tables: { "public.counters": "read", "public.tickets": "write" } });
    // The row an insert proposes is its table's, whose columns win over a function of their name.
    assert.deepEqual(returned!.capabilities, { tables: { "public.counters": "write" } });
    // A table a read reaches through a view and a write through a cascade, around a cycle of foreign keys, is written.
    assert.deepEqual(crossed!.capabilities, { tables: { "public.hub_names": "read", "public.hubs": "write", "public.spokes": "write" } });
  } finally {
    await db.forceDrop();
  }
});

test("reylo analyze says each read of a Postgres statement's plan, and tells none from no word on them", { skip: pgLive }, async () => {
  const db = await postgresDatabase("reylo_analyze_reads", `
    create table orgs (id int primary key, name text not null);
    create table invoices (id int primary key, org_id int not null references orgs on delete cascade, cents int not null, created_at timestamptz not null default now(), deleted_at timestamptz);
    create function total(org int) returns bigint language sql stable as 'select sum(cents) from invoices where org_id = org';
    create table shards (id int, sh int, primary key (id, sh)) partition by list (sh);
    create table shards_1 partition of shards for values in (1);
    create table shards_2 partition of shards for values in (2);
    create table pinned (id int primary key, shard_id int, sh int, foreign key (shard_id, sh) references shards_1 on delete cascade);
    create table teams (id int, org_id int, label text, primary key (id, org_id)) partition by list (org_id);
    create table teams_1 partition of teams for values in (1);
    create table members (id int primary key, team_id int, org_id int, foreign key (team_id, org_id) references teams on delete cascade);
  `);
  const reads = (sql: string) => cli(db.url, sql).capabilities?.reads?.map(({ table, conditions }) => [table, ...conditions.map((c) => c.sql)]);
  try {
    assert.deepEqual(cli(db.url, "select id from invoices where org_id = :org_id").capabilities!.reads, [{ table: "public.invoices", conditions: [{ sql: "org_id = :org_id", column: "org_id", op: "=", param: "org_id" }] }]);
    // A subquery's result, which Postgres before 17 writes as it writes a parameter, is never taken for one.
    const computed = cli(db.url, "select id from invoices where org_id = (select max(id) from orgs where id <> :org_id)").capabilities!.reads!;
    assert.equal(computed.filter((r) => r.table === "public.invoices").flatMap((r) => r.conditions).some((c) => c.param !== undefined), false);
    // A cast that loses some of the value leaves its column unsaid.
    assert.deepEqual(cli(db.url, "select id from invoices where created_at::date = :day").capabilities!.reads![0]!.conditions, [{ sql: "(created_at)::date = :day" }]);
    // An upsert changes a row only its conflict finds.
    assert.deepEqual(reads("insert into invoices (id, org_id, cents) values (:id, :org_id, :cents) on conflict (id) do update set cents = excluded.cents"), [["public.invoices"]]);
    assert.deepEqual(reads("insert into invoices (id, org_id, cents) values (:id, :org_id, :cents) on conflict (id) do update set cents = excluded.cents where invoices.org_id = :org_id"), [["public.invoices", "org_id = :org_id"]]);
    // A cascade changes rows no read reaches, so there is no word on the reads, beside a read of the same table too.
    assert.deepEqual(cli(db.url, "delete from orgs where id = :id").capabilities, { tables: { "public.invoices": "write", "public.orgs": "write" } });
    assert.equal(reads("delete from orgs where id = :org_id and not exists (select 1 from invoices where org_id = :org_id and deleted_at is null)"), undefined);
    assert.equal(reads("with gone as (delete from orgs where id = :id returning id) insert into orgs (id, name) select id + 1, 'x' from gone"), undefined);
    // An update fires no delete action, nor an update action unless it sets a column the key refers to.
    assert.deepEqual(reads("update orgs set name = :name where id = :id"), [["public.orgs", "id = :id"]]);
    assert.deepEqual(reads("update orgs set id = :new where id = :id"), [["public.orgs", "id = :id"]]);
    assert.deepEqual(reads("update invoices set cents = :cents where id = :id"), [["public.invoices", "id = :id"]]);
    // Moving a row out of a partition a key refers to deletes it there.
    assert.equal(reads("update shards set sh = 2 where id = :id"), undefined);
    // A key on the partitioned table, which each partition copies, fires on no update that leaves its key alone,
    // from Postgres 15, before which moving a row deletes it through the table's own key, so any update may.
    const major = Number(cli(db.url, "select 1 as n").dialect.version.split(".")[0]);
    assert.deepEqual(reads("update teams set label = :label where id = :id and org_id = :org_id"), major < 15 ? undefined : [["public.teams", "id = :id", "org_id = :org_id"]]);
    // No table read is an empty list. No plan, and code that may read any table, say nothing.
    assert.deepEqual(reads("select 1 as n"), []);
    assert.deepEqual(reads("insert into invoices (id, org_id, cents) values (:id, :org_id, :cents)"), []);
    assert.equal(reads("begin"), undefined);
    assert.deepEqual([cli(db.url, "select total(:org_id) as n, id from invoices where org_id = :org_id").capabilities], [{ tables: "unknown", ddl: true, session: true, external: true }]);
    // The API makes no plan, so it has no word on them either.
    assert.equal((await analyze({ url: db.url, sql: "select id from invoices where org_id = :org_id" })).capabilities!.reads, undefined);
  } finally {
    await db.forceDrop();
  }
});

test("analyze names an extension's own tables only where the statement runs that extension's code", { skip: pgLive }, async () => {
  const db = await postgresDatabase("reylo_analyze_api_extension_tables", `
    create extension hstore;
    create extension pg_stat_statements;
    create table hstore_own (id int primary key);
    alter extension hstore add table hstore_own;
    create table tagged (id int primary key, tags hstore);
    create table plain (id int primary key, note text);
  `);
  try {
    const [tagged, plain] = await same(db.url, ["select id from tagged where id = :id", "select id from plain where note = :note"]);
    // A column of hstore's type runs hstore's code, which may read what hstore owns, and so may a comparison, whose = may be hstore's; pg_stat_statements' views are another extension's.
    assert.deepEqual(tagged!.capabilities, { tables: { "public.hstore_own": "read", "public.tagged": "read" } });
    assert.deepEqual(plain!.capabilities, { tables: { "public.hstore_own": "read", "public.plain": "read" } });
  } finally {
    await db.forceDrop();
  }
});

/** Whether `body` is typed nullable in `select body from notes`, at `url`. */
const bodyNullable = async (url: string) => (await analyze({ url, sql: "select body from notes" })).result.columns[0]!.nullable === true;

test("analyze reads the catalog as it stands at each call, though calls share a connection: on SQLite", async () => {
  const file = sqliteFile("create table notes (id integer primary key, body text) strict");
  const url = `file:${file}`;
  assert.equal(await bodyNullable(url), true);
  assert.equal(await bodyNullable(url), true);
  const db = new DatabaseSync(file);
  db.exec("drop table notes; create table notes (id integer primary key, body text not null) strict");
  db.close();
  assert.equal(await bodyNullable(url), false);
});

test("analyze reads the catalog as it stands at each call, though calls share a connection: on Postgres", { skip: pgLive }, async () => {
  const db = await postgresDatabase("reylo_analyze_api_fresh", "create table notes (id int primary key, body text)");
  try {
    assert.equal(await bodyNullable(db.url), true);
    assert.equal(await bodyNullable(db.url), true);
    await db.sql`alter table notes alter column body set not null`;
    assert.equal(await bodyNullable(db.url), false);
  } finally {
    await db.forceDrop();
  }
});

test("analyze reads the catalog as it stands at each call, though calls share a connection: on MySQL", { skip: mysqlLive }, async () => {
  const db = await mysqlDatabase("reylo_analyze_api_fresh", "create table notes (id int primary key, body text)");
  try {
    assert.equal(await bodyNullable(db.url), true);
    assert.equal(await bodyNullable(db.url), true);
    await db.db.query("alter table notes modify body text not null");
    assert.equal(await bodyNullable(db.url), false);
  } finally {
    await db.drop();
  }
});

/**
 * What `analyze` asks of the connections the engines of `dialects` open: how many it opens, and how
 * many fingerprints it reads, times it drops the answers kept for a connection and statements it
 * analyzes on them. A fingerprint read fails, once read, with `refuse` while it is set, and the
 * first read after `hold` is set waits for its `gate` once read, `taken` resolved.
 */
type Watched = { opened: number; read: number; forgot: number; ran: number; refuse?: Error | undefined; hold?: { taken: () => void; gate: Promise<void> } | undefined };

/** `run`, with what `analyze` asks of each connection opened meanwhile counted in its argument. */
async function watching<T>(dialects: Database[], run: (w: Watched) => Promise<T>): Promise<T> {
  const w: Watched = { opened: 0, read: 0, forgot: 0, ran: 0 };
  const engines = await Promise.all(dialects.map(async (dialect) => {
    const e = await engine(dialect);
    const open = e.open;
    e.open = async (...args) => {
      const c = await open.apply(e, args);
      w.opened++;
      return {
        ...c,
        schema: async () => {
          w.read++;
          const schema = await c.schema();
          const hold = w.hold;
          w.hold = undefined;
          if (hold) {
            hold.taken();
            await hold.gate;
          }
          if (w.refuse) throw w.refuse;
          return schema;
        },
        forget: async () => {
          w.forgot++;
          await c.forget();
        },
        analyze: async (...asked) => {
          w.ran++;
          return c.analyze(...asked);
        },
      };
    };
    return { e, open };
  }));
  try {
    return await run(w);
  } finally {
    for (const { e, open } of engines) e.open = open;
  }
}

/** The names of the columns of `select * from notes` at `url`, as `analyze` reads them. */
const notesColumns = async (url: string) => (await analyze({ url, sql: "select * from notes" })).result.columns.map((c) => c.name);

/**
 * Holds that the calls `analyze` gets for one database before its fingerprint read is sent share
 * that read, and that every other call reads one of its own: a batch's calls, calls one after
 * another, a call made while a read is out after the schema changed, and the batches of a server
 * that refuses the fingerprint's query, whose calls each drop the answers kept. A batch whose read
 * can't reach the database fails each of its calls, and the next call opens the connection again.
 */
async function sharesTheRead(dialect: Database, url: string, change: (sql: string) => Promise<void>): Promise<void> {
  const columns = () => notesColumns(url);
  const batch = (n: number) => Promise.all(Array.from({ length: n }, columns));
  await watching([dialect], async (w) => {
    const count = () => {
      const counted = [w.opened, w.read, w.forgot, w.ran];
      w.opened = w.read = w.forgot = w.ran = 0;
      return counted;
    };
    assert.deepEqual(await batch(8), Array(8).fill(["id", "body"]));
    // A connection opened anew holds no answers of its own, but they are dropped once all the same, as at any change.
    assert.deepEqual(count(), [1, 1, 1, 8]);
    assert.deepEqual(await batch(8), Array(8).fill(["id", "body"]));
    assert.deepEqual(count(), [0, 1, 0, 8]);
    for (let i = 0; i < 3; i++) assert.deepEqual(await columns(), ["id", "body"]);
    assert.deepEqual(count(), [0, 3, 0, 3]);

    const taken = Promise.withResolvers<void>();
    const gate = Promise.withResolvers<void>();
    w.hold = { taken: taken.resolve, gate: gate.promise };
    const before = columns();
    await taken.promise;
    await change("alter table notes add column added integer");
    const after = columns();
    // The call made after the change asks for the fingerprint while the earlier read is still held.
    await new Promise((resolve) => setImmediate(resolve));
    gate.resolve();
    // The call made before the change may read the schema before or after it, and the one made after it reads it after.
    assert.ok([2, 3].includes((await before).length));
    assert.deepEqual(await after, ["id", "body", "added"]);
    assert.deepEqual(count().slice(0, 2), [0, 2]);

    w.refuse = new Error("permission denied for the fingerprint's query");
    assert.deepEqual(await batch(4), Array(4).fill(["id", "body", "added"]));
    await change("alter table notes add column other integer");
    assert.deepEqual(await batch(4), Array(4).fill(["id", "body", "added", "other"]));
    assert.deepEqual(count(), [0, 2, 8, 8]);
    w.refuse = undefined;
    // The first fingerprint read after the refusals tells no change from a schema the kept answers were read from.
    assert.deepEqual(await columns(), ["id", "body", "added", "other"]);
    assert.deepEqual(count(), [0, 1, 1, 1]);

    w.refuse = new Unreachable(new Error("the server closed the connection"));
    for (const call of await Promise.allSettled(Array.from({ length: 4 }, columns))) {
      assert.equal(call.status, "rejected");
      assert.match((call as PromiseRejectedResult).reason.message, /^Cannot reach the database: the server closed the connection/);
    }
    w.refuse = undefined;
    assert.deepEqual(await columns(), ["id", "body", "added", "other"]);
    assert.deepEqual(count(), [1, 2, 1, 1]);
  });
}

test("analyze reads the fingerprint once for the calls of a batch, and once for each call after its read is sent: on SQLite", async () => {
  const file = sqliteFile("create table notes (id integer primary key, body text)");
  await sharesTheRead("sqlite", `file:${file}`, async (sql) => {
    const db = new DatabaseSync(file);
    db.exec(sql);
    db.close();
  });
});

test("analyze reads the fingerprint once for the calls of a batch, and once for each call after its read is sent: on Postgres", { skip: pgLive }, async () => {
  const db = await postgresDatabase("reylo_analyze_api_batch", "create table notes (id int primary key, body text)");
  try {
    await sharesTheRead("postgres", db.url, async (sql) => void (await db.sql.unsafe(sql)));
  } finally {
    await db.forceDrop();
  }
});

test("analyze reads the fingerprint once for the calls of a batch, and once for each call after its read is sent: on MySQL", { skip: mysqlLive }, async (t) => {
  const db = await mysqlDatabase("reylo_analyze_api_batch", "create table notes (id int primary key, body text)");
  t.after(() => db.drop());
  // The fingerprint includes every database the account can see, even those other tests change.
  const name = new URL(db.url).pathname.slice(1);
  const account = await mysqlAccount(db.db, `reylo_batch_${process.pid}`, [name]);
  try {
    await sharesTheRead("mysql", account.url(name), async (sql) => void (await db.db.query(sql)));
  } finally {
    await account.drop();
  }
});

test("the calls of one batch to several databases read each database's fingerprint, and its own catalog", { skip: pgLive || mysqlLive }, async (t) => {
  const one = sqliteFile("create table notes (id integer primary key, body text)");
  const two = sqliteFile("create table notes (id integer primary key, title text, body text)");
  const pg = await postgresDatabase("reylo_analyze_api_batches", "create table notes (id int primary key, topic text)");
  t.after(() => pg.forceDrop());
  const my = await mysqlDatabase("reylo_analyze_api_batches", "create table notes (id int primary key, author int, topic text)");
  t.after(() => my.drop());
  const expected: [string, string[]][] = [[`file:${one}`, ["id", "body"]], [`file:${two}`, ["id", "title", "body"]], [pg.url, ["id", "topic"]], [my.url, ["id", "author", "topic"]]];
  await watching(["sqlite", "postgres", "mysql"], async (w) => {
    const calls = Array.from({ length: 4 }, () => expected).flat();
    const found = await Promise.all(calls.map(([url]) => notesColumns(url)));
    assert.deepEqual(found, calls.map(([, names]) => names));
    assert.deepEqual([w.opened, w.read, w.forgot, w.ran], [4, 4, 4, 16]);
  });
});

test("analyze opens its connection again where the server closed it between calls", { skip: pgLive || mysqlLive }, async (t) => {
  const pg = await postgresDatabase("reylo_analyze_api_gone", "create table notes (id int primary key, body text)");
  t.after(() => pg.forceDrop());
  const my = await mysqlDatabase("reylo_analyze_api_gone", "create table notes (id int primary key, body text)");
  t.after(() => my.drop());
  assert.equal(await bodyNullable(pg.url), true);
  assert.equal(await bodyNullable(my.url), true);
  const ended = await pg.sql`select pg_terminate_backend(pid) as ended from pg_stat_activity where datname = current_database() and pid <> pg_backend_pid()`;
  assert.ok(ended.length > 0);
  const [others] = await my.rows("select group_concat(id) as ids from information_schema.processlist where db = database() and id <> connection_id()");
  const ids = String((others as { ids: string | null }).ids ?? "").split(",").filter(Boolean);
  assert.ok(ids.length > 0);
  for (const id of ids) await my.db.query(`kill ${Number(id)}`);
  assert.equal(await bodyNullable(pg.url), true);
  assert.equal(await bodyNullable(my.url), true);
});

/**
 * Holds that `analyze` reads the descriptor of a statement that reads every row of `posts` with no
 * plan of it, whose notes a descriptor has no place for, while every other read keeps them: the
 * type check's hover, kept under a label or not (`store: false`), and a plain analysis. `target` is
 * the database as the engine opens it, and `name` the database's name in a note.
 */
async function leavesOutThePlan(dialect: "sqlite" | "postgres" | "mysql", url: string, target: string, name: string): Promise<void> {
  const sql = "select p.id, p.topic from posts p where p.topic = :topic";
  const e = await engine(dialect);
  const open = e.open;
  const read: Analysis[] = [];
  e.open = async (...args) => {
    const c = await open.apply(e, args);
    return {
      ...c,
      analyze: async (...asked) => {
        const analysis = await c.analyze(...asked);
        read.push(analysis);
        return analysis;
      },
    };
  };
  let found: StatementDescriptor;
  try {
    found = await analyze({ url, sql });
  } finally {
    e.open = open;
  }
  const c = await e.open(target);
  try {
    const planned = await c.analyze(sql);
    assert.ok(planned.notes?.some((note) => note.startsWith(`${name} reads every row of posts: no index serves its filter`)), JSON.stringify(planned.notes));
    assert.deepEqual((await c.analyzeFor(sql)).analysis.notes, planned.notes);
    assert.deepEqual((await c.analyzeFor(sql, "a label")).analysis.notes, planned.notes);
    const { notes: _, ...unplanned } = planned;
    assert.deepEqual(read, [unplanned]);
    assert.deepEqual(found, descriptor(sql, dialect, c.version, planned));
  } finally {
    await c.close();
  }
}

const POSTS = "create table posts (id integer primary key, author_id integer not null, topic varchar(60) not null)";

test("analyze leaves out the plan that gives the hover its note of a table read whole, which a descriptor has no place for: on SQLite", async () => {
  const file = sqliteFile(POSTS);
  await leavesOutThePlan("sqlite", `file:${file}`, file, "SQLite");
});

test("analyze leaves out the plan that gives the hover its note of a table read whole, which a descriptor has no place for: on Postgres", { skip: pgLive }, async () => {
  const db = await postgresDatabase("reylo_analyze_api_plan", POSTS);
  try {
    await leavesOutThePlan("postgres", db.url, db.url, "Postgres");
  } finally {
    await db.forceDrop();
  }
});

test("analyze leaves out the plan that gives the hover its note of a table read whole, which a descriptor has no place for: on MySQL", { skip: mysqlLive }, async () => {
  const db = await mysqlDatabase("reylo_analyze_api_plan", POSTS);
  try {
    await leavesOutThePlan("mysql", db.url, db.url, "MySQL");
  } finally {
    await db.drop();
  }
});

test("analyze reads MySQL, its server's version and the server's own error codes", { skip: mysqlLive }, async () => {
  const db = await mysqlDatabase("reylo_analyze_api", "create table users (id bigint primary key, email varchar(255) not null, bio text comment 'Shown on the profile page')");
  try {
    const [user, missing] = await same(db.url, ["select id, email, bio from users where id = :id", "select emial from users"]);
    const [{ v }] = (await db.rows("select version() as v")) as [{ v: string }];
    assert.deepEqual(user!.dialect, { name: "mysql", version: v });
    assert.equal(user!.sql, "select id, email, bio from users where id = ?");
    assert.equal(user!.result.cardinality, "at_most_one");
    assert.deepEqual(user!.result.columns.map((c) => [c.name, c.nullable ?? false, c.comment]), [["id", false, undefined], ["email", false, undefined], ["bio", true, "Shown on the profile page"]]);
    assert.deepEqual(missing!.diagnostics.map((d) => d.code), ["1054"]);
  } finally {
    await db.drop();
  }
});

/** Whether each array parameter's items may be null, as its descriptor says. */
const nullItems = (d: StatementDescriptor) => Object.fromEntries(d.params.map((p) => [p.name, p.type.kind === "array" ? p.type.element.nullable === true : undefined]));

test("a Postgres array parameter's items are never null in its descriptor, as in its type, and a result's may be", { skip: pgLive }, async () => {
  const db = await postgresDatabase("reylo_analyze_api_items", "create domain ints as int[]; create table posts (id int primary key, tags text[])");
  try {
    const [read, written] = await same(db.url, ["select :names::text[] as names, :docs::jsonb[] as docs, :lists::ints[] as lists from posts where id = any(:ids)", "update posts set tags = :tags where id = 1 returning tags"]);
    assert.deepEqual([nullItems(read!), nullItems(written!)], [{ names: false, docs: false, lists: false, ids: false }, { tags: false }]);
    // A list's own items, inside the array of lists.
    const lists = read!.params.find((p) => p.name === "lists")!.type;
    assert.equal(lists.kind === "array" && lists.element.type.kind === "array" && lists.element.type.element.nullable, undefined);
    const names = read!.result.columns[0]!.type;
    assert.equal(names.kind === "array" && names.element.nullable, true);
  } finally {
    await db.forceDrop();
  }
});

test("a ClickHouse array parameter's items may be null in its descriptor where its placeholder says so", { skip: clickhouseLive }, async () => {
  const db = await clickhouseDatabase("reylo_analyze_api_items", "");
  try {
    const [found] = await same(db.url, ["select {emails:Array(Nullable(String))} as emails, {names:Array(String)} as names"]);
    assert.deepEqual(nullItems(found!), { emails: true, names: false });
  } finally {
    await db.drop();
  }
});

test("analyze says what a ClickHouse statement may do: the tables it reads through views, what it writes, and where it reaches past the database", { skip: clickhouseLive }, async () => {
  const db = await clickhouseDatabase("reylo_analyze_api_capabilities", `create table t (id UInt64, name String) engine = MergeTree order by id;
    create table fed (id UInt64) engine = MergeTree order by id;
    create table copies (id UInt64) engine = MergeTree order by id;
    create materialized view feeds to copies as select id from fed;
    create table remote_rows (a String) engine = URL('http://127.0.0.1:9/rows.csv', CSV);
    create view plain_view as select id, name from t`);
  try {
    const [read, view, remote, fetched, generated, merged, inserted, fedInsert, deleted, updated, fed] = await same(db.url, [
      "select id, name from t where id = {id:UInt64}",
      "select id from plain_view",
      "select a from remote_rows",
      "select count() as n from url('http://127.0.0.1:9/x.csv', CSV, 'a String')",
      "select number from numbers(3)",
      "select id from merge(currentDatabase(), '^t$')",
      "insert into t (id, name) values ({id:UInt64}, {name:String})",
      "insert into fed (id) values ({id:UInt64})",
      "delete from t where id in (select id from plain_view where name = {name:String})",
      "alter table t update name = {name:String} where id = {id:UInt64}",
      "select id from feeds",
    ]);
    const t = (table: string) => `${new URL(db.address).pathname.slice(1)}.${table}`;
    assert.deepEqual(read!.capabilities, { tables: { [t("t")]: "read" } });
    // A view reads the tables its query does.
    assert.deepEqual(view!.capabilities, { tables: { [t("plain_view")]: "read", [t("t")]: "read" } });
    // A table whose engine reads a URL, and a table function that does, reach past the database.
    assert.deepEqual(remote!.capabilities, { tables: { [t("remote_rows")]: "read" }, external: true });
    assert.deepEqual(fetched!.capabilities, { tables: "unknown", external: true });
    assert.deepEqual(generated!.capabilities, { tables: {} });
    // merge() reads tables its arguments choose, of any engine, which the server's tree does not show.
    assert.deepEqual(merged!.capabilities, { tables: "unknown", ddl: true, session: true, external: true });
    assert.deepEqual(inserted!.capabilities, { tables: { [t("t")]: "write" } });
    // A materialized view's query runs on each insert into its table, and the engine does not read it.
    assert.deepEqual(fedInsert!.capabilities, { tables: "unknown", ddl: true, session: true, external: true });
    assert.deepEqual(deleted!.capabilities, { tables: { [t("plain_view")]: "read", [t("t")]: "write" } });
    assert.deepEqual(updated!.capabilities, { tables: { [t("t")]: "write" } });
    // A materialized view is read as the table it writes, where the server names it.
    const targets = await db.client.query({ query: "select count() as n from system.columns where database = 'system' and table = 'tables' and name = 'target_table'", format: "JSONEachRow" });
    const named = Number(((await targets.json()) as { n: string | number }[])[0]!.n) > 0;
    assert.deepEqual(fed!.capabilities, named ? { tables: { [t("copies")]: "read", [t("feeds")]: "read" } } : { tables: "unknown", ddl: true, session: true, external: true });
  } finally {
    await db.drop();
  }
});

test("analyze says what a MySQL statement may do: the tables it reaches, and what it does beyond their rows", { skip: mysqlLive }, async () => {
  // A schema beside the statement's own, whose tables a foreign key and a view reach.
  const elsewhere = await mysqlDatabase("reylo_analyze_api_elsewhere", "create table parents (id bigint primary key); create table ledger (id bigint primary key)");
  const other = elsewhere.url.split("/").pop()!.split("?")[0]!;
  const own = `reylo_analyze_api_capabilities_${process.pid}`;
  const db = await mysqlDatabase("reylo_analyze_api_capabilities", `
    create table users (id bigint primary key auto_increment, email varchar(255) not null);
    create table posts (id bigint primary key auto_increment, author_id bigint not null, title text not null, foreign key (author_id) references users (id) on delete cascade);
    create table jobs (id bigint primary key, done bool not null default false);
    create table audit (what text);
    create view titles as select p.title, u.email from posts p join users u on u.id = p.author_id;
    create trigger jobs_audit after update on jobs for each row insert into audit (what) values ('job');
    create view claimed as select id, get_lock(concat('job ', id), 0) as got from jobs;
    create function 2fa_verify(n int) returns int deterministic return n;
    create view open_jobs as select id, done from jobs where get_lock('jobs', 0) with check option;
    create table accounts (id bigint primary key);
    create table ${other}.entries (id bigint primary key, account_id bigint not null, foreign key (account_id) references ${own}.accounts (id) on delete cascade);
    create table kids (id bigint primary key, parent_id bigint not null, foreign key (parent_id) references ${other}.parents (id));
    create view ledger_view as select id from ${other}.ledger;
  `);
  try {
    const [read, view, deleted, led, locked, triggered, set, ddl, claim, zone, secret, cut, verified, opened, shown, closed, adopted, booked, copied, flushed, done, both] = await same(db.url, [
      "select id, email from users where id = :id",
      "select title, email from titles",
      "delete from users where id = :id",
      "with gone as (select :id as id) delete from users where id in (select id from gone)",
      "select id from jobs where not done for update",
      "update jobs set done = true where id = :id",
      "set @user = 1",
      "create table more (id int primary key)",
      "select id, got from claimed",
      "set @tz = @@global.time_zone",
      "set @password = :p",
      "select substring(email from 1 for 3) as s from users",
      "select 2fa_verify(1) as ok",
      "insert into open_jobs (id, done) values (:id, false)",
      "show tables where get_lock('tables', 0)",
      "delete from accounts where id = :id",
      "insert into kids (id, parent_id) values (:id, :parent)",
      "select id from ledger_view",
      "create table copied as select get_lock('copied', 0) as l",
      "flush tables jobs with read lock",
      "do get_lock('done', 0)",
      "select id from jobs union select id from posts into @last",
    ]);
    const name = db.url.split("/").pop()!.split("?")[0]!;
    const t = (table: string) => `${name}.${table}`;
    assert.deepEqual(read!.capabilities, { tables: { [t("users")]: "read" } });
    // A view reads the tables it is made of.
    assert.deepEqual(view!.capabilities, { tables: { [t("posts")]: "read", [t("titles")]: "read", [t("users")]: "read" } });
    // ON DELETE CASCADE deletes from the table that refers.
    assert.deepEqual(deleted!.capabilities, { tables: { [t("posts")]: "write", [t("users")]: "write" } });
    // A WITH clause before a write leaves it the write.
    assert.deepEqual([led!.kind, led!.result.cardinality, led!.capabilities], ["delete", "none", deleted!.capabilities]);
    assert.deepEqual(locked!.capabilities, { tables: { [t("jobs")]: "readlock" } });
    // A trigger's body is not read: any table.
    assert.deepEqual(triggered!.capabilities, { tables: "unknown", ddl: true, session: true, external: true });
    assert.deepEqual(set!.capabilities, { tables: {}, session: true });
    // DDL commits the open transaction.
    assert.deepEqual(ddl!.capabilities, { tables: "unknown", ddl: true, transaction: true });
    // A view's call to GET_LOCK leaves a named lock on the session.
    assert.deepEqual(claim!.capabilities, { tables: { [t("claimed")]: "read", [t("jobs")]: "read" }, session: true });
    // A user variable is the session's, whatever it is named or set to, and a global setting read is the server's.
    assert.deepEqual(zone!.capabilities, { tables: {}, session: true, external: true });
    assert.deepEqual(secret!.capabilities, { tables: {}, session: true });
    // SUBSTRING's FOR is no locking clause.
    assert.deepEqual(cut!.capabilities, { tables: { [t("users")]: "read" } });
    // A stored function's body is not read: any table.
    assert.deepEqual(verified!.capabilities, { tables: "unknown", ddl: true, session: true, external: true });
    // A write through a view runs the view's WHERE, and a SHOW's WHERE runs what it calls.
    assert.equal(opened!.capabilities?.session, true);
    assert.deepEqual(shown!.capabilities, { tables: {}, session: true });
    // A foreign key or a view that reaches a table of another schema names that schema's table.
    assert.deepEqual(closed!.capabilities, { tables: { [t("accounts")]: "write", [`${other}.entries`]: "write" } });
    assert.deepEqual(adopted!.capabilities, { tables: { [t("kids")]: "write", [`${other}.parents`]: "readlock" } });
    assert.deepEqual(booked!.capabilities, { tables: { [t("ledger_view")]: "read", [`${other}.ledger`]: "read" } });
    // A command does what its kind does and what its tree calls: the query of a CREATE TABLE … SELECT runs.
    assert.deepEqual(copied!.capabilities, { tables: "unknown", ddl: true, transaction: true, session: true });
    // FLUSH … WITH READ LOCK leaves the session holding the lock.
    assert.deepEqual(flushed!.capabilities, { tables: "unknown", transaction: true, session: true, external: true });
    assert.deepEqual(done!.capabilities, { tables: {}, session: true });
    // The INTO of a set operation takes the rows of the whole: it returns none.
    assert.deepEqual([both!.result.cardinality, both!.capabilities?.session], ["none", true]);
  } finally {
    await db.db.query("drop table kids");
    await elsewhere.drop();
    await db.drop();
  }
});

test("the type check of a MySQL statement leaves no named lock, variable or insert id behind, and plans only what planning runs nothing of", { skip: mysqlLive }, async () => {
  const db = await mysqlDatabase("reylo_analyze_api_plan", `
    create table jobs (id bigint primary key, done bool not null default false, owner varchar(20) not null);
    create view claimable as select id, done from jobs where get_lock('reylo_plan', 0) = 1;
    create view locked_jobs as select id, done, owner from jobs where id = get_lock('reylo_plan', 0);
    create function owner_of(n bigint) returns varchar(20) deterministic return 'x';
  `);
  const c = await (await engine("mysql")).open(db.url);
  const strict = await (await engine("mysql")).open(db.url);
  try {
    const scanned = (notes: string[] | undefined) => (notes ?? []).some((note) => note.startsWith("MySQL reads every row of jobs"));
    /** The analysis of `sql`, once it is seen, before another can replace the session, to have left nothing on it. */
    const clean = async (sql: string, on = c) => {
      const analysis = await on.analyze(sql);
      const [lock] = (await db.rows("select is_used_lock('reylo_plan') as holder")) as { holder: unknown }[];
      const [[planned, insertId]] = (await on.query("select @planned, last_insert_id()", [])) as [[unknown, unknown]];
      assert.deepEqual([lock!.holder, planned, Number(insertId)], [null, null, 0], sql);
      return analysis;
    };
    // MySQL's optimizer evaluates what it can of a statement's expressions, and of a view's it
    // reads, as it plans, and its prepare what it folds of a comparison with a column or a
    // subquery: a statement that calls none of what leaves state behind is planned.
    assert.ok(scanned((await clean("select id from jobs where owner = :owner")).notes));
    for (const sql of [
      "select id from jobs where owner = :owner and get_lock('reylo_plan', 0) = 1",
      "update jobs set done = true where id = get_lock('reylo_plan', 0)",
      "update jobs set done = true where id = `get_lock`('reylo_plan', 0)",
      "select id from jobs where id in (select get_lock('reylo_plan', 0))",
      "select id from jobs where owner = :owner and id = (@planned := 9)",
      "select id from jobs where owner = :owner and id = last_insert_id(41)",
      "select id from claimable where done",
      "select id from locked_jobs where done",
      "select id from jobs where owner = owner_of(1)",
    ]) {
      const analysis = await clean(sql);
      assert.deepEqual(analysis.diagnostics, [], sql);
      assert.equal(scanned(analysis.notes), false, sql);
    }
    // A statement refused may have run some of itself first: MySQL folds a comparison before it
    // resolves the names after it, as an ORDER BY's being typed, and Reylo refuses some it prepared.
    for (const from of ["jobs where id = get_lock('reylo_plan', 0)", "jobs where id = (@planned := 9)", "locked_jobs"]) {
      for (const key of ["ow", ":col"]) {
        const sql = `select id from ${from} order by ${key}`;
        assert.notDeepEqual((await clean(sql)).diagnostics, [], sql);
      }
    }
    // The statement is read as the session reads it, where a backslash escapes no quote.
    await strict.query("set session sql_mode = 'NO_BACKSLASH_ESCAPES'", []);
    assert.notDeepEqual((await clean("select id from jobs where owner = 'C:\\' and id = get_lock('reylo_plan', 0) order by ow", strict)).diagnostics, []);
    // Nor does one analysis change how the next statement is planned.
    assert.ok(scanned((await clean("select id from jobs where @planned is null and owner = :owner")).notes));
  } finally {
    await c.close();
    await strict.close();
    await db.drop();
  }
});

test("a MySQL session is replaced only where a prepare may have left something on it", { skip: mysqlLive }, async () => {
  const db = await mysqlDatabase("reylo_analyze_api_kept", "create table jobs (id bigint primary key, owner varchar(20) not null)");
  const c = await (await engine("mysql")).open(db.url);
  try {
    const session = async () => Number(((await c.query("select connection_id()", [])) as [[unknown]])[0][0]);
    const first = await session();
    // Text being typed, which MySQL's parser or Reylo refuses before any of it runs, or whose names
    // aren't there yet, keeps the connection, a session's call in it or not.
    for (const sql of ["select id from jobs where", "select id from jobs where owner = 'x", "select id from jobs where id = get_lock('reylo_kept', 0) and", "select id from jobs order by ow", "select id from jobs where owner = :owner", "call nothing()"]) await c.analyze(sql);
    assert.equal(await session(), first);
    await c.analyze("select id from jobs where id = get_lock('reylo_kept', 0)");
    assert.notEqual(await session(), first);
  } finally {
    await c.close();
    await db.drop();
  }
});

/** A package with `files` written into it, and the SQLite databases `databases` names, each holding one table of its name. */
function project(files: Record<string, string>, databases: string[] = []): string {
  const root = mkdtempSync(join(tmpdir(), "reylo-analyze-api-project-"));
  writeFileSync(join(root, "package.json"), "{}");
  for (const [name, text] of Object.entries(files)) writeFileSync(join(root, name), text);
  for (const name of databases) {
    const db = new DatabaseSync(join(root, `${name}.db`));
    db.exec(`create table ${name} (id integer primary key)`);
    db.close();
  }
  return root;
}

/** `work`, run from `dir` with no connection of the developer's own in the environment, as a script in that project runs. */
async function inProject<T>(dir: string, work: () => Promise<T>): Promise<T> {
  const cwd = process.cwd();
  const saved = { DATABASE_URL: process.env.DATABASE_URL, REYLO_CONFIG: process.env.REYLO_CONFIG };
  delete process.env.DATABASE_URL;
  delete process.env.REYLO_CONFIG;
  process.chdir(dir);
  try {
    return await work();
  } finally {
    process.chdir(cwd);
    for (const [name, value] of Object.entries(saved)) if (value !== undefined) process.env[name] = value;
  }
}

/** What `reylo analyze --sql <sql>` prints from `cwd`, with no connection of the developer's own in its environment. */
function cliIn(cwd: string, sql: string, ...args: string[]): StatementDescriptor {
  const env = Object.fromEntries(Object.entries(process.env).filter(([name]) => name !== "DATABASE_URL" && name !== "REYLO_CONFIG"));
  const run = spawnSync(nativeBinary(), ["analyze", "--sql", sql, "--format", "json", ...args], { cwd, env, encoding: "utf8" });
  assert.ok(run.status === 0 || run.status === 1, run.stderr);
  return JSON.parse(run.stdout.trim().split("\n")[0]!);
}

test("analyze reads the database the project names when no url is given, as the type check and reylo analyze do", async () => {
  // The project file's direct_url, from the project's root, over DATABASE_URL in its .env.
  const named = project({ ".reylo.yaml": "direct_url: file:./named.db\n", ".env": "DATABASE_URL=file:./other.db\n" }, ["named", "other"]);
  const fromFile = await inProject(named, () => analyze({ sql: "select id from named" }));
  assert.deepEqual(fromFile.diagnostics, []);
  assert.deepEqual(fromFile, cliIn(named, "select id from named"));
  // DATABASE_URL from a .env file, with no project file.
  const dotenv = project({ ".env": "DATABASE_URL=file:./other.db\n" }, ["other"]);
  const fromEnv = await inProject(dotenv, () => analyze({ sql: "select id from other" }));
  assert.deepEqual(fromEnv.diagnostics, []);
  assert.deepEqual(fromEnv, cliIn(dotenv, "select id from other"));
  // A url given wins, and its relative path is read from the working directory.
  const given = await inProject(named, () => analyze({ sql: "select id from other", url: "file:./other.db" }));
  assert.deepEqual(given.diagnostics, []);
  assert.deepEqual(given, cliIn(named, "select id from other", "--url", "file:./other.db"));
});

test("analyze with a url leaves the project's connection unread, so a command in it never runs", async () => {
  const root = project({ ".reylo.yaml": "direct_url: $(exit 7)\n" }, ["other"]);
  await inProject(root, async () => {
    await assert.rejects(analyze({ sql: "select id from other" }), /direct_url/);
    assert.deepEqual((await analyze({ sql: "select id from other", url: "file:./other.db" })).diagnostics, []);
  });
});

test("analyze says where to set a database when none is named, and what is wrong with a project file it cannot read", async () => {
  await inProject(project({}), async () => {
    await assert.rejects(analyze({ sql: "select 1" }), /^Error: No database URL: set DATABASE_URL in the environment, \.env\.local or \.env, or "direct_url" in \.reylo\.yaml\.$/);
  });
  await inProject(project({ ".reylo.yaml": "nope: 1\n" }, ["other"]), async () => {
    await assert.rejects(analyze({ sql: "select 1", url: "file:./other.db" }), /\.reylo\.yaml:1:1/);
  });
});

test("analyze holds an untyped parameter to the project file's allow_untyped_params, with a url given too", async () => {
  const strict = project({ ".env": "DATABASE_URL=file:./other.db\n" }, ["other"]);
  const refused = await inProject(strict, () => analyze({ sql: "select :x as x" }));
  assert.deepEqual(refused.diagnostics.map((d) => d.message), ["Nothing in the statement gives the parameter :x a type; cast it, as in :x::text, or set allow_untyped_params: true in .reylo.yaml."]);
  assert.deepEqual(refused, cliIn(strict, "select :x as x"));
  const lax = project({ ".reylo.yaml": "allow_untyped_params: true\n", ".env": "DATABASE_URL=file:./other.db\n" }, ["other"]);
  for (const input of [{ sql: "select :x as x" }, { sql: "select :x as x", url: "file:./other.db" }]) {
    const found = await inProject(lax, () => analyze(input));
    assert.deepEqual(found.diagnostics, []);
    assert.deepEqual(found.params, [{ name: "x", type: { kind: "unknown" } }]);
  }
  assert.deepEqual(await inProject(lax, () => analyze({ sql: "select :x as x" })), cliIn(lax, "select :x as x"));
});

test("an app's bundle of the root module holds none of the build-time half, and calling analyze where there is no Node says so", async () => {
  const { outputFiles, warnings, metafile } = await build({ entryPoints: [join(ROOT, "src", "index.ts")], bundle: true, platform: "browser", format: "esm", write: false, metafile: true, logLevel: "silent" });
  assert.deepEqual(warnings, []);
  const inputs = Object.keys(metafile.inputs);
  for (const part of ["src/tooling.ts", "src/analyze-api.ts", "src/engine.ts", "src/analyze.ts", "src/project.ts"]) assert.ok(!inputs.includes(part), `${part} is in the bundle`);
  assert.ok(inputs.includes("src/build-time.ts"));
  assert.doesNotMatch(outputFiles[0]!.text, /child_process|import\.meta/);
  // A browser, or a Worker without nodejs_compat: no `process` to reach Node through.
  const saved = Object.getOwnPropertyDescriptor(globalThis, "process")!;
  Object.defineProperty(globalThis, "process", { value: undefined, configurable: true });
  try {
    await assert.rejects(analyze({ sql: "select 1" }), /needs Node 24 or later, or Bun/);
  } finally {
    Object.defineProperty(globalThis, "process", saved);
  }
});
