import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, symlinkSync, writeFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { pathToFileURL } from "node:url";
import { sqlModule } from "../src/loader.ts";
import { defineQuery } from "../src/index.ts";
import { nativeBinary } from "../src/native.ts";
import { queryModuleAt } from "../src/query-module.ts";
import { declarations, driver, DRIVERS, handWritten, pgLive, mysqlLive, MODULE, plain, postgresDatabase, closeSessions, mysqlAccount, mysqlDatabase, ROOT } from "./helpers.ts";
import { on, type AnyQuery } from "./run.ts";

// A query's `sql` is the statement as Reylo sends it to the database, the engine's compiled text,
// and `raw` the file as written. Both are the module's exports too,
// and the content mapper declares both as string literals. Postgres and MySQL run on throwaway
// servers (REYLO_TEST_PG, REYLO_TEST_MYSQL), each test in a database of its own.

function project(url: string, driver?: string): string {
  const root = mkdtempSync(join(tmpdir(), "reylo-compiled-"));
  writeFileSync(join(root, "package.json"), "{}");
  writeFileSync(join(root, ".env"), `DATABASE_URL=${url}\n`);
  if (driver) {
    mkdirSync(join(root, "node_modules"));
    symlinkSync(join(DRIVERS, driver), join(root, "node_modules", driver));
  }
  return root;
}

/** The module a build step writes for `raw`, imported: its default export and its `sql` and `raw` exports. */
async function built(root: string, name: string, raw: string) {
  const file = join(root, `${name}.sql`);
  writeFileSync(file, raw);
  const { code } = await sqlModule(file, raw);
  const out = join(root, `${name}.mjs`);
  writeFileSync(out, code.replace(`from "reylo/module"`, `from ${JSON.stringify(MODULE)}`));
  return (await import(pathToFileURL(out).href)) as { default: AnyQuery; sql: string; raw: string };
}

/** The declaration's lines that carry the two texts, their doc comments left out. */
function texts(declaration: string): string[] {
  return declaration.split("\n").filter((line) => /^export declare const (sql|raw):|^ {2}readonly (sql|raw|source):/.test(line) || /^declare const [\w$]+: /.test(line)).map((line) => line.replace(/^(declare const [\w$]+): Query<.*> & QueryColumns<Row> & /, "$1: Query<…> & QueryColumns<Row> & "));
}

const GET_USER = "select id, name, email from users where id = :id\n";

test("a query defined by hand: `raw` is its statement as written, and `sql` the compiled one it gives, else the same statement, taken as written", () => {
  const raw = "select :id as id, :name as name, :id as again";
  const pg = defineQuery({ dialect: "postgres", ...handWritten(raw, "postgres") });
  assert.equal(pg.raw, raw);
  assert.equal(pg.sql, "select $1 as id, $2 as name, $1 as again");
  for (const dialect of ["mysql", "sqlite"] as const) {
    const q = defineQuery({ dialect, ...handWritten(raw, dialect) });
    assert.equal(q.raw, raw);
    assert.equal(q.sql, "select ? as id, ? as name, ? as again");
  }
  assert.equal(defineQuery({ dialect: "postgres", sql: "select :id", params: ["id"], text: "select $1::int", order: ["id"] }).sql, "select $1::int");
  // Without it, the run time reads no placeholder off the statement: it is the database's own.
  const asWritten = defineQuery({ dialect: "postgres", sql: "select $1::int, :id", params: ["id"] });
  assert.equal(asWritten.raw, "select $1::int, :id");
  assert.equal(asWritten.sql, "select $1::int, :id");
});

test("SQLite: `sql` is the compiled statement and `raw` the file, at run time and in the mapper's declaration", async () => {
  const root = project("file:./app.db");
  const db = new DatabaseSync(join(root, "app.db"));
  db.exec("create table users (id integer primary key, name text not null, email text)");
  db.exec("insert into users (name, email) values ('Ada', 'ada@example.com')");
  const doc = `select json_extract(:doc::json, '$.a') as a, :tags::json('{ "type": "array", "items": { "type": "string" } }') as tags\n`;
  try {
    const getUser = await built(root, "get_user", GET_USER);
    assert.equal(getUser.default.sql, "select id, name, email from users where id = ?");
    // The statement Reylo sends opens with the comment naming the file on SQLite, which `sql` leaves out.
    assert.equal(getUser.default["~standard"].query.text, "/*file='get_user.sql'*/ select id, name, email from users where id = ?");
    assert.equal(getUser.default.raw, GET_USER);
    assert.equal(getUser.sql, getUser.default.sql);
    assert.equal(getUser.raw, GET_USER);
    assert.deepEqual({ ...((await on(db).run(getUser.default, { id: 1 })) as object) }, { id: 1, name: "Ada", email: "ada@example.com" });
    const json = await built(root, "doc", doc);
    assert.equal(json.default.sql, "select json_extract(json(?), '$.a') as a, ? as tags");
    assert.equal(json.default.raw, doc);
    assert.deepEqual({ ...((await on(db).run(json.default, { doc: { a: 5 }, tags: ["x"] })) as object) }, { a: 5, tags: '["x"]' });
    // A block comment left open runs to the end of the text, which SQLite reads so only when
    // something follows its `/*`: `sql` keeps one character of what the file has after it.
    const open = "select 1 as n /*\n\n";
    const opened = await built(root, "open", open);
    assert.equal(opened.default.sql, "select 1 as n /*\n");
    assert.deepEqual({ ...((await on(db).run(opened.default, {})) as object) }, { n: 1 });
    // A no-break space a statement ends with is part of its last name, so `sql` keeps it, and the
    // row's key is the one the type declares.
    const spaced = "select 1 as x\u00a0\n";
    const named = await built(root, "spaced", spaced);
    assert.equal(named.default.sql, "select 1 as x\u00a0");
    assert.deepEqual({ ...((await on(db).run(named.default, {})) as object) }, { "x\u00a0": 1 });
    await closeSessions();
    const declared = await declarations(root, { "get_user.sql": GET_USER, "doc.sql": doc, "open.sql": open, "spaced.sql": spaced });
    assert.equal(texts(declared["open.sql"]!)[0], `export declare const sql: "select 1 as n /*\\n";`);
    assert.equal(texts(declared["spaced.sql"]!)[0], `export declare const sql: "select 1 as x\u00a0";`);
    assert.ok(declared["spaced.sql"]!.includes(`export type Row = { "x\u00a0": 1 };`), declared["spaced.sql"]!);
    assert.deepEqual(texts(declared["get_user.sql"]!), [
      `export declare const sql: "select id, name, email from users where id = ?";`,
      `export declare const raw: "select id, name, email from users where id = :id\\n";`,
      `declare const getUser: Query<…> & QueryColumns<Row> & {`,
      `  readonly sql: string;`,
      `  readonly raw: typeof raw;`,
      `  readonly source: string;`,
    ]);
    // The query's doc comment is the statement as written; `raw` carries none, so a hover over it
    // shows its text once, as its type. `sql` is a string, which a query with clauses writes again,
    // and its doc comment the statement this one sends.
    assert.ok(declared["get_user.sql"]!.includes("/**\n * ```sql\n * select id, name, email from users where id = :id\n * ```\n */\ndeclare const getUser:"), declared["get_user.sql"]!);
    assert.ok(declared["get_user.sql"]!.includes("  /**\n   * ```sql\n   * select id, name, email from users where id = ?\n   * ```\n   */\n  readonly sql: string;"), declared["get_user.sql"]!);
    assert.equal(declared["get_user.sql"]!.split("/**").length, 3, declared["get_user.sql"]!);
    // The parameters are one object type, with no tuple beside it.
    const lines = declared["get_user.sql"]!.split("\n");
    assert.ok(lines.includes('export type Params = { id: Id<number, "main.users.id"> };'), declared["get_user.sql"]!);
    assert.ok(!lines.some((line) => line.startsWith("export type Values")), declared["get_user.sql"]!);
    assert.match(lines.find((line) => line.startsWith("declare const getUser:"))!, /^declare const getUser: Query<\{ id: Id<number, "main\.users\.id"> \}, \{ id: Id<number, "main\.users\.id">; name: string; email: string \| null \}, "maybeOne", "sqlite", QueryError> & /);
    assert.deepEqual(texts(declared["doc.sql"]!).slice(0, 2), [`export declare const sql: ${JSON.stringify(json.default.sql)};`, `export declare const raw: ${JSON.stringify(doc)};`]);
  } finally {
    db.close();
    await closeSessions();
  }
});

test("SQLite: a statement that fires no trigger declares its QueryError narrowed to the keys and columns it writes through, and one that fires one the whole of it", async () => {
  const root = project("file:./app.db");
  const db = new DatabaseSync(join(root, "app.db"));
  db.exec(`
    create table users (id integer primary key, email text unique not null);
    create table audited (id integer primary key, n integer);
    create trigger audited_audit after insert on audited begin update audited set n = 1 where id = new.id; end;
  `);
  db.close();
  const insert = "insert into users (email) values (:email)\n";
  const audited = "insert into audited (id) values (:id)\n";
  try {
    const declared = await declarations(root, { "insert_user.sql": insert, "insert_audited.sql": audited });
    const queryError = (file: string) => /^export type QueryError = ([\s\S]*?>);$/m.exec(declared[file]!)![1];
    assert.equal(queryError("insert_user.sql"), [
      `import("reylo").SqliteQueryError<{`,
      `  "SQLITE_CONSTRAINT": { columns: readonly ["email"] | readonly ["id"] | readonly ["rowid"]; table: "users" };`,
      `  "SQLITE_CONSTRAINT_NOTNULL": { columns: readonly ["email"] | readonly ["id"]; table: "users" };`,
      `  "SQLITE_CONSTRAINT_PRIMARYKEY": { columns: readonly ["id"]; table: "users" };`,
      `  "SQLITE_CONSTRAINT_ROWID": { columns: readonly ["rowid"]; table: "users" };`,
      `  "SQLITE_CONSTRAINT_UNIQUE": { columns: readonly ["email"]; table: "users" };`,
      `}>`,
    ].join("\n"));
    assert.equal(queryError("insert_audited.sql"), `import("reylo").QueryError<"sqlite">`);
  } finally {
    await closeSessions();
  }
});

