import { test } from "node:test";
import assert from "node:assert/strict";
import { Decimal } from "decimal.js";
import { planOf, type Codecs } from "../src/codecs.ts";
import type { Dialect, QueryDefinition } from "../src/definition.ts";
import { engine } from "../src/engine.ts";
import type { EngineType, JsonSchema } from "../src/engine-type.ts";
import { defineQuery } from "../src/index.ts";
import { compiledText, type ModuleInput } from "../src/loader.ts";
import { MODULE } from "../src/query-internals.ts";
import { jsonNumbers } from "../src/render.ts";
import type { Bound, Read, Statement, Write } from "../src/statement.ts";
import { columnKind } from "../src/values.ts";
import { array, checked, enumOf, field, lite, my, oneOf, pg, record } from "./descriptors.ts";
import { ROOT } from "./helpers.ts";

// A module a build step writes names each column's reader and each parameter's writer
// (engine/cli/src/ts_pieces.rs), and a query defined by hand resolves its own at run time
// (src/resolve*.ts). Here every type of every database goes through both, and each pair gives
// every value the same result or the same refusal, so neither choice can move without the other.

type Column = { name: string; type: EngineType; delimiter?: string; described?: string };
type Param = { name: string; type: EngineType; nullable?: boolean; delimiter?: string; schema?: JsonSchema; cast?: string; members?: { written: string }[]; bindLength?: number };
type Case = { dialect: Dialect; columns: Column[]; params: Param[]; codecs?: Codecs; allowNestedArrays?: boolean; analysis?: object };

const placeholder = (dialect: Dialect, i: number) => (dialect === "postgres" ? `$${i + 1}` : dialect === "sqlserver" ? `@P${i + 1}` : "?");

function inputOf({ dialect, columns, params, codecs = {}, allowNestedArrays = false, analysis = {} }: Case): ModuleInput {
  let sql = "select ";
  const marks = params.map((_, i): [number, number] => {
    const start = (sql += i ? ", " : "").length;
    return [start, (sql += placeholder(dialect, i)).length];
  });
  return {
    dialect, codecs, allowNestedArrays, sqlcommenter: true, source: "all.sql", raw: sql, params: params.map((p) => p.name), marks,
    analysis: { kind: "select", params, columns, cardinality: "many", readOnly: true, rewritten: { sql, order: params.map((p) => p.name), spans: [] }, diagnostics: [], unresolved: [], ...analysis } as unknown as ModuleInput["analysis"],
  };
}

/** The statement of the module the engine writes for `m`, imported. */
async function written(m: ModuleInput): Promise<Statement> {
  const { code } = await (await engine("postgres")).emit(m);
  const source = code.replace(`"reylo/module"`, JSON.stringify(new URL("src/module.ts", `file://${ROOT}/`).href)).replace(`"decimal.js"`, JSON.stringify(import.meta.resolve("decimal.js")));
  return (await import(`data:text/javascript,${encodeURIComponent(source)}`)).default[MODULE];
}

/** The statement the same analysis resolves to where it is written by hand. */
function byHand(m: ModuleInput): Statement {
  const { dialect, codecs, analysis } = m, columns = analysis.columns as unknown as Column[], params = analysis.params as unknown as Param[];
  const given = <T,>(name: string, value: T | undefined) => (value === undefined ? {} : { [name]: value });
  const plans = Object.fromEntries(columns.flatMap((c) => ((plan) => (plan === undefined ? [] : [[c.name, plan]]))(planOf(c.type, dialect, codecs))));
  const def = {
    dialect, sql: m.raw, text: compiledText(m), order: analysis.rewritten.order, params: m.params, marks: m.marks, source: m.source, sqlcommenter: m.sqlcommenter, nestedArrays: m.allowNestedArrays,
    columns: columns.map((c) => [c.name, columnKind(c.type, dialect), ...(dialect === "clickhouse" ? [c.described] : c.delimiter ? [c.delimiter] : [])]),
    nonFinite: columns.map((c) => jsonNumbers(c.type, dialect, codecs) ?? null),
    codecs: plans, libraries: { decimal: Decimal },
    inputs: Object.fromEntries(params.map(({ name, nullable, ...p }) => [name, { ...p, nullable: nullable === true, ...given("codec", planOf(p.type, dialect, codecs, true)) }])),
    cardinality: ({ none: "none", one: "one", at_most_one: "maybeOne", many: "many" } as Record<string, string>)[analysis.cardinality], readOnly: analysis.readOnly,
    ...given("key", analysis.key), ...given("ordered", analysis.ordered), ...given("outer", analysis.outer), ...given("value", analysis.value), ...given("structured", analysis.structured), ...given("sqlMode", analysis.sqlMode),
  };
  return (defineQuery(def as unknown as QueryDefinition) as unknown as Record<symbol, Statement>)[MODULE as symbol]!;
}

