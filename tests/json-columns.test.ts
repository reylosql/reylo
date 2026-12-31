import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, symlinkSync, writeFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import type { EngineType } from "../src/engine.ts";
import { sqlModule } from "../src/loader.ts";
import { jsonNumbers } from "../src/render.ts";
import { columnKind } from "../src/values.ts";
import { array, checked, field, pg, record } from "./descriptors.ts";
import { closeSessions, declarations, driver, DRIVERS, MODULE, mysqlDatabase, mysqlLive, pgLive, postgresDatabase, sqlserverDatabase, sqlserverLive } from "./helpers.ts";
import { defineTest, imported, on, onSync, type AnyQuery } from "./run.ts";

// A value inside a JSON document is the value a column of its type is: a 64-bit integer a BigInt, a
// decimal its digits, binary data its bytes, a range its bounds, and a date or a time, under
// `js.codecs`, its Temporal class. Each test here
// reads the two side by side on a live database, in one row.

const TEMPORAL_CODECS = { instant: "Temporal.Instant", zoned_datetime: "Temporal.ZonedDateTime", datetime: "Temporal.PlainDateTime", date: "Temporal.PlainDate", time: "Temporal.PlainTime", duration: "Temporal.Duration" } as const;

/** A value as its class and its text where it is a Temporal one, any two of which deepEqual finds the same. */
const shown = (v: any): any => {
  if (v === null || typeof v !== "object") return v;
  if (Array.isArray(v)) return v.map(shown);
  const name = Object.prototype.toString.call(v).slice(8, -1);
  if (ArrayBuffer.isView(v)) return `${name} ${Array.from(v as Uint8Array)}`;
  return name.startsWith("Temporal") ? `${name} ${v}` : Object.fromEntries(Object.entries(v).map(([key, x]) => [key, shown(x)]));
};

/** Every other codec a value inside JSON may take, with the libraries they name. */
const OTHER_CODECS = { bytes: "string", decimal: "decimal.js", inet: "ip-address", vector: "TypedArray" } as const;

/** A project of one database's, with `driver`, whose dates and times are Temporal values where `coded`, and `codecs` beside those. */
function project(url: string, driver: string, coded = true, codecs: Readonly<Record<string, string>> = {}): string {
  const root = mkdtempSync(join(tmpdir(), "reylo-json-columns-"));
  writeFileSync(join(root, "package.json"), "{}");
  writeFileSync(join(root, ".env"), `DATABASE_URL=${url}\n`);
  if (coded) writeFileSync(join(root, ".reylo.yaml"), `js:\n  codecs:\n${Object.entries({ ...TEMPORAL_CODECS, ...codecs }).map(([key, type]) => `    ${key}: ${type}\n`).join("")}`);
  mkdirSync(join(root, "node_modules"));
  symlinkSync(join(DRIVERS, driver), join(root, "node_modules", driver));
  for (const library of ["decimal.js", "ip-address"]) symlinkSync(fileURLToPath(new URL(`../node_modules/${library}`, import.meta.url)), join(root, "node_modules", library));
  return root;
}

/** The module a build step writes for `sql`, imported: its default export. */
async function built(root: string, name: string, sql: string): Promise<AnyQuery> {
  const file = join(root, `${name}.sql`), out = join(root, `${name}.mjs`);
  writeFileSync(file, sql);
  writeFileSync(out, (await sqlModule(file, sql)).code.replace(`from "reylo/module"`, `from ${JSON.stringify(MODULE)}`));
  return imported(out);
}

const row = (declaration: string) => declaration.split("\n").findLast((line) => line.startsWith("export type Row = "))!.slice("export type Row = ".length, -1);

