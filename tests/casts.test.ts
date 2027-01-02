import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, symlinkSync, writeFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { sqlModule } from "../src/loader.ts";
import { DRIVERS, mysqlLive, MODULE, closeSessions, plain, mysqlDatabase } from "./helpers.ts";
import { on, imported } from "./run.ts";

// A parameter's `::type` on MySQL and SQLite, which have no `::`: the build writes the dialect's
// own cast, and the run time checks the value against the type, since both databases' casts turn
// a value they cannot read into 0 or NULL (`::` everywhere,
// converted by the compiler). MySQL runs on a throwaway server named by REYLO_TEST_MYSQL, in a database of
// its own.

function project(driver?: string): string {
  const root = mkdtempSync(join(tmpdir(), "reylo-casts-"));
  writeFileSync(join(root, "package.json"), "{}");
  if (driver) {
    mkdirSync(join(root, "node_modules"));
    symlinkSync(join(DRIVERS, driver), join(root, "node_modules", driver));
  }
  return root;
}

/** The module a build step writes for `sql`, imported, and its compiled statement (the query's `sql`), which Reylo sends with its file's comment, before it on SQLite and after it elsewhere. */
async function built(root: string, url: string, name: string, sql: string) {
  const file = join(root, `${name}.sql`);
  writeFileSync(file, sql);
  writeFileSync(join(root, ".env"), `DATABASE_URL=${url}\n`);
  const { code } = await sqlModule(file, sql);
  const out = join(root, `${name}.mjs`);
  writeFileSync(out, code.replace(`from "reylo/module"`, `from ${JSON.stringify(MODULE)}`));
  const query = await imported(out), text = query.sql;
  const comment = `/*file='${name}.sql'*/`;
  assert.equal(query["~standard"].query.text, query.dialect === "sqlite" ? `${comment} ${text}` : `${text} ${comment}`);
  return { query, text, code };
}

