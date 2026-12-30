import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import type { Codecs } from "../src/codecs.ts";
import type { EngineType } from "../src/engine.ts";
import { analysisWithNestedArrays } from "../src/engine-type.ts";
import { describes } from "../src/json-schema.ts";
import { jsonNumbers, orNull, renderParamType, renderType } from "../src/render.ts";
import { codedNumbersReader } from "../src/pieces.ts";
import { columnKind, DecodeError, exactJson, needsReading, numbersInJson, readJson, readsExactly, type Dialect, type JsonNumbers } from "../src/values.ts";
import { array, built, checked, enumOf, field, lite, my, oneOf, pg, places, record } from "./descriptors.ts";

// A table's row type as the engine renders it once the catalog gave its columns.
const users: EngineType = record([field("id", pg("int8")), field("seen", pg("timestamptz"), true), field("tags", array(pg("text")), true), field("mood", enumOf("public.mood", ["ok", "sad"]))], "public.users");

/** An integer's JSON Schema inside a document, as the engine writes it: its width's format, and its bounds where a double holds them. */
const int4 = { type: "integer", format: "int32", minimum: -2147483648, maximum: 2147483647 };
const int8 = { type: "integer", format: "int64" };

/** An object of `properties`, every key required but `optional`'s, and no other key, as the engine writes a built object's schema. */
const object = (properties: Record<string, unknown>, optional: string[] = []) => ({ type: "object", properties, required: Object.keys(properties).filter((k) => !optional.includes(k)), additionalProperties: false });

/** The object a statement builds of `fields`, none of which may be null. */
const row = (fields: Record<string, EngineType>) => record(Object.entries(fields).map(([name, type]) => field(name, type)));
/** An array of Postgres's own, which it writes with as many levels as its value has. */
const own = (element: EngineType, nullable = false) => array(element, nullable, "_own");
/** A constant the statement writes. */
const literal = (value: string, type: EngineType = { kind: "string" }) => ({ kind: "literal", type, value }) as EngineType;
const any: EngineType = { kind: "json" };

const onWire = `{ id: bigint; seen: string | null; tags: (string | null)[] | null; mood: "ok" | "sad" }`;

test("a composite is an object of its fields, each as a column of its type is, and a parameter takes the same object", () => {
  assert.equal(renderType(users, "postgres"), onWire);
  assert.equal(renderType(array(users), "postgres"), `(${onWire} | null)[]`);
  assert.equal(renderParamType(users, "postgres"), `{ id: number | bigint | string; seen: string | null; tags: (string | null)[] | null; mood: "ok" | "sad" }`);
  // A row whose fields are not known stays the text Postgres prints.
  assert.equal(renderType(pg("record"), "postgres"), "string");
});

test("a row value with two fields of one name is an object of the last, as .run() returns it, and a parameter takes the same object", () => {
  // `select s from (select 1 as a, 'x'::text as a) s` returns `{ s: { a: "x" } }`.
  const twice = record([field("a", pg("int4")), field("a", pg("text"))]);
  assert.equal(renderType(twice, "postgres"), "{ a: string }");
  assert.equal(renderParamType(twice, "postgres"), "{ a: string }");
  const tuple = record([field("a", { kind: "integer", bits: 32 }), field("a", { kind: "string" })]);
  assert.equal(renderType(tuple, "clickhouse"), "{ a: string }");
  assert.equal(renderParamType(tuple, "clickhouse"), "{ a: string }");
});

test("a document is what a statement wrote into it: a composite inside one an object of its fields, each as a column of its type is", () => {
  // `json_build_object('author', u, 'posts', json_agg(u), 'n', count(*))`.
  const inJson = `{ id: bigint; seen: string | null; tags: (string | null)[] | null; mood: "ok" | "sad" }`;
  const doc = built(record([field("author", users), field("posts", array(users), true), field("n", pg("int8"))]));
  assert.equal(renderType(doc, "postgres"), `{ author: ${inJson}; posts: (${inJson} | null)[] | null; n: bigint }`);
  // A primitive takes its own literals beside it, and no other member of a union of them.
  assert.equal(renderType(checked({ type: "array", items: { anyOf: [{ type: "string" }, { enum: ["auto", 1] }] } }), "postgres"), '(string | "auto" | 1)[]');
});

test("one type per SQL type, on every driver: what the run time returns (src/values.ts)", () => {
  const wire = (name: string) => renderType(pg(name), "postgres");
  assert.deepEqual(["bool", "int2", "int4", "oid", "float4", "float8"].map((n) => wire(n)), ["boolean", "number", "number", "number", "number", "number"]);
  assert.equal(wire("int8"), "bigint");
  assert.deepEqual(["numeric", "money", "date", "timestamp", "timestamptz", "time", "timetz", "interval", "uuid", "text"].map((n) => wire(n)), Array(10).fill("string"));
  assert.equal(wire("bytea"), "Uint8Array");
  assert.equal(renderType({ kind: "json" }), "Json");
  // Every other type is its text: Reylo owns every oid, so no driver parses one.
  assert.deepEqual(["xid", "void", "record", "tsvector", "citext"].map((n) => wire(n)), Array(5).fill("string"));
  // An array of each, an enum's labels, a row value's array its text.
  assert.equal(renderType(array(pg("timestamptz"))), "(string | null)[]");
  assert.equal(renderType(array(pg("int8"))), "(bigint | null)[]");
  assert.equal(renderType(array(enumOf("public.mood", ["ok", "sad"]))), `("ok" | "sad" | null)[]`);
  // MySQL's: a BIGINT a BigInt, a DECIMAL its text, a DATETIME, a TIMESTAMP, a DATE and a TIME
  // their text, a BIT its bytes, and a truth value (a TINYINT(1), a BIT(1), a comparison) a boolean.
  const mysql = (t: EngineType) => renderType(t, "mysql");
  assert.equal(mysql(my("bigint")), "bigint");
  assert.deepEqual(["decimal", "datetime", "timestamp", "date", "time", "varchar"].map((n) => mysql(my(n))), Array(6).fill("string"));
  assert.equal(mysql(my("bit", 8)), "Uint8Array");
  assert.equal(mysql(my("tinyint(1)")), "boolean");
  assert.equal(mysql(my("bit", 1)), "boolean");
  assert.equal(mysql({ kind: "boolean" }), "boolean");
});

test("a union is either", () => {
  // What MySQL answers with by what is bound for a placeholder: a BIGINT is a BigInt, a DOUBLE a
  // number; an INT a temporary table may widen to a BIGINT is a BigInt either way.
  assert.equal(renderType(oneOf(my("bigint"), my("double")), "mysql"), "bigint | number");
  assert.equal(renderType(oneOf(my("bigint"), my("int")), "mysql"), "bigint");
  assert.equal(renderType(oneOf(my("double"), my("decimal")), "mysql"), "number | string");
  assert.equal(renderType(oneOf(my("date"), my("datetime")), "mysql"), "string");
  assert.equal(renderType(array(oneOf(my("double"), my("decimal"))), "mysql"), "(number | string | null)[]");
  // A truth value a document may hold as `true` or as 1.
  assert.equal(renderType(checked({ type: "array", items: { anyOf: [{ type: "boolean" }, int8, { type: "null" }] } }), "mysql"), "(boolean | bigint | null)[]");
  // A ClickHouse Variant is whichever of its types its value has, each as a column of that type
  // is, an array among them; one member of no known type leaves any value.
  const bytes = array({ kind: "integer", bits: 8, unsigned: true }, false);
  assert.equal(renderType(oneOf(bytes, { kind: "string" }), "clickhouse"), "number[] | string");
  assert.equal(renderType(oneOf(bytes, { kind: "unknown" }), "clickhouse"), "unknown");
  // An array of it takes parentheses, whose own members may be arrays that end in them.
  const maybe = (kind: "string" | "float") => array({ kind } as EngineType);
  assert.equal(renderType(array(oneOf(maybe("string"), maybe("float")), false), "clickhouse"), "((string | null)[] | (number | null)[])[]");
  assert.equal(renderType(array(maybe("float"), false), "clickhouse"), "(number | null)[][]");
  // A codec reaches a Variant whose members are all of its family, and no member of any other.
  const decimal = (precision: number): EngineType => ({ kind: "decimal", precision, min_scale: 2, max_scale: 2 });
  assert.equal(renderType(oneOf(decimal(9), decimal(18)), "clickhouse", { decimal: "number" }), "number");
  assert.equal(renderType(oneOf(array(decimal(9), false), { kind: "string" }), "clickhouse", { decimal: "number" }), "string[] | string");
});

test("pgvector's vector and halfvec are arrays of numbers, as columns and as parameters; inside a document their text", () => {
  for (const name of ["vector", "halfvec"]) {
    assert.equal(renderType(pg(name), "postgres"), "number[]");
    assert.equal(renderParamType(pg(name), "postgres"), "number[]");
    assert.equal(renderType(array(pg(name)), "postgres"), "(number[] | null)[]");
    assert.equal(renderParamType(array(pg(name)), "postgres"), "number[][]");
  }
  // A sparsevec stays its text.
  assert.equal(renderType(pg("sparsevec"), "postgres"), "string");
});

test("an hstore is an object of nullable text, as a column, a parameter and inside a document", () => {
  assert.equal(renderType(pg("hstore"), "postgres"), "Record<string, string | null>");
  assert.equal(renderParamType(pg("hstore"), "postgres"), "Record<string, string | null>");
  assert.equal(renderType(array(pg("hstore")), "postgres"), "(Record<string, string | null> | null)[]");
  assert.equal(renderType(checked({ type: "array", items: { type: "object", additionalProperties: { type: ["string", "null"] } } }), "postgres"), "{ [key: string]: string | null }[]");
});