test("Postgres: a value inside JSON is the value a column of its type is, in every form Postgres writes one, on postgres.js and pg", { skip: pgLive }, async () => {
  const own = await postgresDatabase("reylo_json_columns", `
    create table moments (id bigint not null, at timestamptz, wall timestamp, day date, clock time, span interval, price numeric, days date[], small int);
    insert into moments values
      (1, '2026-12-29 22:30:00.123456+00', '2026-12-29 14:30:00.5', '2026-12-29', '14:30:00.5', '1 mon 2 days 03:04:05.5', 1234.50, '{2026-12-29,NULL,0044-03-15 BC}', 1),
      -- an offset with seconds, years BC and past 9999, a negative interval, and digits no double holds
      (9007199254740993, '1880-01-01 00:00:00+00', '0044-03-15 12:00:00 BC', '0044-03-15 BC', '00:00', '-1 day -02:00', 123456789012345678901234567890.123456789, '{}', 2),
      (9223372036854775807, '12345-06-07 00:00:00.000001+00', '12345-06-07 00:00:00', '12345-06-07', '23:59:59.999999', '0', 0.10, null, 3),
      (-9007199254740993, null, null, null, null, '-838:59:59', null, null, null);
    create table endless (at timestamptz); insert into endless values ('infinity')`);
  const pg = driver("pg");
  // A zone whose offset of 1880 has seconds, which Postgres writes inside a document.
  const url = `${own.url}${own.url.includes("?") ? "&" : "?"}options=${encodeURIComponent("-c timezone=America/Los_Angeles")}`;
  const client = new pg.Client({ connectionString: url });
  await client.connect();
  const keys = ["id", "at", "wall", "day", "clock", "span", "price", "days", "small"];
  const pairs = keys.map((key) => `'${key}', ${key}`).join(", ");
  // `to_json` of one value, a document that is no object. An array through it is JSON of any type.
  const lone = keys.filter((key) => key !== "days");
  const statements = {
    each: `select ${keys.join(", ")}, json_build_object(${pairs}) as doc, jsonb_build_object(${pairs}) as docb, to_jsonb(m) as whole, json_build_array(json_build_object(${pairs})) as docs, (select m) as nested from moments m order by small\n`,
    lone: `select ${lone.join(", ")}, ${lone.map((key) => `to_json(${key}) as ${key}_json, to_jsonb(${key}) as ${key}_jsonb`).join(", ")} from moments m order by small\n`,
    all: `select jsonb_agg(m order by small) as rows, jsonb_object_agg(small, id) filter (where small is not null) as ids, count(*) as n, jsonb_build_object('n', count(*)) as counted from moments m\n`,
    endless: `select jsonb_build_object('list', jsonb_build_array(at)) as doc from endless\n`,
    text: `select jsonb_build_object('id', id::int, 'at', at::text) as doc from moments where small = 1\n`,
  };
  try {
    const files = Object.fromEntries(Object.entries(statements).map(([name, sql]) => [`${name}.sql`, sql]));
    const plain = project(own.url, "pg", false);
    const texts = `{ id: bigint; at: string | null; wall: string | null; day: string | null; clock: string | null; span: string | null; price: string | null; days: (string | null)[] | null; small: number | null }`;
    const untyped = row((await declarations(plain, files))["each.sql"]!);
    assert.ok(untyped.includes(`doc: ${texts}; docb: ${texts}; whole: ${texts}; docs: [${texts}]`), untyped);
    await closeSessions();
    const root = project(own.url, "pg");
    const declared = await declarations(root, files);
    const type = `{ id: bigint; at: Temporal.Instant | null; wall: Temporal.PlainDateTime | null; day: Temporal.PlainDate | null; clock: Temporal.PlainTime | null; span: Temporal.Duration | null; price: string | null; days: (Temporal.PlainDate | null)[] | null; small: number | null }`;
    assert.ok(row(declared["each.sql"]!).startsWith(`{ ${type.slice(2, -2)}; doc: ${type}; docb: ${type}; whole: ${type}; docs: [${type}]`), row(declared["each.sql"]!));
    const alone = type.slice(2, -2).split("; ").filter((column) => !column.startsWith("days:"));
    assert.equal(row(declared["lone.sql"]!), `{ ${alone.join("; ")}; ${alone.flatMap((column) => [column.replace(":", "_json:"), column.replace(":", "_jsonb:")]).join("; ")} }`);
    assert.equal(row(declared["all.sql"]!), `{ rows: ${type}[] | null; ids: { [key: string]: bigint } | null; n: bigint; counted: { n: bigint } }`);
    assert.equal(row(declared["text.sql"]!), "{ doc: { id: number; at: string | null } }[]".slice(0, -2));
    await closeSessions();
    const q = Object.fromEntries(await Promise.all(Object.entries(statements).map(async ([name, sql]) => [name, await built(root, name, sql)] as const)));
    const uncoded = await built(plain, "each", statements.each);
    await own.sql.unsafe("set timezone = 'America/Los_Angeles'");
    for (const db of [client, own.sql]) {
      const rows = (await on(db).run(q.each!)) as any[];
      assert.equal(rows.length, 4);
      const columns = rows.map(({ doc: _, docb: __, whole: ___, docs: ____, nested: _____, ...columns }) => shown(columns));
      for (const [i, row] of rows.entries()) {
        for (const at of ["doc", "docb", "whole", "nested"]) assert.deepEqual(shown(row[at]), columns[i], at);
        assert.deepEqual(shown(row.docs), [columns[i]]);
      }
      assert.deepEqual([columns[0].id, columns[0].at, columns[1].id, columns[1].at, columns[1].day, columns[2].id, columns[3].span], [1n, "Temporal.Instant 2026-12-29T22:30:00.123456Z", 9007199254740993n, "Temporal.Instant 1880-01-01T00:00:00Z", "Temporal.PlainDate -000043-03-15", 9223372036854775807n, "Temporal.Duration -PT838H59M59S"]);
      for (const values of (await on(db).run(q.lone!)) as any[]) for (const key of lone) for (const at of ["json", "jsonb"]) assert.deepEqual(shown(values[`${key}_${at}`]), shown(values[key]), `${key}_${at}`);
      const all = (await on(db).run(q.all!)) as any;
      assert.deepEqual(shown(all.rows), columns);
      assert.deepEqual([all.ids, all.n, all.counted], [{ 1: 1n, 2: 9007199254740993n, 3: 9223372036854775807n }, 4n, { n: 4n }]);
      // Text no class holds is refused with its place, and a cast keeps what the statement asks for.
      await assert.rejects(async () => on(db).run(q.endless!), /Column "doc" holds, inside its JSON at \/list\/0, "infinity", which no Temporal\.Instant holds/);
      assert.equal((await on(db).run(q.text!) as any)[0].doc.id, 1);
      // With no codec each is its column's own text too.
      for (const { doc, docb: _, whole: __, docs: ___, nested: ____, ...columns } of (await on(db).run(uncoded)) as any[]) assert.deepEqual({ ...doc }, columns);
      const [first] = (await on(db).run(uncoded)) as any[];
      assert.deepEqual({ ...first.doc }, { id: 1n, at: "2026-12-29T22:30:00.123456Z", wall: "2026-12-29T14:30:00.500000", day: "2026-12-29", clock: "14:30:00.5", span: "P1M2DT3H4M5.5S", price: "1234.50", days: ["2026-12-29", null, "-000043-03-15"], small: 1 });
    }
  } finally {
    await client.end();
    await closeSessions();
    await own.drop();
  }
});

