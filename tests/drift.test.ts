// A module whose statement's result no longer has its columns, after a migration under `select *`:
// each column it declares is still read by its kind, a type the database created among them, with
// no catalog lookup in the process (src/decode.ts, `declaredColumn`), and a column it doesn't declare
// is the server's text. This file defines no query by hand, so nothing installs the lookup.
import { test } from "node:test";
import { tracingChannel } from "node:diagnostics_channel";
import assert from "node:assert/strict";
import { mkdtempSync, writeFileSync } from "node:fs";
import { DatabaseSync, type SQLInputValue } from "node:sqlite";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { sqlModule } from "../src/loader.ts";
import { DecodeError } from "../src/values.ts";
import { defineQuery, type QueryTrace } from "../src/index.ts";
import { closeSessions, driver, handWritten, MODULE, mysqlDatabase, mysqlLive, pgLive, postgresDatabase, retypedWarnings } from "./helpers.ts";

// Each test here runs a module on a schema a migration changed under it, and checks the warnings it emits itself.
retypedWarnings.expected = true;

/** The REYLO_COLUMN_RETYPED warnings the process emits until `stop`. */
function retypedWarningsSeen(): { messages: string[]; stop(): void } {
  const messages: string[] = [];
  const on = (w: Error & { code?: string }) => {
    if (w.code === "REYLO_COLUMN_RETYPED") messages.push(w.message);
  };
  process.on("warning", on);
  return { messages, stop: () => process.off("warning", on) };
}