test("inside a JSON document a key that may be absent is optional, as SQL Server's for json leaves out a NULL one", () => {
  const row = object({ id: int4, body: { type: "string" }, flag: { type: "boolean" } }, ["body"]);
  assert.equal(renderType(checked({ type: "array", items: row }), "sqlserver"), "{ id: number; body?: string; flag: boolean }[]");
});

test("a composite with no columns is an empty object", () => {
  assert.equal(renderType(checked(object({}))), "Record<never, never>");
  assert.equal(renderType(record([], "public.empty")), "Record<never, never>");
});

test("SQLite: an INTEGER is a number, exact or an error; a NUMERIC whichever the row stored; a column with no type unknown", () => {
  assert.equal(renderType(lite("integer"), "sqlite"), "number");
  assert.equal(renderType(lite("numeric"), "sqlite"), "number | string");
  assert.equal(renderType(lite("real"), "sqlite"), "number");
  assert.equal(renderType(lite("text"), "sqlite"), "string");
  assert.equal(renderType(lite("blob"), "sqlite"), "Uint8Array");
  assert.equal(renderType(lite("bool"), "sqlite"), "boolean");
  assert.equal(renderType({ kind: "boolean" }, "sqlite"), "boolean");
  assert.equal(renderType(lite("int8"), "sqlite"), "bigint");
  assert.equal(renderType({ kind: "unknown" }, "sqlite"), "unknown");
  // A column read as it is holds what its affinity stores, under the name its table declares.
  assert.equal(renderType({ ...lite("numeric"), label: "DECIMAL(10,2)" } as EngineType, "sqlite"), "number | string");
  assert.equal(renderType({ ...lite("numeric"), label: "bigint(20)" } as EngineType, "sqlite"), "bigint");
  assert.equal(renderType({ kind: "union", label: "VARCHAR(20)", members: [lite("text"), lite("blob")] }, "sqlite"), "string");
  // A number SQLite computes as an INTEGER or a REAL is a number.
  assert.equal(renderType(lite("number"), "sqlite"), "number");
  assert.equal(columnKind(lite("number"), "sqlite"), "int|float");
  // The driver binds a number for an INTEGER, and the run time a truth value as 1 or 0.
  assert.equal(renderParamType(lite("integer"), "sqlite"), "number");
  assert.equal(renderParamType(lite("numeric"), "sqlite"), "number | string | boolean");
  // A BOOLEAN column stores what a NUMERIC one does; a structured parameter's member is cast, so it takes no text.
  assert.equal(renderParamType(lite("bool"), "sqlite"), "number | string | boolean");
  assert.equal(renderParamType(lite("bool"), "sqlite", true), "boolean | number");
});

// Each column type beside the type the engine gives a parameter compared with that column, as
// the engine reported them on 2026-10-20 against Postgres 18.6, MySQL 8.4.11 and SQLite for the
// driver matrix's `typed` fixture (`select c from typed` and `select id from typed where c = :v`).
// MySQL describes every integer context as a BIGINT and a BIT one as BIT, so the engine types a
// parameter by the column it is compared with (engine/mysql `column_types`), and keeps the
// prepare's (`int4`, `bool|bytea`) for an expression; SQLite types a parameter by the column's
// affinity, one of NUMERIC affinity (a BOOLEAN's or a DATE's) under the column's declared name.
const composite: EngineType = record([field("name", pg("text"), true)], "public.user_in");
const mood = enumOf("public.mood", ["ok", "sad"]);
const ROUND_TRIPS: Record<"postgres" | "mysql" | "sqlite", [column: EngineType, param: EngineType][]> = {
  postgres: [
    ...["int2", "int4", "int8", "float4", "float8", "numeric", "bool", "text", "uuid", "interval", "time", "money", "date", "timestamp", "timestamptz", "bytea"].map((n): [EngineType, EngineType] => [pg(n), pg(n)]),
    [pg("jsonb"), pg("jsonb")],
    [mood, mood],
    ...["int4", "int8", "text", "bool", "timestamptz", "date", "bytea", "numeric"].map((n): [EngineType, EngineType] => [array(pg(n)), array(pg(n))]),
    [array(mood), array(mood)],
    [array(composite), array(composite)],
    [array(pg("record")), array(pg("record"))],
    // An array the statement builds from values that may be NULL (`array_agg` over a left join)
    // goes back into a structured member alone: a top-level array parameter takes no NULL
    // element, tested below.
  ],
  mysql: [
    [my("bigint"), my("bigint")],
    [my("int"), { kind: "integer", bits: 32 }],
    [my("smallint"), { kind: "integer", bits: 32 }],
    [my("tinyint(1)"), my("tinyint(1)")],
    [my("bit", 1), oneOf({ kind: "boolean" }, my("bit"))],
    [my("bit", 8), oneOf({ kind: "boolean" }, my("bit"))],
    [my("bit", 8), my("bit", 8)],
    ...["decimal", "double", "varchar", "date", "datetime", "timestamp", "time"].map((n): [EngineType, EngineType] => [my(n), my(n)]),
    [my("json"), my("json")],
    // A SET column's parameter is typed by the column, as the engine's catalog reads it (engine/mysql `mysql_params.rs`).
    [my("set"), my("set")],
  ],
  sqlite: [
    ...["integer", "int8", "real", "text", "blob", "numeric", "bool"].map((n): [EngineType, EngineType] => [lite(n), lite(n)]),
    [{ kind: "unknown" }, { kind: "unknown" }],
  ],
};

/** An array type's element type, `(a | b)[]` as `a | b`; undefined for any other type. */
const element = (ts: string) => (ts.endsWith("[]") ? ts.slice(0, -2).replace(/^\((.*)\)$/, "$1") : undefined);

/**
 * Whether every value of the column's type is one the parameter's type takes, member by member of
 * the union, element by element of an array. An array's NULL elements are the one exception: a
 * column's may hold them, and a parameter's elements are strict, so an array goes back in without
 * them.
 */
function admits(column: EngineType, param: EngineType, dialect: "postgres" | "mysql" | "sqlite"): boolean {
  const returned = renderType(column, dialect);
  const taken = renderParamType(param, dialect);
  const members = (ts: string) => ts.split(" | ");
  const [returnedElement, takenElement] = [element(returned), element(taken)];
  if (returnedElement !== undefined && takenElement !== undefined) return members(returnedElement).filter((m) => m !== "null").every((m) => members(takenElement).includes(m) || members(takenElement).includes("unknown"));
  // A JSON parameter with no schema takes whatever `JSON.stringify` writes, every `Json` among it.
  if (taken === "JsonInput") return returned === "Json";
  return members(taken).includes("unknown") || members(returned).every((member) => members(taken).includes(member));
}

test("a parameter takes every value run returns for the column it is compared with, on every dialect: the round-trip rule", () => {
  for (const [dialect, pairs] of Object.entries(ROUND_TRIPS) as ["postgres" | "mysql" | "sqlite", [EngineType, EngineType][]][]) {
    for (const [column, param] of pairs) {
      assert.ok(admits(column, param, dialect), `${dialect}: a column of ${JSON.stringify(column)} returns ${renderType(column, dialect)}, which a parameter of ${JSON.stringify(param)}, typed ${renderParamType(param, dialect)}, does not take`);
    }
  }
});

test("parameters take what every driver binds, whatever Reylo returns", () => {
  assert.equal(renderParamType(pg("numeric"), "postgres"), "string");
  assert.equal(renderParamType(pg("int8"), "postgres"), "number | bigint | string");
  assert.equal(renderParamType(lite("blob"), "sqlite"), "Uint8Array");
  assert.equal(renderParamType(my("varbinary"), "mysql"), "Uint8Array");
  // A JSON value, built by the statement or read from a column, is parsed: the JSON the database wrote.
  assert.equal(renderType(checked(object({ id: int4 })), "mysql"), "{ id: number }");
  // Inside one a statement builds each value is what its column is, a float's NaN a number and a decimal's its text.
  assert.equal(renderType(built(row({ b: pg("bytea"), f: pg("float8"), n: pg("numeric") })), "postgres"), "{ b: Uint8Array; f: number; n: string }");
});