test("Postgres: binary data, vectors, ranges, network addresses and money inside JSON are the values their columns are, with every codec and with none, on postgres.js and pg", { skip: pgLive }, async () => {
  const own = await postgresDatabase("reylo_json_kinds");
  const [vector] = await own.sql`select 1 from pg_available_extensions where name = 'vector'`;
  const columns: Readonly<Record<string, readonly [type: string, some: string, other: string]>> = {
    id: ["bigint", "9007199254740993", "2"],
    price: ["numeric", "1.50", "-0.10"],
    raw: ["bytea", "'\\x00015cff27'", "''"],
    cost: ["money", "1234.50::numeric::money", "(-0.05)::numeric::money"],
    ints: ["int4range", "'[1,5)'", "'empty'"],
    bigs: ["int8range", "'[9007199254740993,)'", "'(,)'"],
    nums: ["numrange", "'(1.50,2.5]'", "'[1,1]'"],
    span: ["tsrange", "'[2026-12-29 14:30:00.5,2027-01-01)'", "'[0044-03-15 12:00:00 BC,)'"],
    during: ["tstzrange", "'[2026-12-29 14:30:00.5+05:30,)'", "'(,2026-01-01 00:00:00Z]'"],
    days: ["daterange", "'[2026-12-29,2027-01-05)'", "'(,0044-03-15 BC)'"],
    many: ["int8multirange", "'{[1,3),[9007199254740993,)}'", "'{}'"],
    whens: ["tstzmultirange", "'{[2026-01-01 00:00:00Z,2026-01-02 00:00:00Z),[2026-02-01 00:00:00Z,)}'", "'{(,)}'"],
    host: ["inet", "'10.0.0.1/8'", "'::1'"],
    net: ["cidr", "'10.0.0.0/8'", "'2001:db8::/32'"],
    raws: ["bytea[]", "array['\\x01'::bytea, null, '\\x5c']", "'{}'"],
    weeks: ["daterange[]", "array['[2026-01-01,2026-01-08)'::daterange, null, 'empty']", "'{}'"],
    sets: ["int4multirange[]", "array['{[1,3),[5,7)}'::int4multirange, null, '{}']", "'{}'"],
    ...(vector && {
      embedding: ["vector(3)", "'[1,2.5,-0.1]'", "'[0,1e-7,3]'"],
      half: ["halfvec(3)", "'[1,2.5,-0.1]'", "'[0,1,3]'"],
      vectors: ["vector(2)[]", "array['[1,2]'::vector, null]", "'{}'"],
    } as const),
  };
  const keys = Object.keys(columns), lone = keys.filter((key) => !columns[key]![0].endsWith("[]"));
  await own.sql.unsafe(`${vector ? "create extension vector;" : ""}
    create table kinds (n int not null, ${keys.map((key) => `${key} ${columns[key]![0]}`).join(", ")});
    insert into kinds values (1, ${keys.map((key) => columns[key]![1]).join(", ")}), (2, ${keys.map((key) => columns[key]![2]).join(", ")}), (3${", null".repeat(keys.length)})`);
  const pairs = keys.map((key) => `'${key}', ${key}`).join(", ");
  const files = {
    each: `select ${keys.join(", ")}, json_build_object(${pairs}) as doc, jsonb_build_object(${pairs}) as docb, json_build_array(json_build_object(${pairs})) as docs from kinds order by n\n`,
    lone: `select ${lone.join(", ")}, ${lone.map((key) => `to_json(${key}) as ${key}_json, to_jsonb(${key}) as ${key}_jsonb`).join(", ")} from kinds order by n\n`,
    grouped: `select jsonb_agg(jsonb_build_object(${pairs}) order by n) as rows from kinds\n`,
    endless: `select jsonb_build_object('list', jsonb_build_array(daterange('2026-01-01', 'infinity'))) as doc\n`,
    // Text beside it under one key, which nothing tells from the bytes' own, leaves both as they are.
    mixed: `select jsonb_build_object('v', case when n = 1 then raw::text else '\\x01' end, 'w', case when n = 1 then to_jsonb(raw) else to_jsonb('\\x01'::text) end) as doc from kinds where n = 1\n`,
  };
  const pg = driver("pg"), client = new pg.Client({ connectionString: own.url });
  await client.connect();
  try {
    for (const codecs of [undefined, OTHER_CODECS]) {
      const root = project(own.url, "pg", codecs !== undefined, codecs);
      const declared = await declarations(root, Object.fromEntries(Object.entries(files).map(([name, sql]) => [`${name}.sql`, sql])));
      const each = row(declared["each.sql"]!), of = each.slice(2, each.indexOf("; doc: "));
      assert.equal(each, `{ ${of}; doc: { ${of} }; docb: { ${of} }; docs: [{ ${of} }] }`);
      if (codecs === undefined) assert.match(of, /^id: bigint \| null; price: string \| null; raw: Uint8Array \| null; cost: string \| null; ints: \{ empty: true \} \| \{ lower\?: number; upper\?: number; bounds: "\[\)" \| "\[\]" \| "\(\]" \| "\(\)" \} \| null; /);
      await closeSessions();
      const queries = Object.fromEntries(await Promise.all(Object.entries(files).map(async ([name, sql]) => [name, await built(root, name, sql)] as const)));
      for (const [db, set] of [[own.sql, (sql: string) => own.sql.unsafe(sql)], [client, (sql: string) => client.query(sql)]] as const) {
        for (const output of ["hex", "escape"]) {
          await set(`set bytea_output = '${output}'`);
          const rows = (await on(db).run(queries.each!)) as any[], values = rows.map(({ doc: _, docb: __, docs: ___, ...values }) => shown(values));
          assert.equal(rows.length, 3);
          for (const [i, { doc, docb, docs }] of rows.entries()) for (const read of [doc, docb, docs[0]]) assert.deepEqual(shown(read), values[i]);
          for (const values of (await on(db).run(queries.lone!)) as any[]) for (const key of lone) for (const at of ["json", "jsonb"]) assert.deepEqual(shown(values[`${key}_${at}`]), shown(values[key]), `${key}_${at}`);
          assert.deepEqual(shown(((await on(db).run(queries.grouped!)) as any).rows), values);
          if (output === "hex") assert.deepEqual((await on(db).run(queries.mixed!) as any)[0].doc, { v: "\\x00015cff27", w: "\\x00015cff27" });
          // A bound no class holds is refused with its place in the document.
          if (codecs) await assert.rejects(async () => on(db).run(queries.endless!), /Column "doc" holds, inside its JSON at \/list\/0, "infinity", which no Temporal\.PlainDate holds/);
        }
      }
    }
  } finally {
    await client.end();
    await closeSessions();
    await own.drop();
  }
});