test("Postgres: direct inputs and outputs share a primary key identity, never a column's spelling", { skip: pgLive }, async () => {
  const own = await postgresDatabase("reylo_ids", `
    create table authors(id integer primary key);
    create table posts(id integer primary key, writer integer references authors);
    create table changes(removed integer, change_id integer primary key, who integer not null references authors);
    alter table changes drop column removed;
    create table links(x integer references authors references posts);
    create table pending(x integer);
    alter table pending add foreign key(x) references authors not valid;
    create table members(author integer references authors, post integer references posts, primary key(author, post));
    create table shared(id integer primary key references authors);
    create table activity(n int, author integer references authors, post integer references posts);
    create view names as select id from authors;
    create table redirected(id integer primary key);
    create table copies(n integer);
    create rule redirect as on insert to redirected do instead insert into copies values (new.id + 1) returning n + 1;
    create table events(id integer primary key) partition by range(id);
    create table recent partition of events default;
    create table follows(id smallint not null references authors);
    create rule keep_follow as on delete to follows do instead nothing;
    create table handles(id text primary key);
    create table tags(id varchar(20) primary key);
    create table subscriptions(handle varchar(8) not null references handles, tag text not null references tags);
    create table codes(id char(8) primary key);
    create table attendees(id integer not null references events);
    create table inherited(id integer primary key);
    create table child() inherits (inherited);
    create schema archive;
    create table archive.posts(id integer primary key);
  `);
  try {
    const root = project(own.url, "postgres");
    const version = Number((await own.sql.unsafe("show server_version_num"))[0]!.server_version_num);
    const files = await declarations(root, {
      "read.sql": "select p.writer as id, p.id as writer from posts p where :author = p.writer and p.id = :post",
      "write.sql": "insert into posts(writer,id) values (:author,:post) returning *",
      "mixed.sql": "select id::int as cast_id, writer + 0 as expr from posts where id=:x or writer=:x",
      "cast.sql": "select 1 as n from posts where id=:x::int",
      "view.sql": "select id from names where id=:x",
      "through_view.sql": "insert into names(id) values (:id) returning id",
      "redirect.sql": "insert into redirected(id) values (:id) returning *",
      "not_redirected.sql": "delete from redirected where id=:id returning id",
      "redirect_inner.sql": "with sent as (insert into redirected values (:sent)) update redirected set id=:kept returning id",
      "redirect_outer.sql": "with edited as (update only redirected set id=:kept) insert into redirected select :sent returning id",
      "redirect_shared.sql": "with sent as (insert into redirected values (:id)) update redirected set id=:id",
      "follow_cte.sql": "with logged as (insert into copies values (5)) update follows set id=:id returning id",
      "multiple.sql": "select x from links where x=:x",
      "pending.sql": "select x from pending where x=:x",
      "shared.sql": "select id from shared where id=:x",
      "members.sql": "insert into members values (:a,:p) returning *",
      "members_union.sql": "with added as (insert into members values (:a,:p) on conflict do nothing returning author) select author from added union all select id from posts",
      "members_except.sql": "with edited as (update members set author=:a, post=:p returning author) select author from edited except select id from posts where id=:a",
      "update.sql": "update posts set writer=:a where id=:p returning writer",
      "same.sql": "select id from authors where id=:x or id=:x",
      "derived.sql": "select id from (select id::int from authors) t where id=:x",
      "expand.sql": "insert into activity select t.*, :post from (values (1, 2)) t",
      "qualified.sql": "select public.posts.id from public.posts where public.posts.id = :id",
      "star.sql": "select public.authors.* from authors where public.authors.id = :id",
      "renamed.sql": "select c.entry, who from changes c(entry) where c.entry = :change and who = :author",
      "switched.sql": "select c.* from changes c(who, change_id) where who = :change and c.change_id = :author",
      "renamed_cte.sql": "with changes as (select change_id::int from public.changes) select c.* from changes c(entry) where c.entry = :id",
      "after.sql": "select *, p.id as post_id from posts p join authors a using (id) where p.id = :id",
      "with.sql": "with unused as (select 1) select id from posts where id = :id",
      "beside.sql": "select p.id from posts p cross join (select 1 as id) q where p.id = :id",
      "using.sql": "select p.id from posts p join authors a using (id) where p.id = :id",
      "on.sql": "select p.id from posts p join authors a on p.writer = a.id and :id = p.id",
      "nested.sql": "select p.id from authors a, posts p join (select 1 as n) q on id = :id",
      "schemas.sql": "select public.posts.id from public.posts, archive.posts where public.posts.id = :id",
      "archive.sql": "select archive.posts.id from posts, archive.posts where archive.posts.id = :id",
      "path.sql": "select public.posts.id from posts, archive.posts where public.posts.id = :id",
      "values.sql": "select v.*, p.id::int as cast_id, p.id, q.* from posts p cross join (values ((row(1,2)).*)) v cross join generate_series(1,1) q(n)",
      "target.sql": "with posts as (select 1 as id) delete from posts where posts.id = :id returning posts.id",
      "returning.sql": "with members as (select 1 as n) update members m set post = :post from posts p where m.post = p.id returning m.*, p.id::int as cast_id, p.id as post_id, p.*",
      "returning_cte.sql": "with members as (select id::int as n from authors) delete from members m using members q where m.author = :author returning m.*, m.post as post_id, q.*",
      ...(version >= 170000 ? {
        "merge_actions.sql": "merge into posts p using changes c on p.id = :id when matched then update set writer = :writer when not matched then insert (writer, id) values (:author, :post) returning *",
        "merge_position.sql": "merge into posts p using changes c(k) on p.writer = c.who and c.k = :change when not matched then insert values (:post, :author) returning c.*, p.*",
        "merge_mixed.sql": "merge into posts p using changes c on p.writer = c.who when matched then update set writer = :both when not matched then insert values (:both, :cast_id::int) returning p.id::int as n",
      } : {}),
      ...(version >= 180000 ? {
        "aliases.sql": "update posts set writer = :writer returning with (old as o, new as n) o.writer as was, n.writer as now, o.writer::int as cast_id, n.*",
        "defaults.sql": "update posts set writer = null returning old.*, new.id as current_id",
        "shadowed.sql": "update posts p set writer = null from authors as old returning old.id as author, new.id as post",
        "insert_rows.sql": "insert into posts(id) values (:id) returning old.id as was, new.id as now",
        "delete_rows.sql": "delete from posts returning old.id as was, new.id as now",
        "merge_rows.sql": "with authors as (select id::int as id from public.authors) merge into posts p using authors a on p.writer = a.id and p.id = :id when matched then update set writer = a.id when not matched by source then delete returning old.id as was, new.id as now, a.id as source_id",
      } : {}),
      "source.sql": "with posts as (select 1 as id) update posts p set writer = null from posts q where q.id = :id returning q.id",
      "separate.sql": "with changed as (update activity set (n, author) = (1, null)) insert into members(author, post) values (1, :id) returning post as id",
      "prefix.sql": "insert into members select :author, t.* from (values (1)) t",
      "conflict.sql": "select 1 as n from posts p join authors a on p.id = :id where a.id = :id",
      "shadow.sql": "with posts as (select id::int from public.posts) select id from posts where id = :id",
      "merged.sql": "select id from posts p join authors a using (id) where id = :id",
      "hidden.sql": "select p.id from (posts join (select 1 as n) q on true) p where p.id = :id",
      "shift.sql": "with added as (insert into activity select t.*, :post from (values (1, 2)) t) select 1 as n",
      "events.sql": "select id from events where id = :id",
      "recent.sql": "select id from recent where id = :id",
      "inherited.sql": "select id from inherited where id = :id",
      "attendees.sql": "select id from attendees where id = :id",
      "follows.sql": "select id from follows where id = :id",
      "varchar.sql": "select handle as id from subscriptions where handle = :id",
      "text.sql": "select tag as id from subscriptions where :id = tag",
      "tags.sql": "select id from tags where :id = id",
      "subscribe.sql": "insert into subscriptions(handle, tag) values (:handle, :tag) returning *",
      "converted.sql": "select handle::text as id from subscriptions where handle = :id::text",
      "codes.sql": "select id from codes where id = :id",
    });
    const author = 'Id<number, "public.authors.id">';
    const post = 'Id<number, "public.posts.id">';
    const handle = 'Id<string, "public.handles.id">';
    const tag = 'Id<string, "public.tags.id">';
    for (const type of ["Params", "Row"]) assert.ok(files["subscribe.sql"]!.includes(`export type ${type} = { handle: ${handle}; tag: ${tag} };`), files["subscribe.sql"]!);
    const change = 'Id<number, "public.changes.change_id">';
    for (const file of ["renamed", "switched"]) {
      const text = files[file + ".sql"]!;
      assert.ok(text.includes(`export type Params = { change: ${change}; author: ${author} };`), text);
    }
    assert.ok(files["renamed.sql"]!.includes(`export type Row = { entry: ${change}; who: ${author} };`), files["renamed.sql"]!);
    assert.ok(files["switched.sql"]!.includes(`export type Row = { who: ${change}; change_id: ${author} };`), files["switched.sql"]!);
    assert.doesNotMatch(files["renamed_cte.sql"]!, /Id</);
    if (version >= 170000) {
      const actions = files["merge_actions.sql"]!;
      const position = files["merge_position.sql"]!;
      assert.ok(actions.includes(`export type Params = { id: ${post}; writer?: ${author} | null; author?: ${author} | null; post: ${post} };`), actions);
      assert.ok(actions.includes(`export type Row = { change_id: ${change} | null; who: ${author} | null; id: ${post} | null; writer: ${author} | null };`), actions);
      assert.ok(position.includes(`export type Params = { change: ${change}; post: ${post}; author?: ${author} | null };`), position);
      assert.ok(position.includes(`export type Row = { k: ${change} | null; who: ${author} | null; id: ${post} | null; writer: ${author} | null };`), position);
      assert.doesNotMatch(files["merge_mixed.sql"]!, /Id</);
    }
    if (version >= 180000) {
      assert.ok(files["aliases.sql"]!.includes(`export type Row = { was: ${author} | null; now: ${author} | null; cast_id: number | null; id: ${post}; writer: ${author} | null };`), files["aliases.sql"]!);
      assert.ok(files["defaults.sql"]!.includes(`export type Row = { id: ${post}; writer: ${author} | null; current_id: ${post} };`), files["defaults.sql"]!);
      assert.ok(files["shadowed.sql"]!.includes(`export type Row = { author: ${author}; post: ${post} };`), files["shadowed.sql"]!);
      assert.ok(files["insert_rows.sql"]!.includes(`export type Row = { was: ${post} | null; now: ${post} };`), files["insert_rows.sql"]!);
      assert.ok(files["delete_rows.sql"]!.includes(`export type Row = { was: ${post}; now: ${post} | null };`), files["delete_rows.sql"]!);
      assert.ok(files["merge_rows.sql"]!.includes(`export type Params = { id: ${post} };`), files["merge_rows.sql"]!);
      assert.ok(files["merge_rows.sql"]!.includes(`export type Row = { was: ${post}; now: ${post} | null; source_id: number | null };`), files["merge_rows.sql"]!);
    }
    assert.ok(files["read.sql"]!.includes(`export type Row = { id: ${author}; writer: ${post} };`), files["read.sql"]!);
    assert.ok(files["read.sql"]!.includes(`export type Params = { author: ${author}; post: ${post} };`), files["read.sql"]!);
    assert.ok(files["write.sql"]!.includes(`export type Row = { id: ${post}; writer: ${author} | null };`), files["write.sql"]!);
    assert.ok(files["write.sql"]!.includes(`export type Params = { author?: ${author} | null; post: ${post} };`), files["write.sql"]!);
    for (const file of ["members.sql", "members_union.sql"]) {
      assert.ok(files[file]!.includes(`export type Params = { a: ${author}; p: ${post} };`), files[file]!);
    }
    assert.doesNotMatch(files["members_union.sql"]!, /export type Row = .*Id</);
    assert.ok(files["members_except.sql"]!.includes(`export type Params = { a: number; p: ${post} };`), files["members_except.sql"]!);
    assert.ok(files["update.sql"]!.includes(`export type Params = { a?: ${author} | null; p: ${post} };`), files["update.sql"]!);
    assert.ok(files["same.sql"]!.includes(`export type Params = { x: ${author} };`), files["same.sql"]!);
    assert.ok(files["after.sql"]!.includes(`post_id: ${post}`), files["after.sql"]!);
    assert.ok(files["values.sql"]!.includes(`cast_id: number; id: ${post}`), files["values.sql"]!);
    assert.ok(files["returning.sql"]!.includes(`export type Params = { post: ${post} };`), files["returning.sql"]!);
    assert.ok(files["returning.sql"]!.includes(`export type Row = { author: ${author}; post: ${post}; cast_id: number; post_id: ${post}; id: ${post}; writer: ${author} | null };`), files["returning.sql"]!);
    assert.ok(files["returning_cte.sql"]!.includes(`export type Params = { author: ${author} };`), files["returning_cte.sql"]!);
    assert.ok(files["returning_cte.sql"]!.includes(`export type Row = { author: ${author} | null; post: ${post} | null; post_id: ${post} | null; n: number | null };`), files["returning_cte.sql"]!);
    assert.ok(files["prefix.sql"]!.includes(`export type Params = { author: ${author} };`), files["prefix.sql"]!);
    for (const file of ["through_view.sql", "redirect.sql"]) {
      const text = files[file]!;
      assert.ok(text.includes("export type Params = { id: number };"), text);
      assert.ok(text.includes("export type Row = { id: number | null };"), text);
    }
    const redirected = 'Id<number, "public.redirected.id">';
    assert.ok(files["redirect_inner.sql"]!.includes(`export type Params = { sent: number; kept: ${redirected} };`), files["redirect_inner.sql"]!);
    assert.ok(files["redirect_outer.sql"]!.includes(`export type Params = { kept: ${redirected}; sent: number };`), files["redirect_outer.sql"]!);
    assert.ok(files["redirect_shared.sql"]!.includes("export type Params = { id: number };"), files["redirect_shared.sql"]!);
    assert.ok(files["follow_cte.sql"]!.includes(`export type Params = { id: ${author} };`), files["follow_cte.sql"]!);
    for (const file of ["mixed", "cast", "view", "multiple", "pending", "shared", "derived", "expand", "conflict", "shadow", "merged", "hidden", "shift", "recent", "inherited", "source", "converted", "codes"]) {
      assert.doesNotMatch(files[file + ".sql"]!, /Id</, file);
    }
    const event = 'Id<number, "public.events.id">';
    for (const [file, id] of Object.entries({
      qualified: post, with: post, beside: post, using: post, on: post, nested: post, schemas: post,
      archive: 'Id<number, "archive.posts.id">', path: post, target: post, separate: post,
      not_redirected: redirected,
      events: event, attendees: event, follows: author, star: author,
      varchar: handle, text: tag, tags: tag,
    })) {
      const text = files[file + ".sql"]!;
      for (const type of ["Params", "Row"]) assert.ok(text.includes(`export type ${type} = { id: ${id} };`), file + ": " + text);
    }
    const lookup = "select id from authors where id = :id";
    const printed = spawnSync(nativeBinary(), ["analyze", "--format", "typescript", "--url", own.url, "--sql", lookup], { cwd: root, encoding: "utf8" });
    assert.equal(printed.status, 0, printed.stderr);
    const { tsc } = tscProject(undefined, {
      "author.sql": lookup,
      "printed.ts": `${printed.stdout}
declare const row: NonNullable<Returns>;
declare const post: import("./post.sql").Row;
const ok: Params = { id: row.id };
// @ts-expect-error the CLI's parameter must reject the mapper's post ID
const wrong: Params = { id: post.id };`,
      "post.sql": "select id from posts where id = :id",
      "add.sql": "insert into posts(id,writer) values (:post,:author) returning id",
      "main.ts": `import author from "./author.sql";
import post from "./post.sql";
import add from "./add.sql";
import { reylo } from "reylo/adapters/pg";
declare const client: Parameters<typeof reylo>[0];
const db = reylo(client);
const a = await db.run(author, { id: 1 });
const p = await db.run(post, { id: Number("1") });
if (a && p) {
  add.bindParams({ post: p.id, author: a.id });
  // @ts-expect-error the two rows' ID types disagree even outside a query call
  const wrong: typeof a.id = p.id;
  const widened: number = p.id;
  const accepted: typeof a.id = widened;
  // @ts-expect-error an author is not a post
  await db.run(post, { id: a.id });
  // @ts-expect-error the two inputs are swapped
  add.bindParams({ post: a.id, author: p.id });
  author.bindParams({ id: accepted });
}`,
    }, own.url);
    assert.deepEqual(tsc(), []);
    assert.deepEqual(tsc("--exactOptionalPropertyTypes"), []);
  } finally {
    await closeSessions();
    await own.drop();
  }
});

