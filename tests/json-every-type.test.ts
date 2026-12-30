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
  mkdirSync(join(root, "node_modules", "@types"), { recursive: true });
  if (driver) symlinkSync(join(DRIVERS, driver), join(root, "node_modules", driver));
  for (const library of ["decimal.js", "ip-address", "@types/geojson"]) symlinkSync(fileURLToPath(new URL(`../node_modules/${library}`, import.meta.url)), join(root, "node_modules", library));
  return root;
}

async function built(root: string, name: string, sql: string): Promise<AnyQuery> {
  const file = join(root, `${name}.sql`), out = join(root, `${name}.mjs`);
  writeFileSync(file, sql);
  writeFileSync(out, (await sqlModule(file, sql)).code.replace(`from "reylo/module"`, `from ${JSON.stringify(MODULE)}`));
  return imported(out);
}

/** A type with the null of one that may be null last, but in one that holds any JSON or anything, which holds null too. */
function typeOf(type: string, optional = false): string {
  const members = unionMembers(type), some = members.filter((member) => member !== "null");
  const null_ = (optional || some.length < members.length) && !some.includes("Json") && !some.includes("unknown");
  return [...some, ...(null_ ? ["null"] : [])].join(" | ");
}

/** The fields of an object type as `renderType` writes one, each by its name, a key that may be missing as one that may be null. */
function fieldsOf(type: string): Record<string, string> {
  const object = unionMembers(type).find((member) => member.startsWith("{ "));
  assert.ok(object !== undefined, `the type of a built object, and not ${type}`);
  const inner = object.slice(2, -2), fields: Record<string, string> = {};
  let depth = 0, quote = false, start = 0;
  const cut = (end: number) => {
    const [, name, optional, of] = /^("(?:[^"\\]|\\.)*"|[\w$]+)(\??): ([\s\S]*)$/.exec(inner.slice(start, end))!;
    fields[name!.replace(/^"|"$/g, "")] = typeOf(of!, optional === "?");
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
type Statement = { readonly sql: string; /** False for one whose types alone are held, since no driver runs it exactly. */ readonly runs?: false; readonly places: Readonly<Record<string, { readonly type: (row: Record<string, string>) => Record<string, string>; readonly value: (row: any) => any }>> };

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
  for (const [name, { sql, places, runs }] of Object.entries(statements)) {
    const line = declared[`${name}.sql`]!.split("\n").findLast((l) => l.startsWith("export type Row = "))!;
    const columns = fieldsOf(line.slice("export type Row = ".length, -1));
    for (const [place, { type }] of Object.entries(places)) {
      const inside = type(columns);
      for (const each of names) if (inside[each] !== columns[each]) say(each, `${name}.${place}`, columns[each], inside[each]);
    }
    if (runs === false) continue;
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

/** Values a statement computes over a window. */
const WINDOWS: Readonly<Record<string, string>> = { kept: "coalesce(n, 0)", many: "count(*) over ()", last_: "max(n) over ()", prior_: "lag(n) over (order by n)", place_: "row_number() over (order by n)", next_: "sum(n) over (order by n rows between 1 following and 1 following)" };
const windows = (make: string) => ({ windowed: { sql: `select ${Object.entries(WINDOWS).map(([name, value]) => `${value} as ${name}`).join(", ")}, ${make}(${Object.entries(WINDOWS).map(([name, value]) => `'${name}', ${value}`).join(", ")}) as doc from every order by n\n`, places: { object: field("doc") } } });

/** Values a statement computes. */
const POSTGRES_COMPUTED: Readonly<Record<string, string>> = {
  more: `"int" > 1`, missing: `"int" is null`, among: `"int" in (1, 42)`, liked: `"text" like 'A%'`, there: "exists (select 1 from every y where y.n = every.n)", never: `not ("int" = 1)`,
  half: `"int" / 2.0`, tripled: "big * 3", rooted: `sqrt(abs("int"))`, rounded: "round(numeric, 1)", widened: `"int"::bigint`, digits: "big::text", cents: "(1.5 * small)::int", year: "extract(year from date)",
  long: `length("text")`, loud: `upper("text")`, both_: `"text" || varchar`, filled: `coalesce("int", 0)`, filled_text: `coalesce("text", 'none')`, positive_: `nullif("int", 0)`, highest: `greatest("int", small)`,
  yesterday: "date - 1", later: `timestamptz + interval '1 day'`, day: "date_trunc('day', timestamptz)", wall: "timestamptz at time zone 'UTC'", gap: "timestamptz - timestamptz", days: "date - date",
  sized: `case when "int" > 1 then 'big' else 'small' end`, counted: "(select count(*) from every)", one_: "1", text_: "'x'::text", yes: "true", half_: "1.5", none: "null::int", pair: `array["int", small]`, listed: `(select array_agg(x.n order by x.n) from every x)`, raw: "decode('00ff', 'hex')", key: "uuid::text::uuid", low: "lower(ints4)", from_json: "jsonb -> 'a'", from_text: "jsonb ->> 'a'",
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
    // The server of CI's workflow has every extension, so that no type is left out there.
    if (process.env.GITHUB_ACTIONS && process.platform === "linux") assert.deepEqual(extensions.filter((extension) => !there.has(extension)), []);
    await client.connect();
    await own.sql.unsafe(`${extensions.filter((e) => there.has(e)).map((e) => `create extension ${e};`).join(" ")}
    create type mood as enum ('ok', 'sad'); create domain positive as int check (value > 0); create domain birthday as date;
    create type stop as (id int, at timestamptz, far float8, here point, big bigint);
    create type floats as range (subtype = float8); create type hours as range (subtype = time); create type names as range (subtype = text);
    create table every (n int not null, ${names.map((name) => `"${name}" ${columns[name]![0]}`).join(", ")});
    insert into every values ${[1, 2].map((i) => `(${i}, ${names.map((name) => columns[name]![i]).join(", ")})`).join(", ")}, (3${", null".repeat(names.length)});
    create view seen as select * from every;
    create table filled (${names.map((name) => `"${name}" ${columns[name]![0]} not null`).join(", ")})`);
    const list = names.map((name) => `"${name}"`).join(", ");
    // Postgres passes a function no more than 100 arguments.
    const object = (make: string, of = (name: string) => `"${name}"`) => { const parts = Array.from({ length: Math.ceil(names.length / 40) }, (_, i) => `jsonb_build_object(${names.slice(i * 40, (i + 1) * 40).map((name) => `'${name}', ${of(name)}`).join(", ")})`); return make === "jsonb" ? parts.join(" || ") : parts.map((part) => part.replace("jsonb_", "json_")); };
    const json = object("json") as string[], jsonb = object("jsonb") as string;
    const fetch = (name: string) => `(select x."${name}" from every x where x.n = e.n)`;
    const halves = (at: string) => ({ type: (row: Record<string, string>) => Object.assign({}, ...json.map((_, i) => fieldsOf(row[`${at}${i}`]!))), value: (row: any) => Object.assign({}, ...json.map((_, i) => row[`${at}${i}`])) });
    const statements: Record<string, Statement> = {
      built: { sql: `select ${list}, ${json.map((part, i) => `${part} as doc${i}, json_build_array(${part}) as docs${i}`).join(", ")}, ${jsonb} as merged from every order by n\n`, places: { json: halves("doc"), array: { type: (row) => Object.assign({}, ...json.map((_, i) => fieldsOf(row[`docs${i}`]!.slice(1, -1)))), value: (row) => Object.assign({}, ...json.map((_, i) => row[`docs${i}`][0])) }, jsonb: field("merged") } },
      whole: { sql: `select ${list}, to_jsonb(e) as doc, row_to_json(e) as docj, (select jsonb_agg(x) from every x where x.n = e.n) as docs, (select jsonb_agg(to_jsonb(x)) from seen x where x.n = e.n) as viewed from every e order by n\n`, places: { to_jsonb: field("doc"), row_to_json: field("docj"), jsonb_agg: item("docs"), view: item("viewed") } },
      lone: { sql: `select ${list}, ${names.map((name) => `to_json("${name}") as "${name} alone"`).join(", ")} from every order by n\n`, places: { to_json: { type: (row) => Object.fromEntries(names.map((name) => [name, row[`${name} alone`]!])), value: (row) => Object.fromEntries(names.map((name) => [name, row[`${name} alone`]])) } } },
      fetched: { sql: `select ${names.map((name) => `${fetch(name)} as "${name}"`).join(", ")}, ${(object("json", fetch) as string[]).map((part, i) => `${part} as doc${i}`).join(", ")} from every e order by n\n`, places: { subquery: halves("doc") } },
      filled: { sql: `select ${list}, ${json.map((part, i) => `${part} as doc${i}`).join(", ")} from filled\n`, runs: false, places: { not_null: halves("doc") } },
      through: { sql: `with c as (select * from every union all select * from every where false) select ${list}, ${(object("json", (name) => `case when n > 0 then "${name}" else "${name}" end`) as string[]).map((part, i) => `${part} as doc${i}`).join(", ")} from c order by n\n`, places: { case: halves("doc") } },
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
      assert.deepEqual([...held].sort(), Object.keys(differs).sort());
      const beside: Differs = { ...differs, ...Object.fromEntries(lone.map((name) => [name, arrays])) };
      assert.deepEqual([...await compare(project(own.url, "pg", coded), names, { lone: alone! }, beside, [client, own.sql])].sort(), Object.keys(beside).sort());
      const computed = Object.entries(POSTGRES_COMPUTED), each = computed.map(([name, value]) => `${value} as ${name}`).join(", "), values = `jsonb_build_object(${computed.map(([name, value]) => `'${name}', ${value}`).join(", ")})`;
      await compare(project(own.url, "pg", coded), Object.keys(POSTGRES_COMPUTED), {
        computed: { sql: `select ${each}, ${values} as doc, (select jsonb_agg(c) from (select ${each} from every y where y.n = every.n) c) as docs from every order by n\n`, places: { object: field("doc"), aggregate: item("docs") } },
      }, { none: "a NULL the statement writes is `null` inside JSON, where a column keeps the type its cast names.", listed: "a subquery's array says nothing as a column of its items' NULLs, which the query that makes it says inside JSON." }, [client, own.sql]);
      await compare(project(own.url, "pg", coded), Object.keys(WINDOWS), windows("json_build_object"), {}, [client, own.sql]);
      await compare(project(own.url, "pg", coded), ["most", "total", "summed", "mean", "counted", "first", "last", "every_one", "joined"], {
        grouped: { sql: `select max("int") as most, sum("int") as total, sum(big) as summed, avg("int") as mean, count(*) as counted, min(date) as first, max(timestamptz) as last, bool_and(bool) as every_one, string_agg("text", ',') as joined, jsonb_build_object('most', max("int"), 'total', sum("int"), 'summed', sum(big), 'mean', avg("int"), 'counted', count(*), 'first', min(date), 'last', max(timestamptz), 'every_one', bool_and(bool), 'joined', string_agg("text", ',')) as doc from every group by n order by n\n`, places: { grouped: field("doc") } },
      }, {}, [client, own.sql]);
    }
  } finally {
    await client.end();
    await closeSessions();
    await own.drop();
  }
});

