import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { Decimal } from "decimal.js";
import * as inet from "ip-address";
import { planOf, type Codecs } from "../src/codecs.ts";
import type { Dialect, QueryDefinition } from "../src/definition.ts";
import { engine } from "../src/engine.ts";
import { analysisWithNestedArrays, type EngineType, type JsonSchema } from "../src/engine-type.ts";
import { defineQuery, limit, offset, type Query } from "../src/index.ts";
import { compiledText, type ModuleInput } from "../src/loader.ts";
import { MODULE } from "../src/query-internals.ts";
import { jsonNumbers } from "../src/render.ts";
import type { Bound, Read, Statement, Write } from "../src/statement.ts";
import { columnKind } from "../src/values.ts";
import { array, built, checked, enumOf, field, lite, my, oneOf, pg, record } from "./descriptors.ts";
import { columnsOf, inputOf, type Case, type Column, type Param } from "./emitted.ts";
import { handWritten, ROOT } from "./helpers.ts";

// A module a build step writes names each column's reader and each parameter's writer
// (engine/cli/src/ts_pieces.rs), and a query defined by hand resolves its own at run time
// (src/resolve*.ts). Here every type of every database goes through both, and each pair gives
// every value the same result or the same refusal, so neither choice can move without the other.

/** The query of the module the engine writes for `m`, imported, and the module's text. */
async function imported(m: ModuleInput) {
  const { code } = await (await engine("postgres")).emit(m);
  const source = code.replace(`"reylo/module"`, JSON.stringify(new URL("src/module.ts", `file://${ROOT}/`).href)).replace(/(?<=from )"(decimal\.js|ip-address)"/g, (_, library) => JSON.stringify(import.meta.resolve(library)));
  const module: { readonly raw: string; readonly default: Query<any, any, "many", "sqlite"> & { readonly [MODULE]: Statement } } = await import(`data:text/javascript,${encodeURIComponent(source)}`);
  return { code, module, query: module.default };
}
/** The statement of the module the engine writes for `m`, imported. */
const written = async (m: ModuleInput): Promise<Statement> => (await imported(m)).query[MODULE];

/** The statement the same analysis resolves to where it is written by hand. */
function byHand(m: ModuleInput): Statement {
  const { dialect, codecs } = m, analysis = dialect === "postgres" && m.allowNestedArrays ? analysisWithNestedArrays(m.analysis as never) as typeof m.analysis : m.analysis, columns = analysis.columns as unknown as Column[], params = analysis.params as unknown as (Param & { bind_length?: number })[];
  const given = <T,>(name: string, value: T | undefined) => (value === undefined ? {} : { [name]: value });
  const plans = Object.fromEntries(columns.flatMap((c) => ((plan) => (plan === undefined ? [] : [[c.name, plan]]))(planOf(c.type, dialect, codecs))));
  const def = {
    dialect, sql: m.raw, text: compiledText(m), order: analysis.rewritten.order, params: m.params, marks: m.marks, source: m.source, sqlcommenter: m.sqlcommenter, nestedArrays: m.allowNestedArrays,
    columns: columns.map((c) => [c.name, columnKind(c.type, dialect), ...(dialect === "clickhouse" ? [c.described] : c.delimiter ? [c.delimiter] : [])]),
    nonFinite: columns.map((c) => jsonNumbers(c.type, dialect, codecs) ?? null),
    codecs: plans, libraries: { decimal: Decimal, inet },
    inputs: Object.fromEntries(params.map(({ name, nullable, bind_length, ...p }) => [name, { ...p, ...given("bindLength", bind_length), nullable: nullable === true, ...given("codec", planOf(p.type, dialect, codecs, true)) }])),
    cardinality: ({ none: "none", one: "one", at_most_one: "maybeOne", many: "many" } as Record<string, string>)[analysis.cardinality], readOnly: analysis.readOnly,
    ...given("key", analysis.key), ...given("ordered", analysis.ordered), ...given("outer", analysis.outer), ...given("value", analysis.value), ...given("structured", analysis.structured), ...given("sqlMode", analysis.sqlMode),
  };
  return (defineQuery(def as unknown as QueryDefinition) as unknown as Record<symbol, Statement>)[MODULE as symbol]!;
}

