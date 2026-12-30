import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { engine } from "../src/engine.ts";
import type { ModuleInput } from "../src/loader.ts";
import { withBases, type EngineType } from "../src/engine-type.ts";
import { jsonNumbers } from "../src/render.ts";
import { array, checked, field, my, pg, record } from "./descriptors.ts";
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
  const pair = record([field("a", pg("int4"))], "public.pair"), written = ["literalWriter", "orderedWriter", "rowOrder"];
  assert.deepEqual(await pieces([pair]), ["kindReader", "liveRows"]);
  // And so are a parameter's, wherever in it a row value is, which are asked for first.
  assert.deepEqual(await pieces([], [pair]), written);
  assert.deepEqual(await pieces([], [array(pair)]), ["arrayWriter", ...written]);
  assert.deepEqual(await pieces([], [{ type: array(record([field("p", pair)])), members: [{ written: "pair" }] }]), ["checkAny", "orderedWriter", "rowOrder", "rowsWriter", "writeJsonText"]);
  assert.deepEqual(await pieces([], [record([field("m", pg("money"))], "public.priced")]), ["literalWriter", "moneyCheck", "orderedWriter", "rowOrder"]);
  // An array of a domain over an array type is written as each element's own literal.
  const ints = withBases(array(array(pg("int4"), true, "public.ints"), true, "public._ints"), { "public.ints": "_int4" });
  assert.deepEqual(await pieces([], [{ type: ints }]), ["wholeArrayWriter"]);
  // A structured parameter is written by its members' checks, and its money after the session's locale is checked.
  const rows = (type: EngineType) => ({ type: array(record([field("amount", type)])), members: [{ written: "amount" }] });
  assert.deepEqual(await pieces([], [rows(pg("text"))]), ["checkText", "rowsWriter", "writeJsonText"]);
  assert.deepEqual(await pieces([], [rows(pg("money"))]), ["checkPlain", "moneyCheck", "rowsWriter", "writeJsonText"]);
  assert.deepEqual(await pieces([], [rows(array(pg("int8")))]), ["checkArray", "checkInteger", "rowsWriter", "writeJsonText"]);
  assert.deepEqual(await pieces([], [rows(pg("point"))]), ["checkAny", "rowsWriter", "writeJsonText"]);
  assert.deepEqual(await pieces([], [rows(pg("inet"))]), ["checkPlain", "rowsWriter", "writeJsonText"]);
  assert.deepEqual(await piecesOf({ dialect: "mysql", params: [{ name: "p", ...rows(my("set")) }] }), ["checkSet", "rowsWriter"]);
  assert.deepEqual(await piecesOf({ dialect: "mysql", params: [{ name: "p", ...rows({ kind: "geometry", label: "point" }) }] }), ["checkBytes", "rowsWriter"]);
  // A column a later one of its name hides from the row keeps its reader, which a Standard Query's columns hand over by place.
  assert.deepEqual(await piecesOf({ dialect: "postgres", columns: [{ name: "v", type: array(pg("int4")) }, { name: "v", type: pg("text") }] }), ["arrayReader", "readNumber"]);
});

