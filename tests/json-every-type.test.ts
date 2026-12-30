import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, symlinkSync, writeFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { inspect } from "node:util";
import { sqlModule } from "../src/loader.ts";
import { unionMembers } from "../src/render.ts";
import { closeSessions, declarations, driver, DRIVERS, MODULE, mysqlDatabase, mysqlLive, pgLive, postgresDatabase, sqlserverDatabase, sqlserverLive } from "./helpers.ts";
import { imported, on, onSync, type AnyQuery } from "./run.ts";

// A value inside JSON a query builds has the type its expression has as a column, and the value. Each
// test here takes every type its database's docs page lists, reads each value once as a column and once
// in each place a document may hold it, with every codec and with none, and holds the two values and
// the two inferred types to each other. A type the page lists and no value stands for here fails it, and
// so does one of `DIFFERS` that no longer does.

/** A type's cases: the docs page's row they stand for, and each expression by name, with its column's type where it is one of a table. */
type Cases = Readonly<Record<string, Readonly<Record<string, readonly [type: string, ...values: string[]]>>>>;

/** Where a value inside JSON is not the column's, with why no reader could make it so. */
type Differs = Readonly<Record<string, string>>;

const CODECS = { instant: "Temporal.Instant", zoned_datetime: "Temporal.ZonedDateTime", datetime: "Temporal.PlainDateTime", date: "Temporal.PlainDate", time: "Temporal.PlainTime", duration: "Temporal.Duration", bytes: "string", decimal: "decimal.js", inet: "ip-address", vector: "TypedArray", geometry: "GeoJSON", set: "Array" } as const;

/** The first cells of the table a docs page opens its types with. */
function documented(page: string): string[] {
  const text = readFileSync(new URL(`../site/content/docs/${page}.mdx`, import.meta.url), "utf8");
  const table = /\n(\| (?:SQL|Declared) type[^\n]*\| TypeScript[^\n]*\n(?:\|[^\n]*\n)+)/.exec(text)![1]!;
  return table.trim().split("\n").slice(2).map((line) => line.split(" | ")[0]!.replace(/^\| /, ""));
}

/** Holds the page's rows to the ones `cases` stand for. */
const covers = (page: string, cases: Cases) => assert.deepEqual(documented(page).filter((row) => !(row in cases)), [], `give each new row of ${page}.mdx's types a value in tests/json-every-type.test.ts`);

/** A value by its class and its text, which deepEqual tells apart as it does none of a Temporal value's. */
const shown = (v: any): any => {
  if (v === null || typeof v !== "object") return v;
  if (Array.isArray(v)) return v.map(shown);
  if (v instanceof Set) return new Set([...v].map(shown));
  const name = Object.prototype.toString.call(v).slice(8, -1);
  if (ArrayBuffer.isView(v)) return `${name} ${Array.from(v as Uint8Array)}`;
  return name.startsWith("Temporal") ? `${name} ${v}` : Object.fromEntries(Object.entries(v).map(([key, x]) => [key, shown(x)]));
};

function project(url: string, driver: string, coded: boolean): string {
  const root = mkdtempSync(join(tmpdir(), "reylo-json-every-type-"));
  writeFileSync(join(root, "package.json"), "{}");
  writeFileSync(join(root, ".env"), `DATABASE_URL=${url}\n`);
  if (coded) writeFileSync(join(root, ".reylo.yaml"), `js:\n  codecs:\n${Object.entries(CODECS).map(([key, type]) => `    ${key}: ${type}\n`).join("")}`);
  mkdirSync(join(root, "node_modules"));
  if (driver) symlinkSync(join(DRIVERS, driver), join(root, "node_modules", driver));
  for (const library of ["decimal.js", "ip-address"]) symlinkSync(fileURLToPath(new URL(`../node_modules/${library}`, import.meta.url)), join(root, "node_modules", library));
  return root;
}

async function built(root: string, name: string, sql: string): Promise<AnyQuery> {
  const file = join(root, `${name}.sql`), out = join(root, `${name}.mjs`);
  writeFileSync(file, sql);
  writeFileSync(out, (await sqlModule(file, sql)).code.replace(`from "reylo/module"`, `from ${JSON.stringify(MODULE)}`));
  return imported(out);
}