const list = (a: readonly unknown[] | undefined, length: number) => Array.from({ length }, (_, i) => a?.[i]);
/** A parameter's declaration, whose parts the emitter leaves out where they say nothing. */
const declaration = (d: unknown) => (Array.isArray(d) ? list(d, 5) : d);
/** What a statement says beside its functions. */
const said = (q: Statement, columns: number) => ({
  dialect: q.dialect, sql: q.sql, source: q.source, bare: q.bare, count: q.count, readOnly: q.readOnly, key: q.key, ordered: q.ordered, names: q.names, bigints: q.bigints, sqlMode: q.sqlMode,
  outer: q.count === undefined ? q.outer : undefined,
  marks: q.dialect === "mysql" && q.marks?.length ? q.marks : undefined,
  row: q.row?.(Array.from({ length: columns }, (_, i) => i)),
  params: q.params.map((p) => (typeof p === "number" ? p : [p[0], p[1] ?? 0, p[2] !== undefined])),
  oids: list(q.oids, columns), columns: list(q.columns, columns), declare: list(q.declare, q.params.length).map(declaration), read: list(q.read, columns).map((r) => r !== undefined),
  live: q.live !== undefined, before: q.before !== undefined,
});

/** What calling `f` comes to: its value, or its refusal. */
function outcome(f: () => unknown): unknown {
  try {
    return { value: f() };
  } catch (e) {
    return { error: `${(e as Error).name}: ${(e as Error).message}` };
  }
}

// A value of each form a driver hands over, or an app passes, for any type: most are refused by most.
const TEXTS = [
  "", "0", "1", "-7", "1.50", "-0", "1e-07", "NaN", "Infinity", "-infinity", "infinity", "9007199254740993", "18446744073709551615", "t", "f", "true", "hello", "a,c", "ok",
  "2026-01-02", "0000-00-00", "10000-01-01", "0044-03-15 BC", "2026-01-02 03:04:05", "2026-01-02 03:04:05.120000", "2026-01-02 03:04:05.12+00", "2026-01-02T03:04:05Z", "03:04:05.5", "1 day 02:00:00", "-1 days", "P1DT2H", "-P1D",
  "null", "[1,2]", '[["a"],"b"]', "[[1],[2]]", '{"a": 1.10, "n": 9007199254740993}', '{"d":"2026-01-02"}', "[1.5,\"NaN\"]",
  "{}", "{1,2}", "{{1,2},{3,4}}", "{{{1}}}", "{NULL,1}", "{t,f}", '{"a b","c\\"d"}', '{"[1, 2]","[3, 4]"}', '{"{1,2}",NULL,"{}"}', '{"(0,1)";"(2,3)"}', '{"2026-01-02 03:04:05+00"}', '{"1 day"}', '{"(1,2)","(3,4)"}', "[0:1]={1,2}",
  "(1,2)", "(1,)", '(1,"{1,2}")', "[(0,0),(1,1)]", "((0,0),(1,1),(1,0))", "(1,1),(0,0)", "<(1,2),3>", "{1,2,3}", "[1,5)", "(,)", "empty", "{[1,3),[5,7)}", '["2026-01-01 00:00:00+00",)', "$1.50", "$1,234.50", '"a"=>"1", "b"=>NULL', "\\x0102", "deadbeef",
];
const VALUES: unknown[] = [
  ...TEXTS, true, false, 0, 1, -0, 2, 1.5, NaN, Infinity, -Infinity, 2 ** 53, 2 ** 63, 1n, 2n ** 53n + 1n, 2n ** 63n, -(2n ** 63n) - 1n, new Date(0), new Uint8Array([1, 2]), new Uint8Array(), Uint8Array.of(0, 0, 0, 0, 0, 0, 0, 9), new Uint8Array(9).fill(1), new ArrayBuffer(2),
  {}, { a: 1 }, { a: 1, b: [2] }, { a: 1, z: 2 }, { a: -0, b: Infinity }, { x: 1, y: 2 }, { a: 1, b: 2, c: 3 }, { high: { x: 1, y: 1 }, low: { x: 0, y: 0 } }, { closed: true, points: [{ x: 0, y: 0 }] }, { center: { x: 1, y: 2 }, radius: 3 },
  { lower: 1, upper: 5 }, { lower: "2026-01-01T00:00:00Z" }, { lower: "2026-01-01", bounds: "[]" }, { empty: true }, { lower: null }, new Set(["a", "c"]), new Set(["c", "a"]), new Set(), new Decimal("1.10"),
  [], [1, 2], [1, null], [[1, 2], [3, 4]], ["a", "b"], [true], [1.5, NaN], [{ a: 1 }], [{ a: 1, b: null }, { a: 2 }], [{ x: 0, y: 0 }, { x: 1, y: 1 }], [{ lower: 1 }], ["2026-01-02"], ["2026-01-02 03:04:05"], ["2026-01-02T03:04:05Z"], [new Date(0)], [new Uint8Array([1])], [new Decimal("2.5")], ["$1.50"], ["1.50"], [undefined],
];
const HANDED = [...VALUES, new Float32Array([1, 2.5])];