test("MySQL: a value inside JSON is the value a column of its type is, on mysql2 and mariadb", { skip: mysqlLive }, async () => {
  const own = await mysqlDatabase("reylo_json_columns", `
    create table moments (id bigint not null, big bigint unsigned, at timestamp(6) null, wall datetime(6), day date, span time(6), price decimal(40,10), small int);
    -- Before 9.5, MySQL writes a TIME of 32 hours or more into a document as another one.
    insert into moments values
      (1, 18446744073709551615, '2026-12-29 22:30:00.123456', '2026-12-29 14:30:00.5', '2026-12-29', '26:03:04.5', 1234.50, 1),
      (9007199254740993, 9007199254740993, '1970-01-02 00:00:00', '9999-12-31 23:59:59.999999', '0001-01-01', '-31:59:59.999999', 123456789012345678901234567890.1234567890, 2),
      (-9223372036854775808, null, null, null, null, null, null, 3)`);
  const u = new URL(own.url);
  const mariadb = await driver("mariadb").createConnection({ host: u.hostname, port: Number(u.port), user: decodeURIComponent(u.username) || "root", password: decodeURIComponent(u.password), database: u.pathname.slice(1) });
  const keys = ["id", "big", "at", "wall", "day", "span", "price", "small"];
  const each = `select ${keys.join(", ")}, json_object(${keys.map((key) => `'${key}', ${key}`).join(", ")}) as doc from moments order by small\n`;
  const all = `select json_arrayagg(json_object('id', id, 'at', at)) as docs, json_object('n', count(*)) as counted from moments where small = 1\n`;
  try {
    const root = project(own.url, "mysql2");
    const declared = await declarations(root, { "each.sql": each, "all.sql": all });
    const type = "{ id: bigint; big: bigint | null; at: Temporal.PlainDateTime | null; wall: Temporal.PlainDateTime | null; day: Temporal.PlainDate | null; span: Temporal.Duration | null; price: string | null; small: number | null }";
    assert.equal(row(declared["each.sql"]!), `{ ${type.slice(2, -2)}; doc: ${type} }`);
    assert.equal(row(declared["all.sql"]!), "{ docs: { id: bigint; at: Temporal.PlainDateTime | null }[] | null; counted: { n: bigint } }");
    await closeSessions();
    const [read, grouped] = [await built(root, "each", each), await built(root, "all", all)];
    const texts = await built(project(own.url, "mysql2", false), "each", each);
    for (const db of [own.db, mariadb]) {
      const rows = (await on(db).run(read)) as any[];
      assert.equal(rows.length, 3);
      for (const { doc, ...columns } of rows) assert.deepEqual(shown(doc), shown(columns));
      assert.deepEqual(rows.map((r) => [r.doc.id, r.doc.big]), [[1n, 18446744073709551615n], [9007199254740993n, 9007199254740993n], [-9223372036854775808n, null]]);
      assert.deepEqual(shown(await on(db).run(grouped)), { docs: [{ id: 1n, at: "Temporal.PlainDateTime 2026-12-29T22:30:00.123456" }], counted: { n: 1n } });
      const [first] = (await on(db).run(texts)) as any[];
      assert.deepEqual({ ...first.doc }, { id: 1n, big: 18446744073709551615n, at: "2026-12-29T22:30:00.123456", wall: "2026-12-29T14:30:00.500000", day: "2026-12-29", span: "26:03:04.500000", price: "1234.5000000000", small: 1 });
    }
  } finally {
    await mariadb.end();
    await closeSessions();
    await own.drop();
  }
});