/** The fields of an object type as `renderType` writes one, each by its name, `| null` and `?` aside. */
function fieldsOf(type: string): Record<string, string> {
  const inner = unionMembers(type).find((member) => member.startsWith("{ "))!.slice(2, -2), fields: Record<string, string> = {};
  let depth = 0, quote = false, start = 0;
  const cut = (end: number) => {
    const [, name, of] = /^("(?:[^"\\]|\\.)*"|[\w$]+)\??: ([\s\S]*)$/.exec(inner.slice(start, end))!;
    fields[name!.replace(/^"|"$/g, "")] = unionMembers(of!).filter((member) => member !== "null").join(" | ");
  };
  for (let i = 0; i < inner.length; i++) {
    const c = inner[i]!;
    if (quote) {
      if (c === "\\") i++;
      else if (c === '"') quote = false;
    } else if (c === '"') quote = true;
    else if ("{([<".includes(c)) depth++;
    else if ("})]>".includes(c)) depth--;
    else if (c === ";" && depth === 0) cut(i), (start = i + 2);
  }
  cut(inner.length);
  return fields;
}

/** The one element type of an array type. */
const itemOf = (type: string) => unionMembers(type).find((member) => member.endsWith("[]"))!.slice(0, -2).replace(/^\((.*)\)$/, "$1");

/** A statement whose rows hold each name as a column, and documents that hold it too: the type and the value of each such place, from the row's. */
type Statement = { readonly sql: string; readonly places: Readonly<Record<string, { readonly type: (row: Record<string, string>) => Record<string, string>; readonly value: (row: any) => any }>> };

const field = (at: string) => ({ type: (row: Record<string, string>) => fieldsOf(row[at]!), value: (row: any) => row[at] });
const item = (at: string) => ({ type: (row: Record<string, string>) => fieldsOf(itemOf(row[at]!)), value: (row: any) => row[at]?.[0] ?? null });

/** Holds each statement's documents to its columns, and what `differs` lists to differing. */
async function compare(root: string, names: readonly string[], statements: Readonly<Record<string, Statement>>, differs: Differs, clients: readonly any[], sync = false) {
  const declared = await declarations(root, Object.fromEntries(Object.entries(statements).map(([name, { sql }]) => [`${name}.sql`, sql])));
  await closeSessions();
  // Each difference once, with the places it is in.
  const wrong = new Map<string, Set<string>>(), held = new Set<string>();
  const say = (name: string, place: string, column: string | undefined, inside: string | undefined) => {
    held.add(name);
    const line = `${name}: ${column} as a column, ${inside} inside JSON`;
    if (!(name in differs)) wrong.set(line, (wrong.get(line) ?? new Set()).add(place));
  };
  for (const [name, { sql, places }] of Object.entries(statements)) {
    const line = declared[`${name}.sql`]!.split("\n").findLast((l) => l.startsWith("export type Row = "))!;
    const columns = fieldsOf(line.slice("export type Row = ".length, -1));
    for (const [place, { type }] of Object.entries(places)) {
      const inside = type(columns);
      for (const each of names) if (inside[each] !== columns[each]) say(each, `${name}.${place}`, columns[each], inside[each]);
    }
    const query = await built(root, name, sql);
    for (const client of clients) {
      const rows = (sync ? onSync(client).run(query) : await on(client).run(query)) as any[];
      assert.ok(rows.length > 0, name);
      for (const row of rows) for (const [place, { value }] of Object.entries(places)) {
        const inside = value(row);
        for (const each of names) {
          const [a, b] = [shown(row[each]), shown(inside?.[each] ?? null)];
          try {
            assert.deepEqual(b, a);
          } catch {
            say(each, `${name}.${place}`, inspect(a), inspect(b));
          }
        }
      }
    }
  }
  assert.equal([...wrong].map(([line, places]) => `${line} (${[...places].join(", ")})`).join("\n"), "");
  return held;
}