const bound = (): Bound => ({ text: "select ?", values: [0, 0], marks: undefined });
function reads(name: string, a: Read | undefined, b: Read | undefined, values: unknown[]) {
  for (const v of values) for (const exact of [false, true]) assert.deepEqual(outcome(() => (a ? a(v, "c", exact) : v)), outcome(() => (b ? b(v, "c", exact) : v)), `${name} reading ${String(JSON.stringify(v, (_, x) => (typeof x === "bigint" ? `${x}n` : x)))}`);
}
function writes(name: string, a: Write | undefined, b: Write | undefined, values: unknown[] = VALUES) {
  for (const v of values) {
    const of = (write: Write | undefined) => {
      const on = bound();
      return [outcome(() => (write ? write(v, "p", on) : v)), on];
    };
    assert.deepEqual(of(a), of(b), `${name} writing ${String(JSON.stringify(v, (_, x) => (typeof x === "bigint" ? `${x}n` : x)))}`);
  }
}

async function agree(of: Case & Required<Pick<Case, "columns" | "params">>, more: string[] = []) {
  const m = inputOf(of), a = await written(m), b = byHand(m), columns = of.columns.length;
  assert.deepEqual(said(a, columns), said(b, columns));
  const shown = (type: EngineType) => `${of.dialect} ${JSON.stringify(type).slice(0, 160)}`;
  // Postgres hands over text alone, and every other database's drivers JavaScript values.
  const values = [...(of.dialect === "postgres" ? TEXTS : HANDED), ...more];
  of.columns.forEach((c, i) => reads(shown(c.type), a.read?.[i], b.read?.[i], values));
  if (a.live) {
    const fields = of.columns.map((c, i) => ({ name: c.name, oid: 20000 + i }));
    const [x, y] = [await a.live(a, {}, fields, async () => []), await b.live!(b, {}, fields, async () => [])];
    of.columns.forEach((c, i) => reads(`${shown(c.type)}, live`, x.read[i], y.read[i], values));
  }
  const writer = (q: Statement, i: number) => (q.params[i] as readonly unknown[])[2] as Write | undefined;
  // A structured parameter takes each value as the member of a row too.
  of.params.forEach((p, i) => writes(shown(p.type), writer(a, i), writer(b, i), p.members?.length === 1 ? VALUES.map((v) => ({ v })) : VALUES));
}

/** Each type as a parameter the statement takes null for, and as one it doesn't. */
const paramsOf = (types: EngineType[]): Param[] => columnsOf(types).flatMap(({ name, ...c }) => [{ name: `${name}n`, ...c, nullable: true }, { name: `${name}s`, ...c }]);

const document = checked({ type: "object", properties: { a: { type: "number", format: "decimal" }, n: { type: "integer", format: "int64" }, d: { type: "string", format: "date" } }, additionalProperties: false });
/** An array of integers beside a tuple that holds another, which only the tuple's schema tells from a second dimension. */
const tuples = checked({ anyOf: [{ type: "array", items: { type: "integer", format: "int64" } }, { type: "array", prefixItems: [{ type: "array", prefixItems: [{ type: "string" }], items: false }, { type: "string" }], items: false }] });
const pair = record([field("a", pg("int4"), true), field("b", array(pg("int4")), true)], "public.pair");
const POSTGRES = [
  ..."bool int2 int4 int8 oid float4 float8 numeric text varchar bytea uuid date timestamp timestamptz time timetz interval json jsonb xml point line lseg box path polygon circle int4range int8range numrange tstzrange daterange int4multirange bit macaddr inet vector halfvec sparsevec hstore geometry citext money tsvector mood".split(" ").map(pg),
  { kind: "decimal", precision: 5, min_scale: 2, max_scale: 2, nan: true, label: "numeric" } as EngineType,
  enumOf("public.mood", ["ok", "sad"]), document, tuples, pair, record([field("a", pg("timestamptz")), field("b", pg("jsonb")), field("m", pg("money"))], "public.event"),
  { kind: "unknown" } as EngineType, { kind: "never" } as EngineType, oneOf(pg("int4"), pg("text")), oneOf(pg("int8"), pg("numeric")),
];
const arraysOf = (types: EngineType[]) => types.filter((t) => t.kind !== "unknown" && t.kind !== "union").map((t) => array(t, true, `_${(t as { label?: string }).label ?? "of"}`));