test("postgres: after a migration adds a column under select *, a created type the module declares is still read by its kind on pg, postgres.js and PGlite", { skip: pgLive, timeout: 60_000 }, async () => {
  const seen = retypedWarningsSeen();
  const own = await postgresDatabase("reylo_drift", "create type mood as enum ('happy', 'sad'); create table items (id int primary key, tags mood[] not null); insert into items values (1, '{happy,sad}')");
  const root = mkdtempSync(join(tmpdir(), "reylo-drift-"));
  writeFileSync(join(root, "package.json"), "{}");
  writeFileSync(join(root, ".env"), `DATABASE_URL=${own.url}\n`);
  const built = async (name: string, sql: string) => {
    writeFileSync(join(root, `${name}.sql`), sql);
    const { code } = await sqlModule(join(root, `${name}.sql`), sql);
    writeFileSync(join(root, `${name}.mjs`), code.replace(`from "reylo/module"`, `from ${JSON.stringify(MODULE)}`));
    return (await import(pathToFileURL(join(root, `${name}.mjs`)).href)).default;
  };
  const items = await built("items", "select * from items order by id");
  // A plain enum, which a later query on a client reads after a drifted one.
  const mood = await built("mood", "select 'sad'::mood as m");
  // A column the migration adds under a name a later column of the statement holds: only the field the row keeps is matched by name.
  const shadowed = await built("shadowed", "select items.id, array['happy'::mood] as moods, 'ok'::text as label from items");
  const postgres = driver("postgres");
  const admin = postgres(own.url, { max: 1, onnotice: () => {} });
  await admin.unsafe("alter table items add column note text; update items set note = 'x'");
  const shadowedNow = await built("shadowed_now", "select items.*, array['happy'::mood] as moods, 'ok'::text as tags from items");
  await admin.unsafe("alter table items add column extra int");
  const pg = driver("pg");
  const client = new pg.Client({ connectionString: own.url });
  await client.connect();
  const js = postgres(own.url, { max: 1 });
  try {
    for (const db of [client, js]) assert.deepEqual(await items.run(db), [{ id: 1, tags: ["happy", "sad"], note: "x", extra: null }]);
    void shadowed;
    // The statement's own `tags` is text; the table's, which a migration added, is an enum array the
    // row doesn't keep. On clients that have met neither type, so that nothing learned before decides.
    const fresh = new pg.Client({ connectionString: own.url });
    await fresh.connect();
    const freshJs = postgres(own.url, { max: 1 });
    try {
      for (const db of [fresh, freshJs]) assert.deepEqual(await shadowedNow.run(db), [{ id: 1, tags: "ok", note: "x", extra: null, moods: ["happy"] }]);
    } finally {
      await fresh.end();
      await freshJs.end();
    }
    // postgres.js renaming every column. From 4.2 its query leaves the renaming out, in a transaction
    // too; before, the module's names are matched under it, and the rows have the renamed names.
    const upper = (make: any) => make(own.url, { max: 1, transform: { column: { from: (name: string) => name.toUpperCase() } } });
    const upper42 = upper(postgres);
    try {
      const declared = [{ id: 1, tags: ["happy", "sad"], note: "x", extra: null }];
      assert.deepEqual(await items.run(upper42), declared);
      assert.deepEqual(await upper42.begin((tx: unknown) => items.run(tx)), declared);
    } finally {
      await upper42.end();
    }
    const upper3 = upper(driver("postgres-3"));
    try {
      // The columns the module declares keep its names; a column a migration added has the renamed one.
      assert.deepEqual(await items.run(upper3), [{ id: 1, tags: ["happy", "sad"], NOTE: "x", EXTRA: null }]);
    } finally {
      await upper3.end();
    }
    // A column a migration adds under a name the renaming gives a declared one: neither takes the declared kind.
    await admin.unsafe(`create table lists (id int primary key, mood_list mood[]); insert into lists values (1, '{sad}')`);
    const lists = await built("lists", "select * from lists");
    await admin.unsafe(`alter table lists add column "moodList" mood; update lists set "moodList" = 'sad'`);
    const postgres3 = driver("postgres-3");
    const camel = postgres3(own.url, { max: 1, transform: postgres3.camel });
    const camelNow = postgres(own.url, { max: 1, transform: postgres.camel });
    try {
      assert.deepEqual(await lists.run(camel), [{ id: 1, moodList: "sad" }]);
      assert.deepEqual(await lists.run(camelNow), [{ id: 1, mood_list: ["sad"], moodList: "sad" }]);
    } finally {
      await camel.end();
      await camelNow.end();
    }
    // The declared column retyped, and a column added under the name the renaming gives it: the one
    // field of that name is not the declaration's, and what it is read as teaches the client nothing.
    await admin.unsafe(`create table retyped (id int primary key, mood_list mood[]); insert into retyped values (1, '{sad}')`);
    const retyped = await built("retyped", "select * from retyped");
    await admin.unsafe(`alter table retyped drop column mood_list; alter table retyped add column mood_list int; alter table retyped add column "moodList" mood; update retyped set mood_list = 1, "moodList" = 'sad'`);
    const camelRetyped = postgres3(own.url, { max: 1, transform: postgres3.camel });
    const camelRetypedNow = postgres(own.url, { max: 1, transform: postgres.camel });
    try {
      assert.deepEqual(await retyped.run(camelRetyped), [{ id: 1, moodList: "sad" }]);
      assert.deepEqual(await retyped.run(camelRetypedNow), [{ id: 1, mood_list: 1, moodList: "sad" }]);
      for (const db of [camelRetyped, camelRetypedNow]) assert.deepEqual(await mood.run(db), { m: "sad" });
    } finally {
      await camelRetyped.end();
      await camelRetypedNow.end();
    }
    // The statement's alias still wins in the row, beside a column a migration adds under its name:
    // nothing says which field the declaration is, so the alias is read as its text, not by a guess.
    await admin.unsafe(`create table tagged (id int primary key); insert into tagged values (1)`);
    const aliased = await built("aliased", "select tagged.*, array['sad'::mood] as tags from tagged");
    await admin.unsafe(`alter table tagged add column tags int`);
    const freshAlias = postgres(own.url, { max: 1 });
    const freshAliasPg = new pg.Client({ connectionString: own.url });
    await freshAliasPg.connect();
    try {
      for (const db of [freshAlias, freshAliasPg]) assert.deepEqual(await aliased.run(db), [{ id: 1, tags: "{sad}" }]);
    } finally {
      await freshAlias.end();
      await freshAliasPg.end();
    }
    // An array of two dimensions, whose oid is its element's array's: it fits its declaration, so it and
    // an added enum of its name are both left, and neither takes the declared kind, nor teaches the
    // client one for the enum.
    await admin.unsafe(`create table things (id int primary key); insert into things values (1)`);
    const ranked = await built("ranked", "select array[[1,2],[3,4]] as tags, things.* from things");
    await admin.unsafe(`alter table things add column tags mood; update things set tags = 'sad'`);
    const freshRank = postgres(own.url, { max: 1 });
    try {
      assert.deepEqual(await ranked.run(freshRank), [{ tags: "sad", id: 1 }]);
      assert.deepEqual(await mood.run(freshRank), { m: "sad" });
    } finally {
      await freshRank.end();
    }
    // A row value's column retyped to a built-in type: it is read by its type, not as the row it was.
    await admin.unsafe(`create type pair as (n int, s text); create table payloads (id int primary key, payload pair); insert into payloads values (1, row(1, 'a'))`);
    const payloads = await built("payloads", "select * from payloads");
    await admin.unsafe(`alter table payloads drop column payload; alter table payloads add column payload int; alter table payloads add column note text; update payloads set payload = 42`);
    const freshPayload = postgres(own.url, { max: 1 });
    try {
      assert.deepEqual(await payloads.run(freshPayload), [{ id: 1, payload: 42, note: null }]);
      // Retyped again, to regclass, a built-in type with no reader of its own, which reads as its text.
      await admin.unsafe(`alter table payloads alter column payload type regclass using 'pg_class'::regclass`);
      assert.deepEqual(await payloads.run(freshPayload), [{ id: 1, payload: "pg_class", note: null }]);
      // And to text.
      await admin.unsafe(`alter table payloads alter column payload type text using '42'`);
      const freshText = new pg.Client({ connectionString: own.url });
      await freshText.connect();
      try {
        for (const db of [freshText, freshPayload]) assert.deepEqual(await payloads.run(db), [{ id: 1, payload: "42", note: null }]);
      } finally {
        await freshText.end();
      }
    } finally {
      await freshPayload.end();
    }
    // A row value's column replaced by a text column, the result as wide as before: by its type.
    await admin.unsafe(`create table replaced (id int primary key, payload pair); insert into replaced values (1, row(1, 'a'))`);
    const replaced = await built("replaced", "select * from replaced");
    await admin.unsafe(`alter table replaced drop column payload; alter table replaced add column note regclass; update replaced set note = 'pg_class'`);
    const regclassFirst = new pg.Client({ connectionString: own.url });
    await regclassFirst.connect();
    try {
      assert.deepEqual(await replaced.run(regclassFirst), [{ id: 1, note: "pg_class" }]);
    } finally {
      await regclassFirst.end();
    }
    await admin.unsafe(`alter table replaced alter column note type text using '42'`);
    const freshReplaced = new pg.Client({ connectionString: own.url });
    await freshReplaced.connect();
    try {
      assert.deepEqual(await replaced.run(freshReplaced), [{ id: 1, note: "42" }]);
    } finally {
      await freshReplaced.end();
    }
    // A column renamed and another added under a name like it: the new one is no declared column.
    await admin.unsafe(`create table moods (id int primary key, mood_list mood[]); insert into moods values (1, '{sad}')`);
    const moods = await built("moods", "select * from moods");
    await admin.unsafe(`alter table moods rename column mood_list to retired_moods; alter table moods add column moodlist mood; update moods set moodlist = 'sad'`);
    const renamed = new pg.Client({ connectionString: own.url });
    await renamed.connect();
    try {
      assert.deepEqual(await moods.run(renamed), [{ id: 1, retired_moods: "{sad}", moodlist: "sad" }]);
    } finally {
      await renamed.end();
    }
    // Only the two columns a migration replaced under their own names with another type are named:
    // no column added under `select *`, renamed, or of a type the database created.
    await new Promise((resolve) => setImmediate(resolve));
    assert.deepEqual(
      seen.messages.map((m) => m.slice(0, m.indexOf(":"))),
      ["retyped.sql", "payloads.sql"],
    );
  } finally {
    seen.stop();
    await client.end();
    await js.end();
    await admin.end();
    await closeSessions();
    await own.drop();
  }
});