test("MySQL: binary data and bits inside JSON are the bytes and the truth value their columns are, on mysql2 and mariadb", { skip: mysqlLive }, async () => {
  const own = await mysqlDatabase("reylo_json_bytes", `
    create table files (id int not null, code binary(4), hash varbinary(20), body longblob, small tinyblob, flag bit(1), mask bit(12));
    -- A body whose base64 MySQL writes on several lines.
    insert into files values (1, 'ab', x'00ff', repeat(x'00ff10', 100), '', b'1', b'101010101010'), (2, x'00000000', '', 'x', x'5c', b'0', b'0'), (3, null, null, null, null, null, null)`);
  const u = new URL(own.url);
  const mariadb = await driver("mariadb").createConnection({ host: u.hostname, port: Number(u.port), user: decodeURIComponent(u.username) || "root", password: decodeURIComponent(u.password), database: u.pathname.slice(1) });
  const keys = ["code", "hash", "body", "small", "flag", "mask"];
  const files = {
    each: `select ${keys.join(", ")}, json_object(${keys.map((key) => `'${key}', ${key}`).join(", ")}) as doc from files order by id\n`,
    all: `select json_arrayagg(hash) as hashes, json_arrayagg(flag) as flags from files where id = 1\n`,
    // An argument of another type is written as it is, and a column gives its text's bytes.
    picked: `select id, coalesce(hash, id) as n, coalesce(code, 'a+b=') as t, ifnull(code, 'abcd') as i, json_object('n', coalesce(hash, id), 't', coalesce(code, 'a+b='), 'i', ifnull(code, 'abcd')) as doc from files order by id\n`,
  };
  try {
    for (const [coded, bytes] of [[false, "Uint8Array"], [true, "string"]] as const) {
      const root = project(own.url, "mysql2", coded, OTHER_CODECS);
      const declared = await declarations(root, { "each.sql": files.each, "all.sql": files.all });
      const type = `{ ${keys.map((key) => `${key}: ${key === "flag" ? "boolean" : bytes} | null`).join("; ")} }`;
      assert.equal(row(declared["each.sql"]!), `{ ${type.slice(2, -2)}; doc: ${type} }`);
      assert.equal(row(declared["all.sql"]!), `{ hashes: (${bytes} | null)[] | null; flags: (boolean | null)[] | null }`);
      await closeSessions();
      const [each, all, picked] = [await built(root, "each", files.each), await built(root, "all", files.all), await built(root, "picked", files.picked)];
      for (const db of [own.db, mariadb]) {
        const rows = (await on(db).run(each)) as any[];
        assert.equal(rows.length, 3);
        for (const { doc, ...columns } of rows) assert.deepEqual(shown(doc), shown(columns));
        assert.equal(rows[0].doc.body.length, coded ? 400 : 300);
        // The class the driver gives bytes in, which JSON.stringify writes by.
        if (!coded) assert.equal(JSON.stringify(rows[0].doc.hash), JSON.stringify(rows[0].hash));
        const mixed = (await on(db).run(picked)) as any[];
        for (const { doc, id: _, ...columns } of mixed) assert.deepEqual(shown(doc), shown(columns));
        assert.deepEqual(shown(mixed[2].doc), coded ? { n: "Mw==", t: "YStiPQ==", i: "YWJjZA==" } : { n: "Uint8Array 51", t: "Uint8Array 97,43,98,61", i: "Uint8Array 97,98,99,100" });
        assert.deepEqual(shown(await on(db).run(all)), { hashes: [coded ? "AP8=" : "Uint8Array 0,255"], flags: [true] });
      }
    }
  } finally {
    await mariadb.end();
    await closeSessions();
    await own.drop();
  }
});

