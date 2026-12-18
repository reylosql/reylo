import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { engine } from "../src/engine.ts";
import type { ModuleInput } from "../src/loader.ts";
import { withBases, type EngineType } from "../src/engine-type.ts";
import { jsonNumbers } from "../src/render.ts";
import { array, checked, field, pg, record } from "./descriptors.ts";

// Statements' analyses as the engine gave them, each with the project's settings, and the module a
// build step wrote for it, held character for character: Postgres with a decimal codec and its
// library, a JSON column that may hold NaN, a lone value, a structured insert, and a total order
// with nested arrays and no sqlcommenter comment; MySQL's structured insert with the lists it
// writes again, and a cast beside a typed JSON parameter; SQLite.
const FIXTURES: { name: string; input: ModuleInput; code: string }[] = JSON.parse(readFileSync(new URL("./module-code.json", import.meta.url), "utf8"));

test("a module is its imports, its exports and its query's definition, each field written as it was", async () => {
  const eng = await engine("postgres");
  assert.equal(FIXTURES.length, 8);
  for (const { name, input, code } of FIXTURES) {
    const emitted = await eng.emit(input);
    assert.equal(emitted.code, code, name);
  }
});

test("a Postgres module imports its rarer types where a column or a parameter holds one, a structured parameter's money included, and nowhere else", async () => {
  const eng = await engine("postgres");
  const template = FIXTURES.find((f) => f.name.startsWith("postgres"))!.input;
  const typed = async (columns: EngineType[], params: { type: EngineType; members?: { written: string }[] }[] = []) =>
    (await eng.emit({ ...template, codecs: {}, analysis: { ...template.analysis, columns: columns.map((type, i) => ({ name: `c${i}`, type })), params: params.map((p, i) => ({ name: `p${i}`, ...p })) } as ModuleInput["analysis"] })).typed;
  for (const name of ["point", "box", "int4range", "int4multirange", "money", "hstore"]) {
    assert.equal(await typed([pg(name)]), true, name);
    assert.equal(await typed([array(pg(name))]), true, `${name}[]`);
    assert.equal(await typed([], [{ type: pg(name) }]), true, `a ${name} parameter`);
  }
  assert.equal(await typed([record([field("a", pg("int4"))])]), true, "a row value");
  for (const name of ["int4", "text", "timestamptz", "interval", "jsonb", "bytea", "uuid", "numeric"]) assert.equal(await typed([pg(name)], [{ type: pg(name) }]), false, name);
  // An array of a domain over an array type is read without them, and written as each element's literal with them.
  const ints = withBases(array(array(pg("int4"), true, "public.ints"), true, "public._ints"), { "public.ints": "_int4" });
  assert.equal(await typed([ints]), false);
  assert.equal(await typed([], [{ type: ints }]), true);
  // One over box[], whose elements a semicolon separates, is read as text, and still written as each element's literal.
  const boxes = withBases(array(array(pg("box"), true, "public.boxes"), true, "public._boxes"), { "public.boxes": "_box" });
  assert.equal(await typed([boxes]), false);
  assert.equal(await typed([], [{ type: boxes }]), true);
  // A structured parameter is written by checks, but its money is checked against the session's locale first.
  const rows = (type: EngineType) => [{ type: array(record([field("amount", type)])), members: [{ written: "amount" }] }];
  assert.equal(await typed([], rows(pg("money"))), true);
  assert.equal(await typed([], rows(pg("text"))), false);
});