test("postgres: a table whose columns are in another order than the build's is read by name, and teaches no other query a kind, on pg, pg-promise, postgres.js and PGlite", { skip: pgLive, timeout: 60_000 }, async () => {
  const kinds = `create type account_type as enum ('user', 'organization')`;
  // Row values, whose text names no field: a table's two text columns, a type's fields, and a type a field was added to.
  const rowsBuilt = `create table people (id int primary key, email text, name text); insert into people values (1, 'ada@example.com', 'Ada'); create type pair as (n bigint, label text); create table boxes (id int primary key, p pair); insert into boxes values (1, row(42, 'x')); create type wide as (a int); create table wides (id int primary key, w wide); insert into wides values (1, row(1))`;
  const rowsRunning = `create table people (id int primary key, name text, email text); insert into people values (1, 'Ada', 'ada@example.com'); create type pair as (label text, n bigint); create table boxes (id int primary key, p pair); insert into boxes values (1, row('x', 42)); create type wide as (a int, b account_type[]); create table wides (id int primary key, w wide); insert into wides values (1, row(1, '{user}')); create schema other; create table other.people (id int primary key, email text, name text); insert into other.people values (1, 'grace@example.com', 'Grace')`;
  const built = `${kinds}; create table accounts (id int primary key, github_id bigint, account_type account_type not null); insert into accounts values (1, 42, 'organization'); create table tagged (id int primary key, tags account_type[]); insert into tagged values (1, '{user}'); ${rowsBuilt}`;
  // The same table, its two last columns made in the other order, as a database built otherwise than the migrations can be;
  // and beside a declared enum array, an added column of the same type, which no declaration speaks for.
  const running = `${kinds}; create table accounts (id int primary key, account_type account_type not null, github_id bigint); insert into accounts values (1, 'organization', 42); create table tagged (id int primary key, tags account_type[], more account_type[]); insert into tagged values (1, '{user}', '{organization}'); ${rowsRunning}`;
  const own = await postgresDatabase("reylo_order_built", built);
  const other = await postgresDatabase("reylo_order_running", running);
  const root = mkdtempSync(join(tmpdir(), "reylo-order-"));
  writeFileSync(join(root, "package.json"), "{}");
  writeFileSync(join(root, ".env"), `DATABASE_URL=${own.url}\n`);
  const build = async (name: string, sql: string) => {
    writeFileSync(join(root, `${name}.sql`), sql);
    const { code } = await sqlModule(join(root, `${name}.sql`), sql);
    writeFileSync(join(root, `${name}.mjs`), code.replace(`from "reylo/module"`, `from ${JSON.stringify(MODULE)}`));
    return (await import(pathToFileURL(join(root, `${name}.mjs`)).href)).default;
  };
  const star = await build("star", "select * from accounts where id = :id");
  const listed = await build("listed", "select account_type, id from accounts where id = :id");
  const tagged = await build("tagged", "select * from tagged");
  const person = await build("person", "select p from people p");
  const everyone = await build("everyone", "select array_agg(p order by p.id) as everyone from people p");
  const boxes = await build("boxes", "select * from boxes");
  const box = await build("box", "select b from boxes b");
  const wides = await build("wides", "select w from wides");
  const nested = await build("nested", "select s from (select p from people p) s");
  const repeated = await build("repeated", "select s from (select 1 as x, 2 as x, p from people p) s");
  const pg = driver("pg");
  const postgres = driver("postgres");
  const { PGlite } = driver("@electric-sql/pglite");
  const client = new pg.Client({ connectionString: other.url });
  await client.connect();
  const pool = new pg.Pool({ connectionString: other.url, max: 1 });
  const promise = driver("pg-promise")()(other.url);
  const js = postgres(other.url, { max: 1 });
  const js3 = driver("postgres-3")(other.url, { max: 1 });
  const lite = new PGlite();
  await lite.exec(running);
  try {
    for (const db of [client, pool, promise, js, js3, lite]) {
      // Each column by its own name, the enum as its text and the bigint as a bigint, on a client that has met neither.
      assert.deepEqual(await star.run(db, { id: 1 }), { id: 1, account_type: "organization", github_id: 42n });
      // Another query of the enum, which the first must not have taught the other column's kind.
      assert.deepEqual(await listed.run(db, { id: 1 }), { account_type: "organization", id: 1 });
      // And the first again, on what its own first run learned.
      assert.deepEqual(await star.run(db, { id: 1 }), { id: 1, account_type: "organization", github_id: 42n });
      // The declared column by its kind and the added one as its text, on every run: a kind the module declares is never kept by type.
      for (let run = 0; run < 2; run++) assert.deepEqual(await tagged.run(db), [{ id: 1, tags: ["user"], more: "{organization}" }]);
      // A row value's fields by the live type's order, nested and in arrays, and a type whose fields changed by its type.
      for (let run = 0; run < 2; run++) {
        assert.deepEqual(await person.run(db), [{ p: { id: 1, email: "ada@example.com", name: "Ada" } }]);
        assert.deepEqual(await everyone.run(db), { everyone: [{ id: 1, email: "ada@example.com", name: "Ada" }] });
        assert.deepEqual(await boxes.run(db), [{ id: 1, p: { n: 42n, label: "x" } }]);
        assert.deepEqual(await box.run(db), [{ b: { id: 1, p: { n: 42n, label: "x" } } }]);
        assert.deepEqual(await nested.run(db), [{ s: { p: { id: 1, email: "ada@example.com", name: "Ada" } } }]);
        // The field a migration added is read by its type, and what the catalog said of it teaches no other query a kind.
        assert.deepEqual(await wides.run(db), [{ w: { a: 1, b: ["user"] } }]);
        assert.deepEqual(await tagged.run(db), [{ id: 1, tags: ["user"], more: "{organization}" }]);
      }
    }
    // A client whose search_path finds another schema's table of the name, in the built order: read by the type the result names.
    const elsewhere = new pg.Client({ connectionString: other.url, options: "-c search_path=other,public" });
    await elsewhere.connect();
    try {
      assert.deepEqual(await person.run(elsewhere), [{ p: { id: 1, email: "grace@example.com", name: "Grace" } }]);
    } finally {
      await elsewhere.end();
    }
    // Two first reads at once on a fresh pool, each publishing a whole layout.
    const fresh = new pg.Pool({ connectionString: other.url, max: 2 });
    try {
      await Promise.all([person.run(fresh), nested.run(fresh)]);
      assert.deepEqual(await person.run(fresh), [{ p: { id: 1, email: "ada@example.com", name: "Ada" } }]);
      assert.deepEqual(await nested.run(fresh), [{ s: { p: { id: 1, email: "ada@example.com", name: "Ada" } } }]);
    } finally {
      await fresh.end();
    }
    // A name a row the statement builds repeats keeps every field in its place.
    assert.deepEqual(await repeated.run(client), [{ s: { x: 2, p: { id: 1, email: "ada@example.com", name: "Ada" } } }]);
    // A transaction of postgres.js 3, which keeps no options and so no renaming, names its columns all the same.
    assert.deepEqual(await js3.begin((tx: unknown) => star.run(tx, { id: 1 })), { id: 1, account_type: "organization", github_id: 42n });
    assert.deepEqual(await js.begin((tx: unknown) => star.run(tx, { id: 1 })), { id: 1, account_type: "organization", github_id: 42n });
  } finally {
    await client.end();
    await pool.end();
    await promise.$pool.end();
    await js.end();
    await js3.end();
    await lite.close();
    await closeSessions();
    await own.drop();
    await other.drop();
  }
});