test("Postgres: js.brand_ids changes an incremental type check without changing the queries", { skip: pgLive }, async () => {
  const own = await postgresDatabase("reylo_brand_ids", "create table users(id uuid primary key); create table posts(id uuid primary key, author uuid not null references users)");
  try {
    const queries = {
      "user.sql": "select id from users where id = :id",
      "post.sql": "select id, author from posts where id = :id",
    };
    const { root, tsc } = tscProject(undefined, {
      ...queries,
      ".reylo.yaml": "js: {}\n",
      "main.ts": `import user from "./user.sql";
import type { Row } from "./post.sql";
declare const post: Row;
user.bindParams({ id: post.author });
user.bindParams({ id: post.id });`,
    }, own.url);
    const check = () => tsc("--incremental", "--tsBuildInfoFile", "app.tsbuildinfo");
    const branded = check();
    assert.equal(branded.filter((line) => line.includes("error TS")).length, 1);
    assert.match(branded.join("\n"), /main\.ts\(5,\d+\): error TS2322: .*public\.posts\.id.*public\.users\.id/);
    writeFileSync(join(root, ".reylo.yaml"), "js:\n  brand_ids: false\n");
    assert.deepEqual(check(), []);
    const files = await declarations(root, queries);
    for (const text of Object.values(files)) {
      assert.doesNotMatch(text, /~reylo:id|Id</);
      assert.match(text, /export type Params = \{ id: string \}/);
      assert.match(text, /decode\(value: string\): string/);
    }
    assert.match(files["post.sql"]!, /export type Row = \{ id: string; author: string \}/);
    writeFileSync(join(root, ".reylo.yaml"), "js:\n  brand_ids: true\n");
    assert.deepEqual(check(), branded);
  } finally {
    await closeSessions();
    await own.drop();
  }
});

test("Postgres: a list of parameters compared with a key, an IN list or an array of `= any` and `= all`, takes the key's IDs, and nothing less direct does", { skip: pgLive }, async () => {
  const own = await postgresDatabase("reylo_id_lists", `
    create table authors(id integer primary key);
    create table posts(id integer primary key, writer integer references authors, editor integer references authors);
    create table big(id bigint primary key);
    create table handles(id varchar(20) primary key);
    create table users(id uuid primary key);
    create table pending(x integer);
    alter table pending add foreign key(x) references authors not valid;
    create table links(x integer references authors references posts);
    create table members(author integer references authors, post integer references posts, primary key(author, post));
    create table votes(author integer, post integer, foreign key(author, post) references members);
    create table prices(id numeric primary key);
    create view names as select id from authors;
    create schema archive;
    create table archive.posts(id integer primary key);
  `);
  try {
    const root = project(own.url, "postgres");
    const files = await declarations(root, {
      "any.sql": "select id from posts where writer = any(:ids)",
      "all.sql": "select id from posts where id = all(:ids)",
      "in.sql": "select id from posts where id in (:a, :b)",
      "single.sql": "select id from posts where writer in (:a)",
      "repeated.sql": "select id from posts where id in (:a, :a) or editor = any(:ids) or (writer = any(:ids))",
      "join.sql": "select p.id from authors a join posts p on a.id = p.writer and a.id = any(:ids)",
      "self.sql": "select p.id from posts p join posts q on q.id = p.id where q.writer in (:x, :y)",
      "update.sql": "update posts set editor = null where writer = any(:ids) returning id",
      "delete.sql": "delete from posts where id in (:x, :y) returning id",
      "aliases.sql": "select c.entry from posts c(entry) where c.entry = any(:ids)",
      "members.sql": "select post from members where author = any(:ids)",
      "archive.sql": "select archive.posts.id from posts, archive.posts where archive.posts.id = any(:ids)",
      "big.sql": "select id from big where id = any(:ids) or id in (:a, :b)",
      "handles.sql": "select id from handles where id = any(:ids) or id in (:a, :b)",
      "users.sql": "select id from users where id = any(:ids) or id in (:a, :b)",
      // A row compared with a list of rows compares each field with its own.
      "row.sql": "select author from members where (author, post) in ((:a, :b))",
      // Compared with a key in each row of the list, once in the text.
      "row_left.sql": "select m.post from members m where (:x, m.post) in ((m.author, 1), (m.author, 2))",
      // The parameter's elements meet the key only through a cast, an expression, another value or another use.
      "cast.sql": "select id from posts where id = any(:ids::int[])",
      "built.sql": "select id from posts where id = any(array[:a::int, :b::int])",
      "mixed.sql": "select id from posts where id in (:a, 1, :b)",
      "column_item.sql": "select id from posts where id in (:a, writer)",
      "not_in.sql": "select id from posts where id not in (:a, :b)",
      "other_operator.sql": "select id from posts where id > all(:ids)",
      "none_of.sql": "select id from posts where id <> all(:ids) and writer <> :who",
      "qualified_operator.sql": "select id from posts where id operator(pg_catalog.=) any(:ids)",
      "other_use.sql": "select id from posts where id = any(:ids) and cardinality(:ids) > 0",
      "two_keys.sql": "select id from posts where id = any(:ids) or writer = any(:ids)",
      "reversed.sql": "select id from posts where :id = any(array[id, writer])",
      "subquery.sql": "select id from authors where id in (select writer from posts where writer = any(:ids))",
      "expression.sql": "select id from posts where id + 0 = any(:ids)",
      "row_hidden.sql": "select m.post from members m where (:x, m.post) in ((m.author, 1), (m.author, 2)) or exists (select from posts p where p.id = :x)",
      // Columns that are no single key's.
      "view.sql": "select id from names where id = any(:ids)",
      "unvalidated.sql": "select x from pending where x = any(:ids)",
      "two_targets.sql": "select x from links where x in (:a, :b)",
      "composite.sql": "select author from votes where author = any(:ids)",
      "numeric.sql": "select id from prices where id = any(:ids)",
      "derived.sql": "select id from (select id from posts) t where id = any(:ids)",
      "shadow.sql": "with posts as (select id::int from public.posts) select id from posts where id = any(:ids)",
    });
    const author = 'Id<number, "public.authors.id">';
    const post = 'Id<number, "public.posts.id">';
    const params = (file: string) => files[file + ".sql"]!.split("\n").find((line) => line.startsWith("export type Params = "));
    for (const [file, expected] of Object.entries({
      any: `{ ids: ${author}[] }`,
      all: `{ ids: ${post}[] }`,
      in: `{ a: ${post}; b: ${post} }`,
      not_in: `{ a: ${post}; b: ${post} }`,
      none_of: `{ ids: ${post}[]; who: ${author} }`,
      single: `{ a: ${author} }`,
      repeated: `{ a: ${post}; ids: ${author}[] }`,
      join: `{ ids: ${author}[] }`,
      self: `{ x: ${author}; y: ${author} }`,
      update: `{ ids: ${author}[] }`,
      delete: `{ x: ${post}; y: ${post} }`,
      aliases: `{ ids: ${post}[] }`,
      members: `{ ids: ${author}[] }`,
      archive: '{ ids: Id<number, "archive.posts.id">[] }',
      big: '{ ids: Id<number | bigint | string, "public.big.id">[]; a: Id<number | bigint | string, "public.big.id">; b: Id<number | bigint | string, "public.big.id"> }',
      handles: '{ ids: Id<string, "public.handles.id">[]; a: Id<string, "public.handles.id">; b: Id<string, "public.handles.id"> }',
      users: '{ ids: Id<string, "public.users.id">[]; a: Id<string, "public.users.id">; b: Id<string, "public.users.id"> }',
      row: `{ a: ${author}; b: ${post} }`,
      row_left: `{ x: ${author} }`,
    })) {
      assert.equal(params(file), `export type Params = ${expected};`, file);
    }
    for (const file of ["cast", "built", "mixed", "column_item", "other_operator", "qualified_operator", "other_use", "two_keys", "reversed", "subquery", "expression", "row_hidden", "view", "unvalidated", "two_targets", "composite", "numeric", "derived", "shadow"]) {
      assert.doesNotMatch(params(file)!, /Id</, file);
    }
  } finally {
    await closeSessions();
    await own.drop();
  }
});