const POSTGRES: Cases = {
  "`smallint`, `integer`, `oid`": { small: ["smallint", "1", "-32768"], int: ["integer", "42", "0"], oid: ["oid", "7", "4294967295"] },
  "`bigint`, `bigserial`, `count(*)`": { big: ["bigint", "9007199254740993", "-1"] },
  "`real`, `double precision`": { real: ["real", "1.1", "'NaN'"], double: ["double precision", "0.1", "'Infinity'"], lowest: ["double precision", "'-Infinity'", "'NaN'"] },
  "`numeric`, `money`": { numeric: ["numeric", "12.50", "'NaN'"], money: ["money", "1.5::numeric::money", "(-1234.5)::numeric::money"] },
  "`text`, `varchar`, `char`, `uuid`": { text: ["text", "'Ada'", "''"], varchar: ["varchar(5)", "'a\"b'", "'NaN'"], char: ["char(5)", "'ab'", "'é'"], uuid: ["uuid", "'0190f7a0-1111-7222-8333-444455556666'", "'FFFFFFFF-ffff-ffff-ffff-ffffffffffff'"] },
  "`boolean`": { bool: ["boolean", "true", "false"] },
  "`date`": { date: ["date", "'2026-10-20'", "'0044-03-15 BC'"] },
  "`timestamp`": { timestamp: ["timestamp", "'2026-10-20 10:00:00.123456'", "'12345-06-07'"] },
  "`timestamptz`": { timestamptz: ["timestamptz", "'2026-10-20 10:00:00.5+02'", "'1880-01-01 00:00:00+00'"] },
  "`time`, `timetz`": { time: ["time", "'10:00:00'", "'23:59:59.999999'"], timetz: ["timetz", "'10:00:00+02'", "'10:00:00.5-03:30'"] },
  "`interval`": { interval: ["interval", "'1 day 02:03:04'", "'-1 year -2 days'"] },
  "`json`, `jsonb`": { json: ["json", "'{\"a\": 1, \"b\": [null, 1.5]}'", "'\"x\"'"], jsonb: ["jsonb", "'{\"a\": 1}'", "'[]'"] },
  "`json`, `jsonb` a JSON Schema `CHECK` holds": {},
  "JSON the statement builds (`jsonb_build_object`, `jsonb_agg`, `jsonb_object_agg`)": {},
  "`bytea`": { bytea: ["bytea", "'\\x0102ff'", "''"] },
  "An array": { ints: ["int[]", "'{1,NULL,3}'", "'{}'"], bigs: ["bigint[]", "'{1,9007199254740993}'", "'{}'"], dates: ["date[]", "'{2026-10-20,NULL}'", "'{}'"], instants: ["timestamptz[]", "'{2026-10-20 10:00:00+00}'", "'{}'"], doubles: ["float8[]", "'{1.5,NaN,Infinity}'", "'{}'"], points: ["point[]", "array['(1,2)'::point, null]", "'{}'"], byteas: ["bytea[]", "array['\\x01'::bytea]", "'{}'"] },
  "An enum": { mood: ["mood", "'ok'", "'sad'"], choice: ["text check (choice in ('a', 'b'))", "'a'", "'b'"] },
  "A domain": { positive: ["positive", "1", "2"], birthday: ["birthday", "'2026-10-20'", "'0044-03-15 BC'"] },
  "A row value of a table, a subquery or a composite type": { stop: ["stop", "row(1, '2026-10-20 10:00:00+00', 'Infinity', '(1,2)', 9007199254740993)::stop", "row(null, null, null, null, null)::stop"] },
  "An array of those rows": { stops: ["stop[]", "array[row(1, '2026-10-20 10:00:00+00', 1.5, '(1,2)', 1)::stop, null]", "'{}'"] },
  "`point`, `box`, `circle` and the other geometric types": { point: ["point", "'(1.5,-2)'", "'(0,1e-7)'"], line: ["line", "'{1,2,3}'", "'{0,1,-1}'"], lseg: ["lseg", "'[(1,2),(3,4)]'", "'[(0,0),(1,1)]'"], box: ["box", "'(3,4),(1,2)'", "'(1,1),(0,0)'"], path: ["path", "'[(1,2),(3,4)]'", "'((1,2),(3,4))'"], polygon: ["polygon", "'((1,2),(3,4),(5,6))'", "'((0,0))'"], circle: ["circle", "'<(1,2),3>'", "'<(0,0),0.5>'"] },
  "A range": { ints4: ["int4range", "'[1,5)'", "'empty'"], ints8: ["int8range", "'[9007199254740993,)'", "'(,)'"], nums: ["numrange", "'(1.50,2]'", "'empty'"], span: ["tsrange", "'[2026-10-20,)'", "'empty'"], during: ["tstzrange", "'[2026-10-20 10:00:00+00,)'", "'empty'"], days: ["daterange", "'[2026-10-20,2026-10-27)'", "'empty'"], floats: ["floats", "'[1.5,2.5)'", "'(,Infinity]'"], hours: ["hours", "'[09:00,17:30)'", "'empty'"], names: ["names", "'[a,\"b, c\")'", "'(,)'"] },
  "A multirange": { many: ["int4multirange", "'{[1,3),[5,7)}'", "'{}'"], whens: ["tstzmultirange", "'{[2026-10-20 10:00:00+00,)}'", "'{}'"], shifts: ["hours_multirange", "'{[09:00,12:00),[13:00,17:30)}'", "'{}'"] },
  "pgvector's `vector`, `halfvec`": { vector: ["vector(3)", "'[1,2.5,-3]'", "'[0,1e-7,1]'"], halfvec: ["halfvec(3)", "'[1,2.5,-3]'", "'[0,0,1]'"], sparsevec: ["sparsevec(3)", "'{1:1}/3'", "'{}/3'"] },
  "`hstore`": { hstore: ["hstore", "'a=>1, b=>NULL'", "''"] },
  "Every other type (`inet`, `tsvector`, `xml`, …)": { inet: ["inet", "'10.0.0.1/8'", "'::1'"], cidr: ["cidr", "'10.0.0.0/8'", "'::/0'"], macaddr: ["macaddr", "'08:00:2b:01:02:03'", "'00:00:00:00:00:00'"], macaddr8: ["macaddr8", "'08:00:2b:01:02:03:04:05'", "'00:00:00:00:00:00:00:00'"], tsvector: ["tsvector", "'a b:1'", "''"], tsquery: ["tsquery", "'a & b'", "'c'"], xml: ["xml", "'<a/>'", "'<b>1</b>'"], bit: ["bit(3)", "b'101'", "b'000'"], varbit: ["varbit", "b'1'", "b''"], lsn: ["pg_lsn", "'16/B374D848'", "'0/0'"], jsonpath: ["jsonpath", "'$.a'", "'$'"], xid8: ["xid8", "'7'", "'18446744073709551615'"], regclass: ["regclass", "'pg_class'", "'pg_type'"], name: ["name", "'x'", "'NaN'"], ltree: ["ltree", "'a.b'", "'NaN'"], citext: ["citext", "'Ada'", "''"], geography: ["geography", "'POINT(1 2)'", "'POINT(0 0)'"], geometry: ["geometry(Point,4326)", "'SRID=4326;POINT(1 2)'", "'SRID=4326;POINT(0.1 0.2)'"], plane: ["geometry(Point,3857)", "'SRID=3857;POINT(1 2)'", "'SRID=3857;POINT(0.1 0.2)'"], flat: ["geometry", "'POINT(1 2)'", "'LINESTRING(0 0,1 1)'"] },
};