/** A document a statement builds of a value of each type, read alone and beside every other. */
const documentsOf = (types: EngineType[]) => {
  const whole = built(record(types.map((type, i) => field(`v${i}`, type))));
  return [whole, ...types.map((type) => built(type)), built(array(oneOf(...types.slice(0, 2)), false))];
};
/** What a database may write in one, by the place each stands at, and alone. */
const writtenIn = (types: EngineType[]) => [...TEXTS, ...TEXTS.map((text) => JSON.stringify(text)), ...TEXTS.flatMap((text) => [JSON.stringify(Object.fromEntries(types.map((_, i) => [`v${i}`, text])))]), ...["1", "0", "true", "null", "1.50", "9007199254740993"].map((v) => `{${types.map((_, i) => `"v${i}": ${v}`).join(", ")}}`)];

test("a document's values are read alike in both, each by its own type's reader, with codecs and without", async () => {
  const every = { decimal: "decimal.js", bytes: "string", date: "Temporal.PlainDate", time: "Temporal.PlainTime", datetime: "Temporal.PlainDateTime", instant: "Temporal.Instant", zoned_datetime: "Temporal.ZonedDateTime", duration: "Temporal.Duration", set: "Array", vector: "TypedArray", geometry: "GeoJSON" } as Codecs;
  for (const [dialect, types] of [["postgres", POSTGRES], ["mysql", MYSQL], ["sqlite", SQLITE], ["sqlserver", SQLSERVER]] as const) {
    for (const codecs of [{}, every]) await agree({ dialect, columns: columnsOf(documentsOf([...types])), params: [], codecs, ...(dialect === "mysql" && { analysis: { sqlMode: { backslashEscapes: false, ansiQuotes: false } } }) }, writtenIn([...types]));
  }
});

test("Postgres: each type's reader and writer are the ones a query defined by hand gets, alone, in an array and in an array of a domain over one", async () => {
  for (const types of [POSTGRES, arraysOf(POSTGRES), arraysOf(arraysOf(POSTGRES))]) {
    for (const allowNestedArrays of [false, true]) await agree({ dialect: "postgres", columns: columnsOf(types), params: paramsOf(types), allowNestedArrays });
    // Without a row value, a statement reads nothing off the live database.
    const plain = types.filter((t) => !JSON.stringify(t).includes(`"public.pair"`) && !JSON.stringify(t).includes(`"public.event"`));
    await agree({ dialect: "postgres", columns: columnsOf(plain), params: [] });
  }
});