test("the run time reads each value in a document as its column, and holds each Postgres array in it to one level", () => {
  // An hstore is the object its column is, of the same type.
  const tags = pg("hstore");
  assert.equal(renderType(built(row({ tags }))), `{ tags: ${renderType(tags)} }`);
  assert.equal(jsonNumbers(built(row({ tags }))), undefined);
  // Text and a small integer are the JSON already, and a float that may be NaN is the text Postgres writes for it.
  assert.equal(jsonNumbers(built(row({ id: pg("int4"), at: pg("text") }))), undefined);
  assert.deepEqual(jsonNumbers(built(row({ id: pg("int4"), n: pg("float8") }))), { keys: [["n", { column: "float" }]] });
  // A Postgres array inside a document is held to one level, of anything whose JSON is no array, and
  // to none under allow_nested_arrays; one of JSON values may hold arrays at any depth, and a list the statement builds has the levels it built.
  const lists = built(row({ xs: own(pg("float8")), ts: own(pg("text")), js: own(any), built: array(pg("text"), false) }));
  assert.deepEqual(jsonNumbers(lists), { keys: [["xs", { items: { column: "float" }, flat: true }], ["ts", { items: false, flat: true }]] });
  const nested = analysisWithNestedArrays({ columns: [{ type: lists }] }).columns[0]!.type;
  assert.equal(renderType(nested), "{ xs: NestedArray<number>; ts: NestedArray<string>; js: Json[]; built: string[] }");
  assert.deepEqual(jsonNumbers(nested), { keys: [["xs", { items: { column: "float" }, deep: true }]] });
  // On MySQL, which writes no array of more levels than it built, nothing holds it, and so with a list a CHECK's schema admits.
  assert.equal(jsonNumbers(built(row({ ts: array(my("varchar"), false) })), "mysql"), undefined);
  assert.equal(jsonNumbers(checked(object({ ts: { type: "array", items: { type: "string" } } }))), undefined);
  // A Postgres array of documents, each held to its own type.
  assert.deepEqual(jsonNumbers(array(built(row({ xs: own(pg("text")) })))), { items: { keys: [["xs", { items: false, flat: true }]] } });
  assert.deepEqual(numbersInJson([1, 2], { items: false, flat: true }, "doc"), [1, 2]);
  assert.throws(() => numbersInJson({ xs: [[1, 2]] }, { keys: [["xs", { items: false, flat: true }]] }, "doc"), /Column "doc" holds, inside its JSON, a Postgres array of more than one dimension/);
  // One another alternative lets nest is read as that alternative's, its integers refused as any.
  const nests = { either: [{ items: false, elements: [{ items: "integer", flat: true }], flat: true }], nested: [{ type: "array", prefixItems: [{ type: "array", items: { type: "integer" } }], items: false }] } as const;
  assert.deepEqual(numbersInJson([[7]], nests, "doc", undefined, describes), [[7]]);
  assert.throws(() => numbersInJson([[2 ** 53]], nests, "doc", undefined, describes), /at \/0\/0, the integer 9007199254740992/);
  assert.throws(() => numbersInJson([[7], [7]], nests, "doc", undefined, describes), /a Postgres array of more than one dimension/);
  // In a union it is held to one level where none of the types may hold an array in an array there, and every integer is read whichever type the value is.
  const list = own, tuple = places, extra = (fields: Record<string, EngineType>, type: EngineType) => ({ ...row(fields), extra: { type } }) as EngineType;
  const big = pg("int8"), small = pg("int4"), text = pg("text"), past = 2 ** 53, stored = (schema: object) => checked(schema);
  const deeper = /a Postgres array of more than one dimension/, integer = /, the integer 9007199254740992/;
  // A 64-bit integer as the number it was, since only the levels are asked of here.
  const plain = (v: unknown): unknown => JSON.parse(JSON.stringify(v, (_, x: unknown) => (typeof x === "bigint" ? Number(x) : x)));
  const unions: [types: EngineType[], returned: unknown[][], refused: [doc: unknown[], error: RegExp][]][] = [
    [[list(big), tuple(big)], [[7], [7, 7]], [[[[past]], deeper], [[past], integer]]],
    [[list(list(big)), tuple(big)], [[[7]], [7]], [[[[[7]]], deeper]]],
    [[list(row({ xs: list(small) })), tuple(big)], [[{ xs: [7] }]], [[[{ xs: [[7]] }], deeper]]],
    ...([[], [text], [big]] as EngineType[][]).map((slot): (typeof unions)[number] => [[list(list(big)), tuple(list(big), ...slot)], [[[7]], [[7], [7]]], [[[[7], [[past]]], deeper], [[[[past]], [7]], deeper]]]),
    [[list(list(big)), tuple(list(big), list(list(big)))], [[[7], [7]], [[7], [[8]]]], [[[[7], [[past]]], integer], [[[[past]], [7]], deeper]]],
    // One type's nesting at one position or key lets none through at another's.
    [[list(list(big)), tuple(tuple(list(big)), text)], [[[7], [7]], [[[8]], "a"]], [[[[7], [[7]]], deeper], [[[[past]], "a"], integer]]],
    [[list(big), tuple(tuple(pg("timestamptz")))], [[["infinity"]]], [[[[7]], deeper]]],
    [[list(text), stored({ enum: [[["x"]], "k"] })], [["x"], [["x"]]], [[[["y"]], deeper]]],
    [[list(text), tuple(big), stored({ enum: [[{ format: "x" }, ["y"]]] })], [[{ format: "x" }, ["y"]]], [[[["y"]], deeper]]],
    [[list(oneOf(extra({ a: list(text) }, list(text)), { kind: "map", key: { type: { kind: "string" } }, value: { type: list(text) } }, row({ k: any }))), tuple(row({ b: text }))], [[{ k: [["x"]] }], [{ b: "x" }]], [[[{ c: [["x"]] }], deeper]]],
    [[tuple(list(small), big), list(oneOf(tuple(list(small)), my("double")))], [[[[1]], 27]], [[[[[1]], past], integer]]],
    [[tuple(big, list(small)), list(oneOf(tuple(list(small)), my("double")))], [[27, [[1]]]], [[[past, [[1]]], integer]]],
  ];
  for (const [types, returned, refused] of unions) {
    for (const members of [types, [...types].reverse()]) {
      const plan = jsonNumbers(built(oneOf(...members)))!;
      for (const doc of returned) assert.deepEqual(plain(numbersInJson(structuredClone(doc), plan, "doc", undefined, describes)), doc, JSON.stringify([members, doc]));
      for (const [doc, error] of refused) assert.throws(() => numbersInJson(structuredClone(doc), plan, "doc", undefined, describes), error, JSON.stringify([members, doc]));
    }
  }
  // Outside JSON a float is a number already, and a row value is its text.
  assert.equal(jsonNumbers(pg("float8")), undefined);
  assert.equal(jsonNumbers(array(pg("float8"))), undefined);
  assert.equal(jsonNumbers(record([field("n", pg("numeric"))])), undefined);
});

test("a 64-bit integer inside JSON is a BigInt, as a column of one is, on every dialect but ClickHouse", () => {
  // `json_build_object('id', id, 'big', big, 'o', o)`, and its SQLite and MySQL forms: each integer's type says its width.
  const doc = built(row({ id: pg("int4"), big: pg("int8"), o: pg("text") }));
  assert.deepEqual(jsonNumbers(doc), { keys: [["big", "bigint"]] });
  assert.equal(renderType(doc), "{ id: number; big: bigint; o: string }");
  assert.deepEqual(jsonNumbers(built(row({ id: my("int"), big: my("bigint"), u: { kind: "integer", bits: 64, unsigned: true, label: "bigint" } })), "mysql"), { keys: [["big", "bigint"], ["u", "bigint"]] });
  assert.equal(jsonNumbers(checked(object({ big: int8 })), "clickhouse"), undefined);
  // SQLite's own INTEGER is a number, as a column of one is, and a column declared a 64-bit integer's value a BigInt, though it may hold a REAL.
  const lites = built(array(row({ id: { kind: "integer", bits: 64 }, n: lite("INTEGER"), big: lite("BIGINT"), wide: { kind: "integer", bits: 64, label: "BIGINT" } }), false));
  assert.deepEqual(jsonNumbers(lites, "sqlite"), { items: { keys: [["id", "integer"], ["n", "integer"], ["big", "bigint"], ["wide", "bigint"]] } });
  assert.equal(renderType(lites, "sqlite"), "{ id: number; n: number; big: bigint; wide: bigint }[]");
  // MySQL's `json_array(id, price, quantity)`: each place by its own type, a decimal's codec included.
  const entry = built(places(my("int"), my("decimal"), my("bigint")));
  assert.deepEqual(jsonNumbers(entry, "mysql"), { items: false, elements: [null, "decimal", "bigint"] });
  assert.deepEqual(jsonNumbers(entry, "mysql", { decimal: "number" }), { items: false, elements: [null, "decimal:number", "bigint"] });
  // Outside JSON a 64-bit integer is a BigInt already, and a float is a number inside JSON too.
  assert.equal(jsonNumbers(pg("int8")), undefined);
  assert.equal(jsonNumbers(built(row({ f: lite("real") })), "sqlite"), undefined);
  // The run time can't tell a union's integers apart, so beside a 64-bit one every integer at its place is a BigInt, a listed one among them.
  const listing = (type: EngineType, ...values: string[]) => ({ kind: "enum", type, values: values.map((value) => ({ value })) }) as EngineType;
  const kinds = built(oneOf(row({ kind: literal("a"), n: pg("int8") }), row({ kind: literal("b"), n: pg("int4") }), row({ kind: literal("c"), n: oneOf(listing(pg("int4"), "0", "7"), literal("none")) })));
  assert.deepEqual(jsonNumbers(kinds), { keys: [["n", "bigint"]] });
  assert.equal(renderType(kinds), `{ kind: "a"; n: bigint } | { kind: "b"; n: bigint } | { kind: "c"; n: 0n | 7n | "none" }`);
  assert.equal(renderType(built(row({ n: listing(pg("int8"), "1", "2") }))), "{ n: 1n | 2n }");
  // Beside a number that may be a fraction it is that number, one past 2^53 - 1 that may be the integer JSON.parse rounded refused.
  for (const beside of [my("double"), literal("1.5", my("double")), any]) assert.deepEqual(jsonNumbers(built(oneOf(row({ n: pg("int8") }), row({ n: beside })))), { keys: [["n", "integer"]] });
  assert.equal(renderType(built(oneOf(row({ n: pg("int8") }), row({ n: literal("1.5", my("double")) })))), "{ n: number } | { n: 1.5 }");
  // In a stored document each integer's format says its width, or with none its bounds, one of neither a number refused past 2^53 - 1.
  assert.deepEqual(jsonNumbers(checked(object({ id: int4, big: int8, huge: { type: "integer", minimum: -(2 ** 127), maximum: 2 ** 127 - 1 } })), "mysql"), { keys: [["big", "bigint"], ["huge", "unsigned"]] });
  assert.equal(renderType(checked(object({ n: { ...int8, enum: [1, 2] } }))), "{ n: 1n | 2n }");
  // Each is read from the document's text, which only one past 2^53 - 1 is read again for.
  const plan = { keys: [["id", "bigint"], ["ids", { items: "bigint" }], ["a/b", "bigint"], ["__proto__", "bigint"]] } as const;
  const text = `{"id": 7, "ids": [1, null, 9007199254740993, -9223372036854775808], "a/b": 18446744073709551615}`;
  const read = { id: 7n, ids: [1n, null, 9007199254740993n, -9223372036854775808n], "a/b": 18446744073709551615n };
  assert.deepEqual(numbersInJson(JSON.parse(text), plan, "doc", undefined, undefined, text), read);
  assert.deepEqual(numbersInJson(exactJson(text), plan, "doc"), read);
  assert.deepEqual(numbersInJson({ id: 9007199254740991 }, plan, "doc"), { id: 9007199254740991n });
  assert.deepEqual(numbersInJson(9007199254740992, "bigint", "doc", undefined, undefined, " 9007199254740993"), 9007199254740993n);
  // An integer is one however JSON writes it, and a float past 64 bits is none.
  for (const [written, whole] of [["9007199254740993.0", 9007199254740993n], ["1e17", 10n ** 17n], ["-1.25E17", -125n * 10n ** 15n], ["7.0", 7n], ["9223372036854775807.0", 9223372036854775807n], ["-9223372036854775808.00", -(2n ** 63n)], ["90071992547409930e-1", 9007199254740993n]] as const) assert.equal(numbersInJson(JSON.parse(written), "bigint", "doc", undefined, undefined, written), whole);
  for (const written of ["1e19", "9223372036854775808.0", "1e300", "9007199254740993.5"]) assert.throws(() => numbersInJson(JSON.parse(written), "bigint", "doc", undefined, undefined, written), /^TypeError: Column "doc" holds/);
  assert.deepEqual(Object.getOwnPropertyDescriptor(numbersInJson(JSON.parse(`{"__proto__": 1}`), plan, "doc"), "__proto__")?.value, 1n);
  // Where a driver read the document itself, or the text isn't the document's, such an integer is refused, and so is one a REAL stands for.
  for (const source of [undefined, "{1}"]) assert.throws(() => numbersInJson(JSON.parse(text), plan, "doc", undefined, undefined, source), /^TypeError: Column "doc" holds, inside its JSON at \/ids\/2, the integer 9007199254740992, whose digits were read as a JavaScript number before Reylo could read their text/);
  assert.throws(() => numbersInJson(JSON.parse(`{"a/b": 1.5}`), plan, "doc", undefined, undefined, `{"a/b": 1.5}`), /^TypeError: Column "doc" holds, inside its JSON at \/a~1b, the number 1\.5, and its type there is a 64-bit integer\./);
  // Only a document inside an array or a row value is read with its numbers' texts from the start.
  assert.deepEqual([readsExactly("json", plan), readsExactly("json[]", plan), readsExactly("json[]", { items: "integer" })], [false, true, false]);
});