test("postgres: a column a migration retyped since the build is read by its type and named on the trace event, on pg, pg-promise, postgres.js and PGlite",{ skip: pgLive, timeout: 60_000 }, async () => {
  const postgres = driver("postgres");
  const pg = driver("pg");
  const pgPromise = driver("pg-promise");
  const postgres3 = driver("postgres-3");
  const { PGlite } = driver("@electric-sql/pglite");
  const setup = `create table people (id int primary key, retired text, display_name text); insert into people values (1, 'x', '42'); create table moved (id int primary key, retired text, value text); insert into moved values (1, 'x', '42'); create table pair_a (id int primary key); create table pair_b (id text); insert into pair_a values (1); insert into pair_b values ('7'); create table users_times (id int primary key, at timestamp not null); insert into users_times values (1, '2026-01-01'); create table users (id int primary key, full_name text not null, cm_id text, created_at timestamptz not null default '2026-10-30 10:00:00.123+00', fee numeric(5,2) not null default 1); insert into users (id, full_name, cm_id) values (1, 'Ada', '42')`;
  const own = await postgresDatabase("reylo_retyped", setup);
  const root = mkdtempSync(join(tmpdir(), "reylo-retyped-"));
  writeFileSync(join(root, "package.json"), "{}");
  writeFileSync(join(root, ".env"), `DATABASE_URL=${own.url}\n`);
  writeFileSync(join(root, ".reylo.yaml"), "js:\n  codecs:\n    datetime: Temporal.PlainDateTime\n");
  const built = async (name: string, sql: string) => {
    writeFileSync(join(root, `${name}.sql`), sql);
    const { code } = await sqlModule(join(root, `${name}.sql`), sql);
    writeFileSync(join(root, `${name}.mjs`), code.replace(`from "reylo/module"`, `from ${JSON.stringify(MODULE)}`));
    return (await import(pathToFileURL(join(root, `${name}.mjs`)).href)).default;
  };
  // Matched by name, since a column was added under `select *`, and by position.
  const all = await built("all_users", "select * from users where id = :id");
  const some = await built("some_users", "select id, cm_id, full_name from users where id = :id");
  const kept = await built("kept_users", "select id, full_name from users where id = :id");
  // A column whose new type the project's codec refuses (a timestamp read as a Temporal.PlainDateTime,
  // now an int): the call fails, and the failure still names the column.
  const times = await built("times", "select id, at from users_times order by id");
  // As many columns as the build had, one replaced and one retyped: matched by name.
  const moved = await built("moved", "select * from moved order by id");
  // A name the statement repeats: the column the row keeps, the last, is the one compared.
  const pair = await built("pair", "select a.id, b.id from pair_a a cross join pair_b b");
  // The same on postgres.js 3 with a column transform: a field the module declares keeps its name.
  const people = await built("people", "select * from people order by id");
  // A module imports the readers of its own columns' kinds alone: another query of the app reads a
  // float and a timestamp, so a value retyped to one is read as the app's other queries read it.
  await built("readers", "select 1.5::float8 as f, localtimestamp as t");
  const migration = `alter table people drop column retired, add column replacement int, alter column display_name type int using display_name::int; alter table moved drop column retired, add column replacement int, alter column value type int using value::int; alter table pair_b alter column id type int using id::int; alter table users_times alter column at type int using 1; alter table users alter column cm_id type integer using cm_id::integer, alter column created_at type timestamp(3), alter column fee type float8, alter column full_name drop not null, add column extra int`;
  const admin = postgres(own.url, { max: 1, onnotice: () => {} });
  await admin.unsafe(migration);
  const changed: (readonly string[] | undefined)[] = [];
  const channel = tracingChannel<any>("reylo:query");
  const handlers = { start() {}, end() {}, asyncStart() {}, error() {}, asyncEnd(context: QueryTrace) { changed.push(context.changed); } };
  // asyncEnd follows error on a rejected call, so each call is pushed once.
  channel.subscribe(handlers);
  const seen = retypedWarningsSeen();
  const warnings = seen.messages;
  const client = new pg.Client({ connectionString: own.url });
  await client.connect();
  const promise = pgPromise()(own.url);
  const js = postgres(own.url, { max: 1 });
  const js3 = postgres3(own.url, { max: 1 });
  const lite = new PGlite();
  await lite.exec(setup + "; " + migration);
  try {
    for (const db of [client, promise, js, js3, lite]) {
      changed.length = 0;
      const row = await all.run(db, { id: 1 });
      assert.equal(row.cm_id, 42);
      assert.equal(row.fee, 1);
      assert.equal(row.extra, null);
      assert.match(row.created_at, /^2026-10-30T\d\d:00:00\.123(000)?$/);
      assert.deepEqual(await some.run(db, { id: 1 }), { id: 1, cm_id: 42, full_name: "Ada" });
      assert.deepEqual(await kept.run(db, { id: 1 }), { id: 1, full_name: "Ada" });
      // A column added under `select *` and a dropped NOT NULL keep the type: neither is named.
      await assert.rejects(times.run(db), /no Temporal\.PlainDateTime holds/);
      // pg-promise refuses a result that lacks a column the module declares, as one a migration dropped.
      if (db !== promise) assert.deepEqual(await moved.run(db), [{ id: 1, value: 42, replacement: null }]);
      assert.deepEqual(await pair.run(db), [{ id: 7 }]);
      assert.deepEqual(changed, [["cm_id", "created_at", "fee"], ["cm_id"], undefined, ["at"], ...(db === promise ? [] : [["value"]]), ["id"]]);
    }
    const camel = postgres3(own.url, { max: 1, transform: postgres3.camel });
    try {
      changed.length = 0;
      assert.deepEqual(await people.run(camel), [{ id: 1, display_name: 42, replacement: null }]);
      assert.deepEqual(changed, [["display_name"]]);
    } finally {
      await camel.end();
    }
    // One warning per query in a process, whichever client runs it, and none for a query whose columns kept their types.
    await new Promise((resolve) => setImmediate(resolve));
    assert.deepEqual(warnings, [
      `all_users.sql: "cm_id" came back as int, "created_at" as timestamp and "fee" as float, but the query was built when they were text, timestamptz and decimal. Until the next build, their values may not match the query's types.`,
      `some_users.sql: "cm_id" came back as int, but the query was built when it was text. Until the next build, its values may not match the query's types.`,
      `times.sql: "at" came back as int, but the query was built when it was timestamp. Until the next build, its values may not match the query's types.`,
      `moved.sql: "value" came back as int, but the query was built when it was text. Until the next build, its values may not match the query's types.`,
      `pair.sql: "id" came back as int, but the query was built when it was text. Until the next build, its values may not match the query's types.`,
      `people.sql: "display_name" came back as int, but the query was built when it was text. Until the next build, its values may not match the query's types.`,
    ]);
  } finally {
    seen.stop();
    channel.unsubscribe(handlers);
    await client.end();
    await promise.$pool.end();
    await js.end();
    await js3.end();
    await lite.close();
    await admin.end();
    await closeSessions();
    await own.drop();
  }
});