test("a module imports each piece its parameters and columns need, and no other: the value checks by its parameters' kinds, and the hold of an array column to its dimensions", async () => {
  const eng = await engine("postgres");
  const template = FIXTURES.find((f) => f.name.startsWith("postgres"))!.input;
  const of = async (columns: EngineType[], params: EngineType[] = [], dialect: ModuleInput["dialect"] = "postgres", allowNestedArrays = false) =>
    (await eng.emit({ ...template, dialect, allowNestedArrays, codecs: {}, analysis: { ...template.analysis, columns: columns.map((type, i) => ({ name: `c${i}`, type })), params: params.map((type, i) => ({ name: `p${i}`, type })) } as ModuleInput["analysis"] })).pieces.filter((p) => /Check$|^arrayDimensions$/.test(p));
  assert.deepEqual(await of([pg("int4")], [pg("int4"), pg("text")]), []);
  assert.deepEqual(await of([array(pg("int4"))]), ["arrayDimensions"]);
  assert.deepEqual(await of([array(pg("int4"))], [], "postgres", true), [], "under allow_nested_arrays an array of no JSON nests freely");
  assert.deepEqual(await of([array(pg("jsonb"))], [], "postgres", true), ["arrayDimensions"]);
  // A column a later one of its name replaces is never returned, so its array is held to nothing; the last one's is.
  const shadow = async (columns: [string, EngineType][]) =>
    (await eng.emit({ ...template, dialect: "postgres", allowNestedArrays: false, codecs: {}, analysis: { ...template.analysis, columns: columns.map(([name, type]) => ({ name, type })), params: [] } as ModuleInput["analysis"] })).pieces.includes("arrayDimensions");
  assert.equal(await shadow([["v", array(pg("int4"))], ["v", pg("int4")]]), false, "an array a later column of its name hides");
  assert.equal(await shadow([["v", pg("int4")], ["v", array(pg("int4"))]]), true, "the last column of its name, an array");
  assert.deepEqual(await of([], [pg("timestamptz")]), ["timeCheck"]);
  assert.deepEqual(await of([], [array(pg("date"))]), ["timeCheck"]);
  assert.deepEqual(await of([], [pg("bytea")]), ["binaryCheck"]);
  assert.deepEqual(await of([], [pg("float8")]), ["nonFiniteCheck"]);
  assert.deepEqual(await of([], [pg("numeric")]), ["nonFiniteCheck"]);
});