const MYSQL = [
  ..."tinyint tinyint(1) smallint int bigint float double decimal varchar char text varbinary blob date datetime timestamp time json set".split(" ").map((name) => my(name)),
  my("bit", 1), my("bit", 8), my("bit", 64), my("bit"), oneOf({ kind: "boolean" }, my("bit", 8)), oneOf({ kind: "boolean" }, my("bit")), oneOf(my("datetime"), my("timestamp")), oneOf(my("int"), my("varchar")),
  { kind: "integer", bits: 16, label: "year" } as EngineType, { kind: "integer", bits: 64, unsigned: true, label: "bigint unsigned" } as EngineType, enumOf("enum", ["a", "b"]), enumOf("enum", ["", "b"]),
  { kind: "array", distinct: true, element: { type: { kind: "enum", type: { kind: "string" }, values: [{ value: "c" }, { value: "a" }] } }, label: "set" } as EngineType,
  { kind: "array", element: { type: { kind: "float", exponent_bits: 8, mantissa_bits: 23 } }, label: "vector" } as EngineType, { kind: "geometry", model: "planar", label: "geometry" } as EngineType, document, { kind: "unknown" } as EngineType, { kind: "never" } as EngineType, oneOf(my("datetime"), my("date")),
];
const SQLITE = [
  ..."integer int8 real text blob numeric number bool".split(" ").map(lite), { kind: "json" } as EngineType, document, { kind: "date", label: "DATE" } as EngineType, { kind: "datetime", label: "DATETIME" } as EngineType,
  { kind: "enum", type: lite("integer"), values: [{ value: "1" }, { value: "2" }] } as EngineType, enumOf("status", ["a", "b"]), oneOf(lite("integer"), lite("text")), oneOf(lite("text"), lite("blob")), oneOf(lite("int8"), lite("real")), { kind: "unknown" } as EngineType, { kind: "never" } as EngineType,
];
const SQLSERVER = [
  { kind: "integer", bits: 32, label: "int" }, { kind: "integer", bits: 64, label: "bigint" }, { kind: "integer", bits: 8, unsigned: true, label: "tinyint" }, { kind: "boolean", label: "bit" }, { kind: "decimal", precision: 10, min_scale: 2, max_scale: 2, label: "decimal" }, { kind: "decimal", precision: 19, min_scale: 4, max_scale: 4, label: "money" },
  { kind: "float", exponent_bits: 11, mantissa_bits: 52, label: "float" }, { kind: "string", encoding: "UTF-16", size: { max: 20 }, label: "nvarchar" }, { kind: "string", encoding: "windows-1252", size: { max: 20 }, label: "varchar" }, { kind: "string", encoding: "IBM850", size: { max: 20 }, label: "varchar" }, { kind: "string", size: { max: 20 }, label: "varchar" }, { kind: "string", encoding: "windows-1252", label: "text" }, { kind: "string", encoding: "windows-1251", label: "text" }, { kind: "bytes", size: { max: 20 }, label: "varbinary" }, { kind: "uuid", label: "uniqueidentifier" },
  { kind: "date", label: "date" }, { kind: "time", tick: "1/10000000", label: "time" }, { kind: "datetime", tick: "1/1000", label: "datetime2" }, { kind: "zoned_datetime", tick: "1/10000000", label: "datetimeoffset" }, { kind: "json" }, { kind: "unknown" },
] as EngineType[];

test("MySQL, SQLite and SQL Server: each type's reader and writer are the ones a query defined by hand gets", async () => {
  await agree({ dialect: "mysql", columns: columnsOf(MYSQL), params: paramsOf(MYSQL), analysis: { sqlMode: { backslashEscapes: false, ansiQuotes: false } } });
  await agree({ dialect: "sqlite", columns: columnsOf(SQLITE), params: paramsOf(SQLITE) });
  await agree({ dialect: "sqlite", columns: columnsOf(["integer", "text"].map(lite)), params: [] });
  await agree({ dialect: "sqlite", columns: [], params: [], analysis: { cardinality: "none" } });
  await agree({ dialect: "sqlserver", columns: columnsOf(SQLSERVER), params: paramsOf(SQLSERVER).map((p) => ((p.type as { label?: string }).label === "nvarchar" ? { ...p, bindLength: 7 } : p)) });
  // A time held to its type, as in a result's own expression.
  const times = SQLSERVER.filter((t) => /time/.test((t as { label?: string }).label ?? ""));
  assert.ok(times.length >= 3);
  await agree({ dialect: "sqlserver", columns: columnsOf(times), params: paramsOf(times).map((p) => ({ ...p, bindLength: 3 })) });
  await agree({ dialect: "sqlserver", columns: columnsOf(times), params: paramsOf(times).map((p) => ({ ...p, cast: "datetime2(3)", bindLength: 3 })) });
});

test("a parameter used twice, before another of its own type, is declared and bound alike in both, on every database", async () => {
  const types = {
    postgres: [pg("int4"), pg("text")], mysql: [my("int"), my("varchar")], sqlite: [lite("integer"), lite("text")],
    sqlserver: [{ kind: "integer", bits: 32, label: "int" }, { kind: "string", encoding: "UTF-16", size: { max: 20 }, label: "nvarchar" }],
    clickhouse: [{ kind: "integer", bits: 8, unsigned: true, label: "UInt8" }, { kind: "string", label: "String" }],
  };
  for (const [dialect, [n, s]] of Object.entries(types) as [Case["dialect"], EngineType[]][]) await agree({ dialect, columns: [], params: [{ name: "n", type: n! }, { name: "s", type: s! }], uses: [0, 0, 1] });
});