// The run time keeps how a module's last result paired with its columns, and reuses it while a
// result has the same names and types (src/decode.ts, `pairing`; src/decode-mysql.ts,
// `resultColumns`): a migration between two runs of one module on one client is seen on the second.
test("postgres: a migration between two runs of a module on one client is read on the second, on pg, postgres.js and PGlite", { skip: pgLive, timeout: 60_000 }, async () => {
  const postgres = driver("postgres");
  const pg = driver("pg");
  const { PGlite } = driver("@electric-sql/pglite");
  const setup = `create table things (id int primary key, code text not null, label text not null); insert into things values (1, '42', 'a')`;
  const migration = `alter table things alter column code type int using code::int, drop column label, add column extra int`;
  const own = await postgresDatabase("reylo_drift_between", setup);
  const root = mkdtempSync(join(tmpdir(), "reylo-drift-between-"));
  writeFileSync(join(root, "package.json"), "{}");
  writeFileSync(join(root, ".env"), `DATABASE_URL=${own.url}\n`);
  writeFileSync(join(root, "things.sql"), "select * from things order by id");
  const { code } = await sqlModule(join(root, "things.sql"), "select * from things order by id");
  writeFileSync(join(root, "things.mjs"), code.replace(`from "reylo/module"`, `from ${JSON.stringify(MODULE)}`));
  const things = (await import(pathToFileURL(join(root, "things.mjs")).href)).default;
  const changed: (readonly string[] | undefined)[] = [];
  const channel = tracingChannel<any>("reylo:query");
  const handlers = { start() {}, end() {}, asyncStart() {}, error() {}, asyncEnd(context: QueryTrace) { changed.push(context.changed); } };
  channel.subscribe(handlers);
  const client = new pg.Client({ connectionString: own.url });
  await client.connect();
  const js = postgres(own.url, { max: 1 });
  const lite = new PGlite();
  await lite.exec(setup);
  try {
    for (const db of [client, js, lite]) {
      for (let i = 0; i < 2; i++) assert.deepEqual(await things.run(db), [{ id: 1, code: "42", label: "a" }]);
    }
    await own.sql.unsafe(migration);
    await lite.exec(migration);
    for (const db of [client, js, lite]) {
      for (let i = 0; i < 2; i++) assert.deepEqual(await things.run(db), [{ id: 1, code: 42, extra: null }]);
    }
    // Back to the build's shape: read by the module's kinds again.
    const back = `alter table things alter column code type text, drop column extra, add column label text not null default 'a'`;
    await own.sql.unsafe(back);
    await lite.exec(back);
    for (const db of [client, js, lite]) assert.deepEqual(await things.run(db), [{ id: 1, code: "42", label: "a" }]);
    // A column retyped in its place, every name where it was: its type alone says, and each run names it.
    const retype = `alter table things alter column code type int using code::int`;
    await own.sql.unsafe(retype);
    await lite.exec(retype);
    changed.length = 0;
    for (const db of [client, js, lite]) assert.deepEqual(await things.run(db), [{ id: 1, code: 42, label: "a" }]);
    assert.deepEqual(changed, [["code"], ["code"], ["code"]]);
  } finally {
    channel.unsubscribe(handlers);
    await client.end();
    await js.end();
    await lite.close();
    await closeSessions();
    await own.drop();
  }
});

