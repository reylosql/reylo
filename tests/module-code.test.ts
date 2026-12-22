import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { engine } from "../src/engine.ts";
import type { ModuleInput } from "../src/loader.ts";
import { withBases, type EngineType } from "../src/engine-type.ts";
import { jsonNumbers } from "../src/render.ts";
import { array, checked, field, pg, record } from "./descriptors.ts";
import { codeOf, columnsOf, inputOf, piecesOf, type Param } from "./emitted.ts";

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

/** The pieces a Postgres statement of these columns and parameters imports. */
const pieces = (columns: EngineType[], params: (EngineType | Omit<Param, "name">)[] = [], allowNestedArrays = false) =>
  piecesOf({ dialect: "postgres", allowNestedArrays, columns: columnsOf(columns), params: params.map((p, i) => ({ name: `p${i}`, ...("type" in p ? p : { type: p }) })) });

test("a Postgres module imports the piece each of its columns and parameters needs, and no other", async () => {
  // Text of the server's own, and a value a driver binds as it is, need none.
  assert.deepEqual(await pieces([pg("text"), pg("uuid"), pg("numeric")], [pg("int4"), pg("text"), pg("bool"), pg("uuid")]), []);
  const both: [type: string, read: string, write: string | undefined][] = [
    ["int4", "readNumber", undefined], ["int8", "readInt8", undefined], ["bool", "readBool", undefined], ["float8", "readNumber", "writeFloat"], ["bytea", "readBytes", "writeBytes"], ["jsonb", "readJson", "writeJsonText"],
    ["date", "readDate", "writeDate"], ["timestamptz", "readTimestamptz", "writeTimestamptz"], ["interval", "readInterval", "writeInterval"], ["hstore", "kindReader", "writeHstore"], ["point", "kindReader", "literalWriter"], ["int4range", "kindReader", "literalWriter"], ["money", "kindReader", "writeMoney"],
  ];
  for (const [type, read, write] of both) {
    // A money's parameter is read by the session's locale, which is checked first.
    const written = [...(write ? [write] : []), ...(type === "money" ? ["moneyCheck"] : [])].sort();
    assert.deepEqual(await pieces([pg(type)]), [read], type);
    assert.deepEqual(await pieces([], [pg(type)]), written, `a ${type} parameter`);
    const element = read === "kindReader" ? [] : [read];
    assert.deepEqual((await pieces([array(pg(type))])).filter((p) => p !== "kindReader"), ["arrayReader", ...element].filter((p) => read !== "kindReader" || p !== "arrayReader").sort(), `${type}[]`);
    assert.deepEqual(await pieces([], [array(pg(type))]), ["arrayWriter", ...written].sort(), `a ${type}[] parameter`);
  }
  // A row value's fields are in the live database's order.
  assert.deepEqual(await pieces([record([field("a", pg("int4"))], "public.pair")]), ["kindReader", "liveRows"]);
  // An array of a domain over an array type is written as each element's own literal.
  const ints = withBases(array(array(pg("int4"), true, "public.ints"), true, "public._ints"), { "public.ints": "_int4" });
  assert.deepEqual(await pieces([], [{ type: ints }]), ["wholeArrayWriter"]);
  // A structured parameter is written by its members' checks, and its money after the session's locale is checked.
  const rows = (type: EngineType) => ({ type: array(record([field("amount", type)])), members: [{ written: "amount" }] });
  assert.deepEqual(await pieces([], [rows(pg("text"))]), ["checkText", "rowsWriter", "writeJsonText"]);
  assert.deepEqual(await pieces([], [rows(pg("money"))]), ["checkPlain", "moneyCheck", "rowsWriter", "writeJsonText"]);
  assert.deepEqual(await pieces([], [rows(array(pg("int8")))]), ["checkArray", "checkInteger", "rowsWriter", "writeJsonText"]);
  assert.deepEqual(await pieces([], [rows(pg("point"))]), ["checkAny", "rowsWriter", "writeJsonText"]);
  // A column a later one of its name hides from the row keeps its reader, which a Standard Query's columns hand over by place.
  assert.deepEqual(await piecesOf({ dialect: "postgres", columns: [{ name: "v", type: array(pg("int4")) }, { name: "v", type: pg("text") }] }), ["arrayReader", "readNumber"]);
});

test("the renderer and the emitted module agree on integer and dimension checks across JSON alternatives", async () => {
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
  const code = await codeOf({ dialect: "postgres", columns });
  assert.ok(code.includes(`read: [${expected.map((plan) => `/* @__PURE__ */ numbersReader(readJson, ${JSON.stringify(plan)}${JSON.stringify(plan).includes(`"nested"`) ? ", matchesSchema" : ""})`).join(", ")}]`), code);
});

test("a module's plan names each decimal inside a document, read as a decimal column is, and under js.codecs.decimal imports the codec's run time and library for it", async () => {
  const doc = { kind: "json", label: "json", schema: { $schema: "https://json-schema.org/draft/2020-12/schema", type: "object", properties: { n: { anyOf: [{ type: "number", format: "decimal" }, { enum: ["NaN", "Infinity", "-Infinity"] }] } }, required: ["n"], additionalProperties: false } } as EngineType;
  const emit = async (dialect: "postgres" | "sqlite", type: EngineType, decimal?: "decimal.js") =>
    (await engine("postgres")).emit(inputOf({ dialect, columns: [{ name: "doc", type }], codecs: decimal ? { decimal } : {} }));
  const plain = await emit("postgres", doc);
  assert.match(plain.code, /numbersReader\(readExactJson, \{"keys":\[\["n","decimal"\]\]\}\)/);
  assert.deepEqual(plain.libraries, []);
  assert.doesNotMatch(plain.code, /coded|codecRuntime|decimal\.js/);
  const coded = await emit("postgres", doc, "decimal.js");
  assert.match(coded.code, /^import ReyloDecimal from "decimal\.js";$/m);
  assert.match(coded.code, /codedNumbersReader\(readExactJson, \{"keys":\[\["n","decimal:decimal\.js"\]\]\}, \{ decimal: ReyloDecimal \}\)/);
  assert.deepEqual(coded.libraries, ["decimal.js"]);
  // A document that is a lone number, alone or as a jsonb[]'s element, is that JSON number: nothing to read.
  const lone = { kind: "json", label: "jsonb", schema: { $schema: "https://json-schema.org/draft/2020-12/schema", anyOf: [{ type: "number", format: "decimal" }, { enum: ["NaN", "Infinity", "-Infinity"] }] } } as EngineType;
  for (const type of [lone, array(lone)]) assert.doesNotMatch((await emit("postgres", type)).code, /numbersReader/i);
  // A SQLite decimal is a number, inside a document too.
  assert.doesNotMatch((await emit("sqlite", doc, "decimal.js")).code, /numbersReader/i);
});

test("a module of an earlier reylo, and a file its generator wrote, say what to do rather than run", async () => {
  const pieces = (await import("../src/module.ts")) as unknown as Record<string, (def: object) => unknown>;
  for (const make of ["definePostgresQuery", "defineMysqlQuery", "defineSqliteQuery", "defineClickhouseQuery", "defineSqlserverQuery"]) {
    assert.throws(() => pieces[make]!({ source: "old.sql", sql: "select 1" }), /^TypeError: old\.sql: This query was written by an earlier version of reylo: run reylo generate:typescript again/);
  }
});