test("the run time refuses a number past 2^53 - 1 that may be an integer JSON.parse rounded", () => {
  const rounds = { items: { keys: [["amount", "integer"]] } } as const;
  assert.deepEqual(numbersInJson([{ amount: 9007199254740991 }, { amount: -9007199254740991 }, { amount: null }], rounds, "rounds"), [{ amount: 9007199254740991 }, { amount: -9007199254740991 }, { amount: null }]);
  assert.throws(() => numbersInJson([{ amount: 1 }, { amount: 9007199254740993 }], rounds, "rounds"), /Column "rounds" holds, inside its JSON at \/1\/amount, the integer 9007199254740992, which is past 2\^53 - 1, where JSON\.parse rounds a number/);
  assert.throws(() => numbersInJson({ "a/b": -9007199254740992 }, { keys: [["a/b", "integer"]] }, "doc"), /at \/a~1b, the integer -9007199254740992, which is below -\(2\^53 - 1\)/);
  // A float past what a 64-bit integer holds, as a non-STRICT SQLite INTEGER column may store, is one JSON.parse reads exactly.
  assert.deepEqual(numbersInJson({ n: 1e19 }, { keys: [["n", "integer"]] }, "doc"), { n: 1e19 });
  assert.throws(() => numbersInJson({ n: -(2 ** 63) }, { keys: [["n", "integer"]] }, "doc"), /the integer -9223372036854775808/);
  assert.throws(() => numbersInJson({ n: 1e19 }, { keys: [["n", "unsigned"]] }, "doc"), /the integer 10000000000000000000/);
  assert.throws(() => numbersInJson([1, 9007199254740993], { items: false, elements: [null, "integer"] }, "a"), /at \/1, the integer 9007199254740992/);
  assert.deepEqual(numbersInJson([9007199254740993, 1], { items: false, elements: [null, "integer"] }, "a"), [9007199254740992, 1]);
  assert.throws(() => numbersInJson({ ok: 1, big: 9007199254740993 }, { keys: [], others: "integer" }, "b"), /at \/big, the integer/);
});

test("a date or a time inside JSON is the value a column of its type is, by its codec and with none", () => {
  const codecs = { instant: "Temporal.Instant", zoned_datetime: "Temporal.ZonedDateTime", datetime: "Temporal.PlainDateTime", date: "Temporal.PlainDate", time: "Temporal.PlainTime", duration: "Temporal.Duration" } as const;
  const text = Object.fromEntries(Object.keys(codecs).map((kind) => [kind, "string"])) as Codecs;
  // With none, what makes the text the database writes the column's: none where the two are one.
  for (const [dialect, type, coded, plain] of [
    ["postgres", pg("timestamptz"), "instant", { column: "timestamptz" }], ["postgres", pg("timestamp"), "datetime", { column: "timestamp" }], ["postgres", pg("date"), "date", { column: "date" }], ["postgres", pg("time"), "time", undefined], ["postgres", pg("interval"), "duration", { column: "interval" }],
    // A MySQL TIMESTAMP's text has no zone, its TIME runs past a day, and each has six digits of a second there.
    ["mysql", { kind: "instant", tick: "1/1000", label: "timestamp" }, "datetime", { column: "timestamp", digits: 3 }], ["mysql", { kind: "datetime", tick: "1", label: "datetime" }, "datetime", { column: "timestamp" }], ["mysql", my("date"), "date", undefined], ["mysql", { kind: "duration", tick: "1/100", label: "time" }, "duration", { column: "time", digits: 2 }],
    // SQL Server leaves out a fraction of zeros, and writes a zero offset as `Z`.
    ["sqlserver", { kind: "zoned_datetime", tick: "1", offset_only: true, label: "datetimeoffset" }, "zoned_datetime", { column: "timestamptz" }], ["sqlserver", { kind: "datetime", tick: "1/10000000", label: "datetime2" }, "datetime", { column: "timestamp", digits: 7 }], ["sqlserver", { kind: "datetime", tick: "1/300", label: "datetime" }, "datetime", { column: "timestamp", digits: 3 }], ["sqlserver", { kind: "datetime", tick: "60", label: "smalldatetime" }, "datetime", undefined], ["sqlserver", { kind: "date", label: "date" }, "date", undefined], ["sqlserver", { kind: "time", tick: "1", label: "time" }, "time", undefined],
  ] as [Dialect, EngineType, keyof typeof codecs, JsonNumbers | undefined][]) {
    const doc = built(record([field("v", type, true)])), name = `${dialect} ${JSON.stringify(type)}`;
    assert.equal(renderType(doc, dialect, codecs), `{ v: ${codecs[coded]} | null }`, name);
    assert.equal(renderType(doc, dialect, codecs), `{ v: ${renderType(type, dialect, codecs)} | null }`, name);
    assert.deepEqual(jsonNumbers(doc, dialect, codecs), { keys: [["v", coded]] }, name);
    assert.equal(renderType(doc, dialect), `{ v: ${renderType(type, dialect)} | null }`, name);
    for (const none of [{}, text]) assert.deepEqual(jsonNumbers(doc, dialect, none), plain && { keys: [["v", plain]] }, name);
  }
  // A time with an offset is of no family, nor is any other text.
  for (const type of [pg("timetz"), pg("uuid"), pg("text")]) assert.equal(jsonNumbers(built(row({ v: type })), "postgres", codecs), undefined);
  // What a CHECK's schema names takes a codec by JSON Schema's formats and the OpenAPI registry's, and is a string by any other name.
  const of = (format: string) => checked(object({ v: { anyOf: [{ type: "string", format }, { type: "null" }] } }));
  for (const [dialect, format, type] of [["postgres", "date-time", "Temporal.Instant"], ["mysql", "date-time", "Temporal.Instant"], ["sqlserver", "date-time", "Temporal.ZonedDateTime"], ["sqlserver", "date-time-local", "Temporal.PlainDateTime"], ["postgres", "date", "Temporal.PlainDate"], ["postgres", "duration", "Temporal.Duration"], ["postgres", "time-local", "Temporal.PlainTime"], ["postgres", "time", "string"], ["postgres", "uuid", "string"], ["postgres", "postgres-timestamptz", "string"], ["postgres", "constructor", "string"]] as const) {
    assert.equal(renderType(of(format), dialect, codecs), `{ v: ${type} | null }`, `${dialect} ${format}`);
    assert.equal(renderType(of(format), dialect), "{ v: string | null }", `${dialect} ${format}`);
    for (const none of [{}, text]) assert.equal(jsonNumbers(of(format), dialect, none), undefined);
  }
  // A constant the statement writes is of its type too, and a parameter takes what a result gives.
  const at = pg("timestamptz"), day = pg("date");
  assert.equal(renderType(built(row({ d: literal("2026-12-29", day) })), "postgres", codecs), "{ d: Temporal.PlainDate }");
  assert.equal(renderParamType(checked(object({ id: int8, n: { type: ["integer", "null"], format: "uint64" }, at: { type: "string", format: "date-time" } })), "postgres", false, undefined, codecs), "{ id: number | bigint; n: number | bigint | null; at: Temporal.Instant }");
  // The run time can't tell a union's text apart, so beside text of another type it is text, as each type says.
  const both = (a: EngineType, b: EngineType) => built(oneOf(row({ kind: literal("a"), v: a }), row({ kind: literal("b"), v: b })));
  assert.equal(renderType(both(at, pg("text")), "postgres", codecs), `{ kind: "a"; v: string } | { kind: "b"; v: string }`);
  assert.equal(renderType(both(at, day), "postgres", codecs), `{ kind: "a"; v: string } | { kind: "b"; v: string }`);
  assert.equal(renderType(both(at, literal("never")), "postgres", codecs), `{ kind: "a"; v: string } | { kind: "b"; v: "never" }`);
  assert.equal(renderType(both(at, pg("int8")), "postgres", codecs), `{ kind: "a"; v: Temporal.Instant } | { kind: "b"; v: bigint }`);
  assert.deepEqual(jsonNumbers(both(at, pg("int8")), "postgres", codecs), { keys: [["v", { either: ["instant", "bigint"] }]] });
  assert.equal(renderType(both(at, checked({ type: "string", format: "date-time" })), "postgres", codecs), `{ kind: "a"; v: Temporal.Instant } | { kind: "b"; v: Temporal.Instant }`);
  // A key's own type doesn't fit a signature of `Json`.
  assert.equal(renderType(built({ ...row({ at }), extra: { type: pg("text") } } as EngineType), "postgres", codecs), "{ at: Temporal.Instant; [key: string]: unknown }");
  // Each is read by the codec, told the place only where it refuses the text.
  const codec = (codec: unknown) => (text: string, _column: string, where = "") => {
    if (text === "infinity") throw new DecodeError(`${codec}${where}`);
    return `${codec}(${text})`;
  };
  const plan = { items: { keys: [["at", "instant"], ["n", { either: ["date", "decimal"] }]] } } as const;
  assert.deepEqual(numbersInJson(exactJson(`[{"at": "a", "n": 1.50}, {"at": null, "n": "b"}]`), plan, "doc", codec), [{ at: "instant(a)", n: "1.50" }, { at: null, n: "date(b)" }]);
  assert.throws(() => numbersInJson([{ at: "a" }, { at: "infinity" }], plan, "doc", codec), /^TypeError: instant at \/1\/at$/);
  // A Temporal value has getters of the names of its parts, which an object beside it may hold.
  const span = built(oneOf(pg("interval"), row({ hours: pg("int8") })));
  const read = codedNumbersReader(readJson, jsonNumbers(span, "postgres", codecs)!, undefined, describes);
  assert.equal(String(read(`"PT1H30M"`, "span")), "PT1H30M");
  assert.deepEqual(read(`{"hours": 3}`, "span"), { hours: 3n });
});