test("Postgres: an ID list takes its key's IDs on pg and postgres.js, in a fresh and an incremental type check, as the project file sets it", { skip: pgLive || (!existsSync(join(DRIVERS, "pg")) && "lab/drivers is not installed") }, async () => {
  const own = await postgresDatabase("reylo_id_list_check", `
    create table authors(id integer primary key);
    create table posts(id integer primary key, writer integer not null references authors);
    create table big(id bigint primary key);
    insert into authors values (1), (2);
    insert into posts values (1, 2), (2, 1);
    insert into big values (1);
  `);
  const queries = {
    "author.sql": "select id from authors where id = :id",
    "post.sql": "select id, writer from posts where id = :id",
    "by_writers.sql": "select id from posts where writer = any(:ids) order by id",
    "by_ids.sql": "select id from posts where id in (:a, :b) order by id",
    "big.sql": "select id from big where id = any(:ids)",
  };
  try {
    const { root, tsc } = tscProject(undefined, {
      ...queries,
      ".reylo.yaml": "js: {}\n",
      "main.ts": `import type { Reylo as Pg } from "reylo/adapters/pg";
import type { Reylo as PostgresJs } from "reylo/adapters/postgres";
import author from "./author.sql";
import post from "./post.sql";
import byWriters from "./by_writers.sql";
import byIds from "./by_ids.sql";
import big from "./big.sql";
declare const client: Pg;
declare const sql: PostgresJs;
const a = await client.run(author, { id: 1 });
const p = await sql.run(post, { id: 1 });
if (a && p) {
  await client.run(byWriters, { ids: [a.id, p.writer, 3] });
  await sql.run(byWriters, { ids: [] });
  await sql.run(byIds, { a: p.id, b: 2 });
  big.bindParams({ ids: [1, 2n, "3"] });
  const authors: (typeof a.id)[] = [a.id];
  byWriters.bindParams({ ids: authors });
  const plain: number[] = [1];
  byWriters.bindParams({ ids: plain });
  await client.run(byWriters, { ids: [p.id] });
  await sql.run(byWriters, { ids: [a.id, p.id] });
  await client.run(byIds, { a: a.id, b: p.id });
  const posts: (typeof p.id)[] = [p.id];
  byWriters.bindParams({ ids: posts });
  const wrong: (typeof p.id)[] = authors;
}
`,
    }, own.url);
    for (const name of ["pg", "postgres", "@types/pg"]) {
      mkdirSync(join(root, "node_modules", dirname(name)), { recursive: true });
      symlinkSync(join(DRIVERS, name), join(root, "node_modules", name));
    }
    const check = () => tsc("--incremental", "--tsBuildInfoFile", "app.tsbuildinfo");
    const lines = (out: string[]) => out.flatMap((line) => /^\w+\.ts\((\d+),\d+\): error /.exec(line)?.slice(1).map(Number) ?? []);
    // An ID of the other key: in an array, beside the right one, in an IN list, and an array typed by either.
    const wrongLines = [21, 22, 23, 25, 26];
    const fresh = tsc();
    assert.deepEqual(lines(fresh), wrongLines, fresh.join("\n"));
    assert.match(fresh.join("\n"), /main\.ts\(21,\d+\): error TS2322: .*public\.posts\.id.*public\.authors\.id/);
    const branded = check();
    assert.deepEqual(branded, fresh);
    writeFileSync(join(root, ".reylo.yaml"), "js:\n  brand_ids: false\n");
    assert.deepEqual(check(), []);
    // Arrays that nest, and a codec, keep the IDs at each element.
    writeFileSync(join(root, ".reylo.yaml"), "allow_nested_arrays: true\njs:\n  codecs:\n    decimal: number\n");
    writeFileSync(join(root, "main.ts"), readFileSync(join(root, "main.ts"), "utf8").replace(`big.bindParams({ ids: [1, 2n, "3"] });`, `big.bindParams({ ids: [[1, 2n], ["3"]] });`));
    assert.deepEqual(lines(check()), wrongLines);
    const nested = await declarations(root, { "big.sql": queries["big.sql"], "by_writers.sql": queries["by_writers.sql"] });
    assert.ok(nested["big.sql"]!.includes('export type Params = { ids: NestedArray<Id<number | bigint | string, "public.big.id">> };'), nested["big.sql"]!);
    assert.ok(nested["by_writers.sql"]!.includes('export type Params = { ids: NestedArray<Id<number, "public.authors.id">> };'), nested["by_writers.sql"]!);
    // `reylo generate:typescript` writes the lists as the content mapper declares them.
    writeFileSync(join(root, ".reylo.yaml"), "js: {}\n");
    mkdirSync(join(root, "sql"));
    for (const [name, text] of Object.entries(queries)) writeFileSync(join(root, "sql", name), text);
    const generated = spawnSync(nativeBinary(), ["generate:typescript", "sql", "--out", "queries.ts"], { cwd: root, encoding: "utf8" });
    assert.equal(generated.status, 0, generated.stderr);
    assert.match(readFileSync(join(root, "queries.ts"), "utf8"), /type Params = \{ ids: Id<number, "public\.authors\.id">\[\] \}/);
    writeFileSync(join(root, "generated.ts"), `import { author, post, byWriters, byIds } from "./queries.ts";
declare const a: author.Row;
declare const p: post.Row;
byWriters.bindParams({ ids: [a.id, p.writer, 3] });
byIds.bindParams({ a: p.id, b: 2 });
byWriters.bindParams({ ids: [p.id] });
byIds.bindParams({ a: a.id, b: p.id });
`);
    writeFileSync(join(root, "tsconfig.json"), readFileSync(join(root, "tsconfig.json"), "utf8").replace(`"main.ts"`, `"generated.ts"`));
    const fromGenerated = tsc();
    assert.deepEqual(lines(fromGenerated), [6, 7], fromGenerated.join("\n"));
    // The lists bind as they did: the brand is a type alone.
    const pg = driver("pg");
    const client = new pg.Client({ connectionString: own.url });
    await client.connect();
    try {
      const byWriters = await built(root, "by_writers", queries["by_writers.sql"]);
      const byIds = await built(root, "by_ids", queries["by_ids.sql"]);
      const big = await built(root, "big", queries["big.sql"]);
      for (const db of [client, own.sql]) {
        assert.deepEqual([...((await on(db).run(byWriters.default, { ids: [1, 2] })) as object[])].map((r) => ({ ...r })), [{ id: 1 }, { id: 2 }]);
        assert.deepEqual([...((await on(db).run(byWriters.default, { ids: [] })) as object[])], []);
        assert.deepEqual([...((await on(db).run(byIds.default, { a: 2, b: 2 })) as object[])].map((r) => ({ ...r })), [{ id: 2 }]);
        assert.equal(((await on(db).run(big.default, { ids: [1n, "2"] })) as object[]).length, 1);
      }
    } finally {
      await client.end();
    }
  } finally {
    await closeSessions();
    await own.drop();
  }
});

test("Postgres: a custom equality operator does not identify its parameter with a key", { skip: pgLive }, async () => {
  const own = await postgresDatabase("reylo_id_operator", `
    create table tags(id varchar(20) primary key);
    create function prefix(text, varchar) returns boolean language sql as 'select starts_with($2, $1)';
    create operator = (leftarg = text, rightarg = varchar, function = prefix);
  `);
  try {
    const files = await declarations(project(own.url, "postgres"), {
      "prefix.sql": "select id from tags where :prefix = id",
      "any.sql": "select id from tags where id = any(:ids)",
      "in.sql": "select id from tags where id in (:a, :b)",
    });
    const text = files["prefix.sql"]!;
    assert.ok(text.includes("export type Params = { prefix: string };"), text);
    assert.ok(text.includes('export type Row = { id: Id<string, "public.tags.id"> };'), text);
    assert.ok(files["any.sql"]!.includes("export type Params = { ids: string[] };"), files["any.sql"]!);
    assert.ok(files["in.sql"]!.includes("export type Params = { a: string; b: string };"), files["in.sql"]!);
  } finally {
    await closeSessions();
    await own.drop();
  }
  // An equality of a user's ahead of the built-in on the search path.
  const shadowed = await postgresDatabase("reylo_id_shadowed", `
    create table authors(id integer primary key);
    create table posts(writer integer references authors);
    create function same(integer, integer) returns boolean language sql immutable as 'select $1 = $2';
    create operator public.= (leftarg = integer, rightarg = integer, function = same);
  `);
  try {
    await shadowed.sql.unsafe(`alter database ${new URL(shadowed.url).pathname.slice(1)} set search_path = public, pg_catalog`);
    const files = await declarations(project(shadowed.url, "postgres"), {
      "one.sql": "select writer from posts where writer = :id",
      "any.sql": "select writer from posts where writer = any(:ids)",
      "in.sql": "select writer from posts where writer in (:a, :b)",
    });
    for (const [file, expected] of Object.entries({ one: "{ id: number }", any: "{ ids: number[] }", in: "{ a: number; b: number }" })) {
      assert.ok(files[file + ".sql"]!.includes(`export type Params = ${expected};`), files[file + ".sql"]!);
    }
  } finally {
    await closeSessions();
    await shadowed.drop();
  }
});