test("the renderer and the emitted module agree on integer and dimension checks across JSON alternatives", async () => {
  const int = { type: "integer", format: "int64" };
  const small = { type: "integer", format: "int32", minimum: -2147483648, maximum: 2147483647 };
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
    // Beside a float under its own key or place a 64-bit integer is that number, one past 2^53 - 1 refused, and a BigInt anywhere else.
    { keys: [["v", "integer"], ["id", "bigint"]] },
    { keys: [["n", "integer"]], others: "bigint" },
    { items: false, elements: ["integer", "bigint"] },
    { keys: [["v", "bigint"]] },
    { items: "bigint", elements: ["integer"], flat: true },
    // Beside a smaller integer both are BigInts.
    { keys: [], others: "bigint" },
    { items: "bigint", flat: true },
    // The whole document tells an array of too many dimensions from the tuple that holds one.
    { either: [{ keys: [["v", { items: "bigint", flat: true }]] }], nested: [{ anyOf: [object({ v: { type: "array", items: int } }), object({ v: tuple })] }] },
    { either: [{ items: "bigint", flat: true }], nested: [{ anyOf: [{ type: "array", items: int }, { anyOf: [{ type: "array", items: int }, tuple] }] }] },
  ];
  assert.deepEqual(columns.map(({ type }) => jsonNumbers(type) ?? null), expected);
  assert.deepEqual(jsonNumbers(columns[0]!.type, "sqlite"), { keys: [["v", "integer"], ["id", "bigint"]] });
  const code = await codeOf({ dialect: "postgres", columns });
  assert.ok(code.includes(`read: [${expected.map((plan) => `/* @__PURE__ */ numbersReader(readJson, ${JSON.stringify(plan)}${JSON.stringify(plan).includes(`"nested"`) ? ", describes" : ""})`).join(", ")}]`), code);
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
  // A document that is a lone number is read as its own text, alone and as a jsonb[]'s element.
  const lone = { kind: "json", label: "jsonb", schema: { $schema: "https://json-schema.org/draft/2020-12/schema", anyOf: [{ type: "number", format: "decimal" }, { enum: ["NaN", "Infinity", "-Infinity"] }] } } as EngineType;
  assert.match((await emit("postgres", lone)).code, /numbersReader\(readExactJson, "decimal"\)/);
  assert.match((await emit("postgres", array(lone))).code, /numbersReader\(\/\* @__PURE__ \*\/ arrayReader\(readExactJson\), \{"items":"decimal"\}\)/);
  // A SQLite decimal is a number, inside a document too.
  assert.doesNotMatch((await emit("sqlite", doc, "decimal.js")).code, /numbersReader/i);
});

test("a module of an earlier reylo, and a file its generator wrote, say what to do rather than run", async () => {
  const pieces = (await import("../src/module.ts")) as unknown as Record<string, (def: object) => unknown>;
  for (const make of ["definePostgresQuery", "defineMysqlQuery", "defineSqliteQuery", "defineClickhouseQuery", "defineSqlserverQuery"]) {
    assert.throws(() => pieces[make]!({ source: "old.sql", sql: "select 1" }), /^TypeError: old\.sql: This query was written by another version of reylo: run reylo generate:typescript again/);
  }
});

test("a file written in another form is refused before it reads a value, and a form's pieces stay while it does", async () => {
  const pieces = await import("../src/module.ts");
  const { query, FORMAT } = pieces, recorded: { format: number; pieces: string[] } = JSON.parse(readFileSync(new URL("./module-format.json", import.meta.url), "utf8"));
  const statement = { dialect: "sqlite", sql: "select 1 as n", source: "old.sql", params: [], row: (v: readonly unknown[]) => ({ n: v[0] }) } as const;
  assert.equal(query(FORMAT, statement).source, "old.sql");
  for (const args of [[FORMAT + 1, statement], [FORMAT - 1, statement], [undefined, statement]]) {
    assert.throws(() => (query as (...args: unknown[]) => unknown)(...args), /^TypeError: old\.sql: This query was written by another version of reylo: run reylo generate:typescript again/);
  }
  assert.throws(() => (query as (...args: unknown[]) => unknown)(statement, "select 1 as n"), /This query was written by another version of reylo/);
  // The emitter writes the form this version reads.
  assert.match(await codeOf({ dialect: "postgres", columns: columnsOf([pg("int4")]) }), new RegExp(`query\\(${FORMAT}, \\{`));
  assert.equal(FORMAT, recorded.format);
  assert.deepEqual(Object.keys(pieces).filter((name) => name !== "FORMAT").sort(), recorded.pieces, "record a new piece in tests/module-format.json; for one renamed, removed or given another meaning, raise FORMAT in src/module.ts and engine/cli/src/ts_pieces.rs too");
});