test("the run time refuses an integer past 2^53 - 1 wherever a CHECK's JSON Schema has one, of any size on Postgres and of 64 bits on MySQL", () => {
  const plan = (schema: object, dialect: Dialect = "postgres") => jsonNumbers(checked(schema), dialect);
  const max = Number.MAX_SAFE_INTEGER;
  // jsonb keeps an integer of any size; MySQL's JSON reads one past 64 bits as a DOUBLE, which its validator takes for no integer.
  for (const [dialect, open] of [["postgres", "unbounded"], ["mysql", "unsigned"]] as const) {
    assert.equal(plan({ type: "integer" }, dialect), open);
    // Beside other types in one list, but not beside a number, which holds the integers too and is a double.
    assert.equal(plan({ type: ["string", "integer", "null"] }, dialect), open);
    assert.equal(plan({ type: ["integer", "array", "object"] }, dialect), open);
    assert.equal(plan({ type: ["integer", "number"] }, dialect), undefined);
  }
  // A MEDIUMINT the statement writes has no format, only bounds, which hold it within 2^53 - 1.
  assert.equal(plan(object({ n: { type: "integer", minimum: -8388608, maximum: 8388607 } }), "mysql"), undefined);
  assert.deepEqual(plan({ type: "array", items: { type: "integer" } }), { items: "unbounded" });
  // A list says no type: an integer past 2^53 - 1 in one may be another beside it, and a number past 64 bits is a float.
  assert.equal(plan({ enum: ["a", 1, 9007199254740993] }), "unsigned");
  for (const listed of [[1, max], [6.02214076e23], ["a", null]]) assert.equal(plan({ enum: listed }), undefined);
  // Two integers of one key are read as the widest of them.
  const under = (...ns: object[]) => plan({ anyOf: ns.map((n) => object({ n })) });
  assert.deepEqual(under({ type: "integer" }, { enum: [9007199254740993] }), { keys: [["n", "unbounded"]] });
  assert.deepEqual(under({ type: "integer", format: "uint64" }, { type: "integer" }, int8, { type: "number" }), { keys: [["n", "unbounded"]] });
  // One past 64 bits is no float there, and one past a double's range is no BigInt to name.
  const wallet = { keys: [["wei", "unbounded"]] } as const;
  assert.deepEqual(numbersInJson({ wei: -max }, wallet, "a"), { wei: -max });
  assert.throws(() => numbersInJson(JSON.parse(`{"wei": 100000000000000000001}`), wallet, "a"), /^TypeError: Column "a" holds, inside its JSON at \/wei, the integer 100000000000000000000, which is past 2\^53 - 1, where JSON\.parse rounds a number, so it may have been another one\. Write it into the document as text, or read it out of a stored one with ->>, and pass that to BigInt\(\)\.$/);
  assert.throws(() => numbersInJson(JSON.parse(`{"wei": -1e400}`), wallet, "a"), /at \/wei, the integer -Infinity, which is below -\(2\^53 - 1\)/);
  assert.throws(() => numbersInJson({ wei: 1e300 }, wallet, "a"), /at \/wei, the integer 1e\+300, which is past 2\^53 - 1/);
  // A Postgres row value holds a document in a field, under its name, and an array of them does.
  const wallets = record([field("id", pg("int4")), field("a", checked(object({ wei: { type: "integer" } })))]);
  assert.deepEqual(jsonNumbers(wallets), { keys: [["a", { keys: [["wei", "unbounded"]] }]] });
  assert.deepEqual(jsonNumbers(array(wallets)), { items: { keys: [["a", { keys: [["wei", "unbounded"]] }]] } });
  assert.throws(() => numbersInJson({ id: 1, a: { wei: 9007199254740993 } }, jsonNumbers(wallets)!, "w"), /^TypeError: Column "w" holds, inside its JSON at \/a\/wei, the integer 9007199254740992/);
});