test("mysql: a migration between two runs of a module on one client is read on the second, on mysql2", { skip: mysqlLive, timeout: 60_000 }, async () => {
  const own = await mysqlDatabase("reylo_drift_between", "create table things (id int primary key, flag tinyint(1) not null, label text not null); insert into things values (1, 1, 'a')");
  const root = mkdtempSync(join(tmpdir(), "reylo-drift-between-mysql-"));
  writeFileSync(join(root, "package.json"), "{}");
  writeFileSync(join(root, ".env"), `DATABASE_URL=${own.url}\n`);
  writeFileSync(join(root, "things.sql"), "select * from things order by id");
  const { code } = await sqlModule(join(root, "things.sql"), "select * from things order by id");
  writeFileSync(join(root, "things.mjs"), code.replace(`from "reylo/module"`, `from ${JSON.stringify(MODULE)}`));
  const things = (await import(pathToFileURL(join(root, "things.mjs")).href)).default;
  try {
    for (let i = 0; i < 2; i++) assert.deepEqual(await things.run(own.db), [{ id: 1, flag: true, label: "a" }]);
    // The truth value moves to the end, behind a column the module doesn't declare: it is still its
    // own kind's by name, and the new column the server's value.
    await own.db.query("alter table things drop column flag, add column extra int, add column flag tinyint(1) not null default 0");
    for (let i = 0; i < 2; i++) assert.deepEqual(await things.run(own.db), [{ id: 1, label: "a", extra: null, flag: false }]);
  } finally {
    await own.drop();
  }
});

