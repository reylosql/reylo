// A module whose statement's result no longer has its columns, after a migration under `select *`:
// each column it declares is found by its name and read as the type it declares, a type the database
// created among them (src/statement.ts, `rowsOf`), and a row holds no column it doesn't declare.
import { test } from "node:test";
import { tracingChannel } from "node:diagnostics_channel";
import assert from "node:assert/strict";
import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { reylo as reyloPg } from "../src/adapters/pg.ts";
import { sqlModule } from "../src/loader.ts";
import { defineQuery, type QueryTrace } from "../src/index.ts";
import { MODULE as STATEMENT } from "../src/query-internals.ts";
import type { Statement } from "../src/statement.ts";
import { DecodeError } from "../src/values.ts";
import { closeSessions, driver, MODULE, mysqlDatabase, mysqlLive, pgLive, postgresDatabase, retypedWarnings } from "./helpers.ts";
import { imported, on, through } from "./run.ts";
import { bunSql, pgPool } from "./stand-ins.ts";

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
    return await imported(join(root, `${name}.mjs`));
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
    for (const db of [client, js]) assert.deepEqual(await on(db).run(items), [{ id: 1, tags: ["happy", "sad"] }]);
    void shadowed;
    // The statement's own `tags` is text; the table's, which a migration added, is an enum array the
    // row doesn't keep. On clients that have met neither type, so that nothing learned before decides.
    const fresh = new pg.Client({ connectionString: own.url });
    await fresh.connect();
    const freshJs = postgres(own.url, { max: 1 });
    try {
      for (const db of [fresh, freshJs]) assert.deepEqual(await on(db).run(shadowedNow), [{ id: 1, tags: "ok", note: "x", moods: ["happy"] }]);
    } finally {
      await fresh.end();
      await freshJs.end();
    }
    // postgres.js renaming every column. From 4.2 its query leaves the renaming out, in a transaction
    // too; before, the module's names are matched under it.
    const upper = (make: any) => make(own.url, { max: 1, transform: { column: { from: (name: string) => name.toUpperCase() } } });
    const upper42 = upper(postgres);
    try {
      const declared = [{ id: 1, tags: ["happy", "sad"] }];
      assert.deepEqual(await on(upper42).run(items), declared);
      assert.deepEqual(await upper42.begin((tx: unknown) => on(tx).run(items)), declared);
    } finally {
      await upper42.end();
    }
    const upper3 = upper(driver("postgres-3"));
    try {
      assert.deepEqual(await on(upper3).run(items), [{ id: 1, tags: ["happy", "sad"] }]);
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
      for (const db of [camel, camelNow]) assert.deepEqual(await on(db).run(lists), [{ id: 1, mood_list: ["sad"] }]);
    } finally {
      await camel.end();
      await camelNow.end();
    }
    // The declared column dropped and made again as another type, and a column added under the name the
    // renaming gives it: neither is read as the array it was.
    await admin.unsafe(`create table retyped (id int primary key, mood_list mood[]); insert into retyped values (1, '{sad}')`);
    const retyped = await built("retyped", "select * from retyped");
    await admin.unsafe(`alter table retyped drop column mood_list; alter table retyped add column mood_list int; alter table retyped add column "moodList" mood; update retyped set mood_list = 1, "moodList" = 'sad'`);
    const camelRetyped = postgres3(own.url, { max: 1, transform: postgres3.camel });
    const camelRetypedNow = postgres(own.url, { max: 1, transform: postgres.camel });
    try {
      for (const db of [camelRetyped, camelRetypedNow]) assert.deepEqual(await on(db).run(retyped), [{ id: 1, mood_list: "1" }]);
      for (const db of [camelRetyped, camelRetypedNow]) assert.deepEqual(await on(db).run(mood), { m: "sad" });
    } finally {
      await camelRetyped.end();
      await camelRetypedNow.end();
    }
    // The statement's alias still wins in the row, beside a column a migration adds under its name.
    await admin.unsafe(`create table tagged (id int primary key); insert into tagged values (1)`);
    const aliased = await built("aliased", "select tagged.*, array['sad'::mood] as tags from tagged");
    await admin.unsafe(`alter table tagged add column tags int`);
    const freshAlias = postgres(own.url, { max: 1 });
    const freshAliasPg = new pg.Client({ connectionString: own.url });
    await freshAliasPg.connect();
    try {
      for (const db of [freshAlias, freshAliasPg]) assert.deepEqual(await on(db).run(aliased), [{ id: 1, tags: ["sad"] }]);
    } finally {
      await freshAlias.end();
      await freshAliasPg.end();
    }
    // A column a migration adds after the statement's alias of its name is the one a row keeps, as it is
    // in Postgres's own JSON of the row, and its value is no array.
    await admin.unsafe(`create table things (id int primary key); insert into things values (1)`);
    const ranked = await built("ranked", "select array[[1,2],[3,4]] as tags, things.* from things");
    await admin.unsafe(`alter table things add column tags mood; update things set tags = 'sad'`);
    const freshRank = postgres(own.url, { max: 1 });
    try {
      assert.deepEqual(await on(freshRank).run(ranked), [{ tags: "sad", id: 1 }]);
      assert.deepEqual(await on(freshRank).run(mood), { m: "sad" });
    } finally {
      await freshRank.end();
    }
    // A row value's column retyped to a built-in type is the server's text, not the row it was.
    await admin.unsafe(`create type pair as (n int, s text); create table payloads (id int primary key, payload pair); insert into payloads values (1, row(1, 'a'))`);
    const payloads = await built("payloads", "select * from payloads");
    await admin.unsafe(`alter table payloads drop column payload; alter table payloads add column payload int; alter table payloads add column note text; update payloads set payload = 42`);
    const freshPayload = postgres(own.url, { max: 1 });
    try {
      assert.deepEqual(await on(freshPayload).run(payloads), [{ id: 1, payload: "42" }]);
      // Retyped again, to regclass.
      await admin.unsafe(`alter table payloads alter column payload type regclass using 'pg_class'::regclass`);
      assert.deepEqual(await on(freshPayload).run(payloads), [{ id: 1, payload: "pg_class" }]);
      // And to text.
      await admin.unsafe(`alter table payloads alter column payload type text using '42'`);
      const freshText = new pg.Client({ connectionString: own.url });
      await freshText.connect();
      try {
        for (const db of [freshText, freshPayload]) assert.deepEqual(await on(db).run(payloads), [{ id: 1, payload: "42" }]);
      } finally {
        await freshText.end();
      }
    } finally {
      await freshPayload.end();
    }
    // A row value's column replaced by another, the result as wide as before: the declared one has no value left.
    await admin.unsafe(`create table replaced (id int primary key, payload pair); insert into replaced values (1, row(1, 'a'))`);
    const replaced = await built("replaced", "select * from replaced");
    await admin.unsafe(`alter table replaced drop column payload; alter table replaced add column note regclass; update replaced set note = 'pg_class'`);
    const regclassFirst = new pg.Client({ connectionString: own.url });
    await regclassFirst.connect();
    try {
      assert.deepEqual(await on(regclassFirst).run(replaced), [{ id: 1, payload: undefined }]);
    } finally {
      await regclassFirst.end();
    }
    await admin.unsafe(`alter table replaced alter column note type text using '42'`);
    const freshReplaced = new pg.Client({ connectionString: own.url });
    await freshReplaced.connect();
    try {
      assert.deepEqual(await on(freshReplaced).run(replaced), [{ id: 1, payload: undefined }]);
    } finally {
      await freshReplaced.end();
    }
    // A column renamed and another added under a name like it: neither is the declared column.
    await admin.unsafe(`create table moods (id int primary key, mood_list mood[]); insert into moods values (1, '{sad}')`);
    const moods = await built("moods", "select * from moods");
    await admin.unsafe(`alter table moods rename column mood_list to retired_moods; alter table moods add column moodlist mood; update moods set moodlist = 'sad'`);
    const renamed = new pg.Client({ connectionString: own.url });
    await renamed.connect();
    try {
      assert.deepEqual(await on(renamed).run(moods), [{ id: 1, mood_list: undefined }]);
    } finally {
      await renamed.end();
    }
    // None is named in a warning: each was of a type the database created, whose number the build can't know.
    await new Promise((resolve) => setImmediate(resolve));
    assert.deepEqual(seen.messages, []);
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
    return await imported(join(root, `${name}.mjs`));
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
      assert.deepEqual(await on(db).run(star, { id: 1 }), { id: 1, account_type: "organization", github_id: 42n });
      // Another query of the enum, which the first must not have taught the other column's kind.
      assert.deepEqual(await on(db).run(listed, { id: 1 }), { account_type: "organization", id: 1 });
      // And the first again, on what its own first run learned.
      assert.deepEqual(await on(db).run(star, { id: 1 }), { id: 1, account_type: "organization", github_id: 42n });
      // The declared column by its kind and the added one as its text, on every run: a kind the module declares is never kept by type.
      for (let run = 0; run < 2; run++) assert.deepEqual(await on(db).run(tagged), [{ id: 1, tags: ["user"] }]);
      // A row value's fields by the live type's order, nested and in arrays, and a type whose fields changed by its type.
      for (let run = 0; run < 2; run++) {
        assert.deepEqual(await on(db).run(person), [{ p: { id: 1, email: "ada@example.com", name: "Ada" } }]);
        assert.deepEqual(await on(db).run(everyone), { everyone: [{ id: 1, email: "ada@example.com", name: "Ada" }] });
        assert.deepEqual(await on(db).run(boxes), [{ id: 1, p: { n: 42n, label: "x" } }]);
        assert.deepEqual(await on(db).run(box), [{ b: { id: 1, p: { n: 42n, label: "x" } } }]);
        assert.deepEqual(await on(db).run(nested), [{ s: { p: { id: 1, email: "ada@example.com", name: "Ada" } } }]);
        // The field a migration added is read by its type, and what the catalog said of it teaches no other query a kind.
        assert.deepEqual(await on(db).run(wides), [{ w: { a: 1, b: ["user"] } }]);
        assert.deepEqual(await on(db).run(tagged), [{ id: 1, tags: ["user"] }]);
      }
    }
    // A client whose search_path finds another schema's table of the name, in the built order: read by the type the result names.
    const elsewhere = new pg.Client({ connectionString: other.url, options: "-c search_path=other,public" });
    await elsewhere.connect();
    try {
      assert.deepEqual(await on(elsewhere).run(person), [{ p: { id: 1, email: "grace@example.com", name: "Grace" } }]);
    } finally {
      await elsewhere.end();
    }
    // Two first reads at once on a fresh pool, each publishing a whole layout.
    const fresh = new pg.Pool({ connectionString: other.url, max: 2 });
    try {
      await Promise.all([on(fresh).run(person), on(fresh).run(nested)]);
      assert.deepEqual(await on(fresh).run(person), [{ p: { id: 1, email: "ada@example.com", name: "Ada" } }]);
      assert.deepEqual(await on(fresh).run(nested), [{ s: { p: { id: 1, email: "ada@example.com", name: "Ada" } } }]);
    } finally {
      await fresh.end();
    }
    // A name a row the statement builds repeats keeps every field in its place.
    assert.deepEqual(await on(client).run(repeated), [{ s: { x: 2, p: { id: 1, email: "ada@example.com", name: "Ada" } } }]);
    // A transaction of postgres.js 3, which keeps no options and so no renaming, names its columns all the same.
    assert.deepEqual(await js3.begin((tx: unknown) => on(tx).run(star, { id: 1 })), { id: 1, account_type: "organization", github_id: 42n });
    assert.deepEqual(await js.begin((tx: unknown) => on(tx).run(star, { id: 1 })), { id: 1, account_type: "organization", github_id: 42n });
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