test("a Postgres module with an array column and no hold of its dimensions is refused when it's defined, before its statement can run", async () => {
  const { definePostgresQuery } = await import("../src/index.ts");
  const { pgDriver } = await import("../src/decode.ts");
  const def = { sql: "insert into t (tags) values ('{a}') returning tags", params: [], cardinality: "one" as const, columns: [["tags", "text[]"]] as const, readers: {}, drivers: [pgDriver], source: "t.sql" };
  assert.throws(() => definePostgresQuery(def as never), { name: "TypeError", message: /^t\.sql: This query needs arrayDimensions, which holds each array column to its dimensions, which its module doesn't pass/ });
  // Under allow_nested_arrays, an array of no JSON nests freely and needs none.
  definePostgresQuery({ ...def, nestedArrays: true } as never);
  // Nor does an array a later column of its name hides.
  definePostgresQuery({ ...def, columns: [["tags", "text[]"], ["tags", "text"]] } as never);
});

test("the renderer and the emitted module agree on integer and dimension checks across JSON alternatives", async () => {
  const template = FIXTURES.find((f) => f.name.startsWith("postgres"))!.input;
  const int = { type: "integer", format: "int64" };
  const small = { type: "integer", format: "int32" };
  const float = { type: "number", format: "double" };
  const object = (properties: object) => ({ type: "object", properties, additionalProperties: false });
  const pair = (v: object) => ({ type: "array", prefixItems: [v, int], items: false });
  const tuple = { type: "array", prefixItems: [{ type: "array", prefixItems: [{ type: "string" }], items: false }], items: false };
  const either = (a: object, b: object) => checked({ anyOf: [a, b] });
  const columns = [
    either(object({ v: int, id: int }), object({ v: float })),
    either({ type: "object", additionalProperties: int }, object({ n: float })),
    either(pair(int), { type: "array", prefixItems: [float, { type: "string" }], items: false }),
    either(object({ v: int }), object({ n: float })),
    either({ type: "array", items: int }, { type: "array", prefixItems: [float], items: false }),
    either({ type: "object", additionalProperties: int }, object({ n: small })),
    either({ type: "array", items: int }, { type: "array", prefixItems: [small], items: false }),
    either(object({ v: { type: "array", items: int } }), object({ v: tuple })),
    either({ type: "array", items: int }, { anyOf: [{ type: "array", items: int }, tuple] }),
  ].map((type, i) => ({ name: `c${i}`, type }));
  const expected = [
    { keys: [["id", "integer"]] },
    { keys: [["n", null]], others: "integer" },
    { items: false, elements: [null, "integer"] },
    { keys: [["v", "integer"]] },
    { items: "integer", flat: true, elements: [null] },
    { keys: [], others: "integer" },
    { items: "integer", flat: true },
    { keys: [["v", { items: "integer", flat: true, nested: [tuple] }]] },
    { items: "integer", flat: true, nested: [tuple] },
  ];
  assert.deepEqual(columns.map(({ type }) => jsonNumbers(type) ?? null), expected);
  assert.deepEqual(jsonNumbers(columns[0]!.type, "sqlite"), { keys: [["v", "integer"], ["id", "integer"]] });
  const { code } = await (await engine("postgres")).emit({ ...template, codecs: {}, analysis: { ...template.analysis, columns, params: [] } as ModuleInput["analysis"] });
  assert.ok(code.includes(`nonFinite: ${JSON.stringify(expected)}, jsonNumbers`), code);
});

test("a module's plan names each decimal inside a document, read as a decimal column is, and under js.codecs.decimal imports the codec's run time and library for it", async () => {
  const template = FIXTURES.find((f) => f.name.startsWith("postgres"))!.input;
  const doc = { kind: "json", label: "json", schema: { $schema: "https://json-schema.org/draft/2020-12/schema", type: "object", properties: { n: { anyOf: [{ type: "number", format: "decimal" }, { enum: ["NaN", "Infinity", "-Infinity"] }] } }, required: ["n"], additionalProperties: false } } as EngineType;
  const emit = async (dialect: ModuleInput["dialect"], codecs: object) => (await engine(dialect)).emit({ ...template, dialect, codecs, analysis: { ...template.analysis, columns: [{ name: "doc", type: doc }], params: [] } as ModuleInput["analysis"] });
  const plain = await emit("postgres", {});
  assert.match(plain.code, /nonFinite: \[\{"keys":\[\["n","decimal"\]\]\}\], jsonNumbers/);
  assert.deepEqual([plain.coded, plain.libraries], [false, []]);
  const coded = await emit("postgres", { decimal: "decimal.js" });
  assert.match(coded.code, /nonFinite: \[\{"keys":\[\["n","decimal:decimal\.js"\]\]\}\]/);
  assert.deepEqual([coded.coded, coded.libraries], [true, ["decimal.js"]]);
  assert.match(coded.code, /libraries: \{ decimal: ReyloDecimal \}, codecRuntime/);
  // A document that is a lone number, alone or as a jsonb[]'s element, is that JSON number: nothing to read.
  const lone = { kind: "json", label: "jsonb", schema: { $schema: "https://json-schema.org/draft/2020-12/schema", anyOf: [{ type: "number", format: "decimal" }, { enum: ["NaN", "Infinity", "-Infinity"] }] } } as EngineType;
  for (const type of [lone, array(lone)]) {
    const emitted = await (await engine("postgres")).emit({ ...template, codecs: {}, analysis: { ...template.analysis, columns: [{ name: "doc", type }], params: [] } as ModuleInput["analysis"] });
    assert.doesNotMatch(emitted.code, /nonFinite: \[/);
  }
  // A SQLite decimal is a number, inside a document too.
  assert.doesNotMatch((await emit("sqlite", { decimal: "decimal.js" })).code, /nonFinite: \[/);
});
