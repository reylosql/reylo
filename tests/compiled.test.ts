import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, realpathSync, symlinkSync, writeFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { sqlModule } from "../src/loader.ts";
import { defineQuery } from "../src/index.ts";
import { nativeBinary } from "../src/native.ts";
import { declarations, DRIVERS, handWritten, pgLive, mysqlLive, MODULE, plain, postgresDatabase, closeSessions, mysqlDatabase, ROOT } from "./helpers.ts";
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
    assert.ok(lines.includes("export type Params = { id: number };"), declared["get_user.sql"]!);
    assert.ok(!lines.some((line) => line.startsWith("export type Values")), declared["get_user.sql"]!);
    assert.match(lines.find((line) => line.startsWith("declare const getUser:"))!, /^declare const getUser: Query<\{ id: number \}, \{ id: number; name: string; email: string \| null \}, "maybeOne", "sqlite", QueryError> & /);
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
import { reylo } from "reylo/pg";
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

test("Postgres: a custom equality operator does not identify its parameter with a key", { skip: pgLive }, async () => {
  const own = await postgresDatabase("reylo_id_operator", `
    create table tags(id varchar(20) primary key);
    create function prefix(text, varchar) returns boolean language sql as 'select starts_with($2, $1)';
    create operator = (leftarg = text, rightarg = varchar, function = prefix);
  `);
  try {
    const files = await declarations(project(own.url, "postgres"), {
      "prefix.sql": "select id from tags where :prefix = id",
    });
    const text = files["prefix.sql"]!;
    assert.ok(text.includes("export type Params = { prefix: string };"), text);
    assert.ok(text.includes('export type Row = { id: Id<string, "public.tags.id"> };'), text);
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
      `declare const db: import("reylo/node-sqlite").Reylo;`,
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
    "main.ts(10,45): error TS2339: Property 'nope' does not exist on type '{ id: number; name: string; }'.",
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
    "main.ts": [`import listUsers from "./list_users.sql";`, `import getUser from "./get_user.sql";`, `declare const db: import("reylo/libsql").Reylo, sync: import("reylo/node-sqlite").Reylo;`, ...taken, ...refused, ``].join("\n"),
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