/** The two statements every database's test holds the rows of a table to: `of` gives the object of the names, and `list` an array of a value. */
type Builders = { readonly object: (of?: (name: string) => string) => string; readonly array: (value: string) => string; readonly aggregate: (value: string) => string };

/** The places a document of MySQL's and SQLite's functions holds each name of the table `every` at, and of `filled`, whose columns are all NOT NULL: whole, nested, in an array, an aggregate's, through a view and a WITH query, and a subquery's. */
const placesOf = (names: readonly string[], { object, array, aggregate }: Builders): Record<string, Statement> => {
  const list = names.join(", "), fetch = (name: string) => `(select x.${name} from every x where x.n = e.n)`;
  return {
    built: { sql: `select ${list}, ${object()} as doc, ${array(object())} as docs from every order by n\n`, places: { object: field("doc"), array: { type: (row) => fieldsOf(row.docs!.slice(1, -1)), value: (row) => row.docs[0] } } },
    aggregated: { sql: `select ${list}, (select ${aggregate(object((name) => `x.${name}`))} from every x where x.n = e.n) as docs from every e order by n\n`, places: { aggregate: item("docs") } },
    viewed: { sql: `select ${list}, ${object()} as doc from seen order by n\n`, places: { view: field("doc") } },
    filled: { sql: `select ${list}, ${object()} as doc from filled\n`, runs: false, places: { not_null: field("doc") } },
    through: { sql: `with c as (select * from every) select ${list}, ${object()} as doc from c order by n\n`, places: { with: field("doc") } },
    // Each column a subquery's too, which a database may type otherwise than the column it reads.
    fetched: { sql: `select ${names.map((name) => `${fetch(name)} as ${name}`).join(", ")}, ${object(fetch)} as doc from every e order by n\n`, places: { subquery: field("doc") } },
  };
};