test("a decimal inside JSON is typed and read as a decimal column is, its digits from the document's text, on every dialect but SQLite and ClickHouse", () => {
  const decimal = { type: "number", format: "decimal" };
  const nonFinite = { anyOf: [decimal, { enum: ["NaN", "Infinity", "-Infinity"] }] };
  const doc = checked(object({ n: nonFinite, d: { type: ["number", "null"], format: "decimal" }, ds: { type: "array", items: decimal }, f: { type: "number", format: "double" } }));
  // The type a decimal column is: its text, or the type js.codecs.decimal gives it, NaN and the infinities included.
  assert.equal(renderType(doc), "{ n: string; d: string | null; ds: string[]; f: number }");
  assert.equal(renderType(doc, "postgres", { decimal: "number" }), "{ n: number; d: number | null; ds: number[]; f: number }");
  assert.equal(renderType(doc, "mysql", { decimal: "decimal.js" }), `{ n: import("decimal.js").Decimal; d: import("decimal.js").Decimal | null; ds: import("decimal.js").Decimal[]; f: number }`);
  assert.equal(renderType(doc, "sqlite"), "{ n: number | \"NaN\" | \"Infinity\" | \"-Infinity\"; d: number | null; ds: number[]; f: number }");
  // The plan names each decimal, read as its digits or by the codec.
  assert.deepEqual(jsonNumbers(doc), { keys: [["n", "decimal"], ["d", "decimal"], ["ds", { items: "decimal" }]] });
  assert.deepEqual(jsonNumbers(doc, "sqlserver", { decimal: "big.js" }), { keys: [["n", "decimal:big.js"], ["d", "decimal:big.js"], ["ds", { items: "decimal:big.js" }]] });
  assert.equal(jsonNumbers(doc, "sqlite"), undefined);
  assert.equal(jsonNumbers(doc, "clickhouse"), undefined);
  // Each decimal is the text the database wrote, which JSON.parse would round or cut the zeros of.
  const at = jsonNumbers(doc)!;
  const text = `{"n" : 1.23456789012345678901, "d" : 12.50, "ds" : [1e3, -0, 2.5], "f" : 0.1000000000000000055511151231257827}`;
  assert.deepEqual(numbersInJson(exactJson(text), at, "doc"), { n: "1.23456789012345678901", d: "12.50", ds: ["1e3", "-0", "2.5"], f: 0.1 });
  assert.deepEqual(numbersInJson(exactJson(`{"n" : "NaN", "d" : null, "ds" : []}`), at, "doc"), { n: "NaN", d: null, ds: [] });
  // A codec takes the digits, NaN's text included.
  const codec = (c: unknown) => (digits: string) => `${c}(${digits})`;
  assert.deepEqual(numbersInJson(exactJson(`{"n" : "NaN", "d" : 1.50, "ds" : [2]}`), jsonNumbers(doc, "postgres", { decimal: "number" })!, "doc", codec), { n: "decimal:number(NaN)", d: "decimal:number(1.50)", ds: ["decimal:number(2)"] });
  // A document JSON.parse read, as a driver that parses JSON itself gives one, has lost its digits, so it is refused.
  assert.throws(() => numbersInJson(JSON.parse(text), at, "doc"), /Column "doc" holds, inside its JSON at \/n, the decimal 1\.2345678901234567, whose digits were read as a JavaScript number/);
  // The run time can't tell which of a union's values a number is, so each number at a place a decimal
  // may stand is read, and typed, as its digits: beside a decimal alone, an int4, or a bigint past 2^53.
  const mixed = checked({ type: "array", items: { anyOf: [object({ price: decimal }), decimal] } });
  assert.equal(renderType(mixed), "({ price: string } | string)[]");
  assert.deepEqual(jsonNumbers(mixed), { items: { either: ["decimal", { keys: [["price", "decimal"]] }] } });
  const beside = checked({ type: "array", items: { anyOf: [decimal, int4] } });
  assert.equal(renderType(beside), "string[]");
  assert.deepEqual(jsonNumbers(beside), { items: "decimal" });
  // As of two objects' numbers under one key, and none of another's.
  const objects = checked({ type: "array", items: { anyOf: [object({ kind: { enum: ["amount"] }, price: decimal, id: int8 }), object({ kind: { enum: ["id"] }, price: int8, fee: { enum: [0] } }), { type: "string" }] } });
  assert.equal(renderType(objects), '({ kind: "amount"; price: string; id: bigint } | { kind: "id"; price: string; fee: 0 } | string)[]');
  assert.deepEqual(jsonNumbers(objects), { items: { keys: [["price", "decimal"], ["id", "bigint"]] } });
  assert.deepEqual(numbersInJson(exactJson(`[{"kind" : "amount", "price" : 1234567890123456.1234, "id" : 1}, {"kind" : "id", "price" : 9007199254740993, "fee" : 0}]`), jsonNumbers(objects)!, "doc"), [{ kind: "amount", price: "1234567890123456.1234", id: 1n }, { kind: "id", price: "9007199254740993", fee: 0 }]);
  // A value listed in one of them is typed as the digits it is read as.
  const zero = checked({ anyOf: [object({ amount: nonFinite, fee: nonFinite }), object({ amount: nonFinite, fee: { enum: [0] } }), { enum: [{ amount: 1, fee: 2, ok: true }] }] });
  assert.equal(renderType(zero), "{ amount: string; fee: string } | { amount: string; fee: string; ok: true }");
  // A number in JSON of any type stays one, so a decimal beside it is the number JSON gives, refused where that isn't its digits.
  const stored = checked({ anyOf: [object({ amount: nonFinite, fee: decimal }), object({ amount: {} })] });
  assert.equal(renderType(stored), '{ amount: number | "NaN" | "Infinity" | "-Infinity"; fee: string } | { amount: Json }');
  assert.deepEqual(jsonNumbers(stored), { keys: [["amount", "unrounded"], ["fee", "decimal"]] });
  assert.equal(readsExactly("json", jsonNumbers(stored)), true);
  for (const kept of ["12.50", "1e3", "-0", "9007199254740992", "0.1", '"NaN"', '{"n":1.50}']) assert.deepEqual(numbersInJson(exactJson(`{"amount" : ${kept}}`), jsonNumbers(stored)!, "doc"), { amount: JSON.parse(kept) }, kept);
  for (const lost of ["1234567890123456.1234", "9007199254740993", "0.1000000000000000055"]) assert.throws(() => numbersInJson(exactJson(`{"amount" : ${lost}}`), jsonNumbers(stored)!, "doc"), new RegExp(`Column "doc" holds, inside its JSON at /amount, the number ${lost.replace(".", "\\.")}, whose digits a JavaScript number wouldn't keep`), lost);
  assert.throws(() => numbersInJson({ amount: 1.5 }, jsonNumbers(stored)!, "doc"), /the decimal 1\.5, whose digits were read as a JavaScript number/);
  // A 64-bit integer there is refused past 2^53 as anywhere, though the number's shortest text is its digits.
  const wide = object({ amount: int8 });
  for (const [type, codecs] of [[checked({ anyOf: [object({ amount: decimal }), wide, object({ amount: {} })] }), {}], [checked({ anyOf: [object({ amount: decimal }), wide] }), { decimal: "number" }]] as const)
    assert.throws(() => numbersInJson(exactJson(`{"amount" : 1000000000000000100}`), jsonNumbers(type, "postgres", codecs)!, "doc", () => (text) => Number(text)), /at \/amount, the integer 1000000000000000128, which is past 2\^53 - 1/);
  // An array of more dimensions than its type has is told from another alternative's by the whole document.
  const costs = built(oneOf(own(own(pg("numeric"))), places(places(own(my("double"))), literal("none"))));
  assert.throws(() => numbersInJson(exactJson("[[[1234567890123456.1234]], [8]]"), jsonNumbers(costs)!, "doc", undefined, describes), /a Postgres array of more than one dimension/);
  assert.deepEqual(numbersInJson(exactJson(`[[[1.5]], "none"]`), jsonNumbers(costs)!, "doc", undefined, describes), [[[1.5]], "none"]);
  // JSON of any type beside it, which no plan reads, may nest deeper than the stack.
  const beyond = built(oneOf(row({ any, xs: own(pg("int4")) }), row({ any, xs: places(own(pg("int4"))) })));
  assert.ok(numbersInJson(JSON.parse(`{"any" : ${'{"a":'.repeat(50_000)}1${"}".repeat(50_000)}, "xs" : [[1]]}`), jsonNumbers(beyond)!, "doc", undefined, describes));
  // An object that never holds the decimal's key leaves it read (`price` beside `count`).
  const apart = checked({ type: "array", items: { anyOf: [object({ price: decimal, id: int8 }), object({ count: int4 }), { type: "string" }] } });
  assert.equal(renderType(apart), "({ price: string; id: bigint } | { count: number } | string)[]");
  assert.deepEqual(jsonNumbers(apart), { items: { keys: [["price", "decimal"], ["id", "bigint"]] } });
  // Beside null, text or an object holding no number it is read.
  const alone = checked({ type: "array", items: { anyOf: [decimal, { type: "null" }, { type: "string" }, object({ s: { type: "string" } })] } });
  assert.equal(renderType(alone), "(string | null | { s: string })[]");
  assert.deepEqual(jsonNumbers(alone), { items: "decimal" });
  assert.deepEqual(numbersInJson(exactJson(`[12.50, null, "x", {"s" : "y"}]`), jsonNumbers(alone)!, "doc"), ["12.50", null, "x", { s: "y" }]);
  // A document that is a lone number is its own text's digits (`to_jsonb(price)`), and so is one in a jsonb[].
  const lone = checked(nonFinite);
  assert.equal(renderType(lone), "string");
  assert.equal(jsonNumbers(lone), "decimal");
  assert.deepEqual(jsonNumbers(array(lone)), { items: "decimal" });
  assert.equal(numbersInJson(1234567890123456.8, "decimal", "doc", undefined, undefined, "1234567890123456.7890"), "1234567890123456.7890");
  assert.equal(renderType(checked({ type: "array", items: decimal })), "string[]");
  // A decimal whose values are listed stays the JSON numbers it lists, which its text may write otherwise.
  const listed = checked(object({ n: { type: "number", format: "decimal", enum: [1.5, 2] } }));
  assert.equal(renderType(listed, "mysql"), "{ n: 1.5 | 2 }");
  assert.equal(jsonNumbers(listed, "mysql"), undefined);
  // A document nested deeper than the stack holds is still read, and a decimal in it refused rather than rounded.
  const deep = `${"[".repeat(100_000)}1.50${"]".repeat(100_000)}`;
  assert.ok(Array.isArray(exactJson(deep)));
  assert.throws(() => numbersInJson(exactJson(`{"n" : 1.50, "deep" : ${deep}}`), { keys: [["n", "decimal"]] }, "doc"), /the decimal 1\.5, whose digits were read as a JavaScript number/);
  // Only a query whose documents hold a decimal reads them with their numbers' texts.
  assert.equal(readsExactly("json", at), true);
  assert.equal(readsExactly("json", { keys: [["big", "integer"]] }), false);
});

// JSON alternatives' plans and types, which the Rust emitter (engine/cli/src/ts_module.rs) holds to the same file.
const UNIONS: { name: string; dialect: Dialect; codecs: Codecs; type: EngineType; plan: JsonNumbers | null; ts: string }[] = JSON.parse(readFileSync(new URL("./json-union-plans.json", import.meta.url), "utf8"));