/**
 * A node:sqlite database whose statements answer `changed` of StatementSync's methods otherwise
 * (undefined: they lack it), as a wrapper around one or an older Node may, whose reads hand back
 * `rows` of what node:sqlite read, and that records the form, arrays or objects, each read returned.
 */
function nodeSqliteWith(db: DatabaseSync, changed: Record<string, unknown>, rows = (read: unknown[]) => read) {
  const forms = new Set<"arrays" | "objects">();
  const prepare = (text: string) => {
    const st = db.prepare(text);
    let arrays = false;
    return new Proxy(st, {
      get(target, key) {
        if (typeof key === "string" && Object.hasOwn(changed, key)) return changed[key];
        if (key === "setReturnArrays") return (on: boolean) => target.setReturnArrays((arrays = on));
        if (key === "all")
          return (...values: SQLInputValue[]) => {
            forms.add(arrays ? "arrays" : "objects");
            return rows(target.all(...values));
          };
        const value = Reflect.get(target, key, target);
        return typeof value === "function" ? value.bind(target) : value;
      },
    });
  };
  return { prepare, forms };
}

/** A SQLite project on `app.db` in a directory of its own, with `setup` run there, and the module a build step writes for a statement, imported. */
function sqliteProject(prefix: string, setup: string) {
  const root = mkdtempSync(join(tmpdir(), prefix));
  writeFileSync(join(root, "package.json"), "{}");
  writeFileSync(join(root, ".env"), "DATABASE_URL=file:./app.db\n");
  const db = new DatabaseSync(join(root, "app.db"));
  db.exec(setup);
  const built = async (name: string, sql: string) => {
    writeFileSync(join(root, `${name}.sql`), sql);
    const { code } = await sqlModule(join(root, `${name}.sql`), sql);
    writeFileSync(join(root, `${name}.mjs`), code.replace(`from "reylo/module"`, `from ${JSON.stringify(MODULE)}`));
    return (await import(pathToFileURL(join(root, `${name}.mjs`)).href)).default;
  };
  // Each way a node:sqlite database's statements may read: its own, which count their compilations from Node 26; without that count, as on Node 24; with a count that throws; and with no way to read arrays, or to name their columns.
  const clients = {
    "node:sqlite": db,
    "without stat()": nodeSqliteWith(db, { stat: undefined }),
    "with a stat() that throws": nodeSqliteWith(db, { stat: () => { throw new TypeError("no such statistic"); } }),
    "without setReturnArrays()": nodeSqliteWith(db, { setReturnArrays: undefined }),
    "without columns()": nodeSqliteWith(db, { columns: undefined }),
  };
  return { db, built, clients };
}

test("sqlite: a migration between runs of a module on node:sqlite is read on the next, under the names node:sqlite gives, by a generated module and by queries defined by hand on its text", async () => {
  const { db, built, clients } = sqliteProject("reylo-drift-sqlite-", "create table items (id integer primary key, name text, price real); insert into items values (1, 'a', 1.5), (2, null, 2.5)");
  try {
    const items = await built("items", "select * from items order by id");
    // The same text defined by hand, sharing Reylo's statement with the module's: with columns of its own, which read the id as text, and with none.
    const asText = defineQuery({ dialect: "sqlite", ...handWritten(items.sql, "sqlite"), cardinality: "many", columns: [["id", "text"], ["name", "text"], ["price", "float"]] } as never) as any;
    const untyped = defineQuery({ dialect: "sqlite", ...handWritten(items.sql, "sqlite"), cardinality: "many" } as never) as any;
    // node:sqlite's own rows, as plain objects, its integers read as BigInts as Reylo's statement reads them: what each query returns, with each column it declares, by name, read by that column's kind (the id a number, or its text), and a column it declares none of as read. A query that declares none reads each integer as a number.
    const read = (declared: Record<string, (v: bigint) => unknown> | undefined) => () => {
      const st = db.prepare(items.sql);
      st.setReadBigInts(true);
      return (st.all() as Record<string, unknown>[]).map((row) => Object.fromEntries(Object.entries(row).map(([k, v]) => [k, typeof v !== "bigint" ? v : declared === undefined ? Number(v) : (declared[k] ?? ((x: bigint) => x))(v)])));
    };
    const expected = new Map<any, () => Record<string, unknown>[]>([
      [items, read({ id: Number })],
      [asText, read({ id: String })],
      [untyped, read(undefined)],
    ]);
    const migrations = [
      "",
      "alter table items add column qty integer default 7",
      "alter table items rename column name to label",
      "alter table items drop column qty",
      "alter table items rename column label to name",
      "pragma full_column_names = on; pragma short_column_names = off",
      "pragma full_column_names = off; pragma short_column_names = on",
      "create table moved (id integer primary key, price real, name text); insert into moved select id, price, name from items; drop table items; alter table moved rename to items",
    ];
    for (const migration of migrations) {
      db.exec(migration);
      for (const [name, client] of Object.entries(clients)) {
        for (const [query, rows] of expected) {
          for (let i = 0; i < 2; i++) {
            const got = query.runSync(client) as Record<string, unknown>[];
            const want = rows();
            assert.deepEqual(got, want, `${name}, after ${JSON.stringify(migration)}`);
            assert.deepEqual(Object.keys(got[0]!), Object.keys(want[0]!), `${name}, after ${JSON.stringify(migration)}`);
          }
        }
      }
    }
  } finally {
    db.close();
    await closeSessions();
  }
});