/** A `TIME` past 32 hours is left out: MySQL before 9.5 writes its hours modulo 32 inside JSON. */
const MYSQL: Cases = {
  "`TINYINT`, `SMALLINT`, `MEDIUMINT`, `INT`, `YEAR`": { tiny: ["tinyint", "1", "-128"], small: ["smallint", "1", "-32768"], medium: ["mediumint", "1", "0"], num: ["int", "42", "0"], yr: ["year", "2026", "1901"] },
  "`BIGINT`, `BIGINT UNSIGNED`, `COUNT(*)`": { big: ["bigint", "9007199254740993", "-1"], ubig: ["bigint unsigned", "18446744073709551615", "0"] },
  "`BOOLEAN` (a `TINYINT(1)`), `BIT(1)`": { flag: ["boolean", "true", "false"], bit1: ["bit(1)", "b'1'", "b'0'"] },
  "A comparison, `IS NULL`, `IN`, `BETWEEN`, `LIKE`, `EXISTS`, `NOT`, `AND`, `OR`, and a test such as `json_contains(…)`": { compared: ["boolean as (num > 1)"], nulled: ["boolean as (num is null)"] },
  "`DECIMAL`, `SUM(…)`, `AVG(…)`, `/`": { price: ["decimal(20,2)", "12.50", "123456789012345678.90"] },
  "`FLOAT`, `DOUBLE`": { single: ["float", "1.5", "0"], dbl: ["double", "0.1", "-1e300"] },
  "`CHAR`, `VARCHAR`, `TEXT`": { ch: ["char(5)", "'ab'", "'NaN'"], vc: ["varchar(20)", "'a\"b'", "''"], txt: ["text", "'é'", "'Infinity'"] },
  "`ENUM`": { kind: ["enum('a','b')", "'a'", "'b'"] },
  "`SET`": { tags: ["set('x','y','z')", "'z,x'", "''"] },
  "`DATE`": { day: ["date", "'2026-10-20'", "'1000-01-01'"] },
  "`DATETIME`, `TIMESTAMP`": { at0: ["datetime", "'2026-10-20 10:00:00'", "'9999-12-31 23:59:59'"], at3: ["datetime(3)", "'2026-10-20 10:00:00.120'", "'2026-10-20 10:00:00'"], at6: ["datetime(6)", "'2026-10-20 10:00:00.123456'", "'2026-10-20 10:00:00'"], stamped: ["timestamp(3) null", "'2026-10-20 10:00:00.120'", "'2026-10-20 10:00:00'"] },
  "`TIME`": { took: ["time", "'10:00:00'", "'-30:59:59'"], took2: ["time(2)", "'10:00:00.25'", "'00:00:00'"] },
  "`JSON`": { doc_any: ["json", "'{\"a\": 1}'", "'[]'"] },
  "`JSON` a JSON Schema `CHECK` holds": {},
  "`json_object(…)`, `json_array(…)`, `json_arrayagg(…)`, `json_objectagg(…)`": {},
  "`BINARY`, `VARBINARY`, `BLOB`, `BIT` wider than 1": { bin: ["binary(4)", "'ab'", "x'00000000'"], vbin: ["varbinary(20)", "x'00ff'", "''"], blb: ["blob", "repeat(x'00ff10', 100)", "'x'"], bits: ["bit(12)", "b'101010101010'", "b'0'"] },
  "`GEOMETRY`": { spot: ["point srid 4326", "st_srid(point(1, 2), 4326)", "st_srid(point(0.1, 0.2), 4326)"], flat: ["geometry", "point(1, 2)", "st_geomfromtext('LINESTRING(0 0,1 1)')"] },
  // The server refuses one as an argument of a JSON function.
  "`VECTOR`": {},
};