test("a schema, a cast, a structured parameter and js.codecs each put the same piece around a parameter and a column in both", async () => {
  const schema = { type: "object", properties: { a: { type: "integer" }, b: { default: 3 } }, required: ["a"] } as JsonSchema;
  const rows = array(record([field("a", pg("int4")), field("b", pg("int4"), true, true)]), false);
  const own: Param[] = [{ name: "doc", type: { kind: "json" }, schema }, { name: "docn", type: { kind: "json" }, schema, nullable: true }];
  const structured = (types: string[]): Param[] => [{ name: "r", type: rows, members: types.map((written) => ({ written })) }, { name: "one", type: record([field("a", pg("int4")), field("b", pg("int4"), true, true)]), members: types.map((written) => ({ written })) }];
  await agree({ dialect: "postgres", columns: [], params: [...own, ...structured(["int", "int"])] });
  for (const [dialect, integer] of [["mysql", my("int")], ["sqlite", lite("integer")]] as const) {
    const cast = (cast: string, type: EngineType): Param => ({ name: cast, type, cast });
    await agree({ dialect, columns: [], params: [...own, ...structured(["int", "int"]), cast("int", integer), cast("text", dialect === "mysql" ? my("text") : lite("text"))] });
  }
  await agree({
    dialect: "mysql", columns: [], params: structured(["int", "int"]).slice(0, 1),
    analysis: { cardinality: "none", readOnly: false, structured: [{ name: "r", lists: [{ start: 0, end: 6, entries: ["`a`", "`b`"] }] }] },
  });
  const codecs = { decimal: "decimal.js" } as Codecs;
  await agree({ dialect: "postgres", columns: columnsOf([pg("numeric"), document, array(pg("numeric")), pair, record([field("a", pg("numeric"), true)], "public.priced"), pg("int4")]), params: paramsOf([pg("numeric"), array(pg("numeric")), pg("int4")]), codecs });
  await agree({ dialect: "mysql", columns: columnsOf([my("decimal"), document, my("int")]), params: paramsOf([my("decimal"), my("int")]), codecs });
});

test("each type is checked alike in both as a structured parameter's member and under a cast, with a length and a scale and without", async () => {
  const label = (t: EngineType) => (t as { label?: string }).label ?? t.kind;
  const members = (types: EngineType[], sizes = [""]): Param[] => types.flatMap((type, i) => sizes.map((size, k): Param => ({ name: `m${i}_${k}`, type: record([field("v", type)]), members: [{ written: `${label(type)}${size}` }] })));
  const sized = ["", "(3)", "(5,2)"];
  for (const types of [POSTGRES, arraysOf(POSTGRES), arraysOf(arraysOf(POSTGRES))]) await agree({ dialect: "postgres", columns: [], params: members(types, types === POSTGRES ? sized : [""]) });
  await agree({ dialect: "mysql", columns: [], params: members(MYSQL, sized) });
  await agree({ dialect: "sqlite", columns: [], params: members(SQLITE) });
  const casts = (types: EngineType[], names: string): Param[] => types.flatMap((type, i) => names.split(" ").map((cast, k): Param => ({ name: `p${i}_${k}`, type, cast: cast.replace("_", " ") })));
  await agree({ dialect: "mysql", columns: [], params: casts([my("int"), my("bigint"), my("decimal"), my("datetime"), my("varchar"), my("varbinary"), { kind: "json" }], "tinyint smallint int2 mediumint int integer int4 bigint int8 signed unsigned int_unsigned bigint_unsigned uuid date time time(3) datetime datetime(2) timestamp char(3) decimal(5,2) double json text") });
  await agree({ dialect: "sqlite", columns: [], params: casts(["integer", "int8", "real", "text", "blob", "bool"].map(lite), "int INTEGER bigint real text blob uuid date json bool") });
  await agree({ dialect: "sqlserver", columns: [], params: casts(SQLSERVER, "int date varchar(3) uuid") });
  // A format brings its readers, wherever the schema names it.
  const string = { type: "string" };
  const schemas = [{ properties: { a: { ...string, format: "date" } } }, { anyOf: [{ items: { ...string, format: "email" } }, string] }, { properties: { format: string } }, { ...string, format: "date-time" }, { enum: [{ format: "x" }, "a"] }, { type: ["object", "null"], default: { a: 1 } }] as JsonSchema[];
  for (const dialect of ["postgres", "mysql", "sqlite"] as const) {
    const json = { kind: "json" } as EngineType;
    await agree({ dialect, columns: [], params: schemas.flatMap((schema, i): Param[] => [{ name: `d${i}`, type: json, schema }, { name: `r${i}`, type: record([field("v", json)]), members: [{ written: "json", schema }] }]) });
  }
});