test("MySQL: a bare read, write or equality of a key's column shares the key's identity, and nothing else does", { skip: mysqlLive }, async () => {
  const own = await mysqlDatabase("reylo_ids", `
    create table authors(id int primary key, handle varchar(20) not null unique);
    create table posts(id int primary key, writer int, foreign key (writer) references authors(id));
    create table tags(id varchar(20) primary key);
    create table post_tags(post int, tag varchar(20), primary key (post, tag), foreign key (post) references posts(id), foreign key (tag) references tags(id));
    create table profiles(author int primary key, foreign key (author) references authors(id));
    create table likes(profile int, foreign key (profile) references profiles(author));
    create table pairs(x int, y int, primary key (x, y));
    create table pair_refs(x int, y int, foreign key (x, y) references pairs(x, y));
    create table inline(author int references authors(id));
    create table handles(handle varchar(20), foreign key (handle) references authors(handle));
    create table drafts(id int primary key, note int invisible, writer int, foreign key (writer) references authors(id));
    create table hidden_posts(id int invisible primary key, writer int, foreign key (writer) references authors(id));
    create table flags(id tinyint(1) primary key);
    create table twice(author int, constraint first_author foreign key (author) references authors(id), constraint second_author foreign key (author) references authors(id));
    create table \`odd.name\`(\`key\` int primary key);
    create table big(id bigint unsigned primary key);
    create view author_names as select id from authors;
    create table sessions(id int primary key, \`current_user\` varchar(20) not null, foreign key (\`current_user\`) references tags(id));
    create table switches(id int primary key, \`@@version\` varchar(20) not null, foreign key (\`@@version\`) references tags(id));
    create table shares(id int primary key, owner bigint unsigned not null, foreign key (owner) references big(id));
  `);
  try {
    const root = project(own.url, "mysql2");
    const files = await declarations(root, {
      "read.sql": "select p.writer as id, p.id as writer from posts p where :author = p.writer and p.id = :post",
      "write.sql": "insert into posts(writer, id) values (:author, :post)",
      "positional.sql": "insert into drafts values (:draft, :author)",
      "set.sql": "insert into posts set id = :post, writer = :author",
      "upsert.sql": "insert into posts(id) values (:post) on duplicate key update writer = :author",
      "update.sql": "update posts set writer = :author where id = :post",
      "delete.sql": "delete from posts where writer <=> :author",
      "delete_using.sql": "delete from posts using authors as posts where posts.id = :author",
      "star_alias.sql": "select d.id from (select p.*, p.writer as id from hidden_posts p) d where d.id = :author",
      "star_expression.sql": "select d.id from (select p.*, p.writer + 1 as id from hidden_posts p) d where d.id = :v",
      "insert_values.sql": "insert into shares(id, owner) values (:id, :who)",
      "insert_select.sql": "insert into shares(id, owner) select :id, :who",
      "union_key.sql": "select d.writer from (select writer from posts union all select writer from hidden_posts) d where d.writer = :author",
      "union_keys.sql": "select d.writer from (select writer from posts union all select id from posts) d where d.writer = :v",
      "union_twice.sql": "select d.dst from (select writer as src, id as dst from posts union all select p.id, a.id from posts p join authors a on a.id = p.writer) d where d.dst = :v",
      "renamed_twice.sql": "select d.y from (select p.id, a.id from posts p join authors a on a.id = p.writer) as d(x, y) where d.y = :author",
      "renamed_wide.sql": "with d(low, high) as (select a.id, b.id from big a join big b on b.id > a.id) select high from d where high > :v and low = :who",
      "bare_wide.sql": "select s.id, b.id as owner_id from shares s join big b on b.id = s.owner where owner = :who",
      "called_bare.sql": "select id from sessions where current_user = :who",
      "called_aliased.sql": "select id from (select id, current_user as actor from sessions) d where d.actor = :who",
      "called_cte.sql": "with d as (select id, current_user as actor from sessions) select id from d where actor = :who",
      "called_quoted_aliased.sql": "select id from (select id, `current_user` as actor from sessions) d where d.actor = :who",
      "variable_aliased.sql": "select id from (select id, @@version as actor from switches) d where d.actor = :who",
      "variable_quoted.sql": "select id from (select id, `@@version` as actor from switches) d where d.actor = :who",
      "called_quoted.sql": "select id from sessions where `current_user` = :who",
      "star_window.sql": "select id from (select b.*, row_number() over (order by b.id) as rn from big b) d where id = :id",
      "bare_join.sql": "select p.id from posts p join authors a on a.id = p.writer where writer = :author",
      "using_star.sql": "select p.*, a.id as author_id from posts p join authors a using (id)",
      "using_bare.sql": "select id, writer from posts p join authors a using (id) where writer = :author",
      "text_cast.sql": "select id from tags where id = :tag::text",
      "mixed_cast.sql": "select id from tags where id = :tag or id = :tag::varchar(20)",
      "in.sql": "select id from posts where id in (:a, ((:b)))",
      "not_in.sql": "select id from posts where id not in (:a)",
      "unequal.sql": "select id from posts where id <> :a",
      "ordered.sql": "select id from posts where id > :b or id between :c and :d",
      "negated.sql": "select id from posts where not (id = :a)",
      "cast.sql": "select id from posts where id = cast(:x as signed)",
      "mixed.sql": "select cast(id as signed) as cast_id, writer + 0 as expr from posts where id = :x or writer = :x",
      "other_use.sql": "select id from authors where id = :x or id + 1 = :x",
      "same.sql": "select id from authors where id = :x or id = :x",
      "junction.sql": "select post, tag from post_tags where post = :post and tag = :tag",
      "joined.sql": "select p.*, a.id as author_id from posts p join authors a on a.id = p.writer where a.id = :author",
      "star.sql": "select * from drafts where id = :draft",
      "using.sql": "select p.id from posts p join authors a using (id) where p.id = :id",
      "merged.sql": "select id from posts p join authors a using (id) where id = :id",
      "derived.sql": "select id from (select id from posts) t where id = :id",
      "cte.sql": "with t as (select id from posts) select id from t where id = :id",
      "union.sql": "select id from posts where id = :post union all select id from authors where id = :author",
      "having.sql": "select id from posts group by id having id = :id",
      "case.sql": "select ID from posts where ID = :id",
      "quoted.sql": "select `key` from `odd.name` where `key` = :key",
      "view.sql": "select id from author_names where id = :id",
      "two_roles.sql": "select author from profiles where author = :id",
      "to_two_roles.sql": "select profile from likes where profile = :id",
      "composite.sql": "select x from pairs where x = :x",
      "composite_ref.sql": "select x from pair_refs where x = :x",
      "inline.sql": "select author from inline where author = :id",
      "unique_ref.sql": "select handle from handles where handle = :handle",
      "flags.sql": "select id from flags where id = :id",
      "twice.sql": "select author from twice where author = :id",
      "big.sql": "select id from big where id = :id",
    });
    const author = 'Id<number, "authors.id">';
    const post = 'Id<number, "posts.id">';
    const tag = 'Id<string, "tags.id">';
    const draft = 'Id<number, "drafts.id">';
    const has = (file: string, text: string) => assert.ok(files[file]!.includes(text), `${file}: ${text}\n${files[file]}`);
    has("read.sql", `export type Row = { id: ${author}; writer: ${post} };`);
    has("read.sql", `export type Params = { author: ${author}; post: ${post} };`);
    has("write.sql", `export type Params = { author?: ${author} | null; post: ${post} };`);
    has("update.sql", `export type Params = { author?: ${author} | null; post: ${post} };`);
    for (const file of ["set.sql", "upsert.sql"]) has(file, `export type Params = { post: ${post}; author?: ${author} | null };`);
    has("positional.sql", `export type Params = { draft: ${draft}; author?: ${author} | null };`);
    has("delete.sql", `export type Params = { author: ${author} };`);
    for (const file of ["delete_using.sql", "star_alias.sql"]) has(file, `export type Params = { author: ${author} };`);
    assert.doesNotMatch(files["star_expression.sql"]!, /Id</);
    // Without quotes, `current_user` is the function and `@@version` the variable, even beside a column of that name.
    for (const file of ["called_bare", "called_aliased", "called_cte", "variable_aliased"]) assert.doesNotMatch(/export type Params = .*/.exec(files[file + ".sql"]!)![0], /Id</, file);
    for (const file of ["called_quoted", "called_quoted_aliased", "variable_quoted"]) has(file + ".sql", `export type Params = { who: ${tag} };`);
    for (const file of ["insert_values.sql", "insert_select.sql"]) has(file, 'export type Params = { id: Id<number, "shares.id">; who: Id<number | bigint | string, "big.id"> };');
    // An ID past 2^53 goes back in as the read of it returned it.
    await own.db.query("insert into big values (9007199254740993)");
    const wide = await built(root, "wide", "select id from big where id = :id");
    const give = await built(root, "give", "insert into shares(id, owner) select :id, :who");
    const given = await built(root, "given", "select owner from shares where id = :id");
    const found = (await on(own.db).run(wide.default, { id: 9007199254740993n })) as { id: bigint };
    await on(own.db).run(give.default, { id: 1, who: found.id });
    assert.equal(((await on(own.db).run(given.default, { id: 1 })) as { owner: bigint }).owner, 9007199254740993n);
    // Two columns of one name in a later arm, or under a column list, are told apart by their place.
    for (const file of ["union_key.sql", "renamed_twice.sql"]) has(file, `export type Params = { author: ${author} };`);
    for (const file of ["union_keys.sql", "union_twice.sql"]) has(file, "export type Params = { v: number };");
    has("renamed_wide.sql", 'export type Params = { v: number | bigint | string; who: Id<number | bigint | string, "big.id"> };');
    has("bare_wide.sql", 'export type Params = { who: Id<number | bigint | string, "big.id"> };');
    has("bare_wide.sql", 'owner_id: Id<bigint, "big.id">');
    has("star_window.sql", 'export type Params = { id: Id<number | bigint | string, "big.id"> };');
    has("bare_join.sql", `export type Params = { author: ${author} };`);
    has("using_star.sql", `export type Row = { id: ${post}; writer: ${author} | null; author_id: ${author} };`);
    has("using_bare.sql", `export type Params = { author: ${author} };`);
    has("using_bare.sql", `export type Row = { id: number; writer: ${author} };`);
    for (const file of ["text_cast.sql", "mixed_cast.sql"]) {
      has(file, `export type Row = { id: ${tag} };`);
      has(file, "export type Params = { tag: string };");
    }
    has("in.sql", `export type Params = { a: ${post}; b: ${post} };`);
    has("junction.sql", `export type Params = { post: ${post}; tag: ${tag} };`);
    has("junction.sql", `export type Row = { post: ${post}; tag: ${tag} };`);
    has("joined.sql", `export type Row = { id: ${post}; writer: ${author} | null; author_id: ${author} };`);
    has("joined.sql", `export type Params = { author: ${author} };`);
    has("star.sql", `export type Row = { id: ${draft}; writer: ${author} | null };`);
    for (const file of ["using.sql", "having.sql"]) for (const type of ["Params", "Row"]) has(file, `export type ${type} = { id: ${post} };`);
    has("case.sql", `export type Params = { id: ${post} };`);
    has("case.sql", `export type Row = { ID: ${post} };`);
    for (const file of ["derived.sql", "cte.sql"]) has(file, `export type Params = { id: ${post} };`);
    has("union.sql", `export type Params = { post: ${post}; author: ${author} };`);
    for (const type of ["Params", "Row"]) has("quoted.sql", `export type ${type} = { key: Id<number, "\`odd.name\`.key"> };`);
    has("big.sql", 'export type Params = { id: Id<number | bigint | string, "big.id"> };');
    has("big.sql", 'export type Row = { id: Id<bigint, "big.id"> };');
    for (const file of ["not_in", "unequal", "negated"]) has(file + ".sql", `export type Params = { a: ${post} };`);
    // A use that is no bare equality or its negation, of a column of no single key, or of two keys at once.
    for (const file of ["ordered", "cast", "other_use", "mixed", "merged", "view", "two_roles", "to_two_roles", "composite", "composite_ref", "inline", "unique_ref", "flags", "twice"]) {
      const text = files[file + ".sql"]!;
      assert.doesNotMatch(/export type Params = .*/.exec(text)?.[0] ?? "", /Id</, file);
      if (["ordered", "cast"].includes(file)) has(file + ".sql", `export type Row = { id: ${post} };`);
      else if (file === "other_use") has("other_use.sql", `export type Row = { id: ${author} };`);
      else assert.doesNotMatch(text, /Id</, file);
    }
    // A derived table's, a WITH query's or a set operation's column is no table's.
    for (const file of ["derived", "cte", "union"]) assert.doesNotMatch(/export type Row = .*/.exec(files[file + ".sql"]!)?.[0] ?? "", /Id</, file);
    const lookup = "select id from authors where id = :id";
    const printed = spawnSync(nativeBinary(), ["analyze", "--format", "typescript", "--url", own.url, "--sql", lookup], { cwd: root, encoding: "utf8" });
    assert.equal(printed.status, 0, printed.stderr);
    assert.match(printed.stdout, /authors\.id/);
    const { tsc } = tscProject(undefined, {
      "author.sql": lookup,
      "printed.ts": `${printed.stdout}
declare const row: NonNullable<Returns>;
declare const post: import("./post.sql").Row;
const ok: Params = { id: row.id };
// @ts-expect-error the CLI's parameter must reject the mapper's post ID
const wrong: Params = { id: post.id };`,
      "post.sql": "select id, writer from posts where id = :id",
      "add.sql": "insert into post_tags(post, tag) values (:post, :tag)",
      "tag.sql": "select id from tags where id = :id",
      "main.ts": `import author from "./author.sql";
import post from "./post.sql";
import tag from "./tag.sql";
import add from "./add.sql";
declare const db: import("reylo/adapters/mysql2").Reylo;
const a = await db.run(author, { id: 1 });
const p = await db.run(post, { id: 1 });
const t = await db.run(tag, { id: "x" });
if (a && p && t) {
  add.bindParams({ post: p.id, tag: t.id });
  // @ts-expect-error a post's writer is an author, not a post
  await db.run(post, { id: p.writer! });
  // @ts-expect-error an author is not a post
  await db.run(post, { id: a.id });
  author.bindParams({ id: p.writer! });
  const widened: number = a.id;
  author.bindParams({ id: widened });
}`,
    }, own.url);
    assert.deepEqual(tsc(), []);
  } finally {
    await closeSessions();
    await own.drop();
  }
});

test("MySQL: an ID type follows a foreign key moved to another column, past the cached analysis, and a column grant that hides a key's part", { skip: mysqlLive }, async () => {
  const own = await mysqlDatabase("reylo_ids_moved", `
    create table parent(id int primary key);
    create table child(a int, b int, key (a), key (b), constraint fk foreign key (a) references parent(id));
    create table pairs(x int, y int, primary key (x, y));
    insert into pairs values (1, 1), (1, 2);
  `);
  const name = new URL(own.url).pathname.slice(1);
  // An account granted this database alone, so that the fingerprint holds still while other tests
  // make and drop theirs: only the change here can move it.
  const user = `reylo_ids_${process.pid}`;
  const account = await mysqlAccount(own.db, user, [name]);
  const narrow = `reylo_ids_narrow_${process.pid}`;
  await own.db.query(`drop user if exists '${narrow}'@'%'`);
  await own.db.query(`create user '${narrow}'@'%'`);
  try {
    const root = project(account.url(name), "mysql2");
    const queries = { "child.sql": "select a, b from child where a = :a and b = :b" };
    const parent = 'Id<number, "parent.id">';
    const before = (await declarations(root, queries))["child.sql"]!;
    assert.ok(before.includes(`export type Params = { a: ${parent}; b: number };`), before);
    await closeSessions();
    await own.db.query("alter table child drop foreign key fk");
    await own.db.query("alter table child add constraint fk foreign key (b) references parent(id)");
    const after = (await declarations(root, queries))["child.sql"]!;
    assert.ok(after.includes(`export type Params = { a: number; b: ${parent} };`), after);
    assert.ok(after.includes(`export type Row = { a: number; b: ${parent} };`), after);
    await closeSessions();
    // An account that may read x alone of PRIMARY KEY (x, y) sees x alone in key_column_usage,
    // while two rows share an x: x is no key's.
    await own.db.query(`grant select (x) on \`${name}\`.pairs to '${narrow}'@'%'`);
    const url = new URL(account.url(name));
    url.username = narrow;
    const pairs = (await declarations(project(url.href, "mysql2"), { "pairs.sql": "select x from pairs where x = :x" }))["pairs.sql"]!;
    assert.doesNotMatch(pairs, /Id</);
  } finally {
    await closeSessions();
    await own.db.query(`drop user if exists '${narrow}'@'%'`);
    await account.drop();
    await own.drop();
  }
});