test("sqlite: node:sqlite's reads of many rows and of few, as arrays or as objects, hold the same values in the same rows", async () => {
  const setup = "create table big (id integer primary key, name text not null, price real, flag boolean not null, data blob); with recursive n(k) as (select 1 union all select k + 1 from n where k < 200) insert into big select k, 'item ' || k, case when k % 3 > 0 then k * 0.25 end, k % 2, case when k % 4 = 0 then zeroblob(k % 7) end from n";
  const { db, built, clients } = sqliteProject("reylo-reads-sqlite-", setup);
  try {
    const big = await built("big", "select id, name, price, flag, data, json_object('id', id, 'on', json(case when flag then 'true' else 'false' end)) as doc from big where id <= :n::int order by id");
    const expected = (n: number) =>
      (db.prepare("select id, name, price, flag, data from big where id <= ? order by id").all(n) as Record<string, any>[]).map((r) => ({ id: r.id, name: r.name, price: r.price, flag: r.flag === 1, data: r.data, doc: { id: r.id, on: r.flag === 1 } }));
    // Reads that switch a statement without a count of its compilations between arrays and objects, and back.
    const sizes = [100, 1, 2, 0, 3, 1, 50, 1, 1, 1, 1, 1, 1, 64, 2, 200, 0];
    for (const [name, client] of Object.entries(clients)) {
      for (const n of sizes) {
        const got = big.runSync(client, { n }) as Record<string, unknown>[];
        assert.deepEqual(got, expected(n), `${name}, ${n} rows`);
        for (const row of got) if (row.data !== null) assert.ok(row.data instanceof Uint8Array, name);
      }
    }
    assert.deepEqual([...clients["without stat()"].forms].sort(), ["arrays", "objects"]);
    assert.deepEqual([...clients["without setReturnArrays()"].forms], ["objects"]);
  } finally {
    db.close();
    await closeSessions();
  }
});

test("sqlite: node:sqlite's rows read by position keep the last column of each name at the first's place, a column named __proto__ as their own, refuse what its objects refuse, and run a write once", async () => {
  const setup = "create table t (flag boolean, n integer, big integer); insert into t values (2, 1, 9007199254740993); create table log (id integer primary key, at text not null)";
  const { db, built, clients } = sqliteProject("reylo-shapes-sqlite-", setup);
  try {
    // The first `b` is a truth value holding 2, which Reylo refuses where a row keeps it: the row keeps the second.
    const shadowed = await built("shadowed", `select flag as b, n as b, n as "__proto__", n as c from t`);
    const huge = await built("huge", "select big from t");
    const write = await built("write", "insert into log (at) values (:at) returning id, at");
    let written = 0;
    let refused: Error | undefined;
    for (const [name, client] of Object.entries(clients)) {
      for (let i = 0; i < 2; i++) {
        const [row] = shadowed.runSync(client) as Record<string, unknown>[];
        assert.deepEqual(Object.keys(row!), ["b", "__proto__", "c"], name);
        assert.equal(row!.b, 1, name);
        assert.equal(Object.getOwnPropertyDescriptor(row, "__proto__")?.value, 1, name);
        assert.equal(Object.getPrototypeOf(row), Object.prototype, name);
        assert.throws(() => huge.runSync(client), (e: Error) => {
          refused ??= e;
          return e instanceof DecodeError && /: Column "big" holds 9007199254740993, /.test(e.message) && e.message === refused.message;
        }, name);
        const at = `${name} ${i}`;
        assert.deepEqual(write.runSync(client, { at }), { id: ++written, at }, name);
        assert.equal((db.prepare("select count(*) as n from log").get() as { n: number }).n, written, name);
      }
    }
  } finally {
    db.close();
    await closeSessions();
  }
});

test("sqlite: a node:sqlite row as wide as its statement's columns were before a schema change compiled it again, as some Nodes read one, holds the first of its columns now, under their names", async () => {
  const { db, built } = sqliteProject("reylo-width-sqlite-", "create table items (id integer primary key, name text, price real); insert into items values (1, 'a', 1.5)");
  try {
    const items = await built("items", "select id, name, price from items order by id");
    // Node 24 before 24.20, 25, and 26 before 26.6 count the columns before the read that compiles the statement again: a row one narrower, as after a column was added, and one wider, its last value past the columns, as after one was dropped.
    const narrower = nodeSqliteWith(db, {}, (read) => read.map((row) => (Array.isArray(row) ? row.slice(0, -1) : row)));
    const wider = nodeSqliteWith(db, {}, (read) => read.map((row) => (Array.isArray(row) ? [...row, null] : row)));
    assert.deepEqual(items.runSync(narrower), [{ id: 1, name: "a" }]);
    assert.deepEqual([...narrower.forms], ["arrays"]);
    assert.deepEqual(items.runSync(wider), [{ id: 1, name: "a", price: 1.5 }]);
  } finally {
    db.close();
    await closeSessions();
  }
});