test("SQLite: a column declared a 64-bit integer is a BigInt inside JSON as outside it, and SQLite's own INTEGER and count(*) a number", async () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-json-columns-"));
  writeFileSync(join(root, "package.json"), "{}");
  const db = new DatabaseSync(join(root, "app.db"));
  db.exec(`create table t (id integer primary key, n integer, big bigint, wide unsigned big int, i8 int8);
    insert into t values (1, 5, 9007199254740993, 7, -9223372036854775808), (2, null, null, null, null);
    create table loose (big bigint); insert into loose values (1.5);
    create table past (n integer); insert into past values (9007199254740993)`);
  writeFileSync(join(root, ".env"), `DATABASE_URL=file:./app.db\n`);
  const statements = {
    each: `select id, n, big, wide, i8, json_object('id', id, 'n', n, 'big', big, 'wide', wide, 'i8', i8) as doc from t order by id\n`,
    all: `select json_group_array(json_object('id', id, 'big', big)) as docs, json_object('n', count(*), 'literal', 9007199254740993, 'five', 5) as counted from t\n`,
    mixed: `select case when id = 1 then json_object('k', 'big', 'v', big) else json_object('k', 'id', 'v', id) end as doc from t order by id\n`,
    loose: `select json_object('big', big) as doc from loose\n`,
    past: `select json_object('n', n) as doc from past\n`,
  };
  try {
    const declared = await declarations(root, Object.fromEntries(Object.entries(statements).map(([name, sql]) => [`${name}.sql`, sql])));
    assert.match(row(declared["each.sql"]!), /doc: \{ id: number; n: number \| null; big: bigint \| null; wide: bigint \| null; i8: bigint \| null \} \}$/);
    assert.equal(row(declared["all.sql"]!), "{ docs: { id: number; big: bigint | null }[]; counted: { n: number; literal: 9007199254740993n; five: 5 } }");
    assert.equal(row(declared["mixed.sql"]!), `{ doc: { k: "big"; v: bigint | null } | { k: "id"; v: bigint } }`);
    await closeSessions();
    const q = Object.fromEntries(await Promise.all(Object.entries(statements).map(async ([name, sql]) => [name, await built(root, name, sql)] as const)));
    const rows = onSync(db).run(q.each!) as any[];
    for (const { doc, ...columns } of rows) assert.deepEqual({ ...doc }, columns);
    assert.deepEqual({ ...rows[0].doc }, { id: 1, n: 5, big: 9007199254740993n, wide: 7n, i8: -9223372036854775808n });
    assert.deepEqual({ ...(onSync(db).run(q.all!) as any) }, { docs: [{ id: 1, big: 9007199254740993n }, { id: 2, big: null }], counted: { n: 2, literal: 9007199254740993n, five: 5 } });
    assert.deepEqual((onSync(db).run(q.mixed!) as any[]).map((r) => r.doc), [{ k: "big", v: 9007199254740993n }, { k: "id", v: 2n }]);
    // A REAL such a column stores is refused inside JSON as it is outside it, and an INTEGER past 2^53 - 1 as anywhere.
    assert.throws(() => onSync(db).run(q.loose!), /Column "doc" holds, inside its JSON at \/big, the number 1\.5, and its type there is a 64-bit integer/);
    assert.throws(() => onSync(db).run(q.past!), /Column "doc" holds, inside its JSON at \/n, the integer 9007199254740992, which is past 2\^53 - 1/);
  } finally {
    await closeSessions();
    db.close();
  }
});

test("SQLite: a BOOLEAN column's value inside JSON is the truth value its column is, whichever class SQLite stored it in, and one that is neither is refused", async () => {
  const dir = mkdtempSync(join(tmpdir(), "reylo-json-truths-")), file = join(dir, "app.db"), db = new DatabaseSync(file);
  db.exec("create table tasks (id integer primary key, done boolean); insert into tasks values (1, 1), (2, 0), (3, 'true'), (4, 'false'), (5, 't'), (6, null)");
  assert.deepEqual(db.prepare("select typeof(done) as t from tasks order by id").all().map(({ t }) => t), ["integer", "integer", "text", "text", "text", "null"]);
  writeFileSync(join(dir, "package.json"), "{}");
  writeFileSync(join(dir, ".env"), `DATABASE_URL=file:${file}\n`);
  const sql = "select done, json_object('done', done, 'list', json_array(done)) as doc, (select json_group_array(json_object('done', t.done)) from tasks t where t.id = tasks.id) as docs from tasks order by id\n";
  const declared = row((await declarations(dir, { "each.sql": sql }))["each.sql"]!);
  assert.equal(declared, "{ done: boolean | null; doc: { done: boolean | null; list: [boolean | null] }; docs: { done: boolean | null }[] }");
  const query = await built(dir, "each", sql), found = onSync(db).run(query) as any[];
  assert.deepEqual(found.map(({ done }) => done), [true, false, true, false, true, null]);
  for (const { done, doc, docs } of found) assert.deepEqual([doc, docs], [{ done, list: [done] }, [{ done }]]);
  // Beside another branch's text no one can tell whose a text is, so it stays text.
  const beside = await built(dir, "beside", "select json_object('v', case when id = 3 then done else 'later' end) as doc from tasks where id in (3, 4) order by id\n");
  assert.deepEqual((onSync(db).run(beside) as any[]).map(({ doc }) => doc), [{ v: "true" }, { v: "later" }]);
  db.exec("update tasks set done = 'soon' where id = 1");
  assert.throws(() => onSync(db).run(query), /"done" is a boolean, stored as 0 or 1, and holds "soon"/);
  const alone = await built(dir, "alone", "select json_object('done', done) as doc from tasks where id = 1\n");
  assert.throws(() => onSync(db).run(alone), /"soon"/);
  db.close();
  await closeSessions();
});