test("MySQL: js.brand_ids false types every ID plainly, in the mapper and the CLI", { skip: mysqlLive }, async () => {
  const own = await mysqlDatabase("reylo_brand_ids", "create table users(id varchar(36) primary key); create table posts(id varchar(36) primary key, author varchar(36) not null, foreign key (author) references users(id))");
  try {
    const queries = {
      "user.sql": "select id from users where id = :id",
      "post.sql": "select id, author from posts where id = :id",
    };
    const { root, tsc } = tscProject(undefined, {
      ...queries,
      ".reylo.yaml": "js: {}\n",
      "main.ts": `import user from "./user.sql";
import type { Row } from "./post.sql";
declare const post: Row;
user.bindParams({ id: post.author });
user.bindParams({ id: post.id });`,
    }, own.url);
    const check = () => tsc("--incremental", "--tsBuildInfoFile", "app.tsbuildinfo");
    const branded = check();
    assert.equal(branded.filter((line) => line.includes("error TS")).length, 1);
    assert.match(branded.join("\n"), /main\.ts\(5,\d+\): error TS2322: .*posts\.id.*users\.id/);
    writeFileSync(join(root, ".reylo.yaml"), "js:\n  brand_ids: false\n");
    assert.deepEqual(check(), []);
    const files = await declarations(root, queries);
    for (const text of Object.values(files)) {
      assert.doesNotMatch(text, /~reylo:id|Id</);
      assert.match(text, /export type Params = \{ id: string \}/);
    }
    const printed = spawnSync(nativeBinary(), ["analyze", "--format", "typescript", "--url", own.url, "--sql", queries["post.sql"]], { cwd: root, encoding: "utf8" });
    assert.equal(printed.status, 0, printed.stderr);
    assert.doesNotMatch(printed.stdout, /Id</);
    writeFileSync(join(root, ".reylo.yaml"), "js:\n  brand_ids: true\n");
    assert.deepEqual(check(), branded);
  } finally {
    await closeSessions();
    await own.drop();
  }
});

test("Postgres: `sql` numbers the parameters and keeps a typed JSON parameter's cast as `$1::jsonb`", { skip: pgLive }, async () => {
  const own = await postgresDatabase("reylo_compiled");
  const url = new URL(own.url);
  const sql = own.sql;
  const root = project(url.href, "postgres");
  const names = `select :names::jsonb('{ "type": "array", "items": { "type": "string" } }') as names\n`;
  try {
    await sql.unsafe(`create table users (id int generated always as identity primary key, name text not null, email text); insert into users (name, email) values ('Ada', 'ada@example.com')`).simple();
    const getUser = await built(root, "get_user", GET_USER);
    assert.equal(getUser.default.sql, "select id, name, email from users where id = $1");
    assert.equal(getUser.sql, getUser.default.sql);
    assert.equal(getUser.default.raw, GET_USER);
    assert.equal(getUser.raw, GET_USER);
    assert.deepEqual({ ...((await on(sql).run(getUser.default, { id: 1 })) as object) }, { id: 1, name: "Ada", email: "ada@example.com" });
    const json = await built(root, "names", names);
    assert.equal(json.default.sql, "select $1::jsonb as names");
    assert.equal(json.default.raw, names);
    assert.deepEqual({ ...((await on(sql).run(json.default, { names: ["a", "b"] })) as object) }, { names: ["a", "b"] });
    await closeSessions();
    const declared = await declarations(root, { "get_user.sql": GET_USER, "names.sql": names });
    assert.deepEqual(texts(declared["get_user.sql"]!), [
      `export declare const sql: "select id, name, email from users where id = $1";`,
      `export declare const raw: "select id, name, email from users where id = :id\\n";`,
      `declare const getUser: Query<…> & QueryColumns<Row> & {`,
      `  readonly sql: string;`,
      `  readonly raw: typeof raw;`,
      `  readonly source: string;`,
    ]);
    assert.deepEqual(texts(declared["names.sql"]!).slice(0, 2), [`export declare const sql: "select $1::jsonb as names";`, `export declare const raw: ${JSON.stringify(names)};`]);
    // An order that is total is declared as the literal `true` on the Standard Query, and the
    // module carries it; one that is not total, or not ordered at all, declares and carries none.
    const listed = "select name from users order by id\n";
    const unordered = "select name from users order by name\n";
    const lines = await declarations(root, { "listed.sql": listed, "unordered.sql": unordered });
    assert.match(lines["listed.sql"]!, /^export interface StandardQuery { readonly query: { .*readonly ordered: true } }$/m);
    assert.match(lines["listed.sql"]!, /^  readonly "~standard": StandardQuery;$/m);
    assert.ok(!lines["unordered.sql"]!.includes("readonly ordered"), lines["unordered.sql"]!);
    await closeSessions();
    assert.equal((await built(root, "listed", listed)).default["~standard"].query.ordered, true);
    assert.equal("ordered" in (await built(root, "unordered", unordered)).default["~standard"].query, false);
  } finally {
    await closeSessions();
    await own.drop();
  }
});

test("Postgres: Slonik runs a built statement split at the engine's places of its placeholders, past an E'' string, a dollar quote and what a structured parameter's expansion wraps", { skip: pgLive }, async () => {
  const own = await postgresDatabase("reylo_compiled_slonik", "create table accounts (id int generated always as identity primary key, name text not null, role text not null default 'user')");
  const root = project(own.url);
  const { createPool } = await import("slonik");
  const slonik = await createPool(own.url);
  try {
    // An escaped quote inside an `E''` string, and `$1` and `:name` inside a dollar quote, are text: the real parameter after each binds.
    const escaped = await built(root, "escaped", "select E'it\\'s :not $1' as s, :id::int as id\n");
    assert.equal(escaped.default.sql, "select E'it\\'s :not $1' as s, $1::int as id");
    assert.deepEqual({ ...((await on(slonik).run(escaped.default, { id: 7 })) as object) }, { s: "it's :not $1", id: 7 });
    const quoted = await built(root, "quoted", "select $$costs $1 or :name$$ as note, :name::text as name\n");
    assert.equal(quoted.default.sql, "select $$costs $1 or :name$$ as note, $1::text as name");
    assert.deepEqual({ ...((await on(slonik).run(quoted.default, { name: "ada" })) as object) }, { note: "costs $1 or :name", name: "ada" });
    // A structured parameter's placeholder is inside its expansion, past the default copied for a key a row leaves out.
    const insert = await built(root, "insert", "insert into accounts :a::rows(name text not null, role? text not null)\n");
    await on(slonik).run(insert.default, { a: [{ name: "it's" }, { name: "$1" }] });
    await on(slonik).run(insert.default, { a: [{ name: "x", role: "admin" }] });
    assert.deepEqual(plain(await own.sql`select name, role from accounts order by id`), [{ name: "it's", role: "user" }, { name: "$1", role: "user" }, { name: "x", role: "admin" }]);
  } finally {
    await slonik.end();
    await closeSessions();
    await own.drop();
  }
});

test("SQLite: the hover checks the collation of the filter's index", async () => {
  const root = project("file:./app.db");
  const db = new DatabaseSync(join(root, "app.db"));
  db.exec("create table events (id integer primary key, pid text) strict; create index folded on events (pid collate nocase)");
  db.close();
  try {
    const declared = await declarations(root, {
      "exact.sql": "select id from events where pid = :p\n",
      "folded.sql": "select id from events where pid collate nocase = :p\n",
    });
    assert.match(declared["exact.sql"]!, /SQLite reads every row of events: no index serves its filter on pid/);
    assert.doesNotMatch(declared["folded.sql"]!, /reads every row/);
  } finally {
    await closeSessions();
  }
});

test("SQLite: the hover keeps the first order of the same filter columns across a union", async () => {
  const root = project("file:./app.db");
  const db = new DatabaseSync(join(root, "app.db"));
  db.exec("create table events (kind text, source text) strict");
  db.close();
  try {
    const declared = await declarations(root, {
      "events.sql": "select * from events where kind = :k and source = :s union all select * from events where source = :other_s and kind = :other_k\n",
    });
    assert.match(declared["events.sql"]!, /SQLite reads every row of events: no index serves its filter on kind, source/);
    assert.doesNotMatch(declared["events.sql"]!, /filter on source, kind/);
  } finally {
    await closeSessions();
  }
});

for (const database of ["Postgres", "SQLite"] as const) {
  test(`${database}: the hover names a foreign key check only when a write needs it`, { skip: database === "Postgres" && pgLive }, async () => {
    const schema = "create table users (id integer primary key, name text); create table children (id integer primary key, user_id integer references users(id));";
    const own = database === "Postgres" ? await postgresDatabase("reylo_key_note", schema) : undefined;
    const root = own ? project(own.url, "postgres") : project("file:./app.db");
    try {
      if (!own) {
        const db = new DatabaseSync(join(root, "app.db"));
        db.exec(schema);
        db.close();
      }
      const declared = await declarations(root, {
        "remove.sql": "delete from users where id = :id\n",
        "move.sql": "update users set id = :next_id where id = :id\n",
        "rename.sql": "update users set name = :name where id = :id\n",
      });
      const note = `${database} reads every row of children: no index serves its foreign key to users on user_id.`;
      for (const file of ["remove.sql", "move.sql"]) assert.ok(declared[file]!.includes(note), declared[file]!);
      assert.ok(!declared["rename.sql"]!.includes("reads every row"), declared["rename.sql"]!);
    } finally {
      await closeSessions();
      await own?.drop();
    }
  });
}

test("Postgres: the hover says where a statement reads every row of a table that an index could narrow, and fails nothing", { skip: pgLive }, async () => {
  const own = await postgresDatabase("reylo_scan_note", "create table calls (id int8 primary key, workspace_id int8 not null, status text not null); create index on calls (workspace_id)");
  const root = project(new URL(own.url).href, "postgres");
  try {
    const declared = await declarations(root, {
      "by_status.sql": "select id from calls where status = :status\n",
      "by_workspace.sql": "select id from calls where workspace_id = :workspace\n",
    });
    assert.ok(declared["by_status.sql"]!.includes("Postgres reads every row of calls: no index serves its filter status = :status."), declared["by_status.sql"]!);
    assert.ok(!declared["by_workspace.sql"]!.includes("reads every row"), declared["by_workspace.sql"]!);
  } finally {
    await closeSessions();
    await own.drop();
  }
});

test("Postgres: a lookup by key through a function named like its table returns a row or null, and a filter on another column an array", { skip: pgLive }, async () => {
  const own = await postgresDatabase("reylo_named_like_its_table");
  const url = new URL(own.url);
  const sql = own.sql;
  const root = project(url.href, "postgres");
  try {
    await sql.unsafe(`
      create table orgs (id int primary key, name text not null, note text);
      insert into orgs values (1, 'Acme', null), (2, 'Acme', 'n');
      create schema api;
      create function api.orgs(p_id int) returns setof public.orgs language sql stable begin atomic select * from public.orgs where id = p_id; end;
      create schema named;
      create function named.orgs(p_name text) returns setof public.orgs language sql stable begin atomic select * from public.orgs where name = p_name order by id; end;
    `).simple();
    const byKey = (await built(root, "by_key", "select id, name, note from api.orgs(:id)\n")).default;
    assert.deepEqual({ ...((await on(sql).run(byKey, { id: 1 })) as object) }, { id: 1, name: "Acme", note: null });
    assert.equal(await on(sql).run(byKey, { id: 7 }), null);
    const byName = (await built(root, "by_name", "select id, name from named.orgs(:name)\n")).default;
    assert.deepEqual([...((await on(sql).run(byName, { name: "Acme" })) as object[])].map((row) => ({ ...row })), [{ id: 1, name: "Acme" }, { id: 2, name: "Acme" }]);
    assert.equal(((await on(sql).run(byName, { name: "none" })) as object[]).length, 0);
  } finally {
    await closeSessions();
    await own.drop();
  }
});

