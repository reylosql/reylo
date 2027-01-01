import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, realpathSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Session } from "../src/analyze.ts";
import { count, defineQuery, limit, offset, orderBy, sql, where } from "../src/index.ts";
import { ownType } from "../src/clickhouse-types.ts";
import { sqlModule } from "../src/loader.ts";
import { Decimal } from "decimal.js";
import { MODULE as STATEMENT } from "../src/query-internals.ts";
import { sqlserverCast } from "../src/sqlserver-casts.ts";
import type { Statement } from "../src/statement.ts";
import { clickhouseDatabase, clickhouseLive, DRIVERS, MODULE, ROOT, sqlserverDatabase, sqlserverLive } from "./helpers.ts";
import { imported, on } from "./run.ts";

// Clauses on SQL Server and ClickHouse, which are told each value's type: a filter writes it after the
// value, and binds it as a parameter cast to that type in a `.sql` file is bound.

/** A project on `url`, whose `built` is the module a build step writes for a statement in it. */
function project(url: string, codecs = "") {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "reylo-clauses-")));
  writeFileSync(join(root, "package.json"), `{ "type": "module" }`);
  writeFileSync(join(root, ".env"), `DATABASE_URL=${url}\n`);
  if (codecs) writeFileSync(join(root, ".reylo.yaml"), `js:\n  codecs:\n${codecs}`);
  mkdirSync(join(root, "node_modules"), { recursive: true });
  symlinkSync(ROOT, join(root, "node_modules", "reylo"));
  symlinkSync(join(ROOT, "node_modules", "decimal.js"), join(root, "node_modules", "decimal.js"));
  if (url.startsWith("sqlserver")) symlinkSync(join(DRIVERS, "mssql"), join(root, "node_modules", "mssql"));
  let n = 0;
  return async (sql: string) => {
    const name = `q${n++}`, file = join(root, `${name}.sql`), out = join(root, `${name}.mjs`);
    writeFileSync(file, sql);
    try {
      writeFileSync(out, (await sqlModule(file, sql)).code.replace(`from "reylo/module"`, `from ${JSON.stringify(MODULE)}`));
    } finally {
      for (const session of Session.opened()) await session.close();
    }
    return (await imported(out)) as any;
  };
}

/** How many rows a call counts, or why it was refused, without the names of the file and the parameter, or whether a `varchar`'s length counts characters, as a clause's does, which doesn't know the database's code page. */
const outcome = async (run: () => Promise<unknown>): Promise<unknown> => {
  try {
    return Number(await run());
  } catch (e) {
    return `refused: ${(e as Error).message.replace(/^q\d+\.sql: /, "").replace(/\b(?:with[._]filter[._]1|value|p_1)\b/g, "p").replace(/(at most \d+) characters/, "$1 bytes")}`;
  }
};

const byHand = <D extends "sqlserver" | "clickhouse">(dialect: D) =>
  defineQuery<{}, { id: number; title: string; "we]ird\"\\": number }, "many", D>({ dialect, sql: "select id, title, n from posts", params: [], columns: [["id", "int"], ["title", "text"], ['we]ird"\\', "int"]] as never, cardinality: "many", outer: {}, source: "posts.sql" });