test("SQL Server: a value inside JSON is the value a column of its type is", { skip: sqlserverLive, timeout: 120_000 }, async () => {
  const own = await sqlserverDatabase("reylo_json_columns", `
    create table moments (id bigint not null, at datetimeoffset, wall datetime2, old datetime, short smalldatetime, day date, clock time, small int, body varbinary(max), code binary(4));
    insert into moments values
      (1, '2026-12-29T22:30:00.1234567+05:30', '2026-12-29T14:30:00.1234567', '2026-12-29T14:30:00.123', '2026-12-29T14:30:00', '2026-12-29', '14:30:00.1234567', 1, cast(replicate(cast('abc' as varchar(max)), 5000) as varbinary(max)), 0x00ff10),
      (9007199254740993, '0001-01-01T00:00:00+00:00', '9999-12-31T23:59:59.9999999', '1753-01-01', '2079-06-06T23:59:00', '0001-01-01', '00:00:00', 2, 0x, 0x00000000)`);
  const each = `select id, wall, old, short, day, clock, small, body, code, (select m.id, m.at, m.wall, m.old, m.short, m.day, m.clock, m.small, m.body, m.code for json path, without_array_wrapper) as doc from moments m order by small\n`;
  try {
    const declared = await declarations(project(own.url, "mssql"), { "each.sql": each });
    assert.match(row(declared["each.sql"]!), /doc: \{ id: bigint; at\?: Temporal\.ZonedDateTime; wall\?: Temporal\.PlainDateTime; old\?: Temporal\.PlainDateTime; short\?: Temporal\.PlainDateTime; day\?: Temporal\.PlainDate; clock\?: Temporal\.PlainTime; small\?: number; body\?: Uint8Array; code\?: Uint8Array \} \| null \}$/);
    await closeSessions();
    const rows = (await on(own.pool).run(await built(project(own.url, "mssql"), "each", each))) as any[];
    for (const { doc: { at: _, ...doc }, ...columns } of rows) assert.deepEqual(shown(doc), shown(columns));
    // A datetimeoffset column fails on the driver, and its text inside a document does not.
    assert.deepEqual(rows.map(({ doc }) => shown(doc.at)), ["Temporal.ZonedDateTime 2026-12-29T22:30:00.1234567+05:30[+05:30]", "Temporal.ZonedDateTime 0001-01-01T00:00:00+00:00[+00:00]"]);
    assert.equal(rows[1].doc.id, 9007199254740993n);
  } finally {
    await closeSessions();
    await own.drop();
  }
});

// A document as text, and its values as columns of the types its schema's formats name are, under js.codecs.
const FORMATTED = `{"id": 9007199254740993, "at": "2026-12-24T19:00:00.5+01:00", "booked": "2026-12-24T19:00:00", "day": "2026-12-24", "opens": "09:30:00", "closes": "17:00:00Z", "took": "PT1H30M", "ref": "0190f7a0-1111-7222-8333-444455556666"}`;
const DECLARED: Readonly<Record<string, readonly [type: string, format: string]>> = { id: ["integer", "int64"], at: ["string", "date-time"], booked: ["string", "date-time-local"], day: ["string", "date"], opens: ["string", "time-local"], closes: ["string", "time"], took: ["string", "duration"], ref: ["string", "uuid"] };
const SHOWN = { id: 9007199254740993n, at: "Temporal.Instant 2026-12-24T18:00:00.5Z", booked: "Temporal.PlainDateTime 2026-12-24T19:00:00", day: "Temporal.PlainDate 2026-12-24", opens: "Temporal.PlainTime 09:30:00", closes: "17:00:00Z", took: "Temporal.Duration PT1H30M", ref: "0190f7a0-1111-7222-8333-444455556666" };