test("a document needsReading passes over is one numbersInJson leaves as it is, or as the pass read it, for every plan", () => {
  const leaves = [1, -9007199254740991, 9007199254740993, -9007199254740993, 1e19, 1e300, Infinity, 1.5, "x", "NaN", null, true];
  const keys = ["v", "id", "val", "ok", "n", "a", "b", "other", "__proto__", "constructor"];
  // Documents of every leaf, alone and at each depth of arrays and objects, of one value and beside another.
  let docs: string[] = leaves.map((v) => (typeof v === "number" ? String(v).replace("Infinity", "1e400") : JSON.stringify(v)));
  const alone = docs;
  for (let depth = 0; depth < 3; depth++) {
    const some = docs.filter((_, i) => i % (depth * 40 + 1) === 0);
    docs = [...docs, ...some.flatMap((doc, i) => [`[${doc}]`, `[${alone[i % alone.length]}, ${doc}]`, `{"${keys[i % keys.length]}": ${doc}}`, `{"${keys[(i + 3) % keys.length]}": ${alone[i % alone.length]}, "${keys[(i + 1) % keys.length]}": ${doc}}`])];
  }
  const plans = [...UNIONS.map((u) => u.plan), { keys: [["v", "integer"], ["a", { keys: [["b", "unbounded"]] }]], others: "unsigned" }, { items: { items: "integer" }, deep: true }, { items: "integer", elements: [null, { items: false, flat: true }] }, { keys: [["v", "bigint"], ["__proto__", "bigint"], ["a", { items: "bigint" }]], others: "bigint" }, { items: { items: "bigint" }, deep: true }, { items: { either: ["instant", "bigint"] }, elements: [null, "bigint"] }, { keys: [["id", "instant"]], others: "instant" }] as (JsonNumbers | null)[];
  const codec = (codec: unknown) => (text: string) => {
    if (text === "NaN") throw new DecodeError(String(codec));
    return `${codec}(${text})`;
  };
  let [passed, read] = [0, 0];
  for (const plan of plans) {
    if (plan === null) continue;
    const needs = needsReading(plan, codec);
    for (const doc of docs) {
      const held = [JSON.parse(doc)];
      if (needs === undefined || needs(held, 0, held[0], "doc")) read++;
      else {
        // What it read on its way is as numbersInJson reads it.
        assert.deepEqual(numbersInJson(exactJson(doc), plan, "doc", codec, describes), held[0], `${doc} at ${JSON.stringify(plan)}`);
        passed++;
      }
    }
  }
  assert.ok(passed > 1000 && read > 100, `${passed} passed over, ${read} read`);
});

test("JSON alternatives are read place by place, each number as what every alternative may hold there, in the type and the plan alike", () => {
  assert.ok(UNIONS.length > 0);
  for (const { name, dialect, codecs, type, plan, ts } of UNIONS) {
    assert.deepEqual(jsonNumbers(type, dialect, codecs) ?? null, plan, name);
    assert.equal(renderType(type, dialect, codecs), ts, name);
  }
  const of = (name: string) => UNIONS.find((u) => u.name === name)!.plan!;
  // Each alternative's numbers are read as its own type says: a 64-bit integer a BigInt, a decimal its digits.
  assert.deepEqual(numbersInJson(exactJson(`[{"val" : 9007199254740993}, {"ok" : 2}]`), of("integers under different keys"), "doc"), [{ val: 9007199254740993n }, { ok: 2n }]);
  assert.deepEqual(numbersInJson(exactJson(`[{"money" : 1234567890123456.123456789012}, {"other" : 0.100000000000}]`), of("decimals under different keys"), "doc"), [{ money: "1234567890123456.123456789012" }, { other: "0.100000000000" }]);
  assert.throws(() => numbersInJson([{ extra: { deeper: { id: 1 } } }, { extra: { deeper: { other: 9007199254740992 } } }], of("objects inside objects, key by key at every depth"), "doc"), /at \/1\/extra\/deeper\/other, the integer/);
  // A guard one object has never costs the other its decimals: each is read, and the integer refused.
  const priced = of("decimals beside a CHECK's integer in one of two objects of any keys, each read");
  assert.deepEqual(numbersInJson(exactJson(`{"a" : {"price" : 12345678901234567.890, "meta" : {"w" : 1}}, "b" : {"price" : 0.10, "meta" : {}}}`), priced, "doc"), { a: { price: "12345678901234567.890", meta: { w: 1 } }, b: { price: "0.10", meta: {} } });
  assert.throws(() => numbersInJson(exactJson(`{"a" : {"price" : 1.50, "meta" : {"w" : 9007199254740993}}}`), priced, "doc"), /at \/a\/meta\/w, the integer 9007199254740992/);
  // An array one member lets nest is told by its schema before the numbers beside it are read as text.
  const nests = { type: "object", properties: { n: { type: "number" }, xs: { type: "array", prefixItems: [{ type: "number" }, { type: "array" }], items: false } } };
  assert.deepEqual(numbersInJson(exactJson(`{"n" : 1.50, "xs" : [2.50, [1]]}`), { either: [{ keys: [["n", "decimal"], ["xs", { items: "decimal", flat: true }]] }], nested: [nests] }, "doc", undefined, describes), { n: "1.50", xs: ["2.50", [1]] });
  const texts = { type: "object", properties: { n: { type: "string" }, xs: { type: "array", prefixItems: [{ type: "number" }, { type: "array" }], items: false } } };
  assert.throws(() => numbersInJson(exactJson(`{"n" : 1.50, "xs" : [2.50, [1]]}`), { either: [{ keys: [["n", "decimal"], ["xs", { items: "decimal", flat: true }]] }], nested: [texts] }, "doc", undefined, describes), /a Postgres array of more than one dimension/);
  // One reading serves a signed 64-bit integer and an unsigned one.
  assert.deepEqual(numbersInJson(exactJson(`[{"v" : -9007199254740993}, {"v" : 18446744073709551615}]`), of("a signed and an unsigned 64-bit integer under one key"), "doc"), [{ v: -9007199254740993n }, { v: 18446744073709551615n }]);
  // Text, a float and a truth value beside the objects are left as JSON gives them.
  assert.deepEqual(numbersInJson(JSON.parse(`[{"v" : 1}, 9007199254740993, "x", true]`), of("numbers and text beside objects, which a plan of keys never reads"), "doc"), [{ v: 1n }, 9007199254740992, "x", true]);
});

test("a decimal inside JSON is the text the document writes it with, whatever the strings, keys and spacing around it hold", () => {
  // Strings holding quotes, backslashes and number-like text before and after the decimals, a key
  // spaced from its colon, a repeated key, an escaped one and `__proto__`.
  const text = String.raw`{"s" : "a \"1.50\" \\", "t": "\\\"2.50", "1.50" : 1.50 , "d": 2.5, "u": "x \" 4.50 \\\\", "d"
    : 3.10, "\u0064x": [-0, 1e3, 9007199254740993, 12345678901234567, 12.0, 7], "__proto__": 0.10, "w": {"x": 7, "y": "8.0"}}`;
  const at = { keys: [["1.50", "decimal"], ["d", "decimal"], ["dx", { items: "decimal" }], ["__proto__", "decimal"], ["w", { keys: [["x", "decimal"]] }]] } as const;
  const v = numbersInJson(exactJson(text), at, "doc") as Record<string, unknown>;
  assert.deepEqual([v.s, v.t, v["1.50"], v.u, v.d, v.dx, v.w], ['a "1.50" \\', '\\"2.50', "1.50", 'x " 4.50 \\\\', "3.10", ["-0", "1e3", "9007199254740993", "12345678901234567", "12.0", "7"], { x: "7", y: "8.0" }]);
  assert.equal(Object.getOwnPropertyDescriptor(v, "__proto__")?.value, "0.10");
  // An array or object inside the document is read on its own too.
  assert.deepEqual(numbersInJson((exactJson(text) as { w: unknown }).w, { keys: [["x", "decimal"]] }, "doc"), { x: "7", y: "8.0" });
  // A document that is no JSON is refused as JSON.parse refuses it.
  assert.throws(() => exactJson(`{"n": 1.50,}`), SyntaxError);
});

test("a row whose columns were not read is an object of them inside a document", () => {
  assert.equal(renderType(checked({ type: "array", items: { type: "object" } }), "postgres"), "Record<string, Json>[]");
});

test("every date and time parameter takes a string: a timestamptz one the text that names its zone, which run returns, and no Date", () => {
  assert.equal(renderParamType(pg("timestamptz"), "postgres"), "string");
  assert.equal(renderParamType(array(pg("timestamptz")), "postgres"), "string[]");
  for (const name of ["timestamp", "date"]) {
    assert.equal(renderParamType(pg(name), "postgres"), "string");
    assert.equal(renderParamType(array(pg(name)), "postgres"), "string[]");
  }
  for (const name of ["datetime", "timestamp", "date"]) assert.equal(renderParamType(my(name), "mysql"), "string");
  // What MySQL answers by what is bound for a placeholder compared with a DATE and a DATETIME.
  assert.equal(renderParamType(oneOf(my("date"), my("datetime")), "mysql"), "string");
});

test("a returned array's elements may be NULL unless the statement shows they are not; a parameter's are strict", () => {
  // Postgres lets any array hold NULL elements, whatever a column's NOT NULL says: a table's array
  // column is `(T | null)[]`, and so is `array_agg(u.email)` over a LEFT JOIN, `{NULL}` for a team
  // with no users. An array the statement builds from values it shows are not NULL is `T[]`.
  const texts = (nullable = true): EngineType => array(pg("text"), nullable);
  assert.equal(renderType(texts()), "(string | null)[]");
  assert.equal(renderType(texts(false)), "string[]");
  assert.equal(renderType(array(enumOf("public.mood", ["ok", "sad"]))), `("ok" | "sad" | null)[]`);
  // A top-level array parameter's elements take no NULL, as the parameter itself takes NULL only
  // when cast to `nullable(…)` or written bare to a nullable column: a NULL in `= any(:ids)`
  // matches nothing. An array inside a
  // structured parameter's member keeps NULL elements, so a built array goes back into a row.
  assert.equal(renderParamType(texts()), "string[]");
  assert.equal(renderParamType(array(pg("int8"))), "(number | bigint | string)[]");
  assert.equal(renderParamType(array(pg("int4"))), "number[]");
  const member = record([field("tags", texts())]);
  const members = [{ written: "text[]" }];
  assert.equal(renderParamType(member, "postgres", false, members), "{ tags: (string | null)[] }");
});