/** Values a statement computes, each by the row of the docs page it stands for. */
const MYSQL_COMPUTED: Readonly<Record<string, string>> = { more: "num > 1", missing: "num is null", among: "num in (1, 42)", between_: "num between 1 and 50", liked: "vc like 'a%'", there: "exists (select 1 from every y where y.n = every.n)", never: "not (num = 1)", both_: "num > 1 and big > 1", yes: "true", either_: "if(num > 1, num = 42, false)", holds: "json_contains(doc_any, '1')", valid: "is_uuid(vc)", most: "max(num) over ()", kept: "coalesce(num, 0)",  ratio: "price / 3", doubled: "num * 2", year_: "year(day)", least_: "least(num, 5)", later: "greatest(at3, at0)", month_: "month(day)", picked: "case when n > 0 then tags end", shown_: "coalesce(vc, 'none')", now_: "timestamp('2026-10-20 10:00:00.5')" };

test("MySQL: every type on its docs page is inside JSON what it is as a column, its value and its inferred type, on mysql2 and mariadb", { skip: mysqlLive, timeout: 120_000 }, async () => {
  covers("mysql", MYSQL);
  const own = await mysqlDatabase("reylo_json_every_type");
  const columns = Object.assign({}, ...Object.values(MYSQL)) as Record<string, readonly [string, ...string[]]>;
  const names = Object.keys(columns);
  const u = new URL(own.url);
  const mariadb = await driver("mariadb").createConnection({ host: u.hostname, port: Number(u.port), user: decodeURIComponent(u.username) || "root", password: decodeURIComponent(u.password), database: u.pathname.slice(1) });
  try {
    const stored = names.filter((name) => columns[name]!.length > 1);
    await own.db.query(`create table every (n int primary key, ${names.map((name) => `${name} ${columns[name]![0]}`).join(", ")})`);
    for (const i of [1, 2]) await own.db.query(`insert into every (n, ${stored.join(", ")}) values (${i}, ${stored.map((name) => columns[name]![i]).join(", ")})`);
    await own.db.query("insert into every (n) values (3)");
    await own.db.query("create view seen as select * from every");
    await own.db.query(`create table filled (${names.map((name) => `${name} ${columns[name]![0].replace(/ null$/, "")} not null`).join(", ")})`);
    const object = (of = (name: string) => name) => `json_object(${names.map((name) => `'${name}', ${of(name)}`).join(", ")})`;
    const computed = Object.entries(MYSQL_COMPUTED), each = computed.map(([name, value]) => `${value} as ${name}`).join(", "), values = `json_object(${computed.map(([name, value]) => `'${name}', ${value}`).join(", ")})`;
    const drawn = "MySQL writes a geometry inside JSON as GeoJSON, and a column with no codec is its bytes.";
    const unplaced = "MySQL's GeoJSON names no SRID, and neither does the column's type.";
    const untyped = "MySQL hands on a copy of a BIT as its bytes or its digits, so a column of one is `unknown`, and a value inside JSON `Json`.";
    for (const coded of [false, true]) {
      const root = project(own.url, "mysql2", coded), clients = [own.db, mariadb];
      const differs: Differs = coded ? { flat: unplaced } : { spot: drawn, flat: drawn };
      const { fetched, ...places } = placesOf(names, { object, array: (value) => `json_array(${value})`, aggregate: (value) => `json_arrayagg(${value})` });
      const held = await compare(root, names, places, differs, clients);
      assert.deepEqual([...held].sort(), Object.keys(differs).sort());
      // A subquery's geometry has no declared SRID, and a BIT it hands on is untyped in either.
      const spot = coded ? unplaced : drawn, copied: Differs = { spot, flat: spot, bit1: untyped, bits: untyped };
      assert.deepEqual([...await compare(root, names, { fetched: fetched! }, copied, clients)].sort(), Object.keys(copied).sort());
      await compare(root, Object.keys(WINDOWS), windows("json_object"), {}, clients);
      await compare(root, Object.keys(MYSQL_COMPUTED), {
        computed: { sql: `select ${each}, ${values} as doc from every order by n\n`, places: { object: field("doc") } },
        // Beside an aggregate MySQL reads a value from a temporary table, and writes a truth value as its integer.
        grouped: { sql: `select ${each}, json_object('doc', ${values}, 'rows', count(*)) as docs from every group by n order by n\n`, places: { grouped: { type: (row) => fieldsOf(fieldsOf(row.docs!).doc!), value: (row) => row.docs.doc } } },
      }, {}, clients);
      // Through a derived table MySQL merges into the query, which a window function's it doesn't.
      const merged = computed.filter(([, value]) => !value.includes("over ("));
      await compare(root, merged.map(([name]) => name), { merged: { sql: `select ${merged.map(([name]) => `x.${name}`).join(", ")}, json_object(${merged.map(([name]) => `'${name}', x.${name}`).join(", ")}) as doc from (select n, ${merged.map(([name, value]) => `${value} as ${name}`).join(", ")} from every) x order by x.n\n`, places: { derived: field("doc") } } }, {}, clients);
    }
  } finally {
    await mariadb.end();
    await closeSessions();
    await own.drop();
  }
});

