import { test } from "node:test";
import assert from "node:assert/strict";
import { DatabaseSync, type SQLInputValue } from "node:sqlite";
import { mkdtempSync, writeFileSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { count, defineQuery, limit, offset, orderBy, sql, where, type Query, type QueryColumns } from "../src/index.ts";
import * as clausesEntry from "../src/clauses.ts";
import { readMode, sortsBy, type Clause } from "../src/clauses-core.ts";
import { sqlModule } from "../src/loader.ts";
import { MODULE as STATEMENT } from "../src/query-internals.ts";
import type { Statement } from "../src/statement.ts";
import { query, readNumber } from "../src/module.ts";
import { ParameterError } from "../src/values.ts";
import { Decimal } from "decimal.js";
import { closeSessions, MODULE, mysqlDatabase, mysqlLive, pgLive, plain, postgresDatabase } from "./helpers.ts";
import { reylo as reyloD1 } from "../src/adapters/d1.ts";
import { on, onSync } from "./run.ts";

/** A query with its `$` columns, as an import or `defineQuery` gives one. */
type Queried<P, R, C extends "many" | "one" | "maybeOne" | "none", D extends "postgres" | "mysql" | "sqlite" | "sqlserver" | "clickhouse"> = Query<P, R, C, D> & QueryColumns<R>;

type Post = { id: number; title: string; points: number; author: string | null };

const SETUP = [
  "create table posts (id integer primary key, team_id integer not null, title text not null, points integer not null, author text)",
  "insert into posts values (1, 1, 'alpha', 5, 'ada'), (2, 1, 'beta', 9, null), (3, 1, 'gamma', 12, 'bob'), (4, 2, 'delta', 20, 'ada'), (5, 1, '50%_off', 7, 'cy')",
];

// The query a build step writes for `select id, title, points, author from posts where team_id = :team_id`.
function posts<D extends "postgres" | "mysql" | "sqlite">(dialect: D): Queried<{ team_id: number }, Post, "many", D> {
  const statement = "select id, title, points, author from posts where team_id = :team_id";
  const placeholder = dialect === "postgres" ? "$1" : "?";
  const text = statement.replace(":team_id", placeholder);
  const at = text.indexOf(placeholder);
  return defineQuery<{ team_id: number }, Post, "many", D>({
    dialect,
    sql: statement,
    params: ["team_id"],
    text,
    order: ["team_id"],
    marks: [[at, at + placeholder.length]],
    inputs: { team_id: { type: { kind: "integer", bits: 64 } as never, kind: "int", nullable: false } },
    columns: [["id", "int"], ["title", "text"], ["points", "int"], ["author", "text"]],
    cardinality: "many",
    readOnly: true,
    outer: {},
    source: "posts.sql",
  });
}

const ids = (rows: readonly Post[]) => rows.map((r) => r.id).sort((a, b) => a - b);
type Posts = Queried<{ team_id: number }, Post, "many", any>;

async function checks(q: Posts, run: (q: Posts) => Promise<Post[]>, total: (q: Queried<{ team_id: number }, number, "one", any>) => Promise<number>) {
  const { $id: id, $title: title, $points: points, $author: author } = q;
  const sorted = q.extend(orderBy`${points} desc`);
  assert.equal(sorted.readOnly, false);
  assert.equal(sorted.extend(limit(1)).readOnly, false);
  assert.equal(count(sorted).readOnly, true);
  assert.equal(count(sorted.extend(where`${points} > ${1}`)).readOnly, false);
  assert.equal(q.extend(limit(1)).extend(offset(1)).readOnly, true);
  assert.equal(q.readOnly, true);
  // A count counts the rows the filters keep, and a sort leaves it as it is.
  assert.equal(await total(count(q)), 4);
  assert.equal(await total(count(q.extend(where`${points} > ${7}`))), 2);
  assert.equal(await total(count(q.extend(orderBy`${points} desc`, where`${author} is null`, where`${title} like ${"b%"}`))), 1);
  assert.deepEqual(ids(await run(q)), [1, 2, 3, 5]);
  assert.deepEqual((await run(q.extend(where`${points} > ${7}`, orderBy`${points} desc`))).map((r) => r.id), [3, 2]);
  assert.deepEqual(ids(await run(q.extend(where`${author} is null`))), [2]);
  // Each filter is its own condition, so one with an `or` keeps its meaning beside another.
  assert.deepEqual(ids(await run(q.extend(where`${points} < ${6} or ${title} = ${"gamma"}`, where`${author} is not null`))), [1, 3]);
  // A fragment inside a fragment is its SQL, its columns and values with it.
  const named = sql`${author} = ${"ada"}`;
  assert.deepEqual(ids(await run(q.extend(where`${named} and ${points} <= ${5}`))), [1]);
  // The query is a value: each `.with` returns a new one, which the next adds to.
  let filtered = q.extend(orderBy`${id} desc`);
  const search: string | undefined = "a";
  if (search !== undefined) filtered = filtered.extend(where`${title} like ${`%${search}%`}`);
  filtered = filtered.extend(where`${points} > ${5}`);
  assert.deepEqual((await run(filtered)).map((r) => r.id), [3, 2]);
  assert.deepEqual((await run(filtered.extend(limit(1)))).map((r) => r.id), [3]);
  assert.equal(await total(count(filtered)), 2);
  assert.deepEqual(ids(await run(q)), [1, 2, 3, 5]);
  assert.deepEqual((await run(q.extend(where`${author} is not null`, orderBy`${author} asc`, orderBy`${id} desc`))).map((r) => r.id), [1, 3, 5]);
  assert.deepEqual((await run(q.extend(orderBy`${id} asc`, limit(2), offset(1)))).map((r) => r.id), [2, 3]);
  assert.deepEqual((await run(q.extend(orderBy`${id} asc`, offset(1), limit(2)))).map((r) => r.id), [2, 3]);
  assert.deepEqual((await run(q.extend(orderBy`${id} asc`, offset(3)))).map((r) => r.id), [5]);
  assert.deepEqual((await run(q.extend(orderBy`${id} asc`, limit(0)))).map((r) => r.id), []);
}

function refusals(q: Posts) {
  const { $id: id, $points: points } = q;
  const filter = where`${points} > ${1}`;
  assert.throws(() => q.extend(where`${{ [Symbol.for("reylo.column")]: "nope" } as never} = ${1}`), /posts\.sql: A filter names the column "nope", which this query doesn't return: it returns "id", "title", "points", "author"\./);
  assert.throws(() => q.extend(where`${points} = ${undefined}`), /A filter binds undefined at its value 2: give the clause only where its value is defined\./);
  assert.throws(() => q.extend(limit(-1)), /limit\(\) takes a whole number of rows, 0 or more; got -1\./);
  assert.throws(() => q.extend(limit("10" as never)), /limit\(\) takes a whole number of rows, 0 or more; got "10"\./);
  assert.throws(() => q.extend(limit(1), filter), /A filter can't come after limit\(\): a query filters and sorts its rows, then pages them, so give it before\./);
  assert.throws(() => q.extend(offset(1)).extend(orderBy`${id}`), /A sort can't come after offset\(\)/);
  // A count is one number, which takes no clauses and no count of its own.
  assert.throws(() => (count(q) as unknown as Posts).extend(filter), /^TypeError: posts\.sql: A count takes no clauses: give them to the query it counts, as count\(posts\.extend\(where`…`\)\)\.$/);
  assert.throws(() => count(count(q) as unknown as Posts), /^TypeError: posts\.sql: count\(\) takes a query that returns a list of rows, and this one is a count already\.$/);
  assert.throws(() => count(q.extend(limit(1))), (e: unknown) => e instanceof TypeError && !(e instanceof ParameterError) && /count\(\) counts the rows a query's filters keep, and takes a query with no limit\(\) or offset\(\): count the query before it pages them\./.test(e.message));
  assert.throws(() => count(q.extend(offset(1))), /takes a query with no limit\(\) or offset\(\)/);
  assert.throws(() => (count as (query?: unknown) => unknown)(), /^TypeError: count\(\) takes a query and counts the rows it returns: count\(posts\), or count\(posts\.extend\(where`…`\)\)\.$/);
  // A callback's arguments beside the query are no clause, so a list of queries maps to their counts.
  assert.deepEqual([q, q.extend(filter)].map(count).map((c) => c.cardinality), ["one", "one"]);
  // A clause given beside the query would count as no filter at all.
  assert.throws(() => (count as (...args: unknown[]) => unknown)(q, filter), /^TypeError: count\(\) takes the query alone, with its clauses given to \.extend\(\) first: count\(posts\.extend\(where`…`\)\)\.$/);
  const one = limit(1);
  assert.throws(() => q.extend(one, one), /A query takes one limit\(\)\./);
  assert.throws(() => q.extend(offset(1)).extend(offset(2)), /A query takes one offset\(\)\./);
  // A clause given twice is two filters, each held.
  assert.match(q.extend(filter, filter).sql, /where \(reylo_query\.\S+ > \S+\) and \(reylo_query\.\S+ > \S+\)$/);
  // A value inside a string, a quoted name or a comment would be text there, written in as SQL by a
  // driver that writes values into the statement; and a fragment leaves none of them open.
  const inside = /A filter binds a value inside a string, a quoted name or a comment, where it would be text/;
  assert.throws(() => q.extend(where`${points} like '%${"x"}%'`), inside);
  assert.throws(() => q.extend(where`${points} = "${1}"`), inside);
  assert.throws(() => q.extend(where`${points} > 1 -- ${1}`), inside);
  assert.throws(() => q.extend(where`${points} > /* ${1} */ 0`), inside);
  assert.throws(() => q.extend(where`${sql`${points} = '${1}'`} or ${points} > 2`), inside);
  assert.throws(() => q.extend(where`${points} = 'open`), /A filter leaves a string, a quoted name or a comment open: close it within the fragment\./);
  // A quote doubled inside a string, and a comment's marks inside one, are the string's.
  assert.match(q.extend(where`${points} <> '--''/*' and ${points} > ${1}`).sql, /> (\?|\$2)\)$/);
  // A backslash ends a MySQL string or escapes its quote, by the session's mode, which a clause can't know.
  const slashed = () => q.extend(where`${points} = 'a\\' or ${points} > ${1}`);
  if (q.dialect === "mysql") assert.throws(slashed, inside);
  else slashed();
  if (q.dialect === "mysql") {
    // MySQL runs an executable comment's text, so a quote inside one opens a string.
    assert.throws(() => q.extend(where`${points} = 1 /*! ' */ or ${points} = ${1} /*! ' */`), inside);
    // `--` before a value is minus a negative there, and before a no-break space no comment.
    q.extend(where`${points} --${1} > 0`);
    assert.throws(() => q.extend(where`${points} = 1 --\u00a0'\n or ${points} = ${1} -- '`), inside);
  }
  if (q.dialect === "postgres") assert.throws(() => q.extend(where`${points}::text = $$${1}$$`), inside);
  // A value that is a whole sort key is the same for every row; one inside a key sorts.
  assert.throws(() => q.extend(orderBy`${"title"} desc`), /A sort binds a value as a whole sort key, which is the same for every row and sorts nothing/);
  assert.throws(() => q.extend(orderBy`${points}, ${1} nulls last`), /as a whole sort key/);
  q.extend(orderBy`abs(${points} - ${5}), ${id}`);
  // A value of a class, an object, a clause or a query has no SQL type a clause can say; an array is one only on Postgres.
  class Money {
    text = "1.50";
  }
  assert.throws(() => q.extend(where`${points} > ${new Money()}`), /A filter binds an object at its value 2: a clause binds a string, a number, a bigint, a boolean, null or bytes/);
  assert.throws(() => q.extend(where`${points} > ${{ at: 1 }}`), /A filter binds an object at its value 2/);
  assert.throws(() => q.extend(where`${points} > ${NaN}`), /A filter binds NaN at its value 2/);
  assert.throws(() => q.extend(where`${where`${points} > 1`} or ${points} = 2`), /A filter holds a clause at its value 1: nest a condition or a sort as a sql fragment/);
  assert.throws(() => q.extend(where`${points} = ${q}`), /A filter holds a query at its value 2: a clause binds values, so write a subquery as SQL in the fragment\./);
  if (q.dialect === "postgres") {
    q.extend(where`${points} = any(${[1, 2]}::int[])`);
    q.extend(where`${points} = any(${[[1], [2]]})`);
    q.extend(where`${points} = any(${[]}::int[])`);
    // Postgres reads `{{},{}}` as an empty array, so the filter would match other rows.
    for (const empty of [[[], []], [[[1], []]]]) assert.throws(() => q.extend(where`${points} = any(${empty}::int[])`), /binds an array holding a value it can't bind at its value 2/);
    assert.throws(() => q.extend(where`${points} = any(${[1, undefined]}::int[])`), /binds an array holding a value it can't bind at its value 2/);
  } else assert.throws(() => q.extend(where`${points} in (${[1, 2]})`), /A filter binds an array at its value 2/);
  // -0 rows is 0 rows.
  assert.ok(Object.is((q.extend(limit(-0)) as unknown as Record<symbol, Statement>)[STATEMENT]!.params.flatMap((p) => (typeof p !== "number" && p[0] === "with.limit" ? [p[3]] : []))[0], 0));
}

test("clauses filter, sort, page and count a SQLite query's rows, and a filter reaches the table's index", async () => {
  const db = new DatabaseSync(":memory:");
  for (const s of SETUP) db.exec(s);
  db.exec("create index posts_team_points on posts (team_id, points)");
  const q = posts("sqlite");
  await checks(q, (v) => on(db).run(v, { team_id: 1 }), (c) => on(db).run(c, { team_id: 1 }));
  // Each column is the query's `$` and its name, beside the query's own properties.
  const columns = (query: object) => Object.keys(query).filter((k) => k.startsWith("$"));
  assert.deepEqual(columns(q), ["$id", "$title", "$points", "$author"]);
  // A query with clauses has the same columns, so a variable that holds either takes the next clause the same way.
  assert.deepEqual(columns(q.extend(where`${q.$points} > ${7}`)), columns(q));
  // The file's statement runs as written, inside the query the clauses write.
  const v = q.extend(where`${q.$points} > ${7}`, orderBy`${q.$points} asc`, limit(20));
  assert.equal(v.sql, 'select * from (\nselect id, title, points, author from posts where team_id = ?\n) reylo_query where (reylo_query."points" > ?) order by reylo_query."points" asc limit ?');
  const plan = (db.prepare(`explain query plan ${v.sql}`).all(1, 7, 20) as { detail: string }[]).map((r) => r.detail);
  assert.deepEqual(plan, ["SEARCH posts USING INDEX posts_team_points (team_id=? AND points>?)"]);
  // An offset with no limit pages to the end.
  assert.match(q.extend(offset(2)).sql, / limit -1 offset \?$/);
  db.close();
});

test("clauses read a SQLite column the statement writes in another case than its table", async () => {
  const db = new DatabaseSync(":memory:");
  db.exec("create table posts (Id integer primary key, Title text not null)");
  db.exec("insert into posts values (1, 'a'), (2, 'b')");
  // SQLite names the first column Id for the statement, and ID for a query around it.
  const q = defineQuery<{}, { Id: number; Title: string }, "many", "sqlite">({ dialect: "sqlite", sql: "select p.ID, p.title from posts p", params: [], columns: [["Id", "int"], ["Title", "text"]], cardinality: "many", outer: {} });
  const sorted = q.extend(where`${q.$Id} > ${0}`, orderBy`${q.$Title} desc`);
  const rows = [{ Id: 2, Title: "b" }, { Id: 1, Title: "a" }];
  assert.deepEqual(plain(await on(db).run(sorted)), rows);
  assert.deepEqual(await on(db).run(count(sorted)), 2);
  // A client that gives each row as an object by name.
  const d1 = { prepare: (text: string) => ({ bind: (...values: SQLInputValue[]) => ({ all: async () => ({ results: db.prepare(text).all(...values) }) }) }), batch: async () => [], exec: async () => {} };
  assert.deepEqual(await reyloD1(d1 as never).run(sorted), rows);
  // A column a migration renames since the build is missing from the rows, as it is without the clauses, and fails no filter of another.
  const all = defineQuery<{}, { Id: number; Title: string }, "many", "sqlite">({ dialect: "sqlite", sql: "select * from posts", params: [], columns: [["Id", "int"], ["Title", "text"]], cardinality: "many", outer: {} });
  db.exec("alter table posts rename column Title to label");
  for (const run of [on(db).run, reyloD1(d1 as never).run]) assert.deepEqual(plain(await run(all.extend(where`${all.$Id} = ${2}`))), [{ Id: 2, Title: undefined }]);
  db.close();
});

for (const dialect of ["postgres", "mysql", "sqlite"] as const) {
  test(`${dialect}: a clause refuses a value it can't bind, a column its query doesn't return and a page of no number`, () => refusals(posts(dialect)));
}

test("a Postgres query takes clauses over the columns it was defined with, whatever readers it passes, and its count reads a number", () => {
  // A query defined by hand may pass readers that leave its columns' kinds out, to read their text.
  const raw = defineQuery<{}, { at: string }, "many", "postgres">({ dialect: "postgres", sql: "select at from events", params: [], columns: [["at", "timestamptz"]], outer: {}, cardinality: "many" });
  assert.equal(raw.extend(where`${raw.$at} is not null`, limit(1)).sql, raw.extend(where`${raw.$at} is not null`).extend(limit(1)).sql);
  const counted = count(raw.extend(where`${raw.$at} is not null`));
  assert.deepEqual(counted["~standard"].query.decode([["3"]]), 3);
});

test("a query takes clauses where it returns any number of rows and leaves sorting and paging to them", () => {
  const define = (statement: string, extra: object) => {
    const base = posts("sqlite");
    return defineQuery<{ team_id: number }, Post, any, "sqlite">({ dialect: "sqlite", sql: statement, params: ["team_id"], text: statement.replace(":team_id", "?"), order: ["team_id"], columns: [["id", "int"], ["title", "text"], ["points", "int"], ["author", "text"]], source: "posts.sql", ...extra }) as typeof base;
  };
  assert.throws(() => define("select id, title, points, author from posts where id = :team_id", { cardinality: "maybeOne", outer: {} }).extend(limit(1)), /posts\.sql: A query takes clauses where it returns a list of rows, and this statement returns one row at most\./);
  // A count needs of a query what a clause does, and names itself.
  assert.throws(() => count(define("select id, title, points, author from posts where id = :team_id", { cardinality: "maybeOne", outer: {} })), /posts\.sql: count\(\) takes a query where it returns a list of rows, and this statement returns one row at most\./);
  assert.throws(() => count(define("select id, title, points, author from posts where team_id = :team_id order by id", { cardinality: "many", outer: { order: true } })), /posts\.sql: count\(\) takes a query where its statement doesn't sort its rows itself/);
  assert.throws(() => count(define("select id, title, points, author from posts where team_id = :team_id limit 5", { cardinality: "many", outer: { limit: true } })), /posts\.sql: count\(\) takes a query where its statement doesn't page its rows itself, and this one ends with its own limit/);
  assert.throws(() => define("select id, title, points, author from posts where team_id = :team_id order by id", { cardinality: "many", outer: { order: true } }).extend(limit(1)), /ends with its own order by, which a query around it need not keep: leave the order by out of the file\./);
  assert.throws(() => define("select distinct on (author) author, id, title, points from posts where team_id = :team_id order by author, id desc", { cardinality: "many", outer: { order: true, picks: true } }).extend(limit(1)), /put the statement in a from of its own, since its distinct on keeps rows by that order\./);
  assert.throws(() => define("select id, title, points, author from posts where team_id = :team_id limit 5", { cardinality: "many", outer: { limit: true } }).extend(limit(1)), /ends with its own limit: leave the limit out of the file\./);
  assert.throws(() => define("select id, title, points, author from posts where team_id = :team_id for update", { cardinality: "many", outer: { lock: true } }).extend(limit(1)), /locks the rows it reads/);
  assert.throws(() => define("insert into posts select * from posts where team_id = :team_id returning id, title, points, author", { cardinality: "many" }).extend(limit(1)), /where Reylo read its statement as a query, and this one is not/);
  // Two columns of one name can't be read by name from outside.
  assert.throws(() => define("select p.id, q.id from posts p, posts q where p.team_id = :team_id", { cardinality: "many", outer: {}, columns: [["id", "int"], ["id", "int"]] }).extend(limit(1)), /returns two named "id": name one with `as`\./);
  // SQL Server reads a derived table's columns by name too, in any case, and refuses one with none.
  const onSqlServer = (columns: [string, string][]) => defineQuery<{}, { id: number }, "many", "sqlserver">({ dialect: "sqlserver", sql: "select id, n from posts", params: [], columns: columns as never, cardinality: "many", outer: {}, source: "posts.sql" });
  assert.throws(() => onSqlServer([["id", "int"], ["ID", "int"]]).extend(limit(1)), /returns two named "id" and "ID": name one with `as`\./);
  assert.throws(() => count(onSqlServer([["id", "int"], ["", "int"]])), /posts\.sql: count\(\) takes a query over its columns by name, and it returns one with none: name it with `as`\./);
});

test("clauses filter, sort, page and count a Postgres query's rows", { skip: pgLive }, async () => {
  const { sql: db, drop } = await postgresDatabase("clauses", SETUP.join(";\n"));
  try {
    const q = posts("postgres");
    await checks(q, async (v) => plain(await on(db).run(v, { team_id: 1 })) as Post[], (c) => on(db).run(c, { team_id: 1 }));
    const { $id: id, $title: title, $author: author } = q;
    assert.match(q.extend(where`${id} = ${1}`, limit(1), offset(2)).sql, /= \$2\) limit \$3 offset \$4$/);
    // A filter and a sort are the database's own SQL.
    assert.deepEqual((plain(await on(db).run(q.extend(where`${title} ilike ${"A%"}`), { team_id: 1 })) as Post[]).map((r) => r.id), [1]);
    assert.deepEqual((plain(await on(db).run(q.extend(orderBy`${author} desc nulls last`, orderBy`${id}`), { team_id: 1 })) as Post[]).map((r) => r.id), [5, 3, 1, 2]);
    assert.deepEqual((plain(await on(db).run(q.extend(where`${id} = any(${[1, 3]}::int[])`), { team_id: 1 })) as Post[]).map((r) => r.id), [1, 3]);
  } finally {
    await drop();
  }
});

test("a retry of a filtered count must not repeat a write in the filter", { skip: pgLive }, async () => {
  const { sql: db, drop } = await postgresDatabase("clause_retry", SETUP.join(";\n"));
  try {
    await db.unsafe(`create table reads (post_id int);
      create function record_read(i int) returns boolean language plpgsql volatile as $$
      begin insert into reads values (i); return true; end $$`).simple();
    const q = posts("postgres");
    const record = sql`record_read(${q.$id})`;
    const filtered = count(q.extend(where`${record}`));
    const params = { team_id: 2 };
    assert.equal(await on(db).run(filtered, params), 1);
    if (filtered.readOnly) await on(db).run(filtered, params);
    assert.deepEqual(plain(await db.unsafe("select post_id from reads")), [{ post_id: 4 }]);
    const unsafe = defineQuery<{}, { id: number }, "many", "postgres">({ dialect: "postgres", sql: "select id from posts where record_read(id)", columns: [["id", "int"]], params: [], outer: {}, cardinality: "many", readOnly: false });
    assert.equal(unsafe.extend(limit(1)).readOnly, false);
    assert.equal(count(unsafe.extend(orderBy`id`)).readOnly, false);
  } finally {
    await drop();
  }
});

test("clauses filter, sort, page and count a MySQL query's rows", { skip: mysqlLive }, async () => {
  const { db, drop } = await mysqlDatabase("clauses", SETUP.join(";\n"));
  try {
    const q = posts("mysql");
    await checks(q, async (v) => plain(await on(db).run(v, { team_id: 1 })) as Post[], (c) => on(db).run(c, { team_id: 1 }));
    assert.match(q.extend(where`${q.$id} = ${1}`).sql, /reylo_query\.`id` = \?\)$/);
    assert.match(q.extend(offset(2)).sql, / limit 18446744073709551615 offset \?$/);
  } finally {
    await drop();
  }
});

// The statements that take clauses and those refused, as the engine reads each dialect's: a query
// that ends with its own ORDER BY or LIMIT, and a statement that is not a query, are refused.
const STATEMENTS: Record<string, string | undefined> = {
  "select id, title from posts where team_id = :team_id;": undefined,
  "select id, title from posts where team_id = :team_id; -- a note": undefined,
  "select id, ';--' as title from posts where team_id = :team_id": undefined,
  "select id, title from posts where team_id = :team_id": undefined,
  "with t as (select id, title from posts order by id limit 3) select id, title from t": undefined,
  "select id, title from posts where team_id = :team_id order by id": "its own order by",
  "select id, title from posts limit 3": "its own limit",
  "select id, title from posts order by id limit 3 offset 1": "its own limit",
  "select id, title from posts where id < 3 union all select id, title from posts where id > 3 order by id": "its own order by",
};

async function builtRefusals(url: string, extra: Record<string, string | undefined>) {
  const root = mkdtempSync(join(tmpdir(), "reylo-clauses-"));
  writeFileSync(join(root, "package.json"), "{}");
  writeFileSync(join(root, ".env"), `DATABASE_URL=${url}\n`);
  let n = 0;
  for (const [raw, refused] of Object.entries({ ...STATEMENTS, ...extra })) {
    const file = join(root, `q${++n}.sql`);
    writeFileSync(file, raw);
    const { code } = await sqlModule(file, raw);
    const out = join(root, `q${n}.mjs`);
    writeFileSync(out, code.replace(`from "reylo/module"`, `from ${JSON.stringify(MODULE)}`));
    const q = ((await import(pathToFileURL(out).href)) as { default: Queried<{}, { id: number }, "many", any> }).default;
    const filter = where`${q.$id} = ${1}`;
    if (refused === undefined) {
      const v = q.extend(filter, limit(2), offset(1));
      // The statement is the file's up to its last token: a semicolon or comment after it is left out, one in a string kept.
      if (raw.includes("';--'")) assert.ok(v.sql.includes("';--' as title"), v.sql);
      assert.ok(!/;\s*(?:-- a note|# a note)?\n\) reylo_query/.test(v.sql), v.sql);
    } else assert.throws(() => q.extend(filter), (e: Error) => e.message.includes(refused), raw);
  }
  return root;
}

test("SQLite: clauses refuse a statement that sorts or pages its own rows, or is not a query", async () => {
  const dir = mkdtempSync(join(tmpdir(), "reylo-clauses-db-"));
  const db = new DatabaseSync(join(dir, "app.db"));
  db.exec("create table posts (id integer primary key, team_id integer not null, title text not null)");
  db.close();
  try {
    await builtRefusals(`file:${join(dir, "app.db")}`, {
      "select id, title from posts /* a note left open": undefined, "insert into posts (team_id, title) select team_id, title from posts returning id, title": "read its statement as a query, and this one is not" });
  } finally {
    await closeSessions();
  }
});

test("Postgres: clauses refuse a statement that sorts or pages its own rows, or is not a query", { skip: pgLive }, async () => {
  const { url, sql: db, drop } = await postgresDatabase("clause_refusals", "create extension if not exists citext; create table posts (id int primary key, team_id int not null, title text not null); create table tags (id int primary key, name citext not null); insert into tags values (1, 'ALPHA'), (2, 'beta')");
  try {
    // A citext column compares by its own type, without regard to case.
    const root = await builtRefusals(url, {});
    const raw = "select id, name from tags";
    writeFileSync(join(root, "tags.sql"), raw);
    const { code } = await sqlModule(join(root, "tags.sql"), raw);
    writeFileSync(join(root, "tags.mjs"), code.replace(`from "reylo/module"`, `from ${JSON.stringify(MODULE)}`));
    const tags = ((await import(pathToFileURL(join(root, "tags.mjs")).href)) as { default: Queried<{}, { id: number; name: string }, "many", "postgres"> }).default;
    assert.deepEqual(plain(await on(db).run(tags.extend(where`${tags.$name} = ${"alpha"}`))), [{ id: 1, name: "ALPHA" }]);
    await builtRefusals(url, {
      "(select id, title from posts limit 3)": "its own limit",
      "select id, title from posts fetch first 3 rows only": "its own limit",
      "insert into posts select id + 100, team_id, title from posts returning id, title": "read its statement as a query, and this one is not",
      "with t as materialized (select id, title from posts for update) select id, title from t": "locks the rows it reads",
      "select id, title from posts for update skip locked": "locks the rows it reads",
    });
  } finally {
    await closeSessions();
    await drop();
  }
});

test("MySQL: clauses refuse a statement that sorts or pages its own rows, or is not a query", { skip: mysqlLive }, async () => {
  const { url, drop } = await mysqlDatabase("clause_refusals", "create table posts (id int primary key, team_id int not null, title text not null)");
  try {
    await builtRefusals(url, {
      "(select id, title from posts limit 3)": "its own limit",
      "select id, title from posts where exists (select 1 from posts p for share)": "locks the rows it reads",
      "select id, title from posts; # a note": undefined,
    });
  } finally {
    await closeSessions();
    await drop();
  }
});

test("SQLite: clauses on a built module bind a date and binary data, and page with limit and offset", async () => {
  const dir = mkdtempSync(join(tmpdir(), "reylo-clauses-db-"));
  const file = join(dir, "app.db");
  const db = new DatabaseSync(file);
  db.exec("create table posts (id integer primary key, title text not null, published_at text, data blob) strict");
  db.exec("insert into posts values (1, 'a', '2026-01-01', x'01'), (2, 'b', '2026-02-01', x'02'), (3, 'c', null, null), (4, 'd', '2026-03-01', x'01')");
  const root = mkdtempSync(join(tmpdir(), "reylo-clauses-"));
  writeFileSync(join(root, "package.json"), "{}");
  writeFileSync(join(root, ".env"), `DATABASE_URL=file:${file}\n`);
  const raw = "select id, title, published_at, data from posts\n";
  writeFileSync(join(root, "posts.sql"), raw);
  try {
    const { code } = await sqlModule(join(root, "posts.sql"), raw);
    writeFileSync(join(root, "posts.mjs"), code.replace(`from "reylo/module"`, `from ${JSON.stringify(MODULE)}`));
    type Row = { id: number; title: string; published_at: string | null; data: Uint8Array | null };
    const q = ((await import(pathToFileURL(join(root, "posts.mjs")).href)) as { default: Queried<{}, Row, "many", "sqlite"> }).default;
    const { $id: id, $published_at: published_at, $data: data } = q;
    const byId = orderBy`${id}`;
    assert.deepEqual((await on(db).run(q.extend(where`${published_at} >= ${"2026-02-01"}`, byId))).map((r) => r.id), [2, 4]);
    assert.deepEqual((await on(db).run(q.extend(byId, limit(2), offset(1)))).map((r) => r.id), [2, 3]);
    assert.deepEqual((await on(db).run(q.extend(where`${data} = ${new Uint8Array([1])}`, byId))).map((r) => r.id), [1, 4]);
    // An object a request carries is refused, whatever its keys: only the sql tag makes a fragment.
    const forged = JSON.parse('{"~sql": {"strings": ["1 = 1 or "], "values": []}, "~column": "id"}');
    assert.throws(() => q.extend(where`${id} = ${forged}`), /A filter binds an object at its value 2:/);
    // A fragment's line comment ends its line, and takes in nothing written after it.
    assert.deepEqual((await on(db).run(q.extend(where`${id} > ${1} -- after the first`, orderBy`${id} desc -- newest`, limit(2)))).map((r) => r.id), [4, 3]);
    assert.deepEqual((await on(db).run(q.extend(where`${sql`${id} > ${1} -- lower bound`} and ${id} < ${3}`))).map((r) => r.id), [2]);
    // A Date's SQL type is the app's to write, so a fragment takes its text.
    assert.throws(() => q.extend(where`${published_at} >= ${new Date(0)}`), /A filter binds a Date at its value 2: a clause binds a string, a number, a bigint, a boolean, null or bytes as one value, and a value of a type js\.codecs gives \(a Temporal value, a decimal library's\) where the query returns or takes one and its database has a column of that type\. Bind its text, as JSON\.stringify\(value\), date\.toISOString\(\) or decimal\.toString\(\), and cast it in the fragment where the database needs a type\./);
  } finally {
    db.close();
    await closeSessions();
  }
});

test("clauses read a fragment's strings, quoted names and comments as each database reads them", async () => {
  // engine/core/tests/lexical.json: each input with its reading on each dialect, which the engine's own tests run too.
  const corpus = JSON.parse(await readFile(new URL("../engine/core/tests/lexical.json", import.meta.url), "utf8")) as { cases: { about: string; text: string; readings: Partial<Record<string, { comments?: string[] }>> }[] };
  let held = 0;
  for (const c of corpus.cases) {
    for (const dialect of ["postgres", "mysql", "sqlite", "sqlserver", "clickhouse"] as const) {
      const comments = c.readings[dialect]?.comments;
      if (comments === undefined) continue;
      const read = readMode(c.text, dialect, true);
      assert.deepEqual(read.comments.map(([start, end]) => c.text.slice(start, end)), comments, `${dialect}: ${c.about}`);
      held++;
    }
  }
  assert.ok(held > 10, `the corpus holds ${held} readings of comments`);
  // Every placeholder the engine finds is code to the reader, outside any string, name or comment.
  const params = corpus.cases as { about: string; text: string; readings: Partial<Record<string, { params?: string[] }>> }[];
  for (const c of params) {
    for (const dialect of ["postgres", "mysql", "sqlite", "sqlserver", "clickhouse"] as const) {
      const names = c.readings[dialect]?.params;
      if (names === undefined) continue;
      const { code } = readMode(c.text, dialect, true);
      for (const name of new Set(names)) {
        // A placeholder is written `:name`, or in a dialect's own form, as SQLite's `$name` and `@name` and ClickHouse's `{name:Type}`.
        const at = [...c.text.matchAll(new RegExp(`${dialect === "clickhouse" ? "[:{][^\\p{L}\\p{N}_]*" : "[:$@]"}${name}(?![\\p{L}\\p{N}_])`, "gu"))].map((m) => m.index!);
        assert.ok(at.some((i) => code[i]), `${dialect}: ${c.about}: the placeholder ${name} is code`);
      }
    }
  }
});

test("SQL Server's sorts by one thing are told apart from others as Rust's are, however each is written", async () => {
  const { columns, same } = JSON.parse(await readFile(new URL("../engine/core/tests/sqlserver-sorts.json", import.meta.url), "utf8")) as { columns: string[]; same: string[][] };
  const by = same.map((items) => new Set(items.map((item) => sortsBy(item.replace("ROWS", "reylo_query"), columns))));
  assert.deepEqual(by.filter((texts) => texts.size !== 1).map((texts) => [...texts]), []);
  assert.equal(new Set(by.flatMap((texts) => [...texts])).size, same.length);
});

test("clauses' placeholders are marked where they are written, not inside a column's name", () => {
  const statement = 'select id, "cost$9" from posts where team_id = :team_id';
  const text = 'select id, "cost$9" from posts where team_id = $1';
  const q = defineQuery<{ team_id: number }, { id: number; cost$9: number }, "many", "postgres">({ dialect: "postgres", sql: statement, params: ["team_id"], text, order: ["team_id"], marks: [[text.indexOf("$1"), text.indexOf("$1") + 2]], inputs: { team_id: { type: { kind: "integer", bits: 64 } as never, kind: "int", nullable: false } }, columns: [["id", "int"], ["cost$9", "int"]], cardinality: "many", outer: {} });
  const v = q.extend(where`${q.$cost$9} > ${1}`, where`${q.$id} = ${2}`);
  assert.equal(v.sql, 'select * from (\nselect id, "cost$9" from posts where team_id = $1\n) reylo_query where (reylo_query."cost$9" > $2) and (reylo_query."id" = $3)');
  const marks = (v as unknown as Record<symbol, Statement>)[STATEMENT]!.marks!;
  assert.deepEqual(marks.map(([start, end]) => v.sql.slice(start, end)), ["$1", "$2", "$3"]);
  // A query defined by hand that ends with a semicolon takes clauses too.
  const db = new DatabaseSync(":memory:");
  for (const s of SETUP) db.exec(s);
  const ended = defineQuery<{}, Post, "many", "sqlite">({ dialect: "sqlite", sql: "select id, title, points, author from posts ;  ;\n", params: [], columns: [["id", "int"], ["title", "text"], ["points", "int"], ["author", "text"]], cardinality: "many", outer: {} });
  assert.deepEqual(onSync(db).run(ended.extend(where`${ended.$id} = ${3}`)).map((r) => r.title), ["gamma"]);
  db.close();
  // Two columns whose names differ by case alone are one name to MySQL and SQLite.
  const my = defineQuery<{}, { a: number; A: number }, "many", "sqlite">({ dialect: "sqlite", sql: "select 1 as a, 2 as A", params: [], columns: [["a", "int"], ["A", "int"]], cardinality: "many", outer: {} });
  assert.throws(() => my.extend(limit(1)), /returns two named "a" and "A": name one with `as`\./);
});

// What `.with` takes and returns, which only the type check runs.
async function types(q: Queried<{ team_id: number }, Post, "many", "sqlite">, one: Queried<{ id: number }, Post, "maybeOne", "sqlite">, other: Queried<{}, { id: number; missing: string }, "many", "sqlite">, db: DatabaseSync) {
  const { $id: id, $title: title, $points: points } = q;
  const same: Queried<{ team_id: number }, Post, "many", "sqlite"> = q.extend(where`${points} > ${1} and ${title} like ${"a%"}`, orderBy`${id} desc`, limit(10), offset(0));
  const total: number = await on(db).run(count(q.extend(where`${points} > ${1}`)), { team_id: 1 });
  // A fragment that names no column takes any query.
  q.extend(where`1 = ${1}`);
  // A column of another query's that this one's rows lack is refused, inside a nested fragment too.
  // @ts-expect-error The query returns no column `missing`.
  q.extend(where`${other.$missing} = ${"x"}`);
  // @ts-expect-error The query returns no column `missing`.
  q.extend(where`${sql`${other.$missing} = ${"x"}`} and ${points} > ${1}`);
  // A column both queries return by one name and type is the same column.
  q.extend(where`${other.$id} = ${1}`);
  // @ts-expect-error A query that returns one row at most takes no clauses.
  one.extend(limit(1));
  // @ts-expect-error A count is one row, which takes no clauses.
  count(q).extend(limit(1));
  // @ts-expect-error A count is no clause.
  q.extend(count(q));
  // @ts-expect-error A count is one row, which has no count.
  count(count(q));
  // @ts-expect-error A query that returns one row at most has no count.
  count(one);
  // @ts-expect-error A query holds only its own columns.
  void q.$nope;
  // A query that returns no rows, or one number, holds no column.
  // @ts-expect-error A count is a number, with no columns.
  void count(q).$id;
  // A query with clauses is the query's own type, so a variable holding an import takes it back.
  const imported = q as typeof q & { readonly raw: "select id, title, points, author from posts where team_id = :team_id"; readonly source: string };
  let reassigned = imported;
  reassigned = reassigned.extend(where`${points} > ${1}`);
  // A clause takes a fragment chosen at run time, which needs every column any choice names.
  const sorts = { best: sql`${points} desc`, newest: sql`${id} desc` };
  const pick = "best" as keyof typeof sorts;
  reassigned = reassigned.extend(orderBy`${sorts[pick]}`, where`${pick === "best" ? sql`${title} is not null` : sql`${id} > ${0}`}`);
  // @ts-expect-error A choice that names a column the query lacks is refused.
  q.extend(orderBy`${pick === "best" ? sorts.best : sql`${other.$missing}`}`);
  // @ts-expect-error A filter is a tag, which a fragment goes inside.
  q.extend(where(sorts.best));
  // A count keeps the query's parameters, and runs on a synchronous client as the query does.
  const counted: number = onSync(db).run(count(q.extend(where`${points} > ${1}`)), { team_id: 1 });
  // @ts-expect-error A count takes the query's parameters.
  on(db).run(count(q), {});
  // A fragment that names no column, nested in one that names a missing column, keeps it missing.
  // @ts-expect-error The query returns no column `missing`.
  q.extend(where`${other.$missing} = ${sql`${1}`}`);
  const rows: Post[] = await on(db).run(q, { team_id: 1 });
  void [same, total, counted, rows];
}
void types;

// js.codecs' types (src/codecs.ts): a value whose class is one names its type, and a clause binds it as a parameter of that type takes it.
const Temporal: any = (globalThis as any).Temporal;

type Event = { id: number; starts_at: unknown; day: unknown; local: unknown; span: unknown; price: unknown };

/** The query a build step writes for `select id, starts_at, day, local, span, price from events` in a project whose js.codecs give each date and time its Temporal class and a decimal decimal.js's. */
function events<D extends "postgres" | "mysql" | "sqlite">(dialect: D): Queried<{}, Event, "many", D> {
  const statement = "select id, starts_at, day, local, span, price from events";
  const instant = dialect === "postgres";
  return defineQuery<{}, Event, "many", D>({
    dialect,
    sql: statement,
    params: [],
    text: statement,
    order: [],
    columns: [["id", "int"], ["starts_at", instant ? "timestamptz" : "timestamp"], ["day", "date"], ["local", "timestamp"], ["span", instant ? "interval" : "text"], ["price", "decimal"]],
    ...(dialect === "sqlite" ? {} : { codecs: { starts_at: instant ? "instant" : "datetime", day: "date", local: "datetime", span: "duration", price: "decimal:decimal.js" } }),
    libraries: { decimal: Decimal },
    cardinality: "many",
    readOnly: true,
    outer: {},
    source: "events.sql",
  });
}

test("a clause refuses a value of a codec's type where its database has no column of that type, or an array mixes it with others", () => {
  const day = Temporal.PlainDate.from("2026-06-01");
  const rule = /a clause binds a string, a number, a bigint, a boolean, null or bytes(, or an array of them,)? as one value, and a value of a type js\.codecs gives \(a Temporal value, a decimal library's\) where the query returns or takes one and its database has a column of that type\./;
  const lite = events("sqlite");
  assert.throws(() => lite.extend(where`${lite.$day} = ${day}`), (e: Error) => e.message.startsWith("events.sql: A filter binds a Temporal.PlainDate at its value 2: ") && rule.test(e.message));
  const my = events("mysql");
  // MySQL keeps no instant: its TIMESTAMP is the session's wall-clock time, a Temporal.PlainDateTime.
  assert.throws(() => my.extend(where`${my.$starts_at} >= ${Temporal.Instant.from("2026-01-01T00:00:00Z")}`), /A filter binds a Temporal\.Instant at its value 2: /);
  my.extend(where`${my.$starts_at} >= ${Temporal.PlainDateTime.from("2026-01-01T00:00")}`);
  const pg = events("postgres");
  assert.throws(() => pg.extend(where`${pg.$day} = any(${[day, "2026-06-01"]}::date[])`), /A filter binds an array holding values of more than one type at its value 2: /);
  // A module whose statement holds no value of a codec's type passes no codecs' run time, so its clauses bind none.
  const bare = query(1, { dialect: "postgres", sql: "select 1 as n", params: [], row: (v) => ({ n: v[0] }), read: [readNumber], outer: {} }) as unknown as Queried<{}, { n: number }, "many", "postgres">;
  assert.throws(() => bare.extend(where`${bare.$n} > ${day}`), (e: Error) => e.message.startsWith("A filter binds a Temporal.PlainDate at its value 2: ") && rule.test(e.message));
});

test("Postgres: a clause binds a value of a codec's type as a parameter of that type takes it", { skip: pgLive }, async () => {
  const { sql: db, drop } = await postgresDatabase(
    "clause_codecs",
    `create table events (id int primary key, starts_at timestamptz not null, day date not null, local timestamp not null, span interval not null, price numeric not null);
    insert into events values (1, '2026-01-01 00:00:00Z', '2026-01-01', '2026-01-01 09:00', '1 hour', 1.50), (2, '2026-06-01 12:00:00.5Z', '2026-06-01', '2026-06-01 18:00', '2 days', 20), (3, '10000-01-01 00:00:00Z', '10000-01-01', '10000-01-01 00:00', '3 years', 1e30);`,
  );
  try {
    const q = events("postgres");
    const ids = async (...clauses: Clause[]) => ((await on(db).run([...clauses, orderBy`${q.$id}`].reduce((v: any, c) => v.extend(c), q))) as Event[]).map((r) => r.id);
    const rows = await on(db).run(q.extend(orderBy`${q.$id}`));
    assert.ok(rows.every((r) => Temporal.Instant.prototype.isPrototypeOf(r.starts_at) && Temporal.PlainDate.prototype.isPrototypeOf(r.day) && r.price instanceof Decimal));
    // What .run() returns filters as it is.
    assert.deepEqual(await ids(where`${q.$starts_at} = ${rows[1]!.starts_at}`, where`${q.$day} = ${rows[1]!.day}`, where`${q.$local} = ${rows[1]!.local}`, where`${q.$span} = ${rows[1]!.span}`, where`${q.$price} = ${rows[1]!.price}`), [2]);
    assert.deepEqual(await ids(where`${q.$starts_at} >= ${Temporal.Instant.from("2026-03-01T00:00:00Z")}`), [2, 3]);
    // The value is read as the type its class is: an instant beside a date compares as an instant, never cut to its day.
    const noon = Temporal.Instant.from("2026-06-01T12:00:00Z");
    assert.match(q.extend(where`${q.$day} < ${noon}`).sql, /reylo_query\."day" < \$1::timestamptz\)$/);
    assert.deepEqual(await ids(where`${q.$day} < ${noon}`), [1, 2]);
    // A type Postgres doesn't compare with a date is the database's to refuse, as with a statement's own parameter.
    await assert.rejects(async () => on(db).run(q.extend(where`${q.$day} = ${Temporal.Duration.from("PT1H")}`)), /operator does not exist: date = interval/);
    // An array takes no null element, as a statement's own array parameter of its type.
    await assert.rejects(async () => on(db).run(q.extend(where`${q.$day} = any(${[Temporal.PlainDate.from("2026-01-01"), null]})`)), /is an array whose elements may not be null/);
    // A year past 9999 is written as Postgres reads it, which the value's own text is not.
    assert.deepEqual(await ids(where`${q.$starts_at} = ${Temporal.Instant.from("+010000-01-01T00:00:00Z")}`), [3]);
    assert.deepEqual(await ids(where`${q.$day} = any(${[Temporal.PlainDate.from("2026-01-01"), Temporal.PlainDate.from("+010000-01-01")]}::date[])`), [1, 3]);
    assert.deepEqual(await ids(where`${q.$local} < ${Temporal.PlainDateTime.from("2026-06-01T12:00")}`), [1]);
    assert.deepEqual(await ids(where`${q.$span} > ${Temporal.Duration.from("PT2H")}`), [2, 3]);
    // Every digit of a decimal, where its own toString() writes an exponent.
    assert.deepEqual(await ids(where`${q.$price} = ${new Decimal("1e30")}`), [3]);
    assert.deepEqual(await ids(where`${q.$price} < ${new Decimal("10")}`), [1]);
    // A value inside a sort binds the same way.
    assert.deepEqual((await on(db).run(q.extend(orderBy`abs(extract(epoch from ${q.$starts_at} - ${Temporal.Instant.from("2026-06-01T00:00:00Z")}))`, limit(1)))).map((r) => r.id), [2]);
    // A clock's nanoseconds are cut to the microsecond Postgres keeps, as in a statement's parameter of its type.
    assert.deepEqual(await ids(where`${q.$starts_at} < ${Temporal.Now.instant()}`), await ids(where`${q.$starts_at} < now()`));
  } finally {
    await closeSessions();
    await drop();
  }
});

test("MySQL: a clause binds a value of a codec's type as a parameter of that type takes it", { skip: mysqlLive }, async () => {
  const { db, drop } = await mysqlDatabase(
    "clause_codecs",
    `create table events (id int primary key, starts_at timestamp(6) not null, day date not null, local datetime(6) not null, span time(6) not null, price decimal(40, 2) not null);
    insert into events values (1, '2026-01-01 00:00:00', '2026-01-01', '2026-01-01 09:00', '01:00:00', 1.50), (2, '2026-06-01 12:00:00.5', '2026-06-01', '2026-06-01 18:00', '48:00:00', 20), (3, '2030-01-01 00:00:00', '9999-12-31', '9999-12-31 00:00', '-01:30:00', 1e30);`,
  );
  try {
    const q = events("mysql");
    const ids = async (...clauses: Clause[]) => (plain(await on(db).run([...clauses, orderBy`${q.$id}`].reduce((v: any, c) => v.extend(c), q))) as Event[]).map((r) => r.id);
    const rows = (await on(db).run(q.extend(orderBy`${q.$id}`))) as Event[];
    assert.ok(rows.every((r) => Temporal.PlainDateTime.prototype.isPrototypeOf(r.local) && Temporal.Duration.prototype.isPrototypeOf(r.span) && r.price instanceof Decimal));
    assert.deepEqual(await ids(where`${q.$starts_at} = ${rows[1]!.starts_at}`, where`${q.$day} = ${rows[1]!.day}`, where`${q.$local} = ${rows[1]!.local}`, where`${q.$span} = ${rows[1]!.span}`, where`${q.$price} = ${rows[1]!.price}`), [2]);
    assert.deepEqual(await ids(where`${q.$day} >= ${Temporal.PlainDate.from("2026-03-01")}`), [2, 3]);
    assert.deepEqual(await ids(where`${q.$local} < ${Temporal.PlainDateTime.from("2026-06-01T12:00")}`), [1]);
    // A date and time beside a DATE compares as a DATETIME, never cut to its day.
    const noon = Temporal.PlainDateTime.from("2026-06-01T12:00");
    assert.match(q.extend(where`${q.$day} < ${noon}`).sql, /reylo_query\.`day` < cast\(\? as datetime\(6\)\)\)$/);
    assert.deepEqual(await ids(where`${q.$day} < ${noon}`), [1, 2]);
    // MySQL's TIME holds a duration, written in hours.
    assert.deepEqual(await ids(where`${q.$span} > ${Temporal.Duration.from("P1DT1H")}`), [2]);
    assert.deepEqual(await ids(where`${q.$span} < ${Temporal.Duration.from({ minutes: -60 })}`), [3]);
    assert.deepEqual(await ids(where`${q.$price} = ${new Decimal("1e30")}`), [3]);
  } finally {
    await drop();
  }
});

test("reylo/clauses exports the exact clause helpers and count without leaking internal symbols", () => {
  assert.deepEqual(Object.keys(clausesEntry).sort(), ["count", "limit", "offset", "orderBy", "sql", "where"]);
  assert.equal(clausesEntry.where, where);
  assert.equal(clausesEntry.orderBy, orderBy);
  assert.equal(clausesEntry.limit, limit);
  assert.equal(clausesEntry.offset, offset);
  assert.equal(clausesEntry.sql, sql);
  assert.equal(clausesEntry.count, count);
  const db = new DatabaseSync(":memory:");
  try {
    for (const s of SETUP) db.exec(s);
    const q = posts("sqlite");
    const filtered = q.extend(clausesEntry.where`${q.$points} >= ${9}`, clausesEntry.orderBy`${q.$id} asc`, clausesEntry.limit(2));
    assert.deepEqual(onSync(db).run(filtered, { team_id: 1 }).map((r) => r.id), [2, 3]);
    assert.equal(on(db).run(clausesEntry.count(q.extend(clausesEntry.where`${q.$points} >= ${9}`)), { team_id: 1 }), 2);
  } finally {
    db.close();
  }
});