test("a parameter's module leaves out the schema or the list its column's CHECK gives its type, which nothing reads at run time", async () => {
  const json = checked({ type: "object", properties: { status: { enum: ["open"] } } });
  const row = (type: EngineType, written: string): Param[] => [{ name: `row_${written}`, type: record([field("v", type)]), members: [{ written }] }, { name: `rows_${written}`, type: array(record([field("v", type)]), false), members: [{ written }] }];
  for (const dialect of ["postgres", "mysql"] as const) {
    const params: Param[] = [{ name: "doc", type: json, cast: "json" }, ...row(json, "json")];
    assert.doesNotMatch((await imported(inputOf({ dialect, columns: [], params }))).code, /status/);
    await agree({ dialect, columns: [], params });
  }
  // A list of one, of several, and of an array's elements. Any text goes to the database, whose CHECK refuses it.
  const listed = (type: EngineType): EngineType[] => [{ kind: "literal", type, value: "open" }, { kind: "enum", type, values: [{ value: "open" }, { value: "shipped" }] }];
  for (const [dialect, text] of [["postgres", pg("text")], ["sqlite", lite("text")]] as const) {
    const params = listed(text).flatMap((type, i) => row(type, `text_${i}`));
    if (dialect === "postgres") params.push(...row(array(listed(text)[1]!, false), "text[]"));
    // Written beside a cast of it, a parameter keeps the list its column gives it, and the cast's check.
    else params.push({ name: "cast", type: listed(text)[1]!, cast: "text" });
    const { code, query } = await imported(inputOf({ dialect, columns: [], params }));
    assert.doesNotMatch(code, /shipped|checkLabel/);
    assert.ok(query);
    await agree({ dialect, columns: [], params });
  }
  // An enum type's labels are the type's own, and stay checked.
  const mood = { kind: "enum", type: pg("text"), values: [{ value: "sad" }, { value: "ok" }], label: "mood" } as EngineType;
  assert.match((await imported(inputOf({ dialect: "postgres", columns: [], params: row(mood, "mood") }))).code, /checkLabel/);
  const tags = { ...array({ kind: "enum", type: my("varchar"), values: [{ value: "gift" }, { value: "rush" }] } as EngineType, false), distinct: true, label: "set" } as EngineType;
  const m = inputOf({ dialect: "mysql", columns: [], params: [{ name: "row", type: record([field("v", tags)]), members: [{ written: "set('gift','rush')" }] }] });
  for (const { params } of [await written(m), byHand(m)]) {
    assert.throws(() => ((params[0] as readonly unknown[])[2] as Write)({ v: new Set(["gift", "bogus"]) }, "row", bound()), /don't include "bogus"/);
  }
});

test("each union of JSON alternatives is read alike in both, key by key and position by position", async () => {
  type Union = { dialect: Dialect; codecs: Codecs; type: EngineType };
  const unions: Union[] = JSON.parse(readFileSync(new URL("./json-union-plans.json", import.meta.url), "utf8"));
  const alike = Map.groupBy(unions, (u) => `${u.dialect} ${JSON.stringify(u.codecs)}`);
  // Documents of the keys and the places those unions name, each number one that a wrong reader rounds, and
  // text a vector and a range each write, and bytes.
  const numbers = ["9007199254740993", "1234567890123456.123456789012", "2", `"NaN"`, "null", `"[1,2]"`, `"AP8="`];
  const keysOf = (of: any): string[] => (of === null || typeof of !== "object" ? [] : [...(Array.isArray(of.fields) ? of.fields.map((f: any) => f.name) : []), ...Object.keys(of.properties ?? {}), ...Object.values(of).flatMap(keysOf)]);
  assert.ok(new Set(unions.flatMap((u) => keysOf(u.type))).size > 90);
  const documents = unions.flatMap(({ type }) => {
    const keys = [...new Set(keysOf(type))];
    return numbers.flatMap((n) => [`[${n}, [${n}]]`, `[[[${n}]], ["a"]]`, `{"k": ${n}}`, ...keys.map((key) => JSON.stringify(key)).flatMap((k) => [`{${k}: ${n}}`, `[{${k}: ${n}}, {${k}: [${n}]}]`, `[{${k}: {${k}: ${n}}}]`, `[{${k}: 2}, [2, ${n}], ${n}]`, `{${k}: [[${n}], {${k}: ${n}}]}`])]);
  });
  for (const of of alike.values()) await agree({ dialect: of[0]!.dialect, codecs: of[0]!.codecs, columns: columnsOf(of.map((u) => u.type)), params: [] }, [...new Set(documents)]);
});

test("a statement's row, cardinality, key, order, clauses and names are the same in both", async () => {
  const two = columnsOf([pg("int4"), pg("text")]);
  await agree({ dialect: "postgres", columns: two, params: [], analysis: { key: ["c0"], ordered: true, outer: { order: true, end: 5 } } });
  for (const cardinality of ["none", "one", "at_most_one"]) await agree({ dialect: "postgres", columns: cardinality === "none" ? [] : two, params: [], analysis: { cardinality, readOnly: false } });
  await agree({ dialect: "postgres", columns: [{ name: "?column?", type: pg("int8") }], params: [], analysis: { value: true, cardinality: "one" } });
  // Of two columns of one name, the row holds the last one's value.
  await agree({ dialect: "postgres", columns: [{ name: "v", type: array(pg("int4")) }, { name: "__proto__", type: pg("int4") }, { name: "v", type: pg("jsonb") }], params: [] });
});

test("a query's raw is its file's text, which its module carries only where the statement sent doesn't give it back", async () => {
  // Each file's text, and whether its module carries it.
  const files: [dialect: Dialect, raw: string, carried?: true][] = [
    ["postgres", "select 1 as n\n"],
    ["postgres", "select 1 as n"],
    ["postgres", "-- By id, or by the same id again.\nselect id from users\nwhere id = :id::int or parent_id = :id and name ilike :name;\n"],
    ["postgres", `select ${Array.from({ length: 11 }, (_, i) => `:p${i}::int`).join(", ")}\n`],
    ["postgres", "select doc ? :key::text as held, '$9 off' as label from posts\n", true],
    ["postgres", "select '$' || :id::text as price, '@p' as mark from posts\n"],
    ["postgres", "select '$1' as label, :id::int as id\n", true],
    ["postgres", "select :id::int as id\n\n", true],
    ["postgres", "select :id::int as id\r\n", true],
    ["mysql", "select id from users where id = :id or parent_id = :id and name = :name\n"],
    ["mysql", "select 'really?' as label, id from users where id = :id\n", true],
    ["sqlite", "select id from users where id = :id or parent_id = :id and name = :name"],
    ["sqlserver", "select id from users where id = :id or parent_id = :id and name = :name\n"],
    ["sqlserver", "select id from users where id = @id\n", true],
    ["clickhouse", "SELECT id FROM users WHERE id = {id:Int32}\n"],
    ["clickhouse", "SELECT id > {id:Int32} ? 1 : 0 AS n FROM users\n", true],
  ];
  // A name an array has too, and one every object has, as a parameter a statement takes with nothing to write it by.
  const plain: Record<Dialect, EngineType> = { postgres: pg("int4"), mysql: my("varchar"), sqlite: lite("text"), clickhouse: { kind: "unknown" }, sqlserver: { kind: "unknown" } };
  let short = 0;
  for (const [dialect, file, carried] of files) for (const name of ["id", "length", "map", "constructor"]) for (const type of [{ kind: "unknown" } as EngineType, plain[dialect]]) {
    const raw = file.replace(/([:@{])id\b/g, `$1${name}`);
    const { text, order, params, marks } = handWritten(raw, dialect);
    const m = { ...inputOf({ dialect, params: params.map((name) => ({ name, type })), analysis: { outer: {}, rewritten: { sql: text, order, spans: [] } } }), raw, params, marks };
    const { code, query, module } = await imported(m);
    assert.equal(query.raw, raw);
    assert.equal(module.raw, raw);
    assert.equal(/, raw\);$/m.test(code), carried === true, code);
    if (dialect !== "clickhouse" && dialect !== "sqlserver") assert.equal(query.extend(limit(1)).extend(offset(1)).raw, raw);
    short += query[MODULE].params.filter((p) => typeof p !== "number" && p.length === 1).length;
  }
  assert.ok(short > 0, "some parameter is its name alone");
});