const LINE = "linestring(point(0, 0), point(1, 1))";
/** A call of each function the MySQL engine takes for a truth value, but those that compare two geometries. */
const MYSQL_TESTS: Readonly<Record<string, string>> = {
  isnull: "isnull(n)", regexp_like: "regexp_like('a', 'a')", gtid_subset: "gtid_subset('', '')", is_uuid: "is_uuid('x')",
  json_contains: "json_contains('[1, 2]', '1')", json_contains_path: "json_contains_path('[1, 2]', 'one', '$[0]')", json_overlaps: "json_overlaps('[1, 2]', '[1]')", json_schema_valid: "json_schema_valid('{}', '[1, 2]')", json_valid: "json_valid('[1, 2]')",
  is_ipv4: "is_ipv4('1.1.1.1')", is_ipv4_compat: "is_ipv4_compat(inet6_aton('::1.1.1.1'))", is_ipv4_mapped: "is_ipv4_mapped(inet6_aton('::ffff:1.1.1.1'))", is_ipv6: "is_ipv6('::1')",
  st_isclosed: `st_isclosed(${LINE})`, st_isempty: "st_isempty(point(1, 1))", st_issimple: "st_issimple(point(1, 1))", st_isvalid: "st_isvalid(point(1, 1))",
};

// The oracle takes 1 for a boolean, as MySQL writes one it reads from a temporary table, so a function that only ever gives 1 or 0 passes there.
test("MySQL: each function the engine takes for a truth value is true or false in JSON", { skip: mysqlLive }, async () => {
  const list = /^const TESTS: &\[&str\] = &\[([^\]]*)\];$/m.exec(readFileSync(new URL("../engine/mysql/src/mysql_shape.rs", import.meta.url), "utf8"));
  const names = [...list![1]!.matchAll(/"(\w+)"/g)].map(([, name]) => name!);
  assert.deepEqual(Object.keys(MYSQL_TESTS).filter((name) => !names.includes(name)), []);
  const own = await mysqlDatabase("reylo_json_tests", "create table one (n int); insert into one values (1)");
  try {
    const calls = names.map((name) => `'${name}', ${MYSQL_TESTS[name] ?? `${name}(${LINE}, ${LINE})`}`);
    const [[{ doc }]] = await own.db.query(`select json_object(${calls.join(", ")}, 'sign', sign(n)) as doc from one`);
    assert.equal(names.length, Object.keys(doc).length - 1);
    assert.deepEqual(Object.keys(doc).filter((name) => typeof doc[name] !== "boolean"), ["sign"]);
  } finally {
    await own.drop();
  }
});