test("postgres: a row value is written in the live type's order of fields, or refused where none or two are its own, on pg, pg-promise, postgres.js and PGlite", { skip: pgLive, timeout: 60_000 }, async () => {
  // Fields of one type each, so that Postgres takes them in either order; a table named by a keyword; and a type that holds others.
  const schema = (contacts: string, user: string, card: string) => `create table contacts (${contacts}); create table "user" (${user}); create type "Card" as (${card}); create type short as (a text, b text); create type twice as (a text, b text); create type gone as (a text, b text)`;
  const own = await postgresDatabase("reylo_written_built", `${schema("given text, family text", "a text, b text", "main contacts, others contacts[], n int, tags text[]")}; create type unsure as (a text, b text); create type parcel as (note text, data jsonb, raw bytea, more jsonb); create type moved as (a text, b text); create table logs (entry moved)`);
  const running = `${schema("family text, given text", "b text, a text", "n int, tags text[], others contacts[], main contacts")};
    alter type gone rename attribute b to c; create type parcel as (raw bytea, data jsonb, more jsonb, note text); create type elsewhere as (b text, a text); create table logs (entry elsewhere); create schema api; create type api.gone as (b text, a text); create type api.twice as (b text, a text); create type unsure as (b text, a text); create type api.unsure as (a text, b text); create type api.short as (a text); create schema auth; create table auth.contacts (id int, family text, given text)`;
  const other = await postgresDatabase("reylo_written_running", running);
  const root = mkdtempSync(join(tmpdir(), "reylo-written-"));
  writeFileSync(join(root, "package.json"), "{}");
  writeFileSync(join(root, ".env"), `DATABASE_URL=${own.url}\n`);
  const build = async (name: string, sql: string) => {
    writeFileSync(join(root, `${name}.sql`), sql);
    const { code } = await sqlModule(join(root, `${name}.sql`), sql);
    writeFileSync(join(root, `${name}.mjs`), code.replace(`from "reylo/module"`, `from ${JSON.stringify(MODULE)}`));
    return await imported(join(root, `${name}.mjs`));
  };
  const one = await build("one", "select to_jsonb(:c::contacts) as doc");
  const list = await build("list", "select to_jsonb(:cs::contacts[]) as doc");
  const card = await build("card", `select to_jsonb(:card::"Card") as doc`);
  const members = await build("members", "select to_jsonb(r.c) as doc, to_jsonb(r.cs) as docs from :r::rows(c contacts, cs contacts[]) as r");
  const keyword = await build("keyword", `select to_jsonb(:u::"user") as doc`);
  const short = await build("short", "select to_jsonb(:s::short) as doc");
  const twice = await build("twice", "select to_jsonb(:t::twice) as doc");
  const unsure = await build("unsure", "select to_jsonb(:u::unsure) as doc");
  const parcel = await build("parcel", "select to_jsonb(:p::parcel) as doc");
  const moved = await build("moved", "insert into logs (entry) values (:e)");
  const gone = await build("gone", "select to_jsonb(:g::gone) as doc");
  const ada = { given: "Ada", family: "Lovelace" }, mary = { given: "Mary", family: "Somerville" };
  const cards = { main: ada, others: [mary, ada], n: 1, tags: ["a"] };
  const pg = driver("pg");
  const { PGlite } = driver("@electric-sql/pglite");
  const client = new pg.Client({ connectionString: other.url });
  await client.connect();
  const pool = new pg.Pool({ connectionString: other.url, max: 1 });
  const promise = driver("pg-promise")()(other.url);
  const js = driver("postgres")(other.url, { max: 1 });
  const lite = new PGlite();
  await lite.exec(running);
  /** The catalog queries `db` sends while `run` does. */
  const asks = async (run: () => Promise<unknown>) => {
    let n = 0;
    const query = client.query;
    client.query = function (this: unknown, ...args: any[]) {
      n += +/recursive t\(oid\)/.test(args[0]?.text ?? args[0]);
      return query.apply(this, args);
    };
    try {
      await run();
    } finally {
      delete client.query;
    }
    return n;
  };
  try {
    assert.equal(await asks(() => on(client).run(one, { c: ada })), 1);
    assert.equal(await asks(() => on(client).run(list, { cs: [ada] })), 0);
    for (const db of [client, pool, promise, js, lite]) {
      for (let run = 0; run < 2; run++) {
        assert.deepEqual(await on(db).run(one, { c: ada }), { doc: ada });
        assert.deepEqual(await on(db).run(list, { cs: [ada, mary] }), { doc: [ada, mary] });
        assert.deepEqual(await on(db).run(card, { card: cards }), { doc: cards });
        assert.deepEqual(await on(db).run(members, { r: [{ c: ada, cs: [mary] }] }), [{ doc: ada, docs: [mary] }]);
        // A name only quotes keep from being a keyword, and a type whose namesake has other fields.
        assert.deepEqual(await on(db).run(keyword, { u: { a: "1", b: "2" } }), { doc: { a: "1", b: "2" } });
        assert.deepEqual(await on(db).run(short, { s: { a: "1", b: "2" } }), { doc: { a: "1", b: "2" } });
        // One as it was built, whatever a namesake in another schema is.
        assert.deepEqual(await on(db).run(twice, { t: { a: "1", b: "2" } }), { doc: { a: "1", b: "2" } });
        // One no longer in the order it was built in, where a namesake still is; one that has lost a field, which a namesake has; and one renamed, whose fields the column's type may order otherwise.
        await assert.rejects(async () => on(db).run(unsure, { u: { a: "1", b: "2" } }), /^TypeError: unsure\.sql: Parameter "u" is a row value, .* types named unsure that order them differently: \((?:a, b\) and \(b, a|b, a\) and \(a, b)\)\./);
        await assert.rejects(async () => on(db).run(gone, { g: { a: "1", b: "2" } }), /^TypeError: gone\.sql: Parameter "g" is a row value of public\.gone, whose fields were \(a, b\) when the query was built\. In this database they are \(a, c\)\./);
        await assert.rejects(async () => on(db).run(moved, { e: { a: "1", b: "2" } }), /^TypeError: moved\.sql: Parameter "e" is a row value of public\.moved, .* there is no type named moved\./);
      }
      // A value that is none of the type is refused as ever.
      await assert.rejects(async () => on(db).run(one, { c: { given: 1n, nick: "x" } } as never), /Parameter "c" is public\.contacts, which has no field "nick"/);
    }
    // A refusal lasts no longer than its cause.
    await client.query("drop type api.unsure");
    assert.deepEqual(await on(client).run(unsure, { u: { a: "1", b: "2" } }), { doc: { a: "1", b: "2" } });
    // The first call on a client asks before it writes, and writes what it was given, not what the app made of it since.
    const fresh = new pg.Pool({ connectionString: other.url, max: 2 });
    try {
      const given = { ...ada }, raw = Uint8Array.of(1, 2), data = (JSON as unknown as { rawJSON(text: string): unknown }).rawJSON("1.50");
      const calls = [on(fresh).run(one, { c: given }), on(fresh).run(card, { card: { ...cards, main: given } }), on(fresh).run(parcel, { p: { note: "n", data, raw, more: Buffer.from([4]) } })];
      given.given = "Grace";
      raw[0] = 9;
      assert.deepEqual(await Promise.all(calls), [{ doc: ada }, { doc: cards }, { doc: { raw: Buffer.of(1, 2), data: 1.5, more: { type: "Buffer", data: [4] }, note: "n" } }]);
    } finally {
      await fresh.end();
    }
    // Inside a transaction, and through a cursor, each on a client that has asked nothing.
    assert.deepEqual(await js.begin((tx: unknown) => on(tx).run(one, { c: ada })), { doc: ada });
    const cursors = new pg.Pool({ connectionString: other.url, max: 1 });
    try {
      assert.deepEqual(await Array.fromAsync(reyloPg(cursors).stream(members, { r: [{ c: ada, cs: [mary] }] })), [{ doc: ada, docs: [mary] }]);
    } finally {
      await cursors.end();
    }
  } finally {
    await client.end();
    await pool.end();
    await promise.$pool.end();
    await js.end();
    await lite.close();
    await closeSessions();
    await own.drop();
    await other.drop();
  }
});