const list = (a: readonly unknown[] | undefined, length: number) => Array.from({ length }, (_, i) => a?.[i]);
/** What a statement says beside its functions. */
const said = (q: Statement, columns: number) => ({
  dialect: q.dialect, sql: q.sql, source: q.source, bare: q.bare, count: q.count, readOnly: q.readOnly, key: q.key, ordered: q.ordered, names: q.names, bigints: q.bigints, sqlMode: q.sqlMode,
  outer: q.count === undefined ? q.outer : undefined,
  marks: q.dialect === "mysql" ? q.marks : undefined,
  row: q.row?.(Array.from({ length: columns }, (_, i) => i)),
  params: q.params.map((p) => (typeof p === "number" ? p : [p[0], p[1] ?? 0, p[2] !== undefined])),
  oids: list(q.oids, columns), columns: list(q.columns, columns), declare: list(q.declare, q.params.length), read: list(q.read, columns).map((r) => r !== undefined),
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
  "null", "[1,2]", '{"a": 1.10, "n": 9007199254740993}', '{"d":"2026-01-02"}', "[1.5,\"NaN\"]",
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
function writes(name: string, a: Write | undefined, b: Write | undefined) {
  for (const v of VALUES) {
    const of = (write: Write | undefined) => {
      const on = bound();
      return [outcome(() => (write ? write(v, "p", on) : v)), on];
    };
    assert.deepEqual(of(a), of(b), `${name} writing ${String(JSON.stringify(v, (_, x) => (typeof x === "bigint" ? `${x}n` : x)))}`);
  }
}

async function agree(of: Case) {
  const m = inputOf(of), a = await written(m), b = byHand(m), columns = of.columns.length;
  assert.deepEqual(said(a, columns), said(b, columns));
  const shown = (type: EngineType) => `${of.dialect} ${JSON.stringify(type).slice(0, 160)}`;
  // Postgres hands over text alone, and every other database's drivers JavaScript values.
  const values = of.dialect === "postgres" ? TEXTS : HANDED;
  of.columns.forEach((c, i) => reads(shown(c.type), a.read?.[i], b.read?.[i], values));
  if (a.live) {
    const fields = of.columns.map((c, i) => ({ name: c.name, oid: 20000 + i }));
    const [x, y] = [await a.live(a, {}, fields, async () => []), await b.live!(b, {}, fields, async () => [])];
    of.columns.forEach((c, i) => reads(`${shown(c.type)}, live`, x.read[i], y.read[i], values));
  }
  const writer = (q: Statement, i: number) => (q.params[i] as readonly unknown[])[2] as Write | undefined;
  of.params.forEach((p, i) => writes(shown(p.type), writer(a, i), writer(b, i)));
}

const columnsOf = (types: EngineType[]): Column[] => types.map((type, i) => ({ name: `c${i}`, type, ...(type.kind === "array" && (type.element.type as { label?: string }).label === "box" ? { delimiter: ";" } : {}) }));
/** Each type as a parameter the statement takes null for, and as one it doesn't. */
const paramsOf = (types: EngineType[]): Param[] => columnsOf(types).flatMap(({ name, ...c }) => [{ name: `${name}n`, ...c, nullable: true }, { name: `${name}s`, ...c }]);

const document = checked({ type: "object", properties: { a: { type: "number", format: "decimal" }, n: { type: "integer", format: "int64" }, d: { type: "string", format: "date" } }, additionalProperties: false });
const pair = record([field("a", pg("int4"), true), field("b", array(pg("int4")), true)], "public.pair");
const POSTGRES = [
  ..."bool int2 int4 int8 oid float4 float8 numeric text varchar bytea uuid date timestamp timestamptz time timetz interval json jsonb xml point line lseg box path polygon circle int4range int8range numrange tstzrange daterange int4multirange bit macaddr inet vector halfvec sparsevec hstore geometry citext money tsvector mood".split(" ").map(pg),
  { kind: "decimal", precision: 5, min_scale: 2, max_scale: 2, nan: true, label: "numeric" } as EngineType,
  enumOf("public.mood", ["ok", "sad"]), document, pair, record([field("a", pg("timestamptz")), field("b", pg("jsonb")), field("m", pg("money"))], "public.event"),
  { kind: "unknown" } as EngineType, { kind: "never" } as EngineType, oneOf(pg("int4"), pg("text")), oneOf(pg("int8"), pg("numeric")),
];
const arraysOf = (types: EngineType[]) => types.filter((t) => t.kind !== "unknown" && t.kind !== "union").map((t) => array(t, true, `_${(t as { label?: string }).label ?? "of"}`));

test("Postgres: each type's reader and writer are the ones a query defined by hand gets, alone, in an array and in an array of a domain over one", async () => {
  for (const types of [POSTGRES, arraysOf(POSTGRES), arraysOf(arraysOf(POSTGRES))]) {
    for (const allowNestedArrays of [false, true]) await agree({ dialect: "postgres", columns: columnsOf(types), params: paramsOf(types), allowNestedArrays });
    // Without a row value, a statement reads nothing off the live database.
    const plain = types.filter((t) => !JSON.stringify(t).includes(`"public.pair"`) && !JSON.stringify(t).includes(`"public.event"`));
    await agree({ dialect: "postgres", columns: columnsOf(plain), params: [] });
  }
});

test("MySQL, SQLite and SQL Server: each type's reader and writer are the ones a query defined by hand gets", async () => {
  const mysql = [
    ..."tinyint tinyint(1) smallint int bigint float double decimal varchar char text varbinary blob date datetime timestamp time json set".split(" ").map((name) => my(name)),
    my("bit", 1), my("bit", 8), my("bit", 64), my("bit"), oneOf({ kind: "boolean" }, my("bit", 8)), oneOf({ kind: "boolean" }, my("bit")), oneOf(my("datetime"), my("timestamp")), oneOf(my("int"), my("varchar")),
    { kind: "integer", bits: 16, label: "year" } as EngineType, { kind: "integer", bits: 64, unsigned: true, label: "bigint unsigned" } as EngineType, enumOf("enum", ["a", "b"]),
    { kind: "array", distinct: true, element: { type: { kind: "enum", type: { kind: "string" }, values: [{ value: "c" }, { value: "a" }] } }, label: "set" } as EngineType,
    { kind: "array", element: { type: { kind: "float", exponent_bits: 8, mantissa_bits: 23 } }, label: "vector" } as EngineType, { kind: "geometry", model: "planar", label: "geometry" } as EngineType, document, { kind: "unknown" } as EngineType, { kind: "never" } as EngineType, oneOf(my("datetime"), my("date")),
  ];
  await agree({ dialect: "mysql", columns: columnsOf(mysql), params: paramsOf(mysql), analysis: { sqlMode: { backslashEscapes: false, ansiQuotes: false } } });
  const sqlite = [
    ..."integer int8 real text blob numeric number bool".split(" ").map(lite), { kind: "json" } as EngineType, document, { kind: "date", label: "DATE" } as EngineType, { kind: "datetime", label: "DATETIME" } as EngineType,
    { kind: "enum", type: lite("integer"), values: [{ value: "1" }, { value: "2" }] } as EngineType, enumOf("status", ["a", "b"]), oneOf(lite("integer"), lite("text")), oneOf(lite("text"), lite("blob")), oneOf(lite("int8"), lite("real")), { kind: "unknown" } as EngineType, { kind: "never" } as EngineType,
  ];
  await agree({ dialect: "sqlite", columns: columnsOf(sqlite), params: paramsOf(sqlite) });
  await agree({ dialect: "sqlite", columns: columnsOf(["integer", "text"].map(lite)), params: [] });
  await agree({ dialect: "sqlite", columns: [], params: [], analysis: { cardinality: "none" } });
  const mssql: EngineType[] = [
    { kind: "integer", bits: 32, label: "int" }, { kind: "integer", bits: 64, label: "bigint" }, { kind: "integer", bits: 8, unsigned: true, label: "tinyint" }, { kind: "boolean", label: "bit" }, { kind: "decimal", precision: 10, min_scale: 2, max_scale: 2, label: "decimal" }, { kind: "decimal", precision: 19, min_scale: 4, max_scale: 4, label: "money" },
    { kind: "float", exponent_bits: 11, mantissa_bits: 52, label: "float" }, { kind: "string", encoding: "UTF-16", size: { max: 20 }, label: "nvarchar" }, { kind: "string", encoding: "windows-1252", size: { max: 20 }, label: "varchar" }, { kind: "bytes", size: { max: 20 }, label: "varbinary" }, { kind: "uuid", label: "uniqueidentifier" },
    { kind: "date", label: "date" }, { kind: "time", tick: "1/10000000", label: "time" }, { kind: "datetime", tick: "1/1000", label: "datetime2" }, { kind: "zoned_datetime", tick: "1/10000000", label: "datetimeoffset" }, { kind: "json" }, { kind: "unknown" },
  ] as EngineType[];
  await agree({ dialect: "sqlserver", columns: columnsOf(mssql), params: paramsOf(mssql).map((p) => ((p.type as { label?: string }).label === "nvarchar" ? { ...p, bindLength: 7 } : p)) });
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

test("a statement's row, cardinality, key, order, clauses and names are the same in both", async () => {
  const two = columnsOf([pg("int4"), pg("text")]);
  await agree({ dialect: "postgres", columns: two, params: [], analysis: { key: ["c0"], ordered: true, outer: { order: true, end: 5 } } });
  for (const cardinality of ["none", "one", "at_most_one"]) await agree({ dialect: "postgres", columns: cardinality === "none" ? [] : two, params: [], analysis: { cardinality, readOnly: false } });
  await agree({ dialect: "postgres", columns: [{ name: "?column?", type: pg("int8") }], params: [], analysis: { value: true, cardinality: "one" } });
  // Of two columns of one name, the row holds the last one's value.
  await agree({ dialect: "postgres", columns: [{ name: "v", type: array(pg("int4")) }, { name: "__proto__", type: pg("int4") }, { name: "v", type: pg("jsonb") }], params: [] });
});