const SQLITE: Cases = {
  "`INTEGER`, `INT`, and any other type with `INT` in its name": { whole: ["integer", "42", "0"], tiny: ["tinyint", "1", "-1"] },
  "`BIGINT`, `INT8`, `UNSIGNED BIG INT`": { big: ["bigint", "9007199254740993", "-1"], i8: ["int8", "1", "-9223372036854775808"], wide: ["unsigned big int", "7", "0"] },
  "`REAL`, `FLOAT`, `DOUBLE`": { score: ["real", "1.5", "-1e300"], dbl: ["double", "0.1", "0.0"] },
  "`TEXT`, `VARCHAR`, and any type with `CHAR`, `CLOB`, or `TEXT`": { txt: ["text", "'Ada'", "''"], vc: ["varchar(20)", "'a\"b'", "'NaN'"] },
  "`BLOB`": {},
  "`BOOLEAN`, `BOOL`": { done: ["boolean", "1", "0"], ok: ["bool", "true", "false"] },
  "A comparison, `IS NULL`, `IN`, `BETWEEN`, `LIKE`, `GLOB`, `EXISTS`, `NOT`, `AND`, `OR`": {},
  "`NUMERIC`, `DECIMAL`, `DATE`, `DATETIME`, and any other name": { price: ["decimal(10,2)", "12.5", "3"], day: ["date", "'2026-10-20'", "'x'"], at: ["datetime", "'2026-10-20 10:00:00'", "1"], key: ["uuid", "'0190f7a0-1111-7222-8333-444455556666'", "'x'"] },
  "No type, or `ANY` in a `STRICT` table": { bare: ["", "1", "'x'"] },
  "`count(*)`, `length(…)`": {},
  "`json_object(…)`, `json_group_array(…)`": {},
  "`json_extract(…)`, `->`, `->>`": {},
};

const SQLITE_COMPUTED: Readonly<Record<string, string>> = { more: "whole > 1", missing: "whole is null", among: "whole in (1, 42)", between_: "whole between 1 and 50", liked: "txt like 'A%'", matched: "txt glob 'A*'", there: "exists (select 1 from every y where y.n = every.n)", never: "not (whole = 1)", both_: "whole > 1 and big > 1", yes: "true", either_: "iif(whole > 1, whole = 42, false)", passed: "coalesce(done, ok)", long: "length(txt)", sum_: "whole + 1", half: "score / 2", found: "json_extract('{\"a\": 1}', '$.a')" };

test("SQLite: every type on its docs page is inside JSON what it is as a column, its value and its inferred type", async () => {
  covers("sqlite", SQLITE);
  const columns = Object.assign({}, ...Object.values(SQLITE)) as Record<string, readonly [string, string, string]>;
  const names = Object.keys(columns), root = project("file:./app.db", "", false), db = new DatabaseSync(join(root, "app.db"));
  try {
    db.exec(`create table every (n integer primary key, ${names.map((name) => `${name} ${columns[name]![0]}`).join(", ")});
      insert into every values ${[1, 2].map((i) => `(${i}, ${names.map((name) => columns[name]![i]).join(", ")})`).join(", ")}, (3${", null".repeat(names.length)});
      create view seen as select * from every;
      create table filled (${names.map((name) => `${name} ${columns[name]![0]} not null`).join(", ")});
      create table strictly (n integer primary key, a integer, b int, c real, d text, e any) strict;
      insert into strictly values (1, 42, 1, 1.5, 'x', 1), (2, 0, -1, 0.1, '', 'y'), (3, null, null, null, null, null)`);
    const object = (of = (name: string) => name) => `json_object(${names.map((name) => `'${name}', ${of(name)}`).join(", ")})`;
    const computed = Object.entries(SQLITE_COMPUTED), of = (list: readonly string[]) => `json_object(${list.map((name) => `'${name}', ${name}`).join(", ")})`;
    // An `any` value is of no known type in either, which each names its own way.
    const any = "a column of no known type is `unknown`, and a value inside JSON of none is `Json`, each of which holds the same values.";
    const united = { sql: `select ${names.join(", ")}, ${object()} as doc from every where n < 2 union all select ${names.join(", ")}, ${object()} from every where n >= 2\n`, places: { union: field("doc") } };
    await compare(root, names, { ...placesOf(names, { object, array: (value) => `json_array(${value})`, aggregate: (value) => `json_group_array(${value})` }), united }, { bare: any }, [db], true);
    await compare(root, ["a", "b", "c", "d", "e"], { strict: { sql: `select a, b, c, d, e, ${of(["a", "b", "c", "d", "e"])} as doc from strictly order by n\n`, places: { strict: field("doc") } } }, { e: any }, [db], true);
    await compare(root, Object.keys(SQLITE_COMPUTED), {
      computed: { sql: `select ${computed.map(([name, value]) => `${value} as ${name}`).join(", ")}, json_object(${computed.map(([name, value]) => `'${name}', ${value}`).join(", ")}) as doc from every order by n\n`, places: { object: field("doc") } },
      counted: { sql: `select ${computed.map(([name, value]) => `${value} as ${name}`).join(", ")}, json_object('doc', json_object(${computed.map(([name, value]) => `'${name}', ${value}`).join(", ")}), 'rows', count(*)) as docs from every group by n order by n\n`, places: { grouped: { type: (row) => fieldsOf(fieldsOf(row.docs!).doc!), value: (row) => row.docs.doc } } },
    }, { found: any }, [db], true);
    await compare(root, Object.keys(WINDOWS), windows("json_object"), {}, [db], true);
  } finally {
    await closeSessions();
    db.close();
  }
});