test("postgres: a column a migration retyped since the build is read as the type it was built with, or as the server's text, and named on the trace event, on pg, pg-promise, postgres.js and PGlite", { skip: pgLive, timeout: 60_000 }, async () => {
  const postgres = driver("postgres");
  const pg = driver("pg");
  const pgPromise = driver("pg-promise");
  const postgres3 = driver("postgres-3");
  const { PGlite } = driver("@electric-sql/pglite");
  const setup = `create table people (id int primary key, retired text, display_name int); insert into people values (1, 'x', 42); create table moved (id int primary key, retired text, value int); insert into moved values (1, 'x', 42); create table pair_a (id int primary key); create table pair_b (id int); insert into pair_a values (1); insert into pair_b values (7); create table users_times (id int primary key, at timestamp not null); insert into users_times values (1, '2026-01-01'); create table users (id int primary key, full_name text not null, cm_id int, created_at timestamptz not null default '2026-10-30 10:00:00.123+00', fee float8 not null default 1.5); insert into users (id, full_name, cm_id) values (1, 'Ada', 42)`;
  const own = await postgresDatabase("reylo_retyped", setup);
  const root = mkdtempSync(join(tmpdir(), "reylo-retyped-"));
  writeFileSync(join(root, "package.json"), "{}");
  writeFileSync(join(root, ".env"), `DATABASE_URL=${own.url}\n`);
  writeFileSync(join(root, ".reylo.yaml"), "js:\n  codecs:\n    datetime: Temporal.PlainDateTime\n");
  const built = async (name: string, sql: string) => {
    writeFileSync(join(root, `${name}.sql`), sql);
    const { code } = await sqlModule(join(root, `${name}.sql`), sql);
    writeFileSync(join(root, `${name}.mjs`), code.replace(`from "reylo/module"`, `from ${JSON.stringify(MODULE)}`));
    return await imported(join(root, `${name}.mjs`));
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
  const migration = `alter table people drop column retired, add column replacement int, alter column display_name type text; alter table moved drop column retired, add column replacement int, alter column value type text; alter table pair_b alter column id type text using 'b' || id; alter table users_times alter column at type int using 1; alter table users alter column cm_id type text using 'cm_' || cm_id, alter column created_at type timestamp(3), alter column fee type numeric(5,2), alter column full_name drop not null, add column extra int`;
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
      const { created_at, ...row } = await on(db).run(all, { id: 1 });
      // A text that is no int is given as it is, and a numeric is the number its text writes.
      assert.deepEqual(row, { id: 1, full_name: "Ada", cm_id: "cm_42", fee: 1.5 });
      assert.match(created_at, /^2026-10-30 \d\d:00:00\.123$/);
      assert.deepEqual(await on(db).run(some, { id: 1 }), { id: 1, cm_id: "cm_42", full_name: "Ada" });
      assert.deepEqual(await on(db).run(kept, { id: 1 }), { id: 1, full_name: "Ada" });
      // A column added under `select *` and a dropped NOT NULL keep the type: neither is named.
      await assert.rejects(async () => on(db).run(times), /not ISO 8601/);
      // A column a migration dropped has no value left.
      assert.deepEqual(await on(db).run(moved), [{ id: 1, retired: undefined, value: 42 }]);
      assert.deepEqual(await on(db).run(pair), [{ id: "b7" }]);
      assert.deepEqual(changed, [["cm_id", "created_at", "fee"], ["cm_id"], undefined, ["at"], ["value"], ["id"]]);
    }
    const camel = postgres3(own.url, { max: 1, transform: postgres3.camel });
    try {
      changed.length = 0;
      assert.deepEqual(await on(camel).run(people), [{ id: 1, retired: undefined, display_name: 42 }]);
      assert.deepEqual(changed, [["display_name"]]);
    } finally {
      await camel.end();
    }
    // One warning per query in a process, whichever client runs it, and none for a query whose columns kept their types.
    await new Promise((resolve) => setImmediate(resolve));
    assert.deepEqual(warnings, [
      `all_users.sql: the type of "cm_id", "created_at", "fee" changed since the query was built, so values may not match the query's types until the next build.`,
      `some_users.sql: the type of "cm_id" changed since the query was built, so values may not match the query's types until the next build.`,
      `times.sql: the type of "at" changed since the query was built, so values may not match the query's types until the next build.`,
      `moved.sql: the type of "value" changed since the query was built, so values may not match the query's types until the next build.`,
      `pair.sql: the type of "id" changed since the query was built, so values may not match the query's types until the next build.`,
      `people.sql: the type of "display_name" changed since the query was built, so values may not match the query's types until the next build.`,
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

// A prepared statement a driver keeps on its connection has the columns it was prepared with: a
// migration between two runs of one module on one client is seen on the second.
test("postgres: a migration between two runs of a module on one client is read on the second, on pg, postgres.js and PGlite", { skip: pgLive, timeout: 60_000 }, async () => {
  const postgres = driver("postgres");
  const pg = driver("pg");
  const { PGlite } = driver("@electric-sql/pglite");
  const setup = `create table things (id int primary key, code int not null, label text not null); insert into things values (1, 42, 'a')`;
  const migration = `alter table things alter column code type text using 'c' || code, drop column label, add column extra int`;
  const own = await postgresDatabase("reylo_drift_between", setup);
  const root = mkdtempSync(join(tmpdir(), "reylo-drift-between-"));
  writeFileSync(join(root, "package.json"), "{}");
  writeFileSync(join(root, ".env"), `DATABASE_URL=${own.url}\n`);
  writeFileSync(join(root, "things.sql"), "select * from things order by id");
  const { code } = await sqlModule(join(root, "things.sql"), "select * from things order by id");
  writeFileSync(join(root, "things.mjs"), code.replace(`from "reylo/module"`, `from ${JSON.stringify(MODULE)}`));
  const things = await imported(join(root, "things.mjs"));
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
      for (let i = 0; i < 2; i++) assert.deepEqual(await on(db).run(things), [{ id: 1, code: 42, label: "a" }]);
    }
    await own.sql.unsafe(migration);
    await lite.exec(migration);
    for (const db of [client, js, lite]) {
      for (let i = 0; i < 2; i++) assert.deepEqual(await on(db).run(things), [{ id: 1, code: "c42", label: undefined }]);
    }
    // Back to the build's shape: read by the module's kinds again.
    const back = `alter table things alter column code type int using substr(code, 2)::int, drop column extra, add column label text not null default 'a'`;
    await own.sql.unsafe(back);
    await lite.exec(back);
    for (const db of [client, js, lite]) assert.deepEqual(await on(db).run(things), [{ id: 1, code: 42, label: "a" }]);
    // A column retyped in its place, every name where it was: its type alone says, and each run names it.
    const retype = `alter table things alter column code type text using 'c' || code`;
    await own.sql.unsafe(retype);
    await lite.exec(retype);
    changed.length = 0;
    for (const db of [client, js, lite]) assert.deepEqual(await on(db).run(things), [{ id: 1, code: "c42", label: "a" }]);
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
  const things = await imported(join(root, "things.mjs"));
  try {
    for (let i = 0; i < 2; i++) assert.deepEqual(await on(own.db).run(things), [{ id: 1, flag: true, label: "a" }]);
    // The truth value moves to the end, behind a column the module doesn't declare: it is still its
    // own kind's by name, and the new column the server's value.
    await own.db.query("alter table things drop column flag, add column extra int, add column flag tinyint(1) not null default 0");
    for (let i = 0; i < 2; i++) assert.deepEqual(await on(own.db).run(things), [{ id: 1, flag: false, label: "a" }]);
  } finally {
    await own.drop();
  }
});

test("postgres: a result with none of the statement's columns is refused, and one value is read whatever its name", async () => {
  const pool = pgPool(async () => ({ rows: [{ count: "3" }] }));
  const count = { dialect: "postgres", sql: "select count(*) from t", params: [], cardinality: "one" } as const;
  await assert.rejects(async () => on(pool).run(defineQuery({ ...count, columns: [["n", "int8"]] })), /The result has none of the statement's columns \(n\): it has count\./);
  assert.equal(await on(pool).run(defineQuery({ ...count, columns: [["n", "int8"]], value: true })), 3n);
});

test("a statement that lists a table's columns with no `*`, `table t`, is read by name after a migration, on every driver", { skip: pgLive || mysqlLive, timeout: 60_000 }, async () => {
  const schema = "create table people (id int primary key, nick varchar(9) not null, email varchar(9) not null, city varchar(9) not null); insert into people values (1, 'nick', 'e@x', 'Oslo')";
  const [pgOwn, myOwn] = [await postgresDatabase("reylo_drift_table", schema), await mysqlDatabase("reylo_drift_table", schema)];
  const build = async (url: string) => {
    const root = mkdtempSync(join(tmpdir(), "reylo-drift-table-"));
    writeFileSync(join(root, "package.json"), "{}");
    writeFileSync(join(root, ".env"), `DATABASE_URL=${url}\n`);
    return Promise.all(["table people", "select id, nick, email, city from people union table people", "select * from people"].map(async (sql, i) => {
      const file = join(root, `q${i}.sql`), out = join(root, `q${i}.mjs`);
      writeFileSync(file, sql);
      writeFileSync(out, (await sqlModule(file, sql)).code.replace(`from "reylo/module"`, `from ${JSON.stringify(MODULE)}`));
      return await imported(out);
    }));
  };
  const pool = new (driver("pg").Pool)({ connectionString: pgOwn.url }), js = driver("postgres")(pgOwn.url, { max: 1 });
  const mysql2 = driver("mysql2/promise").createPool(myOwn.url), mariadb = driver("mariadb").createPool(myOwn.url.replace("mysql:", "mariadb:"));
  try {
    for (const [url, admin, clients] of [[pgOwn.url, pool, [pool, js]], [myOwn.url, mysql2, [mysql2, mariadb]]] as const) {
      const [table, union, star] = await build(url);
      await closeSessions();
      await admin.query("alter table people drop column nick");
      for (const c of clients) for (const q of [table, star]) assert.deepEqual((await on(c).run(q!)).map((r: object) => ({ ...r })), [{ id: 1, nick: undefined, email: "e@x", city: "Oslo" }]);
      await admin.query(`alter table people add column nick varchar(9) not null default 'N'${admin === mysql2 ? " first" : ""}`);
      for (const c of clients) for (const q of [table, star]) assert.deepEqual((await on(c).run(q!)).map((r: object) => ({ ...r })), [{ id: 1, nick: "N", email: "e@x", city: "Oslo" }]);
      void union;
    }
  } finally {
    await pool.end();
    await js.end();
    await mysql2.end();
    await mariadb.end();
    await closeSessions();
    await pgOwn.drop();
    await myOwn.drop();
  }
});

test("postgres: a value of another type than its column was built with is read as one of the column's type only where it is one, and is otherwise the server's text or refused", () => {
  // The text Postgres writes for a value of each type.
  const texts = {
    bool: "t", int: "42", int8: "9007199254740993", numeric: "1.50", float: "1.5e+20", text: "sad", empty: "", date: "2026-10-30", timestamp: "2026-10-30 10:00:00.5", timestamptz: "2026-10-30 10:00:00.5+00", time: "10:00:00", interval: "1 day 02:00:00",
    uuid: "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11", jsonb: '{"a": 1}', "jsonb array": '["a", 1]', "int[]": "{1,2}", "text[]": "{a,b}", range: "[1,5)", multirange: "{[1,5),[7,9)}", vector: "[1,2]", hstore: '"a"=>"1"', circle: "<(1,2),3>", infinity: "infinity",
  };
  const day = "2026-10-30", iso = `${day}T10:00:00.500000`;
  // Every other text comes back as it is, but where the reader refuses it: a date or a time's under
  // another DateStyle, and a money's under another locale, are texts of their type Reylo can't read.
  const read: Record<string, Partial<Record<keyof typeof texts, unknown>>> = {
    bool: { bool: true },
    int: { int: 42, numeric: 1.5, float: 1.5e20 },
    float: { int: 42, numeric: 1.5, float: 1.5e20 },
    int8: { int: 42n, int8: 9007199254740993n },
    date: {}, timestamp: { timestamp: iso, timestamptz: `${day}T10:00:00.5+00` }, timestamptz: { timestamptz: `${iso}Z` },
    interval: { time: "PT10H", interval: "P1DT2H" },
    json: { int: 42, int8: 9007199254740992, numeric: 1.5, float: 1.5e20, jsonb: { a: 1 }, "jsonb array": ["a", 1], vector: [1, 2] },
    vector: { "jsonb array": ["a", 1], vector: [1, 2] },
    hstore: { hstore: { a: "1" }, empty: {} },
    circle: { circle: { center: { x: 1, y: 2 }, radius: 3 } },
    // A multirange's text is an array's too.
    "int[]": { "int[]": [1, 2], "text[]": ["a", "b"], multirange: ["[1", "5)", "[7", "9)"] },
    "text[]": { "int[]": ["1", "2"], "text[]": ["a", "b"], multirange: ["[1", "5)", "[7", "9)"] },
    "range:int": { range: { lower: 1, upper: 5, bounds: "[)" }, vector: { lower: 1, upper: 2, bounds: "[]" }, "jsonb array": { lower: "a", upper: 1, bounds: "[]" } },
    '(["a","int"],["b","text"])': {},
  };
  for (const [kind, expected] of Object.entries(read)) {
    const q = defineQuery({ dialect: "postgres", sql: "select c from t", params: [], cardinality: "many", columns: [["c", kind]] }) as unknown as Record<symbol, Statement>;
    const reader = q[STATEMENT]!.read![0]!;
    for (const [type, text] of Object.entries(texts)) {
      let value: unknown;
      try {
        value = reader(text, "c");
      } catch (e) {
        assert.ok(e instanceof DecodeError && ["date", "timestamp", "timestamptz"].includes(kind), `${kind} from ${type}: ${e}`);
        continue;
      }
      assert.deepEqual(value, type in expected ? expected[type as keyof typeof texts] : text, `${kind} from ${type}`);
    }
  }
});

test("Bun.sql on Postgres before 1.4.4, which names a result's columns only as its rows' keys: each is found by its name, and a result with none of the statement's is refused", async () => {
  const q = defineQuery({ dialect: "postgres", sql: "select * from t", params: [], columns: [["a", "text"], ["b", "text"]], cardinality: "one" });
  const answering = (row: object) => on(bunSql("postgres", () => [row])).run(q);
  assert.deepEqual(await answering({ b: "B", extra: "x", a: "A" }), { a: "A", b: "B" });
  await assert.rejects(answering({ c: "C", d: "D" }), /The result has none of the statement's columns \(a, b\): it has c, d\./);
});

test("a column the statement does not hold, whose value its driver can't give exactly, fails no call on Slonik or Bun.sql, wherever it stands, and one it holds is refused", async () => {
  const slonik = (row: object, types: Record<string, number>) => ({ maybeOneFirst() {}, anyFirst() {}, query: async () => ({ rows: [{ ...row }], fields: Object.keys(row).map((name) => ({ name, dataTypeId: types[name] ?? 23 })) }) });
  const invalid = new Date(Number.NaN), mysqlTypes: Record<string, number> = { id: 3, tax: 3, extra: 12 };
  // Bun.sql gives a MySQL date with a zero month as an Invalid Date.
  const bunMysql = (row: object) => {
    const rows = (values: unknown[]) => Promise.resolve(Object.assign(values, { columns: Object.keys(row).map((name) => ({ name, type: mysqlTypes[name]!, length: 19 })) }));
    return { ...bunSql("mysql", () => []), unsafe: () => Object.assign(rows([row]), { values: () => rows([Object.values(row)]) }) };
  };
  const drivers: [string, "postgres" | "mysql", (row: object) => object, unknown, string, RegExp][] = [
    ["Slonik", "postgres", (row) => slonik(row, { extra: 1700 }), 1.5, "decimal", /Column "extra" reached Reylo already converted by Slonik's driver/],
    ["Bun.sql on Postgres before 1.4.4", "postgres", (row) => bunSql("postgres", () => [row]), invalid, "timestamp", /Column "extra": the driver returned an Invalid Date/],
    ["Bun.sql on MySQL", "mysql", bunMysql, invalid, "timestamp", /Column "extra": Bun\.sql returned an Invalid Date/],
  ];
  for (const [name, dialect, client, extra, kind, refusal] of drivers) {
    const query = (columns?: [string, string][]) => defineQuery({ dialect, sql: "select * from t", params: [], ...(columns && { columns }), cardinality: "one" } as never);
    const added = query([["id", "int"], ["tax", "int"]]), held = query([["id", "int"], ["extra", kind]]);
    for (const row of [{ id: 1, tax: 2, extra }, { id: 1, extra, tax: 2 }, { extra, tax: 2, id: 1 }]) {
      const at = `${name}: ${Object.keys(row)}`;
      assert.deepEqual(await on(client(row)).run(added), { id: 1, tax: 2 }, at);
      await assert.rejects(async () => on(client(row)).run(held), refusal, at);
    }
  }
});

test("a column added in the place of one a migration removed, under select *, is not read as that one, whatever either is named, and an expression the server names as it likes is read by its place beside it", { skip: mysqlLive, timeout: 60_000 }, async () => {
  const own = await mysqlDatabase("reylo_drift_place");
  const conn = await driver("mysql2/promise").createConnection(own.url);
  const db = new DatabaseSync(":memory:");
  // node:sqlite's rows as arrays, and as the objects it builds before it had them.
  const objects = { prepare: (sql: string) => new Proxy(db.prepare(sql), { get: (st: any, key) => (key === "setReturnArrays" ? undefined : typeof st[key] === "function" ? st[key].bind(st) : st[key]) }), exec: (sql: string) => db.exec(sql) };
  const query = (dialect: "mysql" | "sqlite", sql: string, columns: [string, string][], x?: string) =>
    defineQuery({ dialect, sql, ...(x && { marks: [[sql.indexOf("?"), sql.indexOf("?") + 1]] }), params: x ? ["x"] : [], ...(x && { inputs: { x: { type: { kind: "string", label: "text" }, kind: "text", nullable: false } as never } }), columns, cardinality: "one" });
  try {
    let n = 0;
    for (const [was, is] of [["nick", "city"], ["nick", "billing-code"], ["display name", "city"], ["display name", "billing-code"], ["nick", "crm.nick"], ["nick?", "city"]] as const) {
      const table = `people_${++n}`, quoted = (q: string, name: string) => `${q}${name}${q}`;
      const make = (q: string) => [`create table ${table} (id int primary key, ${quoted(q, is)} varchar(20))`, `insert into ${table} values (1, 'Paris')`];
      for (const sql of make("`")) await conn.query(sql);
      for (const sql of make('"')) db.exec(sql);
      const columns: [string, string][] = [["id", "int"], [was, "text"]], star = `select * from ${table} where 'nick' <> id /* nick */`;
      // The lost name elsewhere in the text, in a string or a comment, says nothing of it.
      const where = `${was}, now ${is}`;
      for (let i = 0; i < 2; i++) {
        assert.deepEqual(await on(conn).run(query("mysql", star, columns)), { id: 1, [was]: undefined }, `mysql2: ${where}`);
        assert.deepEqual(await on(db).run(query("sqlite", star, columns)), { id: 1, [was]: undefined }, `node:sqlite: ${where}`);
        assert.deepEqual(await on(objects).run(query("sqlite", star, columns)), { id: 1, [was]: undefined }, `rows as objects: ${where}`);
      }
      // Written into the text, a value is part of the name MySQL gives an expression, which has no table behind it.
      const hyper = () => on(through(conn, "mysql2-hyperdrive")), x = { x: "no. " };
      const expression: [string, string] = ["concat(?, id)", "text"], concat = query("mysql", `select ${table}.*, concat(?, id) from ${table}`, [...columns, expression], "x");
      assert.deepEqual(await hyper().run(concat, x), { id: 1, [was]: undefined, "concat(?, id)": "no. 1" }, `beside an expression: ${where}`);
      // As many columns, one more before it and one fewer after.
      const shifted = query("mysql", `select a.*, concat(?, a.id), b.* from ${table} a cross join (select id as qty from ${table}) b`, [["id", "int"], ["concat(?, a.id)", "text"], [was, "text"], ["qty", "int"]], "x");
      assert.deepEqual(await hyper().run(shifted, x), { id: 1, "concat(?, a.id)": "no. 1", [was]: undefined, qty: 1 }, `shifted: ${where}`);
      // Another expression that is new, under `*`, is one it can't be told from.
      const computed = query("mysql", `select b.*, concat(?, b.id) from (select id, 5 + 1 from ${table}) b`, [["id", "int"], ["concat(?, b.id)", "text"]], "x");
      await assert.rejects(async () => hyper().run(computed, x), /"concat\(\?, b\.id\)" is now named after the value and can't be told from the others: give it an alias/, `computed: ${where}`);
      through(conn, "mysql2");
      // mysql2 and mariadb keep the space after `true`, which stays its own beside a column that is gone, and one that is new.
      await conn.query(`alter table ${table} add column zip int default 9`);
      assert.deepEqual(await on(conn).run(query("mysql", star, columns)), { id: 1, [was]: undefined }, `a column more: ${where}`);
      await conn.query(`alter table ${table} drop column zip`);
      const flagged = query("mysql", `select ${table}.*, true from ${table}`, [...columns, ["true", "bool"]]);
      assert.deepEqual(await on(conn).run(flagged), { id: 1, [was]: undefined, true: true }, `beside a literal: ${where}`);
      await conn.query(`alter table ${table} add column more int default 5`);
      assert.deepEqual(await on(conn).run(flagged), { id: 1, [was]: undefined, true: true }, `beside a literal, and a column more: ${where}`);
      assert.deepEqual(await hyper().run(concat, x), { id: 1, [was]: undefined, "concat(?, id)": "no. 1" }, `beside an expression, and a column more: ${where}`);
      through(conn, "mysql2");
    }
  } finally {
    await conn.end();
    db.close();
    await own.drop();
  }
});