test("SQL Server and ClickHouse: a clause writes each value's type after it, and is refused without one", () => {
  const ms = byHand("sqlserver"), ch = byHand("clickhouse");
  assert.equal(
    ms.extend(where`${ms.$title} like ${"a%"}::nvarchar(200) and ${ms.$id} in (${1}::int,${2} :: decimal( 10 , 2 ))`, orderBy`${ms.$id} desc`, orderBy`${ms['$we]ird"\\']}`, limit(5), offset(10)).sql,
    'select * from (\nselect id, title, n from posts\n) reylo_query where (reylo_query.[title] like @p_1 and reylo_query.[id] in (@p_2,@p_3)) order by reylo_query.[id] desc, reylo_query.[we]]ird"\\] offset @p_4 rows fetch next @p_5 rows only',
  );
  assert.equal(
    ch.extend(where`${ch.$title} ilike ${"a%"}::String and has(${[1]}::Array(Nullable(UInt64)), ${ch.$id}) and now() < ${"2026-01-01"}::DateTime64(3, 'Asia/Tokyo')`, orderBy`${ch['$we]ird"\\']}`, limit(5), offset(10)).sql,
    'select * from (\nselect id, title, n from posts\n) reylo_query where (reylo_query."title" ilike {with_filter_2:String} and has({with_filter_3:Array(Nullable(UInt64))}, reylo_query."id") and now() < {with_filter_5:DateTime64(3, \'Asia/Tokyo\')}) order by reylo_query."we]ird\\"\\\\" limit {with_limit:UInt64} offset {with_offset:UInt64}',
  );
  // SQL Server pages with a sort alone, takes a limit alone as a top, and fetches no 0 rows.
  assert.match(ms.extend(limit(5)).sql, /^select top \(@p_1\) \* from \(\n/);
  assert.match(ms.extend(offset(5)).sql, / order by \(select null\) offset @p_1 rows$/);
  assert.match(ms.extend(where`${ms.$id} > ${1}::int`, orderBy`${ms.$id}`, offset(5), limit(0)).sql, /^select top \(@p_1\) \* from \([^]* where \(reylo_query\.\[id\] > @p_2\) order by reylo_query\.\[id\]$/);
  assert.equal(count(ms.extend(where`${ms.$id} > ${1}::int`)).sql, "select cast(count_big(*) as float) as count from (\nselect id, title, n from posts\n) reylo_query where (reylo_query.[id] > @p_1)");
  assert.throws(() => ms.extend(where`${ms.$id} > ${1}`), /^TypeError: posts\.sql: A filter binds its value 2 with no type, which SQL Server is told of every value: write the type after it, as `\$\{value\}::nvarchar\(200\)`\.$/);
  assert.throws(() => ch.extend(where`${ch.$id} > ${1} and ${2}::int = 2`), /posts\.sql: A filter binds its value 2 with no type, which ClickHouse is told of every value: write the type after it, as `\$\{value\}::String`\.$/);
  // One in quotes is told of the quotes, not of a type to write inside them.
  assert.throws(() => ms.extend(where`${ms.$title} like '%${"x"}%'`), /write the value outside the quotes, as `like \$\{"%" \+ text \+ "%"\}::nvarchar\(200\)`\.$/);
  assert.throws(() => ch.extend(where`${ch.$title} like '%${"x"}%'`), /write the value outside the quotes, as `like \$\{"%" \+ text \+ "%"\}::String`\.$/);
  // A Standard Query's driver is told neither the type nor the check of a clause's value.
  assert.throws(() => (ms.extend(where`${ms.$id} > ${"abc"}::int`) as any)["~standard"].query.encode({}), /depends on its input, so an adapter runs it/);
  // Outside a string or a name alone, as on any database.
  assert.throws(() => ms.extend(where`${ms.$title} = '${"x"}::int'`), /binds a value inside a string/);
  assert.throws(() => ms.extend(where`[a]]${"x"}::int] = 1`), /binds a value inside a string, a quoted name/);
  assert.throws(() => ch.extend(where`${ch.$title} = 'it\\'${"x"}::String'`), /binds a value inside a string/);
  assert.throws(() => ch.extend(where`1 # ${"x"}::String`), /binds a value inside a string, a quoted name or a comment/);
  assert.throws(() => ch.extend(where`${ch.$id} = ${undefined}::Int32`), /binds undefined at its value 2/);
  // What SQL Server sorts by already is left out, whichever way a column is written, and never two that differ.
  const sorted = (...by: any[]) => ms.extend(...(by as [any])).sql.split(" order by ")[1];
  assert.equal(sorted(orderBy`${ms.$id} desc`, orderBy`ID, "title", [TITLE] desc`, orderBy`lower(title), lower(title) desc`), 'reylo_query.[id] desc, "title", lower(title)');
  assert.equal(sorted(orderBy`iif(title = 'a, b', 1, 2)`, orderBy`iif(title = 'a, c', 1, 2)`), "iif(title = 'a, b', 1, 2), iif(title = 'a, c', 1, 2)");
  assert.equal(sorted(orderBy`abs(id - ${1}::int)`, orderBy`abs(id - ${2}::int)`), "abs(id - @p_1), abs(id - @p_2)");
  assert.equal(sorted(orderBy`${ms.$id} desc -- newest\n`, orderBy`/* a tie */ (${ms.$id}), 1 desc, reylo_query.[ID]`), "reylo_query.[id] desc -- newest\n");
  assert.equal(sorted(orderBy`case when title is null then 1 else 0 end`, orderBy`CASE WHEN [title] IS NULL\n THEN 1 ELSE 0 END, lower( title )`, orderBy`Lower(reylo_query.${sql`title`})`), "case when title is null then 1 else 0 end, lower( title )");
  assert.equal(sorted(orderBy`iif(title = 'a', 1, 2), (select max(n) from t)`, orderBy`iif(title = 'A', 1, 2), (select max(N) from t)`), "iif(title = 'a', 1, 2), (select max(n) from t), iif(title = 'A', 1, 2), (select max(N) from t)");
  // A `with` stays in front, and each placeholder's place with it.
  const text = "with p as (select id from posts where id > @p_1) select id from p where id < @p_2";
  const led = defineQuery<{ a: number; b: number }, { id: number }, "many", "sqlserver">({ dialect: "sqlserver", sql: "", text, order: ["a", "b"], params: ["a", "b"], marks: [[text.indexOf("@p_1"), text.indexOf("@p_1") + 4], [text.indexOf("@p_2"), text.indexOf("@p_2") + 4]], inputs: {}, columns: [["id", "int"]], cardinality: "many", outer: { with: text.indexOf("select id from p ") } });
  const paged = led.extend(where`id <> ${3}::int`, limit(2));
  assert.equal(paged.sql, "with p as (select id from posts where id > @p_1) select top (@p_3) * from (\nselect id from p where id < @p_2\n) reylo_query where (id <> @p_4)");
  assert.deepEqual((paged as unknown as Record<symbol, Statement>)[STATEMENT]!.marks!.map(([from, to]) => paged.sql.slice(from, to)), ["@p_1", "@p_2", "@p_3", "@p_4"]);
});

const TSQL = `create table posts (id int not null primary key, team_id int not null, title nvarchar(40) not null, code varchar(8) null, price decimal(10, 2) null, score real null, live bit null, made datetime2(3) null, seen datetimeoffset(7) null, day date null, at time(0) null, ref uniqueidentifier null, raw varbinary(8) null, big bigint null, cash money null, old datetime null);
insert into posts values
  (1, 1, N'alpha 日本', 'é1', 9.99, 0.1, 1, '2026-01-02T03:04:05.123', '2026-01-02T03:04:05.1234567+09:00', '2026-01-02', '03:04:05', '6F9619FF-8B86-D011-B42D-00C04FC964FF', 0x00ff, 9223372036854775807, 1.2345, '2026-01-02T03:04:05.997'),
  (2, 1, N'beta', 'b2', 10, 0.5, 0, null, null, null, null, null, null, 5, null, null),
  (3, 1, N'50%_off', null, null, null, null, null, null, null, null, null, null, null, null, null),
  (4, 2, N'delta', 'd4', 1, 1, 1, null, null, null, null, null, null, null, null, null);`;

test("SQL Server: clauses filter, sort, page and count a query's rows", { skip: sqlserverLive, timeout: 120_000 }, async () => {
  const db = await sqlserverDatabase("reylo_clauses", TSQL, { decimalAsString: true });
  try {
    const built = project(db.url), run = (q: any, params: object = {}) => on(db.pool).run(q, params) as Promise<any>;
    for (const statement of ["select id, title, score from posts where team_id = :team", ";with mine as (select * from posts where team_id = :team) -- a note\nselect id, title, score from mine;", "; select id, title, score from posts where team_id = :team", "select id, title, score from posts where team_id = :team union all select id, title, score from posts where 1 = 0"]) {
      const q = await built(statement), ids = async (v: any) => (await run(v, { team: 1 })).map((r: { id: number }) => r.id);
      const some = q.extend(where`${q.$title} like ${"%a%"}::nvarchar(200)`);
      assert.deepEqual((await ids(some)).sort(), [1, 2]);
      assert.equal(await run(count(some), { team: 1 }), 2);
      assert.equal(await run(count(q), { team: 1 }), 3);
      assert.deepEqual(await ids(q.extend(orderBy`${q.$id} desc`)), [3, 2, 1]);
      assert.deepEqual(await ids(q.extend(orderBy`${q.$id} desc`, limit(2))), [3, 2]);
      assert.deepEqual(await ids(q.extend(orderBy`${q.$id} desc`, limit(1), offset(1))), [2]);
      assert.deepEqual(await ids(q.extend(orderBy`${q.$id} desc`, offset(1))), [2, 1]);
      assert.deepEqual([(await ids(q.extend(offset(2)))).length, (await ids(q.extend(limit(2)))).length, (await ids(q.extend(limit(0), offset(1)))).length], [1, 2, 0]);
      assert.deepEqual(await ids(q.extend(orderBy`${q.$score} desc`, orderBy`score, ${q.$id} desc`, orderBy`id`)), [2, 1, 3]);
      assert.deepEqual(await ids(q.extend(where`${sql`${q.$score} > ${0.4}::float`} and ${q.$id} = ${2}::int`)), [2]);
      assert.deepEqual(await ids(q.extend(where`${q.$score} is not distinct from ${null}::real`)), [3]);
    }
    // One that a query around it would undo, or has no column for, is refused.
    await assert.rejects(async () => run((await built("select id from posts order by id")).extend(limit(1))), /ends with its own order by/);
    await assert.rejects(async () => run((await built("select top 5 id from posts")).extend(limit(1))), /ends with its own limit/);
    await assert.rejects(async () => run((await built("select id, title from posts option (recompile)")).extend(limit(1))), /where Reylo read its statement as a query, and this one is not/);
    await assert.rejects(async () => run((await built("with old as (select top 1 id from posts order by id) delete from old output deleted.id")).extend(limit(1))), /where Reylo read its statement as a query, and this one is not/);
    await assert.rejects(async () => run((await built("select id, lower(title) from posts")).extend(limit(1))), /it returns one with none: name it with `as`/);
  } finally {
    await db.drop();
  }
});

test("SQL Server: a clause's value is bound as a parameter cast to its type in a file is, or refused as it is", { skip: sqlserverLive, timeout: 240_000 }, async () => {
  const db = await sqlserverDatabase("reylo_clauses_types", TSQL, { decimalAsString: true });
  try {
    const built = project(db.url), posts = await built("select * from posts");
    // Each type a cast names, with values it holds, and values it would cut, round or refuse.
    const bytes = Uint8Array.of(0, 255);
    const cases: [column: string, types: string[], values: unknown[]][] = [
      ["id", ["int", "INTEGER", "int4", "smallint", "int2", "tinyint", "bigint", "int8"], [1, 2n, "1", 300, -1, 70000, 1.5, 2 ** 31, true, "x"]],
      ["big", ["bigint"], [9223372036854775807n, "9223372036854775807", 5, 2n ** 63n]],
      ["title", ["nvarchar(40)", "nvarchar", "nvarchar(max)", "text", "ntext", "nvarchar(5)", "nchar(7)"], ["alpha 日本", "50%_off", "beta", "x".repeat(41), "", 5, "\ud800"]],
      ["code", ["varchar(8)", "varchar", "varchar(max)", "character varying(8)", "char(2)", "varchar(1)"], ["é1", "b2", "日本", "x".repeat(9), 7]],
      ["price", ["decimal(10, 2)", "numeric(10,2)", "decimal(4,1)", "money", "smallmoney", "float", "dec(38, 10)"], ["9.99", 9.99, 10, "10.00", "9.999", "1e3", "x", 123456789012n, NaN]],
      ["cash", ["money", "decimal(19, 4)"], ["1.2345", 1.2345, "1.23456", "922337203685477.5807"]],
      ["score", ["real", "float4", "float(24)", "float", "double precision", "float8"], [0.1, Math.fround(0.1), 0.5, Infinity, "0.5"]],
      ["live", ["bit", "boolean", "bool"], [true, false, 1, "true"]],
      ["made", ["datetime2(3)", "timestamp", "datetime2", "datetime2(0)", "datetime", "smalldatetime"], ["2026-01-02T03:04:05.123", "2026-01-02 03:04:05.1239", "2026-01-02T03:04:05.123Z", new Date(0), "2026-13-01", 5]],
      ["old", ["datetime"], ["2026-01-02T03:04:05.997", "2026-01-02T03:04:05.998"]],
      ["seen", ["datetimeoffset(7)", "timestamptz", "datetimeoffset", "datetimeoffset(3)"], ["2026-01-02T03:04:05.1234567+09:00", "2026-01-01T18:04:05.1234567Z", "2026-01-02T03:04:05", new Date(0)]],
      ["day", ["date"], ["2026-01-02", "2026-02-30", new Date(0)]],
      ["at", ["time(0)", "time"], ["03:04:05", "03:04:05.9", "25:00"]],
      ["ref", ["uniqueidentifier", "uuid"], ["6f9619ff-8b86-d011-b42d-00c04fc964ff", "nope", 5]],
      ["raw", ["varbinary(8)", "varbinary", "bytea", "blob", "binary(2)", "varbinary(1)", "binary(3)"], [bytes, Uint8Array.of(1, 2, 3, 4, 5, 6, 7, 8, 9), "00ff"]],
    ];
    let same = 0;
    const wrong: unknown[] = [];
    for (const [column, types, values] of cases) {
      for (const type of types) {
        const inFile = await built(`select count(*) as n from posts where ${column} = :value::${type}`);
        for (const value of values) {
          const strings = Object.assign([`${column} = `, `::${type}`], { raw: [] }) as unknown as TemplateStringsArray;
          const [clause, file] = [await outcome(() => on(db.pool).run(count(posts.extend(where(strings, value))), {})), await outcome(async () => (await on(db.pool).run(inFile, { value })).n)];
          if (clause === file) same++;
          else wrong.push([`${column} = ${String(value)}::${type}`, clause, file]);
        }
        // Declared as the file's is, but for a code page, which a clause can't know.
        const { declare } = (inFile as Record<symbol, Statement>)[STATEMENT]!;
        const [mine, own] = [sqlserverCast(type).declared, declare![0] as readonly unknown[]].map((d) => JSON.stringify(Array.from({ length: 3 }, (_, i) => d[i] ?? null)));
        if (mine !== own) wrong.push([type, mine, own]);
      }
    }
    assert.deepEqual(wrong, []);
    assert.ok(same > 250, `${same} values`);
    // What no file's cast takes, a clause doesn't either.
    for (const type of ["decimal", "char", "nchar", "int(4)", "datetime(3)", "nvarchar(0)", "nvarchar(4001)", "varchar(8001)", "decimal(39, 2)", "decimal(2, 3)", "time(8)", "float(54)", "text(5)", "citext", "geometry", "date(1)"]) {
      await assert.rejects(built(`select id from posts where title = :value::${type}`), `a file takes ${type}`);
      assert.throws(() => sqlserverCast(type), /SQL Server/, type);
    }
    // A value whose class is a codec's type goes as that type takes it.
    const coded = await project(db.url, "    decimal: decimal.js\n    date: Temporal.PlainDate\n    datetime: Temporal.PlainDateTime\n")("select id, price, day, made from posts"), T = (globalThis as any).Temporal;
    const counted = (q: any) => outcome(() => on(db.pool).run(count(q) as any, {}));
    assert.deepEqual(await counted(coded.extend(where`price = ${new Decimal("9.99")}::decimal(10, 2)`)), await counted(posts.extend(where`price = ${"9.99"}::decimal(10, 2)`)));
    if (T) assert.equal(await counted(coded.extend(where`day = ${T.PlainDate.from("2026-01-02")}::date and made = ${T.PlainDateTime.from("2026-01-02T03:04:05.123")}::datetime2(3)`)), 1);
    // JSON goes as its text.
    assert.equal(await counted(posts.extend(where`json_value(${JSON.stringify({ a: "beta" })}::nvarchar, '$.a') = title`)), 1);
    assert.throws(() => sqlserverCast("xml"), /write `cast\(\$\{value\}::nvarchar as xml\)`/);
    assert.throws(() => sqlserverCast("json"), /write `\$\{JSON\.stringify\(value\)\}::nvarchar`/);
  } finally {
    await db.drop();
  }
});

const CLICKHOUSE = `create table posts (id UInt32, team_id UInt8, title String, tags Array(String), price Nullable(Decimal(10, 2)), at DateTime64(3, 'Asia/Tokyo'), day Date, live Bool, big UInt64, kind Enum8('a' = 1, 'b,(' = 2), ref UUID, pair Tuple(a UInt8, b String), counts Map(String, UInt8)) engine = MergeTree order by id;
insert into posts values
  (1, 1, 'alpha 日本', ['x', 'it\\'s'], 9.99, '2026-01-02 03:04:05.123', '2026-01-02', true, 18446744073709551615, 'a', '6f9619ff-8b86-d011-b42d-00c04fc964ff', (1, 'x'), {'k': 1}),
  (2, 1, 'beta', [], 10, '2026-01-03 00:00:00', '2026-01-03', false, 5, 'b,(', '00000000-0000-0000-0000-000000000000', (2, 'y'), {}),
  (3, 1, '50%_off', ['y'], null, '1970-01-01 09:00:00', '1970-01-01', false, 0, 'a', '00000000-0000-0000-0000-000000000000', (3, ''), {}),
  (4, 2, 'delta', ['x'], 1, '2026-01-02 03:04:05.123', '2026-01-02', true, 1, 'a', '00000000-0000-0000-0000-000000000000', (1, 'x'), {});`;

test("ClickHouse: clauses filter, sort, page and count a query's rows", { skip: clickhouseLive, timeout: 120_000 }, async () => {
  const db = await clickhouseDatabase("reylo_clauses", CLICKHOUSE);
  try {
    const built = project(db.url), run = (q: any, params: object = {}) => on(db.client).run(q, params) as Promise<any>;
    for (const statement of ["select id, title, price from posts where team_id = {team:UInt8}", "with mine as (select * from posts where team_id = :team::UInt8) -- a note\nselect id, title, price from mine;", "select id, title, price from posts where team_id = {team:UInt8} union all select id, title, price from posts where false", "select id, title, price from posts where team_id = {team:UInt8} settings max_threads = 1"]) {
      const q = await built(statement), ids = async (v: any) => (await run(v, { team: 1 })).map((r: { id: number }) => r.id);
      const some = q.extend(where`${q.$title} ilike ${"%A%"}::String`);
      assert.deepEqual((await ids(some)).sort(), [1, 2]);
      assert.equal(await run(count(some), { team: 1 }), 2);
      assert.equal(await run(count(q), { team: 1 }), 3);
      assert.deepEqual(await ids(q.extend(orderBy`${q.$id} desc`)), [3, 2, 1]);
      assert.deepEqual(await ids(q.extend(orderBy`${q.$id} desc`, limit(1), offset(1))), [2]);
      assert.deepEqual(await ids(q.extend(orderBy`${q.$id} desc`, offset(1))), [2, 1]);
      assert.deepEqual([(await ids(q.extend(limit(2)))).length, (await ids(q.extend(limit(0)))).length], [2, 0]);
      assert.deepEqual(await ids(q.extend(orderBy`${q.$price} desc nulls first, ${q.$id}`, orderBy`id desc`)), [3, 2, 1]);
      assert.deepEqual(await ids(q.extend(where`${sql`${q.$price} > ${"9.98"}::Decimal(10, 2)`} and ${q.$id} = ${1}::UInt32`)), [1]);
    }
    await assert.rejects(async () => run((await built("select id from posts order by id")).extend(limit(1))), /ends with its own order by/);
    await assert.rejects(async () => run((await built("select id from posts limit 5")).extend(limit(1))), /ends with its own limit/);
    await assert.rejects(async () => run((await built("select id from posts settings additional_result_filter = 'id > 2'")).extend(limit(1))), /where Reylo read its statement as a query, and this one is not/);
    // A parameter of the file's under the name a clause's value would have keeps its own.
    const named = await built("select id from posts where id > {with_filter_1:UInt32}");
    assert.deepEqual((await run(named.extend(where`${3}::UInt32 >= id`), { with_filter_1: 1 })).map((r: { id: number }) => r.id).sort(), [2, 3]);
  } finally {
    await db.drop();
  }
});

test("ClickHouse: a clause's value is bound as a parameter of its type in a file is, or refused as it is", { skip: clickhouseLive, timeout: 240_000 }, async () => {
  const db = await clickhouseDatabase("reylo_clauses_types", CLICKHOUSE);
  try {
    const built = project(db.url), posts = await built("select * from posts");
    const cases: [filter: string, types: string[], values: unknown[]][] = [
      ["id = ?", ["UInt32", "UInt8", "Int64", "int", "BIGINT", "Nullable(integer)", "Nullable(UInt32)", "String"], [1, 2n, "1", 300, -1, 1.5]],
      ["big = ?", ["UInt64"], [18446744073709551615n, "18446744073709551615", 5, 2n ** 64n]],
      ["title = ?", ["String", "varchar(20)", "text", "character varying(8)", "LowCardinality(String)", "FixedString(4)", "Nullable(String)"], ["alpha 日本", "beta", "", "\\", 5]],
      ["price = ?", ["Decimal(10, 2)", "decimal(10, 2)", "NUMERIC(10,1)", "Decimal(10,1)", "Decimal32(2)", "Float64", "double precision"], ["9.99", 9.99, 10, "9.999", NaN]],
      ["at = ?", ["DateTime64(3)", "DateTime64(3, 'Asia/Tokyo')", "DateTime", "timestamp", "datetime64(3)"], ["2026-01-01T18:04:05.123Z", "2026-01-02 03:04:05.123", new Date(0)]],
      ["day = ?", ["Date", "Date32", "date"], ["2026-01-02", "2026-02-30"]],
      ["live = ?", ["Bool", "boolean"], [true, false, 1]],
      ["kind = ?", ["Enum8('a' = 1, 'b,(' = 2)", "Enum('a', 'b,(')", "String"], ["a", "b,(", "c"]],
      ["ref = ?", ["UUID"], ["6f9619ff-8b86-d011-b42d-00c04fc964ff", "nope"]],
      ["hasAny(tags, ?)", ["Array(String)", "Array(Nullable(String))"], [["x"], ["it's", "z"], [], [null], "x", ["y", 5]]],
      ["pair = ?", ["Tuple(a UInt8, b String)", "Tuple(UInt8, String)"], [{ a: 1, b: "x" }, [1, "x"], { a: 1 }]],
      ["id in ?", ["Array(UInt32)", "Array(int)", "Array(Array(UInt32))"], [[1, 3], []]],
    ];
    let same = 0;
    const wrong: unknown[] = [];
    for (const [filter, types, values] of cases) {
      const [before, after] = filter.split("?") as [string, string];
      for (const type of types) {
        let inFile: any, why: unknown;
        try {
          inFile = await built(`select count() as n from posts where ${before}{value:${type}}${after}`);
        } catch (e) {
          why = e;
        }
        for (const value of values) {
          const strings = Object.assign([before, `::${type}${after}`], { raw: [] }) as unknown as TemplateStringsArray;
          const clause = await outcome(() => on(db.client).run(count(posts.extend(where(strings, value))), {}));
          const file = inFile ? await outcome(async () => (await on(db.client).run(inFile, { value })).n) : undefined;
          if (inFile ? clause === file : /^refused: /.test(String(clause))) same++;
          else wrong.push([`${filter} of ${String(value)}::${type}`, clause, file ?? why]);
        }
      }
    }
    assert.deepEqual(wrong, []);
    assert.ok(same > 80, `${same} values`);
    const coded = await project(db.url, "    decimal: decimal.js\n    date: Temporal.PlainDate\n")("select id, price, day from posts"), T = (globalThis as any).Temporal;
    const counted = (q: any) => outcome(() => on(db.client).run(count(q) as any, {}));
    assert.equal(await counted(coded.extend(where`price = ${new Decimal("9.99")}::Decimal(10, 2) and has(${[new Decimal("9.99")]}::Array(Decimal(10, 2)), assumeNotNull(price))`)), 1);
    if (T) assert.equal(await counted(coded.extend(where`day in ${[T.PlainDate.from("2026-01-02")]}::Array(Date)`)), 2);
    // Inside a tuple and a map, too.
    assert.equal(await counted(coded.extend(where`id = 1 and ${{ a: new Decimal("9.99"), b: 1 }}::Tuple(a Decimal(10, 2), b UInt8).a = price`)), 1);
    assert.equal(await counted(coded.extend(where`id = 1 and ${[{ key: "k", value: new Decimal("9.99") }]}::Map(String, Decimal(10, 2))['k'] = price`)), 1);
    // Each other name the server reads a type by is the type it says, but for a Geometry, which Reylo writes no value of.
    const names = ((await (await db.client.query({ query: "select name, alias_to from system.data_type_families where alias_to <> ''", format: "JSONEachRow" })).json()) as { name: string; alias_to: string }[]).filter(({ name }) => /^\w+(?: (?:precision|varying|unsigned))?$/i.test(name));
    const argued: Record<string, string> = { Decimal: "(10, 2)", FixedString: "(4)", Enum: "('a')" };
    const misread = names.map(({ name, alias_to }) => [name, alias_to, ownType(`${name}${argued[alias_to] ?? ""}`)?.name]).filter(([, own, read]) => own !== read && own !== "Geometry" && !(own === "Enum" && read === "Enum8"));
    assert.deepEqual(misread, []);
    // A type ClickHouse has none of is refused before anything is sent.
    await assert.rejects(async () => on(db.client).run(posts.extend(where`id = ${1}::Strin`), {}), /Parameter "with_filter_1" has the ClickHouse type Strin, which Reylo does not write; got 1\./);
  } finally {
    await db.drop();
  }
});