const SQLSERVER: Cases = {
  "`tinyint`, `smallint`, `int`, `count(*)`": { tiny: ["tinyint", "1", "255"], small: ["smallint", "1", "-32768"], num: ["int", "42", "0"] },
  "`bigint`, `count_big(*)`": { big: ["bigint", "9007199254740993", "-1"] },
  "`bit`": { flag: ["bit", "1", "0"] },
  "`decimal`, `numeric`, `money`, `smallmoney`": { price: ["decimal(20,2)", "12.50", "123456789012345678.90"], paid: ["money", "1.5", "-1234.5678"], coin: ["smallmoney", "1.5", "0"] },
  "`float`, `real`": { dbl: ["float", "0.1", "-1e300"], single: ["real", "1.5", "0"] },
  "`char`, `varchar`, `nchar`, `nvarchar`, `text`, `ntext`, `xml`": { ch: ["char(5)", "'ab'", "'NaN'"], vc: ["varchar(20)", "'a\"b'", "''"], nch: ["nchar(3)", "N'é'", "N'x'"], nvc: ["nvarchar(20)", "N'é'", "N''"], markup: ["xml", "'<a/>'", "'<b>1</b>'"] },
  "`binary`, `varbinary`, `image`, `rowversion`": { bin: ["binary(4)", "0x00ff10", "0x"], vbin: ["varbinary(max)", "0x00ff", "0x"], ver: ["rowversion"] },
  "`uniqueidentifier`": { id: ["uniqueidentifier", "'6F9619FF-8B86-D011-B42D-00C04FC964FF'", "'00000000-0000-0000-0000-000000000000'"] },
  "`date`": { day: ["date", "'2026-10-20'", "'0001-01-01'"] },
  "`time`": { clock: ["time", "'10:00:00.1234567'", "'00:00:00'"], clock3: ["time(3)", "'10:00:00.120'", "'00:00:00'"], clock0: ["time(0)", "'10:00:00'", "'00:00:00'"] },
  "`datetime2`, `datetime`, `smalldatetime`": { wall: ["datetime2", "'2026-10-20T10:00:00.1234567'", "'2026-10-20T10:00:00'"], short7: ["datetime2", "'2026-10-20T10:00:00.12'", "'2026-10-20T10:00:00.1'"], wall3: ["datetime2(3)", "'2026-10-20T10:00:00.120'", "'2026-10-20T10:00:00'"], wall0: ["datetime2(0)", "'2026-10-20T10:00:00'", "'2026-10-20T10:00:00'"], old: ["datetime", "'2026-10-20T10:00:00.123'", "'1753-01-01'"], short: ["smalldatetime", "'2026-10-20T10:00:00'", "'2079-06-06T23:59:00'"] },
  "`datetimeoffset`": { at: ["datetimeoffset", "'2026-10-20T10:00:00.1234567+05:30'", "'2026-10-20T10:00:00+00:00'"], at0: ["datetimeoffset(0)", "'2026-10-20T10:00:00-07:00'", "'2026-10-20T10:00:00+00:00'"] },
  "`for json` subquery": {},
};