test("SQLite: a cast is SQLite's own, a date's to TEXT, JSON's through json(), and a value the cast would change is refused", async () => {
  const root = project();
  const db = new DatabaseSync(join(root, "app.db"));
  db.exec("create table users (id integer primary key, name text not null, born date, score real)");
  db.exec("insert into users (name, born, score) values ('Ada', '1815-12-10', 1.5), ('Alan', '1912-06-23', 2.5), ('Grace', '1906-12-09', 3.5)");
  const url = "file:./app.db";
  try {
    const page = await built(root, url, "page", "select id from users order by id limit :n::int");
    assert.equal(page.text, "select id from users order by id limit CAST(? AS INTEGER)");
    assert.deepEqual(plain(await on(db).run(page.query, { n: 2 })), [{ id: 1 }, { id: 2 }]);
    // SQLite's CAST reads 'abc' as 0 and '1.9' as 1.
    assert.deepEqual({ ...(db.prepare("select cast('abc' as integer) as a, cast('1.9' as integer) as b").get() as object) }, { a: 0, b: 1 });
    await assert.rejects(async () => on(db).run(page.query, { n: "abc" }), /Parameter "n" is int, an integer; got "abc"/);
    await assert.rejects(async () => on(db).run(page.query, { n: 1.9 }), /Parameter "n" is int, an integer; got 1\.9/);
    // Its CAST to `date` reads a date as the number before its first dash, so a date is cast to TEXT.
    assert.deepEqual({ ...(db.prepare("select cast('1900-01-01' as date) as d").get() as object) }, { d: 1900 });
    const born = await built(root, url, "born", "select name from users where born > :since::date order by born");
    assert.equal(born.text, "select name from users where born > CAST(? AS TEXT) order by born");
    assert.deepEqual(plain(await on(db).run(born.query, { since: "1900-01-01" })), [{ name: "Grace" }, { name: "Alan" }]);
    // json() makes the text a JSON value inside SQLite's JSON functions, where text alone is a
    // string; the object json_object builds comes back parsed.
    const doc = await built(root, url, "doc", "select json_extract(:doc::json, '$.a') as a, json_object('d', :inner::json, 's', :text) as d");
    assert.equal(doc.text, "select json_extract(json(?), '$.a') as a, json_object('d', json(?), 's', ?) as d");
    assert.match(doc.code, /\["doc", 2, \/\* @__PURE__ \*\/ castWriter\("sqlite", checkJson, "json", \{"kind":"json"\}, sqliteWriteDocument\)\]/);
    assert.deepEqual({ ...(await on(db).run(doc.query, { doc: { a: 5 }, inner: [1], text: "[1]" })) }, { a: 5, d: { d: [1], s: "[1]" } });
    // A JSON truth value stays JSON's, alone as inside a document.
    assert.deepEqual({ ...(await on(db).run(doc.query, { doc: { a: true }, inner: false, text: "t" })) }, { a: 1, d: { d: false, s: "t" } });
    const short = await built(root, url, "short", "select :s::varchar(3) as s, :x::real * 2 as x");
    await assert.rejects(async () => on(db).run(short.query, { s: "abcd", x: 1 }), /Parameter "s" is varchar\(3\), at most 3 characters; got 4/);
    await assert.rejects(async () => on(db).run(short.query, { s: "abc", x: "2" }), /Parameter "x" is real, a number other than NaN; got "2"/);
    // A REAL holds the infinities, and SQLite stores NaN as NULL.
    assert.deepEqual({ ...(await on(db).run(short.query, { s: "abc", x: -Infinity })) }, { s: "abc", x: -Infinity });
    await assert.rejects(async () => on(db).run(short.query, { s: "abc", x: NaN }), /Parameter "x" is real, a number other than NaN; got NaN/);
    assert.deepEqual({ ...(await on(db).run(short.query, { s: "abc", x: 1.25 })) }, { s: "abc", x: 2.5 });
    // A NUMERIC takes a number of either kind, and no text, of which SQLite's CAST reads the digits it begins with.
    const number = await built(root, url, "number", "select :n::numeric as n, typeof(:n::numeric) as t");
    for (const [n, t] of [[1.5, "real"], [7n, "integer"]] as const) assert.deepEqual({ ...(await on(db).run(number.query, { n })) }, { n: Number(n), t });
    const price = await built(root, url, "price", "select r.price from :rows::rows(price decimal(10,2) not null) as r");
    assert.deepEqual(plain(await on(db).run(price.query, { rows: [{ price: 1.5 }] })), [{ price: 1.5 }]);
    for (const text of ["abc", "10:05:20", "12345678901234567890.123", "1.50"]) {
      await assert.rejects(async () => on(db).run(number.query, { n: text }), /Parameter "n" is numeric; got "/);
      await assert.rejects(async () => on(db).run(price.query, { rows: [{ price: text }] }), /"price" is decimal\(10,2\); got "/);
    }
    // Beside a column that holds any kind of value, the cast is the parameter's type.
    db.exec("create table priced (id integer primary key, price numeric); insert into priced (price) values (1.5), (3)");
    const least = await built(root, url, "least", "select id from priced where (:v::numeric is null or price >= :v) order by id");
    assert.deepEqual(plain(await on(db).run(least.query, { v: 2 })), [{ id: 2 }]);
    await assert.rejects(async () => on(db).run(least.query, { v: "2" }), /Parameter "v" is numeric; got "2"/);
    // Beside a use that reads it as a REAL, whichever is written first, it is one: an INTEGER past 2^53 would come back rounded.
    for (const [name, where] of [["cast_first", "(:v::numeric is null or cast(price as numeric) >= :v)"], ["bare_first", "cast(price as numeric) >= :v and :v::numeric > 0"]] as const) {
      const either = await built(root, url, name, `select cast(price as numeric) as price from priced where ${where} order by id`);
      assert.deepEqual(plain(await on(db).run(either.query, { v: 2 })), [{ price: 3 }], name);
      await assert.rejects(async () => on(db).run(either.query, { v: 9007199254740993n }), /Parameter "v" is numeric, a number other than NaN/, name);
    }
    // Beside both a cast and the column that holds any kind of value.
    const between = await built(root, url, "between", "select id from priced where :v::numeric is null or (price >= :v and cast(price as numeric) <= :v) order by id");
    assert.deepEqual(plain(await on(db).run(between.query, { v: 1.5 })), [{ id: 1 }]);
    // Written straight to its column, a member is bound as it is, and the column keeps what it can't convert.
    const kept = await built(root, url, "kept", "insert into priced :rows::rows(id integer not null, price numeric)");
    await on(db).run(kept.query, { rows: [{ id: 9, price: "abc" }] });
    assert.deepEqual({ ...db.prepare("select price from priced where id = 9").get() }, { price: "abc" });
    await assert.rejects(built(root, url, "flag", "select :b::boolean as b"), /SQLite has no boolean type/);
  } finally {
    db.close();
    await closeSessions();
  }
});

test("SQLite: an integer parameter and a BOOLEAN column's truth value bind as the INTEGER a literal is, where node:sqlite binds a number as a REAL", async () => {
  const root = project();
  const db = new DatabaseSync(join(root, "app.db"));
  db.exec("create table posts (id integer primary key, likes integer not null, ready boolean not null)");
  db.exec("insert into posts (likes, ready) values (7, true), (8, false)");
  try {
    const half = await built(root, "file:./app.db", "half", "select likes / :d as share, typeof(:d) as d from posts where id = :id");
    assert.deepEqual({ ...(await on(db).run(half.query, { d: 2, id: 1 })) }, { share: 3, d: "integer" });
    const ready = await built(root, "file:./app.db", "ready", "select id, typeof(:ready) as t from posts where ready = :ready");
    assert.deepEqual(plain(await on(db).run(ready.query, { ready: true })), [{ id: 1, t: "integer" }]);
    assert.deepEqual(plain(await on(db).run(ready.query, { ready: false })), [{ id: 2, t: "integer" }]);
    // The column's NUMERIC affinity compares a text of digits as its number.
    assert.deepEqual(plain(await on(db).run(ready.query, { ready: "1" })), [{ id: 1, t: "text" }]);
  } finally {
    db.close();
    await closeSessions();
  }
});

test("MySQL: a value at each end of a cast's type is the one the statement reads, whatever MySQL takes the parameter of its CAST for", { skip: mysqlLive }, async () => {
  const digits = "12345678901234567890123456789012345.678901234567890123456789012345";
  const casts: [type: string, value: unknown, read: string][] = [
    ["tinyint", -128, "-128"],
    ["bigint", 9223372036854775807n, "9223372036854775807"], ["bigint", "-9223372036854775808", "-9223372036854775808"], ["bigint", 9007199254740991, "9007199254740991"],
    ["int unsigned", 4294967295, "4294967295"],
    ["bigint unsigned", 18446744073709551615n, "18446744073709551615"], ["bigint unsigned", "9223372036854775808", "9223372036854775808"], ["bigint unsigned", 9007199254740991, "9007199254740991"], ["bigint unsigned", 0, "0"],
    ["decimal(65,30)", digits, digits], ["decimal(65,30)", `-${digits}`, `-${digits}`], ["decimal(10,2)", 0.07, "0.07"],
    ["double", 1.7976931348623157e308, "1.7976931348623157e308"], ["double", 0.30000000000000004, "0.30000000000000004"],
    ["date", "0001-01-01", "0001-01-01"], ["date", "9999-12-31", "9999-12-31"],
    ["time", "00:00:01", "00:00:01"], ["time", "10:05:20", "10:05:20"], ["time(6)", "-838:59:58.999999", "-838:59:58.999999"],
    ["datetime", "9999-12-31 23:59:59.999999", "9999-12-31 23:59:59.999999"], ["datetime(3)", "2026-10-20 10:05:20.001", "2026-10-20 10:05:20.001"],
  ];
  const own = await mysqlDatabase("reylo_cast_ends", "create table ids (id bigint unsigned primary key); insert into ids values (18446744073709551615), (9223372036854775807)");
  const root = project("mysql2");
  try {
    for (const [i, [type, value, read]] of casts.entries()) {
      const { query } = await built(root, own.url, `cast_${i}`, `select cast(:v::${type} as char) as v`);
      assert.deepEqual({ ...(await on(own.db).run(query, { v: value })) }, { v: read }, type);
    }
    const byId = await built(root, own.url, "by_id", "select id from ids where id = :id::bigint unsigned");
    assert.deepEqual({ ...(await on(own.db).run(byId.query, { id: 18446744073709551615n })) }, { id: 18446744073709551615n });
  } finally {
    await closeSessions();
    await own.drop();
  }
});

test("MySQL: text and bytes as long as a cast's or a member's type are read as they are, and longer ones refused, as are fewer bytes than a binary(n)", { skip: mysqlLive }, async () => {
  const own = await mysqlDatabase("reylo_lengths");
  const root = project("mysql2");
  try {
    const cast = await built(root, own.url, "cast", "select hex(:key::binary(4)) as k, hex(:blob::varbinary(4)) as b, hex(:code::varchar(4)) as c");
    const rows = await built(root, own.url, "rows", "select hex(r.k) as k, hex(r.b) as b, hex(r.c) as c, hex(r.one) as one from :rows::rows(k binary(4) not null, b varbinary(4) not null, c varchar(4) not null, one char not null) as r");
    const held = { key: Uint8Array.of(0, 255, 1, 0), blob: Uint8Array.of(0, 255), code: "AB é" };
    const read = { k: "00FF0100", b: "00FF", c: "414220C3A9" };
    assert.deepEqual({ ...(await on(own.db).run(cast.query, held)) }, read);
    const row = { k: held.key, b: held.blob, c: held.code, one: "é" };
    assert.deepEqual(plain(await on(own.db).run(rows.query, { rows: [row] })), [{ ...read, one: "C3A9" }]);
    for (const [name, member, v, why] of [["key", "k", new Uint8Array(3), /4 bytes; got 3/], ["key", "k", new Uint8Array(5), /at most 4 bytes; got 5/], ["blob", "b", new Uint8Array(5), /at most 4 bytes; got 5/], ["code", "c", "ABCD ", /at most 4 characters; got 5/]] as const) {
      await assert.rejects(async () => on(own.db).run(cast.query, { ...held, [name]: v }), why, name);
      await assert.rejects(async () => on(own.db).run(rows.query, { rows: [{ ...row, [member]: v }] }), why, member);
    }
    await assert.rejects(async () => on(own.db).run(rows.query, { rows: [{ ...row, one: "a " }] }), /"one" is char, at most 1 characters; got 2/);
  } finally {
    await closeSessions();
    await own.drop();
  }
});

test("MySQL: a cast is MySQL's own, LIMIT and a text cast take the bare placeholder, and a value the cast would change is refused", { skip: mysqlLive }, async () => {
  const own = await mysqlDatabase("reylo_casts");
  const url = new URL(own.url);
  const db = own.db;
  const root = project("mysql2");
  try {
    await db.query("create table events (id bigint auto_increment primary key, amount decimal(10,2) not null, at datetime(6) not null)");
    await db.query("insert into events (amount, at) values (1.50, '2026-10-01 10:00:00'), (2.50, '2026-10-02 10:00:00'), (3.50, '2026-10-03 10:00:00')");
    const big = await built(root, url.href, "big", "select id from events where amount > :min::numeric(10,2) order by id limit :n::int offset :skip::int");
    assert.equal(big.text, "select id from events where amount > CAST(? AS DECIMAL(10,2)) order by id limit ? offset ?");
    // A BIGINT is a BigInt (src/values.ts).
    assert.deepEqual(plain(await on(db).run(big.query, { min: "2.00", n: 5, skip: 0 })), [{ id: 2n }, { id: 3n }]);
    assert.deepEqual(plain(await on(db).run(big.query, { min: 1, n: 1, skip: 1 })), [{ id: 2n }]);
    // MySQL's CAST reads 'abc' as 0 and rounds 1.239 to 1.24.
    const [[raw]] = await db.query("select cast('abc' as signed) as a, cast(1.239 as decimal(10,2)) as b");
    assert.deepEqual({ ...raw }, { a: 0, b: "1.24" });
    await assert.rejects(async () => on(db).run(big.query, { min: "abc", n: 1, skip: 0 }), /Parameter "min" is numeric\(10,2\), a decimal/);
    await assert.rejects(async () => on(db).run(big.query, { min: 1.239, n: 1, skip: 0 }), /keeps 2 digits after the point, so 1\.239 would be rounded/);
    await assert.rejects(async () => on(db).run(big.query, { min: 1, n: "5", skip: 0 }), /Parameter "n" is int, an integer; got "5"/);
    await assert.rejects(async () => on(db).run(big.query, { min: 1, n: 2 ** 31, skip: 0 }), /Parameter "n" is int, from -2147483648 to 2147483647/);
    const before = await built(root, url.href, "before", "select id from events where at < :t::datetime order by id");
    assert.equal(before.text, "select id from events where at < CAST(? AS DATETIME(6)) order by id");
    assert.deepEqual(plain(await on(db).run(before.query, { t: "2026-10-02 00:00:00" })), [{ id: 1n }]);
    await assert.rejects(async () => on(db).run(before.query, { t: "2026-02-30 00:00:00" }), /Parameter "t" is datetime, as text like "2026-10-12 19:06:48\.282"/);
    await assert.rejects(async () => on(db).run(before.query, { t: new Date() }), /takes its text .*not a Date/);
    // A time finer than the cast keeps is cut to it, where MySQL's CAST would round it to the next day.
    const [[rounded]] = await db.query("select cast(cast('2026-10-20 23:59:59.9996' as datetime(3)) as char) as at");
    assert.deepEqual({ ...rounded }, { at: "2026-10-21 00:00:00.000" });
    const fine = await built(root, url.href, "fine", "select :at::datetime(3) as at, :micro::datetime as micro, :t::time as t");
    assert.deepEqual({ ...(await on(db).run(fine.query, { at: "2026-10-20 23:59:59.9996", micro: "2026-10-20T23:59:59.9999996", t: "23:59:59.9" })) }, { at: "2026-10-20T23:59:59.999", micro: "2026-10-20T23:59:59.999999", t: "23:59:59" });
    // Text with no date is a time of day, where MySQL would read 10:05:20 as the date 2010-05-20.
    const clock = await built(root, url.href, "clock", "select cast(:t::time as char) as t, cast(:u::time(1) as char) as u");
    for (const [t, u, at, late] of [["10:05:20", "10:00:00.67", "10:05:20", "10:00:00.6"], ["01:01:01", "-838:59:59", "01:01:01", "-838:59:59.0"]]) assert.deepEqual({ ...(await on(db).run(clock.query, { t, u })) }, { t: at, u: late });
    // The parameter is what its cast writes, where MySQL's prepare says a DATETIME of a TIME.
    assert.match(fine.code, /"kind":"duration","max":"PT838H59M59S","tick":"1","label":"time"/);
    // So is a structured parameter's member, which JSON_TABLE would round, with no digits written as a column of its type has none.
    const member = await built(root, url.href, "member", "select r.at, r.whole, r.t from :rows::rows(at datetime(3) not null, whole datetime not null, t time(1) not null, n decimal(5,2) not null) as r");
    const late = { at: "2026-10-20 23:59:59.9996", whole: "2026-10-20 23:59:59.6", t: "23:59:59.96", n: "1.50" };
    assert.deepEqual(plain(await on(db).run(member.query, { rows: [late] })), [{ at: "2026-10-20T23:59:59.999", whole: "2026-10-20T23:59:59", t: "23:59:59.9" }]);
    await assert.rejects(async () => on(db).run(member.query, { rows: [{ ...late, n: 1.005 }] }), /"n" is decimal\(5,2\), which keeps 2 digits after the point, so 1\.005 would be rounded/);
    // A use with no cast holds every value of the cast's type, so the parameter is that type.
    for (const [cast, column, v] of [["decimal(10,2)", "amount", "2.50"], ["datetime(3)", "at", "2026-10-02 10:00:00"], ["timestamp(0)", "at", "2026-10-02 10:00:00"]] as const) {
      const twice = await built(root, url.href, `twice_${column}_${cast.length}`, `select id, ${column} > :v::${cast} as above from events where ${column} >= :v order by id`);
      assert.deepEqual(plain(await on(db).run(twice.query, { v })), [{ id: 2n, above: false }, { id: 3n, above: true }], cast);
    }
    // One written to a column of fewer digits isn't: the cast would be held to the column's.
    await assert.rejects(built(root, url.href, "narrower", "update events set amount = :v where amount <> :v::decimal(14,4)"), /The parameter :v is decimal\(14,4\) here and decimal\(10,2\) at its first use/);
    // A bare decimal is a whole number, as MySQL reads one.
    const digitless = await built(root, url.href, "digitless", "select :n::numeric as n");
    await assert.rejects(async () => on(db).run(digitless.query, { n: 1.5 }), /"n" is numeric, which keeps 0 digits after the point/);
    // A fraction with no seconds before it is no time's, whatever the cast keeps.
    await assert.rejects(async () => on(db).run(fine.query, { at: "2026-10-20 23:59:59", micro: "2026-10-20.5", t: "23:59" }), /Parameter "micro" is datetime, as text like/);
    await assert.rejects(async () => on(db).run(fine.query, { at: "2026-10-20 23:59:59", micro: "2026-10-20", t: "23:59.5" }), /Parameter "t" is time, as text like "19:06:48"/);
    const doc = await built(root, url.href, "doc", "select json_extract(:doc::json, '$.a') as a, :id::bigint unsigned as id");
    assert.equal(doc.text, "select json_extract(CAST(? AS JSON), '$.a') as a, CAST(CAST(? AS DECIMAL(20,0)) AS UNSIGNED) as id");
    assert.deepEqual({ ...(await on(db).run(doc.query, { doc: { a: [1, 2] }, id: 7 })) }, { a: [1, 2], id: 7n });
    await assert.rejects(async () => on(db).run(doc.query, { doc: {}, id: -1 }), /Parameter "id" is bigint unsigned, from 0 to 18446744073709551615; got -1/);
    // A text cast is the bare placeholder: a CAST to CHAR would take the connection's collation
    // (utf8mb4_unicode_ci under mysql2), which a utf8mb4_0900_ai_ci column refuses to compare with
    // ("Illegal mix of collations"), while a bare placeholder takes the column's.
    await db.query("create table people (id bigint primary key, name varchar(50) collate utf8mb4_0900_ai_ci not null, code char(3) collate utf8mb4_0900_ai_ci not null, uid char(36) collate utf8mb4_0900_ai_ci not null)");
    await db.query("insert into people values (1, 'Ada', 'ADA', '6f1c1a8e-7a43-4c39-9d0c-3c1f8e3b8a01'), (2, 'Alan', 'ALN', '0b7e3f52-1d2c-4e8a-9f0e-5a6b7c8d9e02'), (3, 'Grace', 'GRC', 'c3d4e5f6-a7b8-4c9d-8e0f-1a2b3c4d5e03')");
    await assert.rejects(db.execute("select name from people where name like concat(cast(? as char), '%')", ["A"]), /Illegal mix of collations/);
    const prefix = await built(root, url.href, "prefix", "select name from people where name like concat(:prefix::text, '%') and code <> :code::char(3) and uid <> :uid::uuid order by id");
    assert.equal(prefix.text, "select name from people where name like concat(?, '%') and code <> ? and uid <> ? order by id");
    // MySQL types the bare placeholder as a string, and the parameter keeps its cast.
    assert.match(prefix.code, /\["prefix", 0, \/\* @__PURE__ \*\/ castWriter\("mysql", checkText, "text", \{"kind":"string","label":"varchar"\}, mysqlWriteValue\)\]/);
    const alone = await built(root, url.href, "alone", "select :p::varchar(5) as p");
    assert.equal(alone.text, "select ? as p");
    assert.match(alone.code, /\["p", 0, \/\* @__PURE__ \*\/ castWriter\("mysql", checkText, "varchar\(5\)", \{"kind":"string","size":\{"max":5\},"label":"varchar"\}, mysqlWriteValue\)\]/);
    assert.deepEqual({ ...(await on(db).run(alone.query, { p: "abc" })) }, { p: "abc" });
    assert.deepEqual(plain(await on(db).run(prefix.query, { prefix: "A", code: "ALN", uid: "c3d4e5f6-a7b8-4c9d-8e0f-1a2b3c4d5e03" })), [{ name: "Ada" }]);
    // The run time still checks the value against the cast.
    await assert.rejects(async () => on(db).run(prefix.query, { prefix: 1, code: "ALN", uid: "c3d4e5f6-a7b8-4c9d-8e0f-1a2b3c4d5e03" }), /Parameter "prefix" is text, a string; got 1/);
    await assert.rejects(async () => on(db).run(prefix.query, { prefix: "A", code: "ALAN", uid: "c3d4e5f6-a7b8-4c9d-8e0f-1a2b3c4d5e03" }), /Parameter "code" is char\(3\), at most 3 characters; got 4/);
    await assert.rejects(async () => on(db).run(prefix.query, { prefix: "A", code: "ALN", uid: "not-a-uuid" }), /Parameter "uid" is uuid, a UUID in hexadecimal/);
    // `float(n)` keeps its precision: MySQL's FLOAT holds 24 bits, where 16777217 is 16777216, so a
    // FLOAT key lookup can find the neighbouring id.
    await db.query("create table bill (id int primary key, counter int not null default 0)");
    await db.query("insert into bill (id) values (16777216), (16777217)");
    const wide = await built(root, url.href, "wide", "select id from bill where id = :v::float(53)");
    assert.equal(wide.text, "select id from bill where id = CAST(? AS DOUBLE)");
    assert.deepEqual(plain(await on(db).run(wide.query, { v: 16777217 })), [{ id: 16777217 }]);
    const narrow = await built(root, url.href, "narrow", "select id from bill where id = :v::float(24)");
    assert.equal(narrow.text, "select id from bill where id = CAST(? AS FLOAT)");
    assert.deepEqual(plain(await on(db).run(narrow.query, { v: 16777217 })), [{ id: 16777216 }]);
    // A bare `float` is Postgres's double precision.
    const bare = await built(root, url.href, "bare", "select id from bill where id = :v::float");
    assert.equal(bare.text, "select id from bill where id = CAST(? AS DOUBLE)");
    assert.deepEqual(plain(await on(db).run(bare.query, { v: 16777217 })), [{ id: 16777217 }]);
    await assert.rejects(built(root, url.href, "flag", "select :b::bool as b"), /MySQL has no boolean type/);
    await assert.rejects(built(root, url.href, "zone", "select :t::timestamptz as t"), /drops the zone/);
  } finally {
    await closeSessions();
    await own.drop();
  }
});

test("MySQL: a date, a time or a year it has none of is refused wherever it stands, where MySQL would read NULL or another", { skip: mysqlLive }, async () => {
  const own = await mysqlDatabase("reylo_casts_clock", "create table t (id int primary key, d date null, at datetime null, span time null, y year null, ts timestamp(3) null); insert into t (id, d, at, span, y) values (1, '2026-02-28', '2026-02-28 10:00:00', '10:00:00', 2026), (2, '2024-02-29', '2024-02-29 23:59:59', '-838:59:59', 1901);");
  const client = own.db;
  const root = project("mysql2");
  try {
    const ids = async (name: string, where: string, v: unknown) => (await on(client).run((await built(root, own.url, name, `select id from t where ${where} order by id`)).query, { v }) as { id: number }[]).map((r) => r.id);
    // What is taken is its own date or time to MySQL, and what isn't can be NULL or another.
    const taken = { date: ["2026-02-28", "2026-2-8", "2024-02-29", "2026/01/05", "20260105", "2026-02-28T10:00:00.123456", "2026-02-28 10:00:00+05:30", "2026-02-28T10:00:00.000Z"], time: ["10:05:20", "-12:30:00", "838:59:59", "838:59:59.000", "1 10:05:20", "100520", "-10:05:20.5"] };
    const refused = { date: ["2026-02-30", "2025-02-29", "1900-02-29", "0000-02-29", "2026-13-01", "12026-01-01", "+012026-01-01", "", "soon", "20260230", "2026-02", "2026-02-28 10:00:00+05:60", "2026-02-28 01:30+05:30"], time: ["+10:05:20", "839:00:00", "838:59:59.1", "8390000", "35 00:00:00", "10:60:00", "10:00:60", "126060", "10:xx", "", "noon", "2026-01-05", "20260105", "2026-01-05T10:05:20Z"] };
    for (const [kind, written] of [["date", "cast(:v as date)"], ["time", "addtime(:v, '0')"]] as const) {
      const one = (await built(root, own.url, `${kind}_alone`, `select ${written} as v`)).query;
      for (const v of taken[kind]) {
        const [[text]] = (await client.query(`select cast(cast(? as ${kind === "time" ? "time(6)" : kind}) as char) as v`, [v])) as any;
        const bare = (read: unknown) => String(read).replace(/\.0+$|(\.\d*?)0+$/, "$1");
        assert.equal(bare(((await on(client).run(one, { v })) as { v: unknown }).v), bare(text.v), `${kind} ${v}`);
      }
      for (const v of refused[kind]) await assert.rejects(async () => on(client).run(one, { v }), /MySQL has none that is/, `${kind} ${v}`);
    }
    // MySQL types the value of each of these as a DATETIME, and reads a time there as a date, whose time is 00:00:00.
    for (const [name, where] of Object.entries({ cast: "span = cast(:v as time)", time: "span = time(:v)", hour: "hour(span) = hour(:v)" })) {
      for (const v of ["2026-02-28 10:00:00", "2026-02-28T10:00:00"]) assert.deepEqual(await ids(name, where, v), [1], `${name} ${v}`);
      await assert.rejects(ids(name, where, "10:00:00"), /Parameter "v" is a DATETIME, and MySQL can read the time "10:00:00" as a date: write `:v::time` for a time/, name);
    }
    assert.deepEqual(await ids("written", "span = :v::time", "10:00:00"), [1]);
    // In each place a date stands, a filter that takes NULL for none given too.
    const dates = { filter: "(cast(:v as date) is null or d <= cast(:v as date))", compare: "d <= :v", call: "(last_day(:v) is null or d <= last_day(:v))" };
    for (const [name, where] of Object.entries(dates)) {
      for (const v of ["2026-02-30", "20260230", "2026-02", ""]) await assert.rejects(ids(name, where, v), /MySQL has none that is/, `${name} ${v}`);
      assert.deepEqual(await ids(name, where, "2024-02-29"), [2], name);
      assert.deepEqual(await ids(name, where, "2026-2-28"), [1, 2], name);
    }
    for (const v of ["2026-02-28 24:00:00", "2026-02-28T25"]) await assert.rejects(ids("moment", "at <= :v", v), /MySQL has none that is/, v);
    assert.deepEqual(await ids("moment", "at <= :v", "2026-02-28T10:00:00"), [1, 2]);
    // The dates with a month or a day of 0 are dates to it.
    assert.deepEqual(await ids("zero", "d >= :v", "0000-00-00"), [1, 2]);
    assert.deepEqual(await ids("partial", "d >= :v", "2026-00-00"), [1]);
    await assert.rejects(ids("span", "span <= :v", "2026-01-05"), /Parameter "v" is a TIME, and MySQL has none that is "2026-01-05"/);
    assert.deepEqual(await ids("span", "span <= :v", "-838:59:59"), [2]);
    assert.deepEqual(await ids("late", "time_to_sec(:v) = time_to_sec(span)", "2026-01-05T10:00:00"), [1]);
    // A TIMESTAMP's is an instant in a session of any zone, whose `Z` MySQL drops.
    await client.query("set time_zone = '+02:00'");
    await on(client).run((await built(root, own.url, "stamp", "update t set ts = :at where id = 1")).query, { at: "2026-02-28T10:00:00.000Z" });
    assert.equal(Number(((await client.query("select unix_timestamp(ts) as v from t where id = 1")) as any)[0][0].v), Date.UTC(2026, 1, 28, 10) / 1000);
    assert.deepEqual(await ids("stamped", "ts = :v", "2026-02-28T10:00:00.000Z"), [1]);
    // A year is one a YEAR holds where it is stored, and any where a date's is compared.
    const store = (await built(root, own.url, "store", "update t set y = :y where id = 1")).query;
    for (const y of [26, 1900, 2156, 2026.75, "26", ""]) await assert.rejects(async () => on(client).run(store, { y }), /Parameter "y" is a YEAR, 0 or 1901 to 2155; got/, String(y));
    for (const [y, held] of [[2155, 2155], ["0", 0], [1901n, 1901], [0, 0]]) {
      await on(client).run(store, { y });
      assert.equal(((await client.query("select y from t where id = 1")) as any)[0][0].y, held);
    }
    assert.deepEqual(await ids("born", "year(d) = :v", 1850), []);
    // In rows, where MySQL makes 2010-05-20 of the time 10:05:20 too.
    const rows = (await built(root, own.url, "rows", "insert into t (id, d, at, span, y, ts) select r.id, r.d, r.at, r.span, r.y, r.ts from :rows::rows(id int, d date, at datetime, span time, y year, ts timestamp(3)) as r")).query;
    const row = { id: 3, d: "2026-02-28", at: "2026-02-28T10:00:00", span: "-838:59:59", y: 2026, ts: "2026-02-28T10:00:00.123Z" };
    const wrong: [Partial<Record<keyof typeof row, unknown>>, RegExp][] = [[{ d: "10:05:20" }, /none that is "10:05:20"/], [{ at: "10:05:20" }, /none that is "10:05:20"/], [{ at: "2026-02-30" }, /none that is "2026-02-30"/], [{ span: "2026-01-05" }, /none that is "2026-01-05"/], [{ span: "839:00:00" }, /none that is "839:00:00"/], [{ y: 26 }, /year, 0 or 1901 to 2155; got 26/]];
    for (const [value, error] of wrong) await assert.rejects(async () => on(client).run(rows, { rows: [{ ...row, ...value }] }), error);
    await on(client).run(rows, { rows: [row, { ...row, id: 4, span: "2026-01-05T10:05:20" }] });
    assert.deepEqual(((await client.query("select cast(d as char) d, cast(at as char) at, cast(span as char) span, y, cast(unix_timestamp(ts) as char) ts from t where id > 2 order by id")) as any)[0], ["-838:59:59", "10:05:20"].map((span) => ({ d: "2026-02-28", at: "2026-02-28 10:00:00", span, y: 2026, ts: "1772272800.123" })));
  } finally {
    await closeSessions();
    await own.drop();
  }
});

test("MySQL: a window frame's bound, NTILE's argument and the offset of LAG and LEAD take the bare placeholder, and the value is checked", { skip: mysqlLive }, async () => {
  const own = await mysqlDatabase("reylo_window_casts");
  const url = new URL(own.url);
  const db = own.db;
  const root = project("mysql2");
  try {
    await db.query("create table t (id int primary key, n int not null)");
    await db.query("insert into t values (1, 10), (2, 20), (3, 30)");
    // MySQL takes only a literal or `?` in each, and refused `CAST(? AS SIGNED)` with a syntax error.
    const w = await built(root, url.href, "window", "select id, sum(n) over (order by id rows between :back::int preceding and current row) as s, ntile(:tiles::int) over (order by id) as b, lag(n, :lag::int) over (order by id) as p, lead(n, :lead::int) over (order by id) as q from t order by id");
    assert.equal(w.text, "select id, sum(n) over (order by id rows between ? preceding and current row) as s, ntile(?) over (order by id) as b, lag(n, ?) over (order by id) as p, lead(n, ?) over (order by id) as q from t order by id");
    assert.deepEqual(plain(await on(db).run(w.query, { back: 1, tiles: 2, lag: 1, lead: 1 })).map((r) => Object.values(r).map(String)), [["1", "10", "1", "null", "20"], ["2", "30", "1", "10", "30"], ["3", "50", "2", "20", "null"]]);
    await assert.rejects(async () => on(db).run(w.query, { back: "1", tiles: 2, lag: 1, lead: 1 }), /Parameter "back" is int, an integer; got "1"/);
    // A frame over a RANGE takes a number of any kind.
    const range = await built(root, url.href, "range", "select id, count(*) over (order by n range between :k::numeric preceding and current row) as c from t order by id");
    assert.equal(range.text, "select id, count(*) over (order by n range between ? preceding and current row) as c from t order by id");
    assert.deepEqual(plain(await on(db).run(range.query, { k: 10 })).map((r) => Object.values(r).map(String)), [["1", "1"], ["2", "2"], ["3", "2"]]);
    // Held to the type written there too, where nothing casts it.
    const near = await built(root, url.href, "near", "select id, count(*) over (order by n range between :k::decimal(4,2) preceding and current row) as c from t order by id");
    assert.deepEqual(plain(await on(db).run(near.query, { k: 10 })).map((r) => Object.values(r).map(String)), [["1", "1"], ["2", "2"], ["3", "2"]]);
    await assert.rejects(async () => on(db).run(near.query, { k: 1.005 }), /Parameter "k" is decimal\(4,2\), which keeps 2 digits after the point/);
    await assert.rejects(built(root, url.href, "tiles", "select ntile(:k::text) over (order by id) from t"), /NTILE's argument and the offset of LAG and LEAD take an integer/);
  } finally {
    await closeSessions();
    await own.drop();
  }
});