test("Postgres: the hover says where a function's volatile label keeps Postgres from planning it into the query, and only there", { skip: pgLive }, async () => {
  const own = await postgresDatabase("reylo_volatile_note");
  const url = new URL(own.url);
  const sql = own.sql;
  const root = project(url.href, "postgres");
  const note = "comments_for(bigint) is volatile, but its body calls nothing volatile, so Postgres can't plan it into this query. Marking it stable lets a filter on its rows use an index.";
  try {
    await sql.unsafe(`
      create table comments (id int8 primary key, post_id int8 not null, body text not null);
      create function comments_for(p int8) returns table (id int8, body text) language sql as $$ select id, body from comments where post_id = p $$;
      create function comments_seen(p int8) returns table (id int8, seen_at timestamptz) language sql as $$ select id, clock_timestamp() from comments where post_id = p $$;
      create function comments_stable(p int8) returns table (id int8, body text) language sql stable as $$ select id, body from comments where post_id = p $$;
      create function comments_definer(p int8) returns table (id int8, body text) language sql security definer as $$ select id, body from comments where post_id = p $$;
      create function count_for(p int8) returns int8 language sql as $$ select count(*) from comments where post_id = p $$;
    `).simple();
    const declared = await declarations(root, {
      "reads.sql": "select id, body from comments_for(:p::int8)\n",
      "seen.sql": "select id, seen_at from comments_seen(:p::int8)\n",
      "stable.sql": "select id, body from comments_stable(:p::int8)\n",
      "definer.sql": "select id, body from comments_definer(:p::int8)\n",
      "scalar.sql": "select count_for(:p::int8) as n\n",
    });
    assert.ok(declared["reads.sql"]!.includes(note), declared["reads.sql"]!);
    for (const file of ["seen.sql", "stable.sql", "definer.sql", "scalar.sql"]) assert.ok(!declared[file]!.includes("is volatile"), file);
  } finally {
    await closeSessions();
    await own.drop();
  }
});

test("Postgres: a statement that runs only the server's own code declares its QueryError narrowed to what it writes through, and one a trigger runs on the whole of it", { skip: pgLive }, async () => {
  const own = await postgresDatabase("reylo_query_error");
  const url = new URL(own.url);
  const sql = own.sql;
  const root = project(url.href, "postgres");
  const insert = "insert into users (email, age) values (:email::text, :age::int)\n";
  const audited = "insert into audited (id) values (:id::int)\n";
  const select = "select id, email from users\n";
  try {
    await sql.unsafe(`
      create table users (id int generated always as identity primary key, email text unique not null, age int constraint adult check (age >= 18));
      create table audited (id int primary key);
      create function audit() returns trigger language plpgsql as $$ begin return new; end $$;
      create trigger audited_audit before insert on audited for each row execute function audit();
    `).simple();
    const declared = await declarations(root, { "insert_user.sql": insert, "insert_audited.sql": audited, "list_users.sql": select });
    const queryError = (file: string) => /^export type QueryError = ([\s\S]*?>);$/m.exec(declared[file]!)![1];
    assert.equal(queryError("insert_user.sql"), [
      `import("reylo").PostgresQueryError<{`,
      `  "23502": { column: "email" | "id"; table: "users" };`,
      `  "23505": { constraint: "users_email_key" | "users_pkey"; table: "users" };`,
      `  "23514": { constraint: "adult"; table: "users" };`,
      `}>`,
    ].join("\n"));
    assert.equal(queryError("insert_audited.sql"), `import("reylo").QueryError<"postgres">`);
    assert.equal(queryError("list_users.sql"), `import("reylo").PostgresQueryError<{}>`);
    assert.match(declared["insert_user.sql"]!, /^declare const insertUser: Query<.*, "none", "postgres", QueryError> & QueryColumns<Row> & \{$/m);
  } finally {
    await closeSessions();
    await own.drop();
  }
});

test("MySQL: `sql` has `?` placeholders and writes a typed JSON parameter's cast as `cast(? as json)`", { skip: mysqlLive }, async () => {
  const own = await mysqlDatabase("reylo_compiled");
  const url = new URL(own.url);
  const db = own.db;
  const root = project(url.href, "mysql2");
  const names = `select :names::json('{ "type": "array", "items": { "type": "string" } }') as names\n`;
  try {
    await db.query("create table users (id int auto_increment primary key, name varchar(100) not null, email varchar(100))");
    await db.query("insert into users (name, email) values ('Ada', 'ada@example.com')");
    const getUser = await built(root, "get_user", GET_USER);
    assert.equal(getUser.default.sql, "select id, name, email from users where id = ?");
    assert.equal(getUser.sql, getUser.default.sql);
    assert.equal(getUser.default.raw, GET_USER);
    assert.equal(getUser.raw, GET_USER);
    assert.deepEqual({ ...((await on(db).run(getUser.default, { id: 1 })) as object) }, { id: 1, name: "Ada", email: "ada@example.com" });
    const json = await built(root, "names", names);
    assert.equal(json.default.sql, "select cast(? as json) as names");
    assert.equal(json.default.raw, names);
    assert.deepEqual({ ...((await on(db).run(json.default, { names: ["a", "b"] })) as object) }, { names: ["a", "b"] });
    await closeSessions();
    const declared = await declarations(root, { "get_user.sql": GET_USER, "names.sql": names });
    assert.deepEqual(texts(declared["get_user.sql"]!), [
      `export declare const sql: "select id, name, email from users where id = ?";`,
      `export declare const raw: "select id, name, email from users where id = :id\\n";`,
      `declare const getUser: Query<…> & QueryColumns<Row> & {`,
      `  readonly sql: string;`,
      `  readonly raw: typeof raw;`,
      `  readonly source: string;`,
    ]);
    assert.deepEqual(texts(declared["names.sql"]!).slice(0, 2), [`export declare const sql: "select cast(? as json) as names";`, `export declare const raw: ${JSON.stringify(names)};`]);
  } finally {
    await closeSessions();
    await own.drop();
  }
});

test("the comment naming the file is sent and left out of sql, sqlcommenter: false leaves it off, and a running build sees the change", async () => {
  const root = project("file:./app.db");
  writeFileSync(join(root, ".reylo.yaml"), "sqlcommenter: false\n");
  const db = new DatabaseSync(join(root, "app.db"));
  db.exec("create table users (id integer primary key, name text not null, email text)");
  db.exec("insert into users (name, email) values ('Ada', 'ada@example.com')");
  try {
    const plain = await built(root, "get_user", GET_USER);
    assert.equal(plain.sql, "select id, name, email from users where id = ?");
    assert.equal(plain.default["~standard"].query.text, "select id, name, email from users where id = ?");
    assert.deepEqual({ ...((await on(db).run(plain.default, { id: 1 })) as object) }, { id: 1, name: "Ada", email: "ada@example.com" });
    const declared = await declarations(root, { "get_user.sql": GET_USER });
    assert.ok(texts(declared["get_user.sql"]!).includes(`export declare const sql: "select id, name, email from users where id = ?";`), declared["get_user.sql"]!);
    // The same process, after the project file turns it back on: the session it builds with is a
    // new one, and the statement it sends opens with the comment, as on SQLite, which `sql` leaves out.
    writeFileSync(join(root, ".reylo.yaml"), "sqlcommenter: true\n");
    const tagged = await built(root, "get_user_again", GET_USER);
    assert.equal(tagged.sql, "select id, name, email from users where id = ?");
    assert.equal(tagged.default["~standard"].query.text, "/*file='get_user_again.sql'*/ select id, name, email from users where id = ?");
    assert.deepEqual({ ...((await on(db).run(tagged.default, { id: 1 })) as object) }, { id: 1, name: "Ada", email: "ada@example.com" });
  } finally {
    db.close();
    await closeSessions();
  }
});

// `tsc` as a project runs it, with runExternalCode, over a project whose files are `files`:
// what it prints, a line per error, sorted. TypeScript's own launcher, run by this Node:
// node_modules/.bin holds a shell script, which Windows cannot start.
function tscProject(setup: string | undefined, files: Record<string, string>, url = "file:./app.db") {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "reylo-tsc-")));
  writeFileSync(join(root, "package.json"), `{ "type": "module" }`);
  writeFileSync(join(root, ".env"), `DATABASE_URL=${url}\n`);
  mkdirSync(join(root, "node_modules"));
  symlinkSync(ROOT, join(root, "node_modules", "reylo"));
  const compilerOptions = { target: "esnext", module: "nodenext", lib: ["esnext"], types: [], strict: true, noEmit: true, skipLibCheck: true, allowImportingTsExtensions: true };
  writeFileSync(join(root, "tsconfig.json"), JSON.stringify({ compilerOptions, contentMappers: [{ package: "reylo" }], include: Object.keys(files).filter((name) => name.endsWith(".ts")) }));
  for (const [name, text] of Object.entries(files)) writeFileSync(join(root, name), text);
  const db = (sql: string) => {
    const handle = new DatabaseSync(join(root, "app.db"));
    handle.exec(sql);
    handle.close();
  };
  if (setup !== undefined) db(setup);
  const tsc = (...flags: string[]) => {
    const r = spawnSync(process.execPath, [join(ROOT, "node_modules", "typescript", "bin", "tsc"), "-p", "tsconfig.json", "--runExternalCode", "--pretty", "false", ...flags], { cwd: root, encoding: "utf8" });
    return (r.stdout + r.stderr).trim().split("\n").filter(Boolean).sort();
  };
  return { root, db, tsc };
}

test("a module that names Temporal's types brings the lib that declares them, but in a project that may declare its own, and says where each copy of its row type starts", { skip: pgLive }, async () => {
  const at = "at: Temporal.Instant", half = "v: Float16Array";
  for (const row of [`{ ${at} }`, `{ ${half} }`, `{ ${at}; ${half} }`, "{ id: number }"]) {
    for (const ownTemporal of [false, true]) {
      const { text, rows } = queryModuleAt({ fileName: "q.sql", params: "{ id: number }", row, cardinality: "one", dialect: "postgres", queryError: "QueryError", doc: "", ownTemporal });
      assert.deepEqual(rows.map((start) => text.startsWith(row, start)), [true, true], row);
      assert.equal(text.includes("esnext.temporal"), row.includes(at) && !ownTemporal);
      assert.equal(text.includes("es2025.float16"), row.includes(half));
    }
  }
  const { url, drop } = await postgresDatabase("reylo_libs", "create table events (id int primary key, at timestamptz not null)");
  try {
    const { root, tsc } = tscProject(undefined, {
      ".reylo.yaml": "js:\n  codecs:\n    instant: Temporal.Instant\n",
      "get_event.sql": "select at from events where id = :id\n",
      "main.ts": `import { type Row } from "./get_event.sql";\ndeclare const row: Row;\nexport const wrong: number = row.at;\n`,
    }, url);
    const config = JSON.parse(readFileSync(join(root, "tsconfig.json"), "utf8"));
    writeFileSync(join(root, "tsconfig.json"), JSON.stringify({ ...config, compilerOptions: { ...config.compilerOptions, lib: ["es2024"] } }));
    assert.deepEqual(tsc(), ["main.ts(3,14): error TS2322: Type 'Instant' is not assignable to type 'number'."]);
    // One with temporal-spec installed, whose global types would clash with the lib's, takes its own.
    mkdirSync(join(root, "node_modules", "temporal-spec"));
    writeFileSync(join(root, "node_modules", "temporal-spec", "package.json"), JSON.stringify({ name: "temporal-spec", version: "1.0.1" }));
    writeFileSync(join(root, "own.ts"), "export {};\ndeclare global { namespace Temporal { class Instant { own: true } } }\n");
    writeFileSync(join(root, "tsconfig.json"), JSON.stringify({ ...config, include: ["main.ts", "own.ts"], compilerOptions: { ...config.compilerOptions, lib: ["es2024"] } }));
    assert.deepEqual(tsc(), ["main.ts(3,14): error TS2322: Type 'Instant' is not assignable to type 'number'."]);
  } finally {
    await closeSessions();
    await drop();
  }
});

test("SQLite: an error in a .sql file leaves the project's type errors in tsc's output", () => {
  const files = {
    "get_user.sql": "select id, nope from users where id = :id\n",
    "main.ts": `import getUser from "./get_user.sql";\nexport const query = getUser;\n`,
    "other.ts": `export const n: number = "a";\n`,
  };
  const { tsc } = tscProject("create table users (id integer primary key, name text not null)", files);
  // A transform's own diagnostics are syntax errors of the file, which `tsc` reports alone.
  assert.deepEqual(tsc(), ["get_user.sql(1,12): error reylo6: no such column: nope", "other.ts(1,14): error TS2322: Type 'string' is not assignable to type 'number'."]);
});