/** Values a statement computes, but a decimal's, which no driver reads exactly. */
const SQLSERVER_COMPUTED: Readonly<Record<string, string>> = {
  more: "cast(iif(num > 1, 1, 0) as bit)", twice: "num * 2", widened: "cast(num as bigint)", halved: "dbl / 2", long: "len(vc)", loud: "upper(nvc)", both_: "concat(vc, nvc)", filled: "isnull(num, 0)", filled_text: "coalesce(vc, 'none')", none: "nullif(num, 42)",
  tomorrow: "dateadd(day, 1, day)", days: "datediff(day, day, wall)", year: "year(day)", sized: "case when num > 1 then 'big' else 'small' end", counted: "(select count(*) from every)", counted_big: "(select count_big(*) from every)", one_: "1", text_: "'x'", digits: "cast(big as varchar(20))",
};

test("SQL Server: every type on its docs page is inside JSON what it is as a column, its value and its inferred type", { skip: sqlserverLive, timeout: 120_000 }, async () => {
  covers("sqlserver", SQLSERVER);
  const columns = Object.assign({}, ...Object.values(SQLSERVER)) as Record<string, readonly [string, ...string[]]>;
  const names = Object.keys(columns), stored = names.filter((name) => columns[name]!.length > 1), list = names.join(", ");
  const own = await sqlserverDatabase("reylo_json_every_type", `
    create table every (n int primary key, ${names.map((name) => `${name} ${columns[name]![0]}${columns[name]!.length > 1 ? " null" : ""}`).join(", ")});
    insert into every (n, ${stored.join(", ")}) values ${[1, 2].map((i) => `(${i}, ${stored.map((name) => columns[name]![i]).join(", ")})`).join(", ")};
    insert into every (n) values (3)
    go
    create view seen as select * from every
    go
    create table filled (${names.map((name) => `${name} ${columns[name]![0]} not null`).join(", ")})`, { decimalAsString: true });
  const doc = (of: readonly string[]) => `(select ${of.map((name) => `e.${name}`).join(", ")} for json path, include_null_values, without_array_wrapper) as doc`;
  const rows = (of: readonly string[], from: string) => `(select ${of.map((name) => `x.${name}`).join(", ")} from ${from} x where x.n = e.n for json path, include_null_values)`;
  const fetch = (name: string) => `(select x.${name} from every x where x.n = e.n) as ${name}`;
  const fetched = (of: readonly string[]): Statement => ({ sql: `select ${of.map(fetch).join(", ")}, (select ${of.map(fetch).join(", ")} for json path, include_null_values, without_array_wrapper) as doc from every e order by n\n`, places: { subquery: field("doc") } });
  const built = (of: readonly string[]): Statement => ({ sql: `select ${of.join(", ")}, ${doc(of)}, ${rows(of, "every")} as docs, ${rows(of, "seen")} as viewed from every e order by n\n`, places: { object: field("doc"), array: item("docs"), view: item("viewed") } });
  try {
    // A decimal and an offset no column of which the installed tedious gives exactly are held to the server's own text of each.
    const { d } = (await own.pool.request().query("select cast(1.50 as decimal(3, 2)) as d")).recordset[0];
    const inexact = names.filter((name) => typeof d !== "string" && /^(?:decimal|money|smallmoney|datetimeoffset)/.test(columns[name]![0])), exact = names.filter((name) => !inexact.includes(name));
    // Style 121 alone writes an offset's fraction where it is zero, as a column gives it, with a space on either side of the time.
    const text = (name: string) => (columns[name]![0].startsWith("datetimeoffset") ? `replace(stuff(convert(varchar(60), ${name}, 121), 11, 1, 'T'), ' ', '') as ${name}` : `convert(varchar(60), ${name}, ${columns[name]![0].includes("money") ? 2 : 0}) as ${name}`);
    for (const coded of [false, true]) {
      const root = project(own.url, "mssql", coded);
      const filled: Statement = { sql: `select ${list}, ${doc(names)} from filled e\n`, runs: false, places: { not_null: field("doc") } };
      await compare(root, names, { typed: { ...built(names), runs: false }, fetchedTypes: { ...fetched(names), runs: false }, filled }, {}, []);
      const each = Object.entries(SQLSERVER_COMPUTED).map(([name, value]) => `${value} as ${name}`).join(", ");
      await compare(root, Object.keys(SQLSERVER_COMPUTED), { computed: { sql: `select ${each}, (select ${each} for json path, include_null_values, without_array_wrapper) as doc from every order by n\n`, places: { object: field("doc") } } }, {}, [own.pool]);
      await compare(root, exact, { built: built(exact), fetched: fetched(exact) }, {}, [own.pool]);
      if (inexact.length && !coded) await compare(root, inexact, { texts: { sql: `select ${inexact.map(text).join(", ")}, ${doc(inexact)} from every e order by n\n`, places: { object: field("doc") } } }, {}, [own.pool]);
    }
  } finally {
    await closeSessions();
    await own.drop();
  }
});