test("MySQL: a value whose format a CHECK's JSON Schema declares is a column of the type the format names, wherever the document is read and in a parameter, and one no such type holds is refused with its place, on mysql2 and mariadb", { skip: mysqlLive }, async () => {
  const schema = JSON.stringify({ type: "object", properties: Object.fromEntries(Object.entries(DECLARED).map(([key, [type, format]]) => [key, { type, format }])), required: Object.keys(DECLARED), additionalProperties: false });
  const own = await mysqlDatabase("reylo_json_formats", `create table events (id int primary key, payload json not null, check (json_schema_valid('${schema}', payload))); insert into events values (1, '${FORMATTED}'), (2, '${FORMATTED.replace(/"at": "[^"]*"/, '"at": "soon"')}')`);
  const root = project(own.url, "mysql2", false);
  const u = new URL(own.url);
  const mariadb = await driver("mariadb").createConnection({ host: u.hostname, port: Number(u.port), user: decodeURIComponent(u.username) || "root", password: decodeURIComponent(u.password), database: u.pathname.slice(1) });
  const statements = {
    whole: "select payload from events where id = :id\n",
    members: "select payload->'$.id' as id, payload->'$.at' as at, payload->>'$.at' as text from events where id = :id\n",
    built: "select json_object('p', payload) as doc from events where id = :id\n",
    grouped: "select json_arrayagg(payload) as docs from events where id = :id\n",
    insert: "insert into events (id, payload) values (:id, :payload)\n",
  };
  const typed = (at: string, booked: string, day: string, opens: string, took: string) => `{ id: bigint; at: ${at}; booked: ${booked}; day: ${day}; opens: ${opens}; closes: string; took: ${took}; ref: string }`;
  const files = Object.fromEntries(Object.entries(statements).map(([name, sql]) => [`${name}.sql`, sql]));
  try {
    // A 64-bit integer is a bigint whatever the project says, and text is a string until it names a codec.
    const plain = await declarations(root, files);
    assert.deepEqual(row(plain["whole.sql"]!), `{ payload: ${typed("string", "string", "string", "string", "string")} }`);
    await closeSessions();
    writeFileSync(join(root, ".reylo.yaml"), `js:\n  codecs:\n${Object.entries(TEMPORAL_CODECS).map(([key, type]) => `    ${key}: ${type}\n`).join("")}`);
    const coded = await declarations(root, files);
    assert.deepEqual(row(coded["whole.sql"]!), `{ payload: ${typed("Temporal.Instant", "Temporal.PlainDateTime", "Temporal.PlainDate", "Temporal.PlainTime", "Temporal.Duration")} }`);
    assert.deepEqual(row(coded["members.sql"]!), "{ id: bigint; at: Temporal.Instant; text: string }");
    await closeSessions();
    const queries = Object.fromEntries(await Promise.all(Object.entries(statements).map(async ([name, sql]) => [name, await built(root, name, sql)] as const)));
    let next = 10;
    for (const db of [own.db, mariadb]) {
      const read = async (name: string, id: number) => (await on(db).run(queries[name]!, { id })) as any;
      const { payload } = await read("whole", 1);
      assert.deepEqual(shown(payload), SHOWN);
      assert.deepEqual(shown(await read("members", 1)), { id: SHOWN.id, at: SHOWN.at, text: "2026-12-24T19:00:00.5+01:00" });
      assert.deepEqual(shown((await read("built", 1)).doc.p), SHOWN);
      assert.deepEqual((await read("grouped", 1)).docs.map(shown), [SHOWN]);
      // What it reads goes back in as it is.
      await on(db).run(queries.insert!, { id: ++next, payload });
      assert.deepEqual(shown((await read("whole", next)).payload), SHOWN);
      for (const [name, at] of [["whole", '"payload" holds, inside its JSON at /at,'], ["members", '"at" holds, inside its JSON,'], ["built", '"doc" holds, inside its JSON at /p/at,']] as const) {
        await assert.rejects(() => read(name, 2), { name: "TypeError", message: new RegExp(`^${name}\\.sql: Column ${at} "soon", which no Temporal\\.Instant holds`) }, name);
      }
    }
  } finally {
    await mariadb.end();
    await closeSessions();
    await own.drop();
  }
});

test("Postgres: a document of declared formats is read exactly inside a row value and an array of them, as it is on its own", { skip: pgLive }, async () => {
  const own = await postgresDatabase("reylo_json_formats", "select 1");
  const { Client } = driver("pg");
  const pg_ = new Client({ connectionString: own.url });
  await pg_.connect();
  const payload = checked({ type: "object", properties: Object.fromEntries(Object.entries(DECLARED).map(([key, [type, format]]) => [key, { type, format }])), required: Object.keys(DECLARED), additionalProperties: false });
  const row = record([field("n", pg("int4")), field("payload", payload)]);
  const from = `(select 1 as n, '${FORMATTED}'::jsonb as payload) v`;
  const query = (of: string, type: EngineType) => defineTest({ dialect: "postgres", sql: `select ${of} as v from ${from}`, params: [], columns: [["v", columnKind(type, "postgres")]], nonFinite: [jsonNumbers(type, "postgres", TEMPORAL_CODECS)!], cardinality: "one", source: "v.sql" });
  try {
    for (const db of [own.sql, pg_]) {
      const read = async (of: string, type: EngineType) => ((await on(db).run(query(of, type))) as any).v;
      assert.deepEqual(shown(await read("v.payload", payload)), SHOWN);
      assert.equal(await read("v.payload->'id'", checked({ type: "integer", format: "int64" })), 9007199254740993n);
      assert.deepEqual(shown((await read("v", row)).payload), SHOWN);
      assert.deepEqual((await read("array[v, v]", array(row))).map((v: any) => shown(v.payload)), [SHOWN, SHOWN]);
    }
  } finally {
    await pg_.end();
    await own.drop();
  }
});