test("SQLite: a query nothing typed reports its own error alone, not one at each read of its result, while a typed query's errors stay", () => {
  const files = {
    "get_user.sql": "select id, nmae from users where id = :id\n",
    "list_users.sql": "select id, name from users order by id\n",
    "main.ts": [
      `import getUser, { type Row } from "./get_user.sql";`,
      `import listUsers from "./list_users.sql";`,
      `declare const db: import("reylo/adapters/node-sqlite").Reylo;`,
      `export const one: string = db.run(getUser, { id: 1 }).name;`,
      `export const tried = db.try(getUser, { id: 1 }).value?.name;`,
      `declare const row: Row;`,
      `export const read = row.email;`,
      `export const count: "many" | "one" | "maybeOne" | "none" = getUser.cardinality;`,
      `export const bad: number = db.run(listUsers)[0]!.name;`,
      `export const absent = db.run(listUsers)[0]!.nope;`,
      ``,
    ].join("\n"),
  };
  const { tsc } = tscProject("create table users (id integer primary key, name text not null)", files);
  assert.deepEqual(tsc(), [
    "get_user.sql(1,12): error reylo6: no such column: nmae",
    `main.ts(10,45): error TS2339: Property 'nope' does not exist on type '{ id: Id<number, "main.users.id">; name: string; }'.`,
    "main.ts(9,14): error TS2322: Type 'string' is not assignable to type 'number'.",
  ]);
});

test("SQLite: a query that takes no parameters takes them left out, {} or undefined, and refuses a key or a value that is no object", () => {
  const taken = [
    `await db.run(listUsers);`,
    `await db.run(listUsers, {});`,
    `await db.run(listUsers, undefined, {});`,
    `sync.run(listUsers, {});`,
    `await db.try(listUsers);`,
    `sync.try(listUsers, undefined);`,
    `listUsers.bindParams({});`,
    `await db.run(getUser, { id: 1 });`,
    `export const exec = <P, R, C extends import("reylo").Cardinality>(q: import("reylo").Query<P, R, C, "sqlite">, p: P) => db.run(q, ...([p] as import("reylo").ParamsArg<P>));`,
    `await exec(listUsers, {});`,
  ];
  const refused = [
    `await db.run(listUsers, { id: 1 });`,
    `await db.run(listUsers, 1);`,
    `sync.run(listUsers, "x");`,
    `await db.try(listUsers, { id: 1 }, {});`,
    `sync.try(listUsers, { id: 1 });`,
    `listUsers.bindParams({ id: 1 });`,
    `await exec(listUsers, { id: 1 });`,
  ];
  const files = {
    "list_users.sql": "select id, name from users order by id\n",
    "get_user.sql": "select id, name from users where id = :id\n",
    "main.ts": [`import listUsers from "./list_users.sql";`, `import getUser from "./get_user.sql";`, `declare const db: import("reylo/adapters/libsql").Reylo, sync: import("reylo/adapters/node-sqlite").Reylo;`, ...taken, ...refused, ``].join("\n"),
  };
  const { tsc } = tscProject("create table users (id integer primary key, name text not null)", files);
  const lines = tsc().map((line) => Number(/^main\.ts\((\d+),/.exec(line)?.[1]));
  assert.deepEqual(lines.sort((a, b) => a - b), refused.map((_, i) => 4 + taken.length + i));
});

test("SQLite: an incremental tsc checks a query and the files that import it again once the schema changes", () => {
  const files = {
    "get_user.sql": "select id, name from users where id = :id\n",
    "missing.sql": "select id, nope from users\n",
    "main.ts": `import getUser, { type Row } from "./get_user.sql";\nimport missing from "./missing.sql";\ndeclare const row: Row;\nexport const name: string = row.name;\nexport const queries = [getUser, missing];\n`,
  };
  const { db, tsc } = tscProject("create table users (id integer primary key, name text not null)", files);
  const incremental = () => tsc("--incremental", "--tsBuildInfoFile", "app.tsbuildinfo");
  assert.deepEqual(incremental(), ["missing.sql(1,12): error reylo6: no such column: nope"]);
  // Neither file's text changes: the schema does, which TypeScript keeps no record of but the identity the mapper gives it.
  db("alter table users drop column name; alter table users add column name integer not null default 0; alter table users add column nope text");
  assert.deepEqual(incremental(), ["main.ts(4,14): error TS2322: Type 'number' is not assignable to type 'string'."]);
});

const SQLITE_IDS = `
  create table accounts (id integer primary key, name text not null, handle text unique);
  create table events (id integer primary key, owner integer not null references accounts(id), reviewer integer references accounts, handle text references accounts(handle));
  create table tags (id text primary key) without rowid;
  create table labels (event integer not null references events, tag text not null references tags, primary key (event, tag));
  create view owners as select id, owner from events;
`;

test("SQLite: a key and a foreign key to it share an ID type, in the declaration and the type check", async () => {
  const queries = {
    "account.sql": "select id, name from accounts where id = :id",
    "event.sql": "select id, owner, reviewer, handle from events where id = :id",
    "by_owner.sql": "select id from events where owner = :owner",
    "some.sql": "select id from accounts where id in (:a, :b)",
    "move.sql": "update events set owner = :owner where id = :id returning owner",
    "label.sql": "insert into labels (event, tag) values (:event, :tag) returning *",
    "either.sql": "select id from events where owner = :who or reviewer = :who",
    "cast.sql": "select cast(id as integer) as id from events where id = cast(:id as integer)",
    "view.sql": "select owner from owners where owner = :owner",
    "union.sql": "select id from events where owner = :id union all select id from accounts where id = :id",
  };
  const { root, tsc } = tscProject(SQLITE_IDS, {
    ...queries,
    "main.ts": `import account from "./account.sql";
import event from "./event.sql";
import byOwner from "./by_owner.sql";
import some from "./some.sql";
import move from "./move.sql";
import label from "./label.sql";
import either from "./either.sql";
import cast from "./cast.sql";
import view from "./view.sql";
declare const db: import("reylo/adapters/node-sqlite").Reylo;
const a = db.run(account, { id: 1 });
const e = db.run(event, { id: Number("1") });
if (a && e) {
  db.run(byOwner, { owner: a.id });
  db.run(byOwner, { owner: e.owner });
  db.run(move, { owner: e.reviewer ?? a.id, id: e.id });
  db.run(some, { a: a.id, b: 2 });
  db.run(label, { event: e.id, tag: "x" });
  db.run(either, { who: e.owner });
  db.run(cast, { id: a.id });
  db.run(view, { owner: e.id });
  // @ts-expect-error an event is not an account
  db.run(byOwner, { owner: e.id });
  // @ts-expect-error nor in an IN list
  db.run(some, { a: e.id, b: a.id });
  // @ts-expect-error the two are swapped
  db.run(move, { owner: e.id, id: a.id });
  // @ts-expect-error a parameter written twice takes the key both uses take
  db.run(either, { who: e.id });
  // @ts-expect-error the two rows' ID types disagree outside a query call too
  const wrong: typeof a.id = e.id;
  const widened: number = e.id;
  db.run(account, { id: widened });
}
`,
  });
  try {
    assert.deepEqual(tsc(), []);
    const files = await declarations(root, queries);
    const account = 'Id<number, "main.accounts.id">';
    const event = 'Id<number, "main.events.id">';
    const tag = 'Id<string, "main.tags.id">';
    // A key read whole, or a foreign key to it; a unique key that is not the primary key is none.
    assert.ok(files["event.sql"]!.includes(`export type Row = { id: ${event}; owner: ${account}; reviewer: ${account} | null; handle: string | null };`), files["event.sql"]!);
    assert.ok(files["event.sql"]!.includes(`export type Params = { id: ${event} };`), files["event.sql"]!);
    assert.ok(files["some.sql"]!.includes(`export type Params = { a: ${account}; b: ${account} };`), files["some.sql"]!);
    assert.ok(files["move.sql"]!.includes(`export type Params = { owner: ${account}; id: ${event} };`), files["move.sql"]!);
    assert.ok(files["move.sql"]!.includes(`export type Row = { owner: ${account} };`), files["move.sql"]!);
    assert.ok(files["label.sql"]!.includes(`export type Params = { event: ${event}; tag: ${tag} };`), files["label.sql"]!);
    assert.ok(files["label.sql"]!.includes(`export type Row = { event: ${event}; tag: ${tag} };`), files["label.sql"]!);
    assert.ok(files["either.sql"]!.includes(`export type Params = { who: ${account} };`), files["either.sql"]!);
    // A cast, a view and a compound keep the plain type, while each use of a parameter there
    // can still compare it with a key.
    for (const file of ["cast.sql", "view.sql"]) assert.doesNotMatch(files[file]!, /Id</, file);
    assert.ok(files["union.sql"]!.includes(`export type Params = { id: ${account} };\nexport type Row = { id: number };`), files["union.sql"]!);
  } finally {
    await closeSessions();
  }
});

test("SQLite: a qualified star keeps the integer type but not a choice between two different keys", async () => {
  const { root } = tscProject(`
    create table a (id integer primary key);
    create table b (id integer primary key);
    insert into b values (7);
    create view v as select a.* from a right join b using(id);
  `, {});
  const db = new DatabaseSync(join(root, "app.db"));
  try {
    const queries = {
      right: "select a.* from a right join b using(id)",
      full: "select a.* from a full join b using(id)",
      natural: "select a.* from a natural right join b",
      derived: "select a.* from a full join (select id from b) x using(id)",
      first: "select * from v",
      again: "select id from v",
      explicit: "select a.id from a right join b using(id)",
    };
    const declarationsByFile = await declarations(root, Object.fromEntries(Object.entries(queries).map(([name, sql]) => [name + ".sql", sql])));
    // Before 3.54 an unmatched row can supply b's id even when the statement names a.*.
    const version = String(db.prepare("select sqlite_version() as v").get()!.v);
    const merged = /^3\.(\d+)\./.exec(version);
    assert.ok(merged, version);
    for (const [name, sql] of Object.entries(queries)) {
      const type = name === "explicit" ? 'Id<number, "main.a.id">' : "number";
      const text = declarationsByFile[name + ".sql"]!;
      assert.ok(text.includes(`export type Row = { id: ${type} | null };`), text);
      const rows: { id: number | null }[] = [{ id: name !== "explicit" && Number(merged[1]) < 54 ? 7 : null }];
      assert.deepEqual(plain(db.prepare(sql).all()), rows, name);
      const q = await built(root, name, sql);
      assert.deepEqual(plain((await on(db).run(q.default, {})) as object[]), rows, name);
    }
  } finally {
    db.close();
    await closeSessions();
  }
});

test("SQLite: js.brand_ids: false gives plain types, and a changed foreign key a table the query never reads checks again", async () => {
  const { root, db, tsc } = tscProject(SQLITE_IDS, {
    "by_owner.sql": "select id, owner from events where owner = :owner",
    "account.sql": "select id from accounts where id = :id",
    "main.ts": `import byOwner from "./by_owner.sql";
import type { Row } from "./account.sql";
declare const account: Row;
declare const event: import("./by_owner.sql").Row;
byOwner.bindParams({ owner: account.id });
byOwner.bindParams({ owner: event.id });
`,
  });
  try {
    const check = () => tsc("--incremental", "--tsBuildInfoFile", "app.tsbuildinfo");
    const branded = check();
    assert.equal(branded.filter((line) => line.includes("error TS")).length, 1, branded.join("\n"));
    assert.match(branded.join("\n"), /main\.ts\(6,\d+\): error TS2322: .*main\.events\.id.*main\.accounts\.id/);
    writeFileSync(join(root, ".reylo.yaml"), "js:\n  brand_ids: false\n");
    assert.deepEqual(check(), []);
    const files = await declarations(root, { "by_owner.sql": "select id, owner from events where owner = :owner" });
    assert.doesNotMatch(files["by_owner.sql"]!, /~reylo:id|Id</);
    assert.match(files["by_owner.sql"]!, /export type Row = \{ id: number; owner: number \}/);
    writeFileSync(join(root, ".reylo.yaml"), "js:\n  brand_ids: true\n");
    assert.deepEqual(check(), branded);
    // The accounts' key becomes two columns: the query reads events alone, and its owner is a key's no more.
    db("pragma foreign_keys = off; drop table accounts; create table accounts (id integer, name text not null, handle text unique, primary key (id, name))");
    assert.deepEqual(check(), []);
  } finally {
    await closeSessions();
  }
});