test("Postgres: every type on its docs page is inside JSON what it is as a column, its value and its inferred type, on postgres.js and pg", { skip: pgLive, timeout: 120_000 }, async () => {
  covers("postgres", POSTGRES);
  const own = await postgresDatabase("reylo_json_every_type");
  const extensions = ["vector", "hstore", "ltree", "citext", "postgis"], there = new Set<string>((await own.sql`select name from pg_available_extensions`).map((r: any) => r.name));
  const needs = (type: string) => (/^(?:vector|halfvec|sparsevec)/.test(type) ? "vector" : /^geo(?:metry|graphy)/.test(type) ? "postgis" : extensions.includes(type) ? type : undefined);
  const columns = Object.assign({}, ...Object.values(POSTGRES)) as Record<string, readonly [string, ...string[]]>;
  const names = Object.keys(columns).filter((name) => { const extension = needs(columns[name]![0]); return extension === undefined || there.has(extension); });
  const pg = driver("pg"), client = new pg.Client({ connectionString: own.url });
  try {
    await client.connect();
    await own.sql.unsafe(`${extensions.filter((e) => there.has(e)).map((e) => `create extension ${e};`).join(" ")}
    create type mood as enum ('ok', 'sad'); create domain positive as int check (value > 0); create domain birthday as date;
    create type stop as (id int, at timestamptz, far float8, here point, big bigint);
    create type floats as range (subtype = float8); create type hours as range (subtype = time); create type names as range (subtype = text);
    create table every (n int not null, ${names.map((name) => `"${name}" ${columns[name]![0]}`).join(", ")});
    insert into every values ${[1, 2].map((i) => `(${i}, ${names.map((name) => columns[name]![i]).join(", ")})`).join(", ")}, (3${", null".repeat(names.length)});
    create view seen as select * from every`);
    const list = names.map((name) => `"${name}"`).join(", ");
    // Postgres passes a function no more than 100 arguments.
    const object = (make: string, of = (name: string) => `"${name}"`) => { const parts = Array.from({ length: Math.ceil(names.length / 40) }, (_, i) => `jsonb_build_object(${names.slice(i * 40, (i + 1) * 40).map((name) => `'${name}', ${of(name)}`).join(", ")})`); return make === "jsonb" ? parts.join(" || ") : parts.map((part) => part.replace("jsonb_", "json_")); };
    const json = object("json") as string[], jsonb = object("jsonb") as string;
    const halves = (at: string) => ({ type: (row: Record<string, string>) => Object.assign({}, ...json.map((_, i) => fieldsOf(row[`${at}${i}`]!))), value: (row: any) => Object.assign({}, ...json.map((_, i) => row[`${at}${i}`])) });
    const statements: Record<string, Statement> = {
      built: { sql: `select ${list}, ${json.map((part, i) => `${part} as doc${i}, json_build_array(${part}) as docs${i}`).join(", ")}, ${jsonb} as merged from every order by n\n`, places: { json: halves("doc"), array: { type: (row) => Object.assign({}, ...json.map((_, i) => fieldsOf(row[`docs${i}`]!.slice(1, -1)))), value: (row) => Object.assign({}, ...json.map((_, i) => row[`docs${i}`][0])) }, jsonb: field("merged") } },
      whole: { sql: `select ${list}, to_jsonb(e) as doc, row_to_json(e) as docj, (select jsonb_agg(x) from every x where x.n = e.n) as docs, (select jsonb_agg(to_jsonb(x)) from seen x where x.n = e.n) as viewed from every e order by n\n`, places: { to_jsonb: field("doc"), row_to_json: field("docj"), jsonb_agg: item("docs"), view: item("viewed") } },
      lone: { sql: `select ${list}, ${names.map((name) => `to_json("${name}") as "${name} alone"`).join(", ")} from every order by n\n`, places: { to_json: { type: (row) => Object.fromEntries(names.map((name) => [name, row[`${name} alone`]!])), value: (row) => Object.fromEntries(names.map((name) => [name, row[`${name} alone`]])) } } },
      through: { sql: `with c as (select * from every union all select * from every where false) select ${list}, ${(object("json", (name) => `case when n > 0 then "${name}" end`) as string[]).map((part, i) => `${part} as doc${i}`).join(", ")} from c order by n\n`, places: { case: halves("doc") } },
    };
    // A zone whose offset of 1880 has seconds, which Postgres writes inside a document.
    for (const run of [(sql: string) => client.query(sql), (sql: string) => own.sql.unsafe(sql)]) await run("set timezone = 'America/Los_Angeles'");
    for (const coded of [false, true]) {
      const arrays = "`to_json` of an array is JSON of no shape, since its type says nothing of how many dimensions it has.";
      const rounded = "PostGIS writes a geometry inside JSON as GeoJSON, and a column with no codec is its hex EWKB.";
      const lone = names.filter((name) => /\[\]$/.test(columns[name]![0]));
      const differs: Differs = coded ? {} : Object.fromEntries(["geometry", "plane", "flat"].filter((name) => names.includes(name)).map((name) => [name, rounded]));
      const { lone: alone, ...others } = statements;
      const held = await compare(project(own.url, "pg", coded), names, others, differs, [client, own.sql]);
      await compare(project(own.url, "pg", coded), names, { lone: alone! }, { ...differs, ...Object.fromEntries(lone.map((name) => [name, arrays])) }, [client, own.sql]);
      assert.deepEqual([...held].sort(), Object.keys(differs).sort());
    }
  } finally {
    await client.end();
    await closeSessions();
    await own.drop();
  }
});