test("a JSON value nothing constrains is any JSON value, Json, and so is a value nothing types inside JSON the statement builds; its parameter takes whatever JSON.stringify writes", () => {
  for (const dialect of ["postgres", "mysql", "sqlite"] as const) {
    assert.equal(renderType({ kind: "json" }, dialect), "Json");
    assert.equal(renderParamType({ kind: "json" }, dialect), "JsonInput");
  }
  // Json admits null, which a NOT NULL jsonb column can hold, so a nullable one reads the same; so does JsonInput.
  assert.equal(orNull("Json"), "Json");
  assert.equal(orNull("JsonInput"), "JsonInput");
  assert.equal(orNull("string"), "string | null");
  // A union that admits null already reads the same; null deeper in it, or in a string, is no member
  // (as `or_null` in engine/cli/src/typescript.rs).
  assert.equal(orNull("string | null"), "string | null");
  assert.equal(orNull("null"), "null");
  assert.equal(orNull("{ a: string | null }"), "{ a: string | null } | null");
  assert.equal(orNull("(string | null)[]"), "(string | null)[] | null");
  assert.equal(orNull('"a | null" | "café"'), '"a | null" | "café" | null');
  assert.equal(orNull("Map<string, number | null>"), "Map<string, number | null> | null");
  // So does a nullable slot inside a document of a schema that admits null.
  assert.equal(renderType(checked({ anyOf: [{ type: ["string", "null"] }, { type: "null" }] })), "string | null");
  assert.equal(renderType(array(pg("jsonb"))), "Json[]");
  assert.equal(renderType(checked({ type: "array", items: {} })), "Json[]");
  assert.equal(renderType(checked(object({ k: {}, n: {}, s: { type: ["string", "null"] }, mystery: { $comment: "pg type mystery" } }))), "{ k: Json; n: Json; s: string | null; mystery: Json }");
  // Outside JSON, a value nothing types may be any value: SQLite's json_extract, a column with no declared type.
  assert.equal(renderType({ kind: "unknown" }, "sqlite"), "unknown");
});

test("a JSON column a CHECK holds to a JSON Schema is the type of the values the schema admits", () => {
  const json = checked;
  const open = { type: "object", properties: { name: { type: "string" }, age: { type: ["integer", "null"] } }, required: ["name"], additionalProperties: true };
  // Other keys that may hold anything need no index signature beside the named ones, so a misspelled key is an error.
  assert.equal(renderType(json(open)), "{ name: string; age?: number | null }");
  assert.equal(renderType(json({ ...open, additionalProperties: false })), "{ name: string; age?: number | null }");
  assert.equal(renderType(json({ ...open, additionalProperties: { type: "boolean" } })), "{ name: string; age?: number | null; [key: string]: Json | undefined }");
  assert.equal(renderType(json({ type: "object", additionalProperties: true })), "{ [key: string]: Json }");
  assert.equal(renderType(json({ type: "object", additionalProperties: { type: "string" } })), "{ [key: string]: string }");
  assert.equal(renderType(json({ type: "object", additionalProperties: false })), "Record<never, never>");
  assert.equal(renderType(json({ type: ["object", "null"] })), "Record<string, Json> | null");
  // A discriminated union, a literal object, a tuple with an optional element and a rest.
  const tagged = { anyOf: [
    { type: "object", properties: { kind: { enum: ["a"] }, x: { type: "number" } }, required: ["kind", "x"], additionalProperties: false },
    { type: "object", properties: { kind: { enum: ["b"] } }, required: ["kind"], additionalProperties: false },
  ] };
  assert.equal(renderType(json(tagged)), `{ kind: "a"; x: number } | { kind: "b" }`);
  // An open object among a union's objects keeps its signature: `"x" in v` would otherwise drop
  // the `b` member, which may hold an `x` of any type, and narrow `v.x` to a number.
  const openTagged = { anyOf: tagged.anyOf.map((s) => ({ ...s, additionalProperties: true })) };
  assert.equal(renderType(json(openTagged)), `{ kind: "a"; x: number; [key: string]: Json | undefined } | { kind: "b"; [key: string]: Json | undefined }`);
  assert.equal(renderParamType(json(openTagged), "postgres"), `{ kind: "a"; x: number; [key: string]: Json | undefined } | { kind: "b"; [key: string]: Json | undefined }`);
  assert.equal(renderType(json({ anyOf: [{ anyOf: [open, { type: "string" }] }, { enum: [{ name: "x" }] }] })), `{ name: string; age?: number | null; [key: string]: Json | undefined } | string | { name: "x" }`);
  // One object in a union, beside other types, has no other object to narrow to.
  assert.equal(renderType(json({ anyOf: [open, { type: "string" }] })), "{ name: string; age?: number | null } | string");
  assert.equal(renderType(json({ ...open, type: ["object", "null"] })), "{ name: string; age?: number | null } | null");
  // A property's own schema is no member of the union around its object.
  assert.equal(renderType(json({ anyOf: [{ type: "object", properties: { inner: open }, required: ["inner"], additionalProperties: false }, { type: "object", properties: { other: { type: "string" } }, additionalProperties: false }] })), "{ inner: { name: string; age?: number | null } } | { other?: string }");
  assert.equal(renderType(json({ enum: [{ a: 1, "b-c": [true, null] }, "x", 2, null] })), `{ a: 1; "b-c": [true, null] } | "x" | 2 | null`);
  assert.equal(renderType(json({ type: "array", prefixItems: [{ type: "string" }, { type: ["number", "null"] }], items: { type: "boolean" }, minItems: 1 })), "[string, (number | null)?, ...boolean[]]");
  assert.equal(renderType(json({ type: "array", prefixItems: [{ type: "string" }], items: false, minItems: 1 })), "[string]");
  assert.equal(renderType(json({ type: "array", items: { type: ["string", "integer"] } })), "(string | number)[]");
  assert.equal(renderType(json({ type: "array", items: false })), "[]");
  assert.equal(renderType(json(false)), "never");
  assert.equal(renderType(json({})), "Json");
  assert.equal(renderType(json({ type: "array" })), "Json[]");
  // Reylo parses JSON on every driver, and a parameter's integer takes a BigInt too, which `.run()`
  // writes as its digits, so one past 2^53 - 1 stays exact.
  assert.equal(renderParamType(json(open), "postgres"), "{ name: string; age?: number | bigint | null }");
  assert.equal(renderParamType(json({ type: "array", items: { type: ["number", "integer"], minimum: 0 } }), "sqlite"), "(number | bigint)[]");
  assert.equal(renderParamType(json({ type: "array", prefixItems: [{ type: "integer" }], items: { type: "number" } }), "mysql"), "[(number | bigint)?, ...number[]]");
  // Beside a field that takes a BigInt, an index signature takes any value, which the run time checks against the schema.
  assert.equal(renderParamType(json({ type: "object", properties: { id: { type: "integer" } }, required: ["id"], additionalProperties: { type: "string" } }), "postgres"), "{ id: number | bigint; [key: string]: unknown }");
  assert.equal(renderType({ kind: "json" }), "Json");
});

test("a tagged union is { tag, value } as a value", () => {
  const choice = { kind: "tagged_union", alternatives: [{ tag: "num", type: { kind: "integer", bits: 64 }, nullable: true }, { tag: "str", type: { kind: "string" }, nullable: true }], label: "union" } as unknown as EngineType;
  assert.equal(renderType(choice), `{ tag: "num"; value: bigint | null } | { tag: "str"; value: string | null }`);
});

test("never renders as never, alone and in arrays", () => {
  const never: EngineType = { kind: "never" };
  const row = record([field("xs", array(never, false))]);
  for (const dialect of ["postgres", "mysql", "sqlite", "sqlserver", "clickhouse"] as const) {
    assert.equal(renderType(never, dialect), "never", dialect);
    assert.equal(renderParamType(never, dialect), "never", dialect);
    assert.equal(renderType(array(never, false), dialect), "never[]", dialect);
    assert.equal(renderParamType(row, dialect, false, [{ written: "never[]" }]), "{ xs: never[] }", dialect);
  }
  // `{"not": {}}` admits neither numbers nor arrays, so a decimal beside it keeps decimal decoding.
  const decimalOrNever = checked({ type: "array", items: { anyOf: [{ type: "number", format: "decimal" }, { not: {} }] } });
  assert.equal(renderType(decimalOrNever, "postgres"), "string[]");
  assert.deepEqual(jsonNumbers(decimalOrNever, "postgres"), { items: "decimal" });
  // `allow_nested_arrays: true` never widens an empty array of `never` to `NestedArray<never>`.
  const pgNeverArray: EngineType = { kind: "array", label: "_never", element: { type: never } };
  const jsonEmpty = checked({ type: "array", items: { not: {} } });
  const jsonFalse = checked({ type: "array", items: false });
  const nested = analysisWithNestedArrays({
    columns: [{ type: pgNeverArray }, { type: jsonEmpty }, { type: jsonFalse }],
    params: [{ type: pgNeverArray }],
  });
  assert.equal(renderType(nested.columns[0]!.type, "postgres"), "never[]");
  assert.equal(renderParamType(nested.params[0]!.type, "postgres"), "never[]");
  assert.equal(renderType(nested.columns[1]!.type, "postgres"), "[]");
  assert.equal(renderType(nested.columns[2]!.type, "postgres"), "[]");
  // Optional `never` fields on ordinary Postgres composites render as optional (`b?: never`).
  const optComposite = record([field("a", pg("int4")), field("b", never, false, true)], "public.box");
  assert.equal(renderParamType(optComposite, "postgres"), "{ a: number; b?: never }");
});
