import { test } from "node:test";
import assert from "node:assert/strict";
import { DatabaseSync } from "node:sqlite";
import { defineQuery } from "../src/index.ts";
import type { Dialect } from "../src/definition.ts";
import type { EngineType } from "../src/engine.ts";
import { renderParamType } from "../src/render.ts";
import { checkFor } from "../src/checks.ts";
import { prepareRows as prepare, rowsOf, variant, type Members, type RowsType } from "../src/rows.ts";
import { ParameterError, writeJson } from "../src/values.ts";
import { array, checked, field, lite, my, pg, record } from "./descriptors.ts";
import { on } from "./run.ts";
import { pgPool } from "./stand-ins.ts";

const prepareRows = (name: string, type: RowsType, value: unknown, dialect: Dialect, inserted: boolean) => prepare(name, type, value, dialect, inserted, type.fields.map((f) => checkFor(f.type, dialect, f.schema)));

/** A structured parameter as the engine gives it: its type (one record, or an array of them) and its column list as written. */
function structured(one: boolean, members: [name: string, type: EngineType, written: string, nullable: boolean, optional: boolean, schema?: object][]): { type: EngineType; members: Members; rows: RowsType } {
  const row = record(members.map(([name, type, , nullable, optional]) => field(name, type, nullable, optional)));
  const type: EngineType = one ? row : { kind: "array", element: { type: row } };
  const written: Members = members.map(([, , w, , , schema]) => (schema === undefined ? { written: w } : { written: w, schema: schema as { [key: string]: unknown } }));
  return { type, members: written, rows: rowsOf(type, written) };
}

// What the engine gives for `:events::rows(id int8 not null, ts timestamptz not null, status? text
// not null, amount numeric(12,2), tags text[], meta jsonb('{"type": "object", …}'))`.
const meta = { type: "object", properties: { source: { type: "string" } }, required: ["source"] };
const eventMembers: Parameters<typeof structured>[1] = [
  ["id", pg("int8"), "int8", false, false],
  ["ts", pg("timestamptz"), "timestamptz", false, false],
  ["status", pg("text"), "text", false, true],
  ["amount", { ...pg("numeric"), precision: 12, min_scale: 2, max_scale: 2 } as EngineType, "numeric(12,2)", true, true],
  ["tags", array(pg("text")), "text[]", true, true],
  ["meta", checked({ ...meta, additionalProperties: true }), "jsonb", true, true, meta],
];
const eventsOf = structured(false, eventMembers);
const events = eventsOf.rows;

test("the caller's type is the column list's: each key as its parameter type takes it, ? where it may be left out, | null where it may be null", () => {
  assert.equal(
    renderParamType(eventsOf.type, "postgres", false, eventsOf.members),
    "readonly { id: number | bigint | string; ts: string; status?: string; amount?: string | null; tags?: (string | null)[] | null; meta?: { source: string } | null }[]",
  );
  const one = structured(true, eventMembers.slice(0, 1));
  assert.equal(renderParamType(one.type, "postgres", false, one.members), "{ id: number | bigint | string }");
});

test("a value is checked against its column list, and written as the JSON the statement reads", () => {
  const row = { id: 9007199254740993n, ts: "2026-10-20T10:00:00.000Z", status: "done", amount: "1.50", tags: ["a"], meta: { source: "x" } };
  // Postgres reads a 64-bit integer from its digits exactly, and the run time binds the JSON value.
  assert.deepEqual(prepareRows("events", events, [row], "postgres", true).value, [{ id: "9007199254740993", ts: "2026-10-20T10:00:00.000Z", status: "done", amount: "1.50", tags: ["a"], meta: { source: "x" } }]);
  // MySQL and SQLite take the JSON text, with the integer a bare number, and MySQL an instant's offset, since it drops a `Z`.
  assert.equal(prepareRows("events", events, [row], "mysql", true).value, `[{"id":9007199254740993,"ts":"2026-10-20T10:00:00.000+00:00","status":"done","amount":"1.50","tags":["a"],"meta":{"source":"x"}}]`);
  const refused: [unknown, RegExp][] = [
    [{ ts: "2026-10-20T10:00:00Z" }, /row 1: "id" is int8 not null, and the row leaves it out/],
    [{ id: 1, ts: "2026-10-20T10:00:00Z", status: null }, /"status" is text not null, and the row gives null; leave the key out for the column's default/],
    [{ id: 1, ts: "2026-10-20T10:00:00Z", stauts: "x" }, /the column list names no key "stauts"/],
    [{ id: 2 ** 53, ts: "2026-10-20T10:00:00Z" }, /past 2\^53 - 1/],
    [{ id: 2n ** 63n, ts: "2026-10-20T10:00:00Z" }, /from -9223372036854775808 to 9223372036854775807/],
    [{ id: 1.5, ts: "2026-10-20T10:00:00Z" }, /"id" is int8, an integer; got 1.5/],
    [{ id: 1, ts: "2026-10-20 10:00" }, /names its zone/],
    [{ id: 1, ts: new Date() }, /not a Date: pass date.toISOString\(\)/],
    [{ id: 1, ts: "2026-10-20T10:00:00Z", amount: "1.234" }, /keeps 2 digits after the point, so 1.234 would be rounded/],
    [{ id: 1, ts: "2026-10-20T10:00:00Z", amount: "12345678901" }, /at most 10 digits before the point/],
    [{ id: 1, ts: "2026-10-20T10:00:00Z", tags: ["a", 1] }, /"tags" element 2 is text, a string; got 1/],
    [{ id: 1, ts: "2026-10-20T10:00:00Z", meta: () => 1 }, /holds a JSON value/],
  ];
  for (const [value, message] of refused) assert.throws(() => prepareRows("events", events, [value], "postgres", true), message, JSON.stringify(value, (_, v) => (typeof v === "bigint" ? `${v}n` : v)));
  // A BigInt inside a JSON member is written as its digits, within the 64-bit integers SQLite reads from JSON.
  const big = { id: 1, ts: "2026-10-20T10:00:00Z", meta: { source: "x", n: 9007199254740993n } };
  assert.match(prepareRows("events", events, [big], "sqlite", true).value as string, /\{"source":"x","n":9007199254740993\}/);
  assert.throws(() => prepareRows("events", events, [{ ...big, meta: { source: "x", n: 2n ** 63n } }], "sqlite", true), /the BigInt 9223372036854775808, which SQLite reads from JSON as a float/);
  // A BigInt member is JSON whatever toJSON an app gives BigInt.
  const proto = BigInt.prototype as unknown as { toJSON?: () => unknown };
  proto.toJSON = () => undefined;
  try {
    const one = { fields: [{ name: "n", type: { kind: "json" }, written: "json", nullable: false, optional: false }], one: true } as unknown as Parameters<typeof prepareRows>[1];
    assert.equal(prepareRows("one", one, { n: 9007199254740993n }, "sqlite", false).value, '{"n":9007199254740993}');
  } finally {
    delete proto.toJSON;
  }
  assert.throws(() => prepareRows("events", events, { id: 1 }, "postgres", true), /pass an array of objects, one per row; got an object/);
  assert.throws(() => prepareRows("user", { ...events, one: true }, [], "postgres", true), /each row is an object/);
});

test("a member is held to its type's own limits, whatever name it is written by: a finer decimal is refused, and a finer time cut", () => {
  const numeric = (precision: number, scale: number): EngineType => ({ kind: "decimal", precision, min_scale: scale, max_scale: scale, nan: true, label: "numeric" });
  const one = (type: EngineType, written: string, dialect: Dialect = "postgres") => (v: unknown) => {
    const { value } = prepareRows("p", structured(true, [["v", type, written, false, false]]).rows, { v }, dialect, false);
    return typeof value === "string" ? JSON.parse(value).v : (value as { v: unknown }).v;
  };
  // A domain over numeric(12,2), a scale before the point, and one past the precision.
  const cents = one(numeric(12, 2), "cents"), hundreds = one(numeric(3, -2), "numeric(3,-2)"), small = one(numeric(3, 5), "numeric(3,5)");
  for (const v of ["1.23", "1.2300", "-9999999999.99", 0, "0.000", "123e-2", "1.23e1", "00012.5"]) assert.equal(cents(v), v);
  for (const v of ["1.235", 1.235, "1e-3", "123.4e-2"]) assert.throws(() => cents(v), /"v" is cents, which keeps 2 digits after the point, so .* would be rounded/);
  for (const v of ["10000000000", 1e10, "0.1e12"]) assert.throws(() => cents(v), /"v" is cents, which holds at most 10 digits before the point; got/);
  for (const v of ["99900", "-99900", "0", "0.00", "9.99e4"]) assert.equal(hundreds(v), v);
  for (const v of ["99901", "1250", "0.5"]) assert.throws(() => hundreds(v), /would be rounded/);
  assert.throws(() => hundreds("100000"), /at most 5 digits before the point/);
  for (const v of ["0.00999", "-0.00999", "0", "0.00000"]) assert.equal(small(v), v);
  assert.throws(() => small("0.009991"), /would be rounded/);
  assert.throws(() => small("0.01"), /is numeric\(3,5\), which holds at most/);
  const timed = (kind: string, tick: string, written: string) => one({ kind, tick, label: written.replace(/\(.*/, "") } as unknown as EngineType, written);
  const to = [
    [timed("instant", "1/1000", "timestamptz(3)"), "2026-10-20 23:59:59.9996+05:30", "2026-10-20 23:59:59.999+05:30"],
    [timed("instant", "1", "timestamptz(0)"), "2026-10-20T23:59:59.9996Z", "2026-10-20T23:59:59.0Z"],
    [timed("instant", "1/1000000", "timestamptz"), "2026-10-20T23:59:59.9999996Z", "2026-10-20T23:59:59.999999Z"],
    [timed("instant", "1/1000000", "timestamptz"), "2026-10-20T23:59:59.5Z", "2026-10-20T23:59:59.5Z"],
    [timed("datetime", "1/1000", "timestamp(3)"), "0044-03-15 23:59:59.9996 BC", "0044-03-15 23:59:59.999 BC"],
    [timed("datetime", "1/1000", "timestamp(3)"), "infinity", "infinity"],
    [timed("time", "1/1000", "time(3)"), "23:59:59.9996", "23:59:59.999"],
    [timed("duration", "1/1000", "interval(3)"), "P1DT0.9996S", "P1DT0.999S"],
    [timed("duration", "1/1000", "interval(3)"), "1 day 00:00:00.9996", "1 day 00:00:00.999"],
    [timed("duration", "1", "interval(0)"), "PT1H-2.9S", "PT1H-2.0S"],
    [timed("duration", "1", "interval(0)"), "@ 1 day 2.9 secs ago", "@ 1 day 2.0 secs ago"],
    [timed("duration", "1", "interval(0)"), "2.9", "2.0"],
    [timed("duration", "1", "interval(0)"), "1 day -2.9", "1 day -2.0"],
    [timed("duration", "1", "interval(0)"), "1:30.9", "1:30.0"],
    [timed("duration", "1", "interval(0)"), "PT.9S", "PT.0S"],
    // The fraction of an hour, a minute or a day is no fraction of a second.
    ...["PT1.5H", "PT1H30.5M", "P1.5D", "PT1.5", "P1.5", "1.5 days", "123456.5 hours", "1.5 mons"].map((v) => [timed("duration", "1", "interval(0)"), v, v] as const),
    [timed("duration", "60", "interval"), "1 day 00:01:30", "1 day 00:01:30"],
    // Digits with no colon, and a Julian day's fraction.
    [timed("datetime", "1", "timestamp(0)"), "20261020T235959.6", "20261020T235959.0"],
    [timed("datetime", "1/1000", "timestamp(3)"), "2026-10-20t235959.9996", "2026-10-20t235959.999"],
    [timed("time", "1/1000", "time(3)"), "23:59:9.9996", "23:59:9.999"],
    [timed("datetime", "1", "timestamp(0)"), "20261020235959.6", "20261020235959.0"],
    [timed("datetime", "1", "timestamp(0)"), "J2461334.9999999", "J2461334.9999999"],
  ] as const;
  for (const [cut, given, kept] of to) assert.equal(cut(given), kept);
  assert.deepEqual(one(array({ kind: "time", tick: "1", label: "time" } as unknown as EngineType), "time(0)[]")(["23:59:59.6", null]), ["23:59:59.0", null]);
});

test("text and bytes are held to the length their type states, in its own unit, whatever name it is written by", () => {
  const one = (type: object, written: string, dialect: Dialect) => (v: unknown) => prepareRows("p", structured(true, [["v", type as EngineType, written, false, false]]).rows, { v }, dialect, false);
  const refuses = (check: (v: unknown) => unknown, v: unknown, why: RegExp) => assert.throws(() => check(v), why);
  const code = one({ kind: "string", size: { max: 4 }, label: "public.code" }, "code", "postgres");
  for (const v of ["", "ABCD", "é😀éé"]) code(v);
  refuses(code, "ABCD ", /"v" is code, at most 4 characters; got 5/);
  const name = one({ kind: "string", label: "name" }, "name", "postgres"), char = one({ kind: "string", label: "char" }, '"char"', "postgres");
  name("n".repeat(63)), char("a"), char(""), char("\\200");
  refuses(name, `${"n".repeat(62)}é`, /at most 63 bytes; got 64/);
  refuses(char, "ab", /at most 1 bytes; got 2/);
  // Postgres reads this one as "A", the low byte of its number.
  refuses(char, "\\501", /at most 1 bytes; got 4/);
  one({ kind: "string", label: "public.name" }, "public.name", "postgres")("n".repeat(64));
  const wide = one({ kind: "string", encoding: "UTF-16", ill_formed: true, size: { max: 4, unit: "code_unit" }, label: "nvarchar" }, "nvarchar(4)", "sqlserver");
  wide("abcd"), wide("ab😀");
  refuses(wide, "abc😀", /at most 4 UTF-16 code units; got 5/);
  for (const [encoding, held] of [["windows-1252", "éééé"], ["UTF-8", "éé"]] as const) {
    const paged = one({ kind: "string", encoding, size: { max: 4, unit: "byte" }, label: "varchar" }, "varchar(4)", "sqlserver");
    paged(held);
    refuses(paged, `${held}é`, /at most 4 bytes; got [56]/);
  }
  const key = one({ kind: "bytes", size: { exact: 4 }, label: "binary" }, "binary(4)", "mysql"), blob = one({ kind: "bytes", size: { max: 4 }, label: "varbinary" }, "varbinary(4)", "mysql");
  key(new Uint8Array(4)), blob(new Uint8Array(2));
  refuses(key, new Uint8Array(3), /"v" is binary\(4\), 4 bytes; got 3, which the database would add zero bytes to/);
  for (const check of [key, blob]) refuses(check, new Uint8Array(5), /at most 4 bytes; got 5/);
});

test("NaN, an infinity and -0, which JSON has no number for, go in where the member's type holds them, in the form its database reads", () => {
  // Postgres's floats and numeric hold all three, and their inputs read each from its text; a
  // sized numeric holds NaN alone.
  const sized: EngineType = { kind: "decimal", precision: 12, min_scale: 2, max_scale: 2, nan: true, label: "numeric" };
  const m = structured(false, [
    ["f", pg("float8"), "float8", true, true],
    ["n", pg("numeric"), "numeric", true, true],
    ["p", sized, "numeric(12,2)", true, true],
    ["fs", array(pg("float4")), "float4[]", true, true],
  ]).rows;
  assert.deepEqual(prepareRows("m", m, [{ f: NaN, n: Infinity, p: NaN, fs: [Infinity, -Infinity, -0, null, 1.5] }, { f: -0, n: "-Infinity", p: "NaN" }, { f: 1.5, n: "NaN" }], "postgres", false).value, [
    { f: "NaN", n: "Infinity", p: "NaN", fs: ["Infinity", "-Infinity", "-0", null, 1.5] },
    { f: "-0", n: "-Infinity", p: "NaN" },
    { f: 1.5, n: "NaN" },
  ]);
  assert.throws(() => prepareRows("m", m, [{ p: Infinity }], "postgres", false), /row 1: "p" is numeric\(12,2\), which holds no infinity; got Infinity\./);
  // MySQL's floats hold -0 alone of the three, which its JSON reader takes from `-0e0`, and its
  // DECIMAL none; SQLite's REAL holds the infinities too, which its reader takes from `9e999`, as
  // SQLite writes one.
  const doubles = structured(false, [["d", my("double"), "double", false, false]]).rows;
  assert.equal(prepareRows("z", doubles, [{ d: -0 }, { d: 1.5 }], "mysql", true).value, `[{"d":-0e0},{"d":"1.5"}]`);
  for (const d of [NaN, Infinity, -Infinity]) assert.throws(() => prepareRows("z", doubles, [{ d }], "mysql", true), new RegExp(`"d" is double, a finite number; got ${d}\\.`));
  const decimals = structured(false, [["a", my("decimal"), "decimal(12,2)", false, false]]).rows;
  for (const a of [NaN, "NaN", Infinity, "-Infinity"]) assert.throws(() => prepareRows("z", decimals, [{ a }], "mysql", true), /"a" is decimal\(12,2\), which holds no (NaN|infinity); got (NaN|Infinity|-Infinity)\./);
  const reals = structured(false, [["x", lite("real"), "real", false, false], ["n", lite("numeric"), "numeric", true, true]]).rows;
  // A NUMERIC takes -0 as its float, which keeps the sign its integer would drop.
  assert.equal(prepareRows("t", reals, [{ x: Infinity, n: -Infinity }, { x: -Infinity }, { x: -0, n: -0 }, { x: 1, n: 2 }], "sqlite", false).value, `[{"x":9e999,"n":-9e999},{"x":-9e999},{"x":-0e0,"n":-0e0},{"x":1,"n":2}]`);
  assert.throws(() => prepareRows("t", reals, [{ x: NaN }], "sqlite", false), /"x" is real, a number other than NaN; got NaN\./);
  // A JSON member, and a member of a type the run time has no rule for, hold their numbers as a
  // JSON parameter does: as each database's JSON reads them, or refused where it holds none.
  const docs = structured(false, [["doc", { kind: "json" }, "json", false, false], ["v", { kind: "unknown" }, "blob", true, true]]).rows;
  assert.equal(prepareRows("d", docs, [{ doc: { z: -0, inf: Infinity } }], "sqlite", false).value, `[{"doc":{"z":-0e0,"inf":9e999}}]`);
  assert.equal(prepareRows("d", docs, [{ doc: [-0] }], "mysql", false).value, `[{"doc":[-0e0]}]`);
  assert.throws(() => prepareRows("d", docs, [{ doc: { n: [NaN] } }], "mysql", false), /^TypeError: Parameter "d": row 1: "doc" at \/n\/0 is NaN, which MySQL holds no value for/);
  assert.throws(() => prepareRows("d", docs, [{ doc: 1, v: NaN }], "sqlite", false), /^TypeError: Parameter "d": at \/0\/v is NaN, which SQLite holds no value for/);
  // A JSON member is written as it would be alone: its toJSON() takes the key a value alone has.
  const { rawJSON } = JSON as unknown as { rawJSON(text: string): unknown };
  const keyed = { toJSON: (key: string) => (key === "" ? { saved: true, big: rawJSON("12345678901234567890"), s: rawJSON(String.raw`"\u0061"`), z: -0 } : undefined) };
  for (const dialect of ["mysql", "sqlite"] as const) assert.equal(prepareRows("d", docs, [{ doc: keyed }], dialect, false).value, String.raw`[{"doc":{"saved":true,"big":12345678901234567890,"s":"\u0061","z":-0e0}}]`);
});

test("a member is read from the row's own keys: a column named after a member of every object is left out when the row leaves it out, and a JSON member is written as JSON.stringify writes it", () => {
  const named = structured(false, [
    ["name", pg("text"), "text", false, false],
    ["constructor", pg("text"), "text", true, true],
    ["__proto__", pg("text"), "text", true, true],
    ["meta", pg("jsonb"), "jsonb", true, true],
  ]).rows;
  for (const dialect of ["postgres", "mysql", "sqlite"] as const) {
    const out = prepareRows("items", named, [{ name: "a" }], dialect, true);
    assert.deepEqual([...out.present], ["name"], dialect);
    assert.deepEqual(dialect === "postgres" ? out.value : JSON.parse(out.value as string), [{ name: "a" }], dialect);
  }
  // Given, each is a key like any other.
  const given = [{ name: "a", constructor: "c", ["__proto__"]: "p" }];
  assert.equal(prepareRows("items", named, given, "mysql", true).value, `[{"name":"a","constructor":"c","__proto__":"p"}]`);
  assert.equal(JSON.stringify(prepareRows("items", named, given, "postgres", true).value), `[{"name":"a","constructor":"c","__proto__":"p"}]`);
  // A value with a toJSON(), as a Date, is its JSON, and a key whose value is undefined is left out, on every database.
  const meta = [{ name: "a", meta: { at: new Date(0), gone: undefined, list: [new Date(1), undefined] } }];
  const json = `[{"name":"a","meta":{"at":"1970-01-01T00:00:00.000Z","list":["1970-01-01T00:00:00.001Z",null]}}]`;
  assert.equal(prepareRows("items", named, meta, "mysql", true).value, json);
  assert.equal(prepareRows("items", named, meta, "sqlite", true).value, json);
  assert.equal(JSON.stringify(prepareRows("items", named, meta, "postgres", true).value), json);
});

test("a JSON member that takes no null refuses a value JSON.stringify writes as null, which the database would read as SQL's NULL", () => {
  const rawJson = (JSON as { rawJSON?: (text: string) => unknown }).rawJSON;
  const nulls: [string, () => unknown][] = [["a toJSON() that gives null", () => ({ toJSON: () => null })], ["an invalid Date", () => new Date(NaN)], ...(rawJson ? [["JSON.rawJSON", () => rawJson("null")] as [string, () => unknown]] : [])];
  for (const [dialect, json] of [["postgres", pg("jsonb")], ["mysql", my("json")], ["sqlite", { kind: "json" } as EngineType]] as const) {
    const rows = (nullable: boolean, optional: boolean) => structured(false, [["doc", json, "json", nullable, optional]]).rows;
    const sent = (type: RowsType, doc: unknown) => {
      const { value } = prepareRows("items", type, [{ doc }], dialect, true);
      return typeof value === "string" ? value : writeJson(value, dialect, (message) => { throw new ParameterError(message); });
    };
    for (const [what, value] of nulls) {
      assert.throws(() => sent(rows(false, false), value()), /^TypeError: Parameter "items": row 1: "doc" is json not null, and its value is written as JSON's null\.$/, `${dialect}, ${what}`);
      // A key left out takes the column's default, and one given as null doesn't.
      assert.throws(() => sent(rows(false, true), value()), /written as JSON's null; leave the key out for the column's default\.$/, `${dialect}, ${what}, optional`);
      assert.equal(sent(rows(true, false), value()), `[{"doc":null}]`, `${dialect}, ${what}, nullable`);
    }
    assert.equal(sent(rows(false, false), { deep: null, list: [null], at: new Date(NaN) }), `[{"doc":{"deep":null,"list":[null],"at":null}}]`, `${dialect}, a null inside`);
    assert.equal(sent(rows(false, false), "null"), `[{"doc":"null"}]`, `${dialect}, the text null`);
    // What a toJSON() gives as it is written decides, whatever it gave the check before.
    let reads = 0;
    assert.throws(() => sent(rows(false, false), { toJSON: () => (++reads === 1 ? {} : null) }), /written as JSON's null/, `${dialect}, a toJSON() that changes`);
    assert.equal(reads, 2, dialect);
    reads = 0;
    assert.throws(() => sent(rows(true, false), { toJSON: () => (++reads === 1 ? {} : undefined) }), /"doc" is json, which holds a JSON value, and its toJSON\(\) gives none\.$/, `${dialect}, a toJSON() that gives nothing`);
  }
});

test("the rows an insert writes carry the same keys, and its lists name only those", () => {
  const a = { id: 1, ts: "2026-10-20T10:00:00Z" };
  assert.throws(() => prepareRows("events", events, [a, { ...a, status: "x" }], "postgres", true), /row 2 gives "status", which row 1 leaves out/);
  // Elsewhere a key left out reads as NULL, so the rows may differ.
  assert.doesNotThrow(() => prepareRows("events", { ...events, fields: events.fields.filter((f) => f.name !== "status") }, [a, { ...a, amount: 1 }], "postgres", false));
  const { present } = prepareRows("events", events, [a, a], "postgres", true);
  const text = `with c as (select ? as n) insert into events ("id", "ts", "status", "amount", "tags", "meta") SELECT e."id", e."ts", e."status", e."amount", e."tags", e."meta" FROM x(?)`;
  const entries = (prefix: string) => ["id", "ts", "status", "amount", "tags", "meta"].map((n) => `${prefix}"${n}"`);
  const list = (entries: string[]) => {
    const start = text.indexOf(entries.join(", "));
    return { start, end: start + entries.join(", ").length, entries };
  };
  const structured = { name: "events", lists: [list(entries("")), list(entries("e."))] };
  // Each placeholder's mark after a list moves with what the list lost; one before the lists stays.
  const marks = [[text.indexOf("?"), text.indexOf("?") + 1], [text.lastIndexOf("?"), text.lastIndexOf("?") + 1]] as const;
  const written = variant(text, marks, structured, events.fields, present);
  assert.equal(written.text, `with c as (select ? as n) insert into events ("id", "ts") SELECT e."id", e."ts" FROM x(?)`);
  assert.deepEqual(written.marks, [[18, 19], [written.text.length - 2, written.text.length - 1]]);
  assert.deepEqual(written.marks!.map(([start, end]) => written.text.slice(start, end)), ["?", "?"]);
  assert.equal(variant(text, undefined, structured, events.fields, present).marks, undefined);
  assert.throws(() => prepareRows("p", { one: true, fields: [{ ...events.fields[2]! }] }, {}, "postgres", true), /every key is left out/);
});

test("a row's keys are its own, whatever names every object inherits: a setter or a read-only property on Object.prototype writes no member", () => {
  const named = structured(false, [
    ["id", pg("int4"), "int4", false, false],
    ["label", pg("text"), "text", true, true],
    ["zone", pg("text"), "text", true, true],
    ["meta", pg("jsonb"), "jsonb", true, true],
  ]).rows;
  const proto = Object.prototype as Record<string, unknown>;
  Object.defineProperty(proto, "label", { configurable: true, set: () => assert.fail("the setter ran") });
  Object.defineProperty(proto, "zone", { configurable: true, writable: false, value: undefined });
  try {
    const rows = [{ id: 1, label: "a", zone: "z", meta: { k: [1] } }, { id: 2, zone: null, label: "b", meta: null }];
    const json = `[{"id":1,"label":"a","zone":"z","meta":{"k":[1]}},{"id":2,"label":"b","zone":null,"meta":null}]`;
    for (const dialect of ["postgres", "mysql", "sqlite"] as const) {
      const out = prepareRows("items", named, rows, dialect, true);
      assert.deepEqual([...out.present], ["id", "label", "zone", "meta"], dialect);
      if (dialect !== "postgres") assert.equal(out.value, json, dialect);
      else for (const row of out.value as object[]) assert.ok(Object.getPrototypeOf(row) === Object.prototype && ["id", "label", "zone", "meta"].every((k) => Object.hasOwn(row, k)));
    }
    assert.equal(JSON.stringify(prepareRows("items", named, rows, "postgres", true).value), json);
    // The rows an insert writes are compared by the members each writes, in the column list's order.
    assert.throws(() => prepareRows("items", named, [{ id: 1, zone: "z" }, { id: 2 }], "mysql", true), /^TypeError: Parameter "items": row 2 leaves out "zone", which row 1 gives\./);
    assert.throws(() => prepareRows("items", named, [{ id: 1 }, { id: 2, meta: null, label: "b" }], "mysql", true), /^TypeError: Parameter "items": row 2 gives "label", which row 1 leaves out\./);
    assert.deepEqual([...prepareRows("items", named, [{ meta: 1, zone: undefined, id: 1, label: "a" }], "mysql", true).present], ["id", "label", "meta"]);
  } finally {
    delete proto.label;
    delete proto.zone;
  }
});

test("a 64-bit integer goes into MySQL's and SQLite's JSON as its digits, past 2^53 too, whatever toJSON an app gives BigInt", () => {
  const one = (type: EngineType, written: string) => structured(false, [["n", type, written, true, true]]).rows;
  const big = one(my("bigint"), "bigint");
  const unsigned = one({ kind: "integer", bits: 64, unsigned: true, label: "bigint unsigned" }, "bigint unsigned");
  const integer = one(lite("integer"), "integer");
  const check = () => {
    assert.equal(prepareRows("r", big, [{ n: 1 }, { n: -0 }, { n: 9007199254740991n }, { n: 9007199254740993n }, { n: "-9223372036854775808" }, { n: 2n ** 63n - 1n }], "mysql", true).value, `[{"n":1},{"n":0},{"n":9007199254740991},{"n":9007199254740993},{"n":-9223372036854775808},{"n":9223372036854775807}]`);
    assert.equal(prepareRows("r", unsigned, [{ n: 2n ** 64n - 1n }, { n: "18446744073709551615" }], "mysql", true).value, `[{"n":18446744073709551615},{"n":18446744073709551615}]`);
    assert.throws(() => prepareRows("r", unsigned, [{ n: 2n ** 64n }], "mysql", true), /"n" is bigint unsigned, from 0 to 18446744073709551615; got 18446744073709551616\./);
    assert.equal(prepareRows("r", integer, [{ n: 2n ** 62n }, { n: -0 }, { n: -(2n ** 63n) }, { n: 9007199254740993n }], "sqlite", false).value, `[{"n":4611686018427387904},{"n":0},{"n":-9223372036854775808},{"n":9007199254740993}]`);
  };
  check();
  const proto = BigInt.prototype as unknown as { toJSON?: () => unknown };
  proto.toJSON = function (this: bigint) {
    return Number(this);
  };
  try {
    check();
  } finally {
    delete proto.toJSON;
  }
  // Even one an app gives BigInt while the rows are written, from a value's own toJSON().
  const late = structured(false, [["v", { kind: "unknown" }, "blob", true, true], ["n", lite("integer"), "integer", true, true]]).rows;
  const installs = {
    toJSON: () => {
      proto.toJSON = function (this: bigint) {
        return Number(this);
      };
      return "x";
    },
  };
  try {
    assert.equal(prepareRows("r", late, [{ v: installs }, { n: 2n ** 60n + 1n }], "sqlite", false).value, `[{"v":"x"},{"n":1152921504606846977}]`);
  } finally {
    delete proto.toJSON;
  }
});

test("a MySQL BIT member goes into the JSON as the integer its bits make, past 2^53 as its digits, a BIT(1) as a truth value, 1 or 0, and bytes past its width are refused", () => {
  const one = (width: number) => structured(false, [["b", my("bit", width), `bit(${width})`, true, true]]).rows;
  const wide = [{ b: Uint8Array.of(5) }, { b: Uint8Array.of(0, 0x1f, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff) }, { b: Uint8Array.of(0xff, 0, 0, 0, 0, 0, 0, 1) }, { b: new Uint8Array(0) }, { b: null }];
  assert.equal(prepareRows("r", one(64), wide, "mysql", true).value, `[{"b":5},{"b":9007199254740991},{"b":18374686479671623681},{"b":0},{"b":null}]`);
  assert.equal(prepareRows("r", one(1), [{ b: true }, { b: false }, { b: 1 }, { b: 0 }], "mysql", true).value, `[{"b":true},{"b":false},{"b":1},{"b":0}]`);
  assert.throws(() => prepareRows("r", one(1), [{ b: 2 }], "mysql", true), /"b" is bit\(1\), true or false, or 1 or 0; got 2\./);
  assert.throws(() => prepareRows("r", one(8), [{ b: Uint8Array.of(1, 0) }], "mysql", true), /"b" is bit\(8\), at most 8 bits; got bytes holding more, which the database would refuse\./);
  assert.throws(() => prepareRows("r", one(8), [{ b: 5 }], "mysql", true), /"b" is bit\(8\), its bits' bytes, a Uint8Array; got 5\./);
});

test("an enum member takes exactly one of its labels, which MySQL would read as a position or store as its empty error value otherwise", () => {
  const labels = (label: string) => ({ kind: "enum", type: { kind: "string" }, values: [{ value: "ready" }, { value: "done" }], label }) as EngineType;
  const mysqlRows = structured(false, [["s", labels("enum"), "enum('ready','done')", false, false]]).rows;
  assert.equal(prepareRows("r", mysqlRows, [{ s: "ready" }, { s: "done" }], "mysql", true).value, `[{"s":"ready"},{"s":"done"}]`);
  for (const s of ["READY", "2", "0", "archived"]) assert.throws(() => prepareRows("r", mysqlRows, [{ s }], "mysql", true), new RegExp(`is the enum enum, one of "ready", "done"; got "${s}"\\.`));
  const postgresRows = structured(false, [["s", labels("public.state"), "state", false, false]]).rows;
  assert.throws(() => prepareRows("r", postgresRows, [{ s: "READY" }], "postgres", true), /is the enum public\.state, one of "ready", "done"; got "READY"\./);
});

test("a SQLite BOOLEAN member takes a truth value or a number, never text or bytes, which its cast would read as the number they begin with", () => {
  const boolean = { kind: "union", members: [{ kind: "integer", bits: 64 }, { kind: "float" }, { kind: "string" }, { kind: "bytes" }], label: "boolean" } as EngineType;
  const flags = structured(false, [["on_off", boolean, "boolean", false, false]]).rows;
  assert.equal(prepareRows("r", flags, [{ on_off: true }, { on_off: false }, { on_off: 1 }, { on_off: 0 }, { on_off: 2.5 }], "sqlite", true).value, `[{"on_off":true},{"on_off":false},{"on_off":1},{"on_off":0},{"on_off":2.5}]`);
  for (const on_off of ["true", "1abc", Uint8Array.of(0x12, 0x34), NaN]) assert.throws(() => prepareRows("r", flags, [{ on_off }], "sqlite", true), /"on_off" is boolean, true or false, or a number; got /);
});

test("a pgvector vector member takes an array of finite numbers, written as the text pgvector reads", () => {
  const itemsOf = structured(false, [
    ["embedding", pg("vector"), "vector(3)", false, false],
    ["history", array(pg("halfvec")), "halfvec[]", true, true],
  ]);
  const items = itemsOf.rows;
  assert.equal(renderParamType(itemsOf.type, "postgres", false, itemsOf.members), "readonly { embedding: number[]; history?: (number[] | null)[] | null }[]");
  assert.deepEqual(prepareRows("items", items, [{ embedding: [1, 2.5, 3], history: [[0.5], null] }], "postgres", true).value, [{ embedding: "[1,2.5,3]", history: ["[0.5]", null] }]);
  // pgvector keeps -0, which JSON.stringify writes as 0.
  assert.deepEqual(prepareRows("items", items, [{ embedding: [-0, 1, 2] }], "postgres", true).value, [{ embedding: "[-0,1,2]" }]);
  const docs = structured(false, [["doc", record([field("embedding", pg("vector"))], "doc"), "doc", false, false]]).rows;
  assert.deepEqual(prepareRows("docs", docs, [{ doc: { embedding: [-0, 1] } }], "postgres", true).value, [{ doc: { embedding: "[-0,1]" } }]);
  for (const embedding of [[], [1, NaN], ["1"], "x".length]) assert.throws(() => prepareRows("items", items, [{ embedding }], "postgres", true), /embedding.* is vector\(3\), an array of finite numbers with one at least/);
});

test("a MySQL VECTOR member takes an array of finite numbers no longer than its column, and a SET member its labels alone", () => {
  const float = { kind: "float", exponent_bits: 8, mantissa_bits: 23 };
  const itemsOf = structured(false, [
    ["emb", { kind: "array", label: "vector", element: { type: float } } as unknown as EngineType, "vector(3)", false, false],
    ["tags", { ...my("set"), element: { type: { kind: "enum", type: { kind: "string" }, values: [{ value: "a" }, { value: "b" }] } } } as EngineType, "set('a','b')", true, true],
  ]);
  const items = itemsOf.rows;
  assert.equal(renderParamType(itemsOf.type, "mysql", false, itemsOf.members), `readonly { emb: number[]; tags?: Set<"a" | "b"> | null }[]`);
  assert.equal(prepareRows("items", items, [{ emb: [1, 2.5], tags: new Set(["b", "a"]) }, { emb: [1, 2, 3], tags: "" }], "mysql", false).value, `[{"emb":[1,2.5],"tags":"b,a"},{"emb":[1,2,3],"tags":""}]`);
  // Past the column's length MySQL stores an empty vector under INSERT IGNORE, and it reads a SET's number as the labels its bits pick.
  for (const [row, refusal] of [[{ emb: [1, 2, 3, 4] }, /"emb" is vector\(3\), at most 3 floats; got 4/], [{ emb: [1, null] }, /"emb" element 2 is vector\(3\), a finite number; got null/], [{ emb: [NaN] }, /a finite number; got NaN/], [{ emb: [1], tags: "3" }, /"tags" is set\('a','b'\), whose labels don't include "3"/], [{ emb: [1], tags: new Set(["A"]) }, /whose labels don't include "A"/], [{ emb: [1], tags: ["a"] }, /a Set of its labels; got an array/]] as const) {
    assert.throws(() => prepareRows("items", items, [row], "mysql", false), refusal);
  }
});

test("an array member tells its levels from its elements as a parameter does, so a vector, a segment or an int array goes in at any depth", () => {
  const gridsOf = structured(false, [
    ["history", array(pg("halfvec")), "halfvec[]", true, true],
    ["segs", array(pg("lseg")), "lseg[]", true, true],
    ["cells", array(pg("int4")), "int4[]", true, true],
  ]);
  const seg = [{ x: 0, y: 0 }, { x: 1, y: 1 }];
  assert.deepEqual(prepareRows("grids", gridsOf.rows, [{ history: [[[0.5]], [null]], segs: [[seg], [null]], cells: [[[1, 2]], [[3, null]]] }], "postgres", true).value, [{ history: [["[0.5]"], [null]], segs: [["[(0,0),(1,1)]"], [null]], cells: [[[1, 2]], [[3, null]]] }]);
  assert.throws(() => prepareRows("grids", gridsOf.rows, [{ history: [[["x"]]] }], "postgres", true), /"history" element 1 element 1 is halfvec, an array of finite numbers/);
  // An empty array is one, and an array of them none Postgres has: it would store the first's.
  assert.deepEqual(prepareRows("grids", gridsOf.rows, [{ history: [], cells: [] }], "postgres", true).value, [{ history: [], cells: [] }]);
  assert.throws(() => prepareRows("grids", gridsOf.rows, [{ cells: [[], []] }], "postgres", true), /row 1: "cells" is an array that holds an empty one, which Postgres can't keep: element 1\.$/);
  assert.throws(() => prepareRows("grids", gridsOf.rows, [{ history: [[[]]] }], "postgres", true), /"history" element 1 element 1 is halfvec, /);
  assert.throws(() => prepareRows("grids", gridsOf.rows, [{ segs: [[seg], [[null], []]] }], "postgres", true), /"segs" /);
  assert.throws(() => prepareRows("grids", gridsOf.rows, [{ cells: [[[1], []]] }], "postgres", true), /"cells" element 1 is an array that holds an empty one, .*: element 2\.$/);
  // An array of whole arrays, a domain's over `int4[]`, takes each element whole.
  const ints: EngineType = { kind: "array", label: "public._ints", element: { nullable: true, type: { kind: "array", label: "_int4", element: { nullable: true, type: pg("int4") } } } } as EngineType;
  const tagged = structured(false, [["tags", ints, "ints[]", true, true]]);
  assert.deepEqual(prepareRows("tagged", tagged.rows, [{ tags: [[1, 2], [[3]], null] }], "postgres", true).value, [{ tags: ['{"1","2"}', '{{"3"}}', null] }]);
  assert.deepEqual(prepareRows("tagged", tagged.rows, [{ tags: [[], []] }], "postgres", true).value, [{ tags: ["{}", "{}"] }]);
  assert.throws(() => prepareRows("tagged", tagged.rows, [{ tags: [["x"]] }], "postgres", true), /"tags" element 1 element 1 /);
});

test("a jsonb[] member goes as the array's text, so its element is any JSON, an array too, checked as the text it is bound as", () => {
  const docsOf = structured(false, [["docs", array({ kind: "json", label: "jsonb" } as EngineType), "jsonb[]", true, true]]);
  assert.equal(renderParamType(docsOf.type, "postgres", false, docsOf.members), "readonly { docs?: JsonInput[] | null }[]");
  // The array's text as the database receives it.
  const bound = (docs: unknown) => (prepareRows("docs", docsOf.rows, [{ docs }], "postgres", true).value as { docs: string }[])[0]!.docs;
  assert.equal(bound([{ a: [1] }, "x", null]), String.raw`{"{\"a\":[1]}","\"x\"",NULL}`);
  assert.equal(bound([[1, 2], []]), '{"[1,2]","[]"}');
  // A value's toJSON() is read once, at the element's index, and what it returns written as JSON.stringify writes it.
  assert.equal(bound([{ toJSON: () => [1] }]), '{"[1]"}');
  const keys: string[] = [];
  let calls = 0;
  assert.equal(bound([null, { toJSON: (key: string) => (keys.push(key), { k: 1, nested: { toJSON: () => ++calls } }) }]), String.raw`{NULL,"{\"k\":1,\"nested\":1}"}`);
  assert.deepEqual(keys, ["1"]);
  assert.equal(bound([{ toJSON: () => ({ ok: true, toJSON: () => [1, 2] }) }, { toJSON: () => Object.assign(new Number(7), { toJSON: () => 99 }) }]), String.raw`{"{\"ok\":true}","7"}`);
  // One that writes no JSON value, or whose toJSON() throws, is refused with its place.
  assert.throws(() => bound([{ toJSON: () => undefined }]), /"docs" element 1 is jsonb, which holds a JSON value; got/);
  assert.throws(() => bound([{ toJSON: () => { throw new Error("nope"); } }]), /"docs" element 1 is jsonb, which holds a JSON value: nope\./);
  assert.throws(() => bound([{ toJSON: () => { throw null; } }]), /"docs" element 1 is jsonb, which holds a JSON value: null\./);
  assert.throws(() => bound([{ toJSON: () => { throw Object.create(null); } }]), /"docs" element 1 is jsonb, which holds a JSON value: a thrown object\./);
  // Reylo's own writer keeps a number past 2^53 exact and refuses NaN.
  assert.equal(bound([{ big: 9007199254740993n }]), String.raw`{"{\"big\":9007199254740993}"}`);
  assert.throws(() => bound([{ n: NaN }]), /"docs" element 1 is .*NaN/);
  // An element a schema types is any value of it.
  const typed = structured(false, [["docs", array(checked({ type: ["object", "array"] }), true), "doc[]", true, true]]);
  assert.equal(renderParamType(typed.type, "postgres", false, typed.members), "readonly { docs?: (Record<string, Json> | Json[] | null)[] | null }[]");
});

test("an hstore member takes an object of its keys, written as the text hstore reads", () => {
  const settingsOf = structured(true, [["prefs", pg("hstore"), "hstore", false, false]]);
  const settings = settingsOf.rows;
  assert.equal(renderParamType(settingsOf.type, "postgres", false, settingsOf.members), "{ prefs: Record<string, string | null> }");
  assert.deepEqual(prepareRows("settings", settings, { prefs: { theme: "dark", gone: null } }, "postgres", true).value, { prefs: '"theme"=>"dark", "gone"=>NULL' });
  assert.throws(() => prepareRows("settings", settings, { prefs: { n: 1 } }, "postgres", true), /prefs.* is hstore, whose values are strings or null, and its key "n" holds 1/);
  assert.throws(() => prepareRows("settings", settings, { prefs: 1 }, "postgres", true), /prefs.* is hstore, an object of its keys/);
});

test("a never member refuses every value", () => {
  const empty = structured(true, [["x", { kind: "never" }, "never", false, false]]).rows;
  assert.throws(() => prepareRows("e", empty, { x: "anything" }, "postgres", true), /"x" is never, which holds no value; got "anything"/);
  const emptyArray = structured(true, [["xs", array({ kind: "never" }, false), "never[]", false, false]]).rows;
  assert.deepEqual(prepareRows("e", emptyArray, { xs: [] }, "postgres", true).value, { xs: [] });
  assert.throws(() => prepareRows("e", emptyArray, { xs: [null] }, "postgres", true), /"xs" element 1 is never, which holds no value; got null/);
  assert.throws(() => prepareRows("e", emptyArray, { xs: [[]] }, "postgres", true), /"xs" element 1 is never, which holds no value; got an array/);
  const composite = structured(true, [["c", record([field("x", { kind: "never" }, false, true), field("xs", array({ kind: "never" }, false))], "public.box"), "box", false, false]]).rows;
  assert.deepEqual(prepareRows("e", composite, { c: { xs: [] } }, "postgres", true).value, { c: { xs: [] } });
  assert.throws(() => prepareRows("e", composite, { c: { x: null, xs: [] } }, "postgres", true), /field "x" is never, which holds no value; got null/);
  assert.throws(() => prepareRows("e", composite, { c: { x: "a", xs: [] } }, "postgres", true), /field "x" is never, which holds no value/);
  assert.throws(() => prepareRows("e", composite, { c: { xs: [[]] } }, "postgres", true), /field "xs" element 1 is never, which holds no value/);
  const requiredComposite = structured(true, [["c", record([field("x", { kind: "never" }), field("xs", array({ kind: "never" }, false))], "public.box"), "box", false, false]]).rows;
  assert.throws(() => prepareRows("e", requiredComposite, { c: { xs: [] } }, "postgres", true), /field "x" is never, which holds no value; got undefined/);
});

test("ordinary query binding refuses values in never slots before the driver sees them", async () => {
  const db = new DatabaseSync(":memory:");
  try {
    const sqliteNever = defineQuery<{ p: never }, { v: unknown }, "one", "sqlite">({
      dialect: "sqlite",
      sql: "select :p as v",
      params: ["p"],
      text: "select ? as v",
      order: ["p"],
      inputs: { p: { type: { kind: "never" }, nullable: false } },
      columns: [["v", "unknown"]],
      cardinality: "one",
    });
    for (const bad of ["hi", 1, null, undefined]) {
      assert.throws(() => on(db).run(sqliteNever, { p: bad as never }), ParameterError);
      assert.throws(() => sqliteNever["~standard"].query.encode({ p: bad as never }), ParameterError);
    }
    assert.throws(() => on(db).run(sqliteNever, {} as never), ParameterError);
  } finally {
    db.close();
  }
  const seen: unknown[][] = [];
  const stubPg = pgPool(async (text, values) => (seen.push(values), { rows: [{ ok: 1 }] }));
  const pgNeverArray = defineQuery<{ xs: never[] }, { ok: number }, "one", "postgres">({
    dialect: "postgres",
    sql: "select 1 as ok where $1::text[] = '{}'",
    params: ["xs"],
    text: "select 1 as ok where $1::text[] = '{}'",
    order: ["xs"],
    inputs: { xs: { type: { kind: "array", label: "_never", element: { type: { kind: "never" } } }, nullable: false } },
    columns: [["ok", "int"]],
    cardinality: "one",
  });
  await on(stubPg).run(pgNeverArray, { xs: [] });
  assert.deepEqual(seen, [["{}"]]);
  assert.deepEqual(pgNeverArray["~standard"].query.encode({ xs: [] }), ["{}"]);
  for (const bad of [["a"], [null], [[]], "not-an-array"]) {
    await assert.rejects(() => on(stubPg).run(pgNeverArray, { xs: bad as never }), ParameterError);
    assert.throws(() => pgNeverArray["~standard"].query.encode({ xs: bad as never }), ParameterError);
  }
  assert.equal(seen.length, 1, "rejected bindings never reach the driver");
  // Postgres reads a row value's fields by position, so a parameter of one is refused too, as the engine refuses it.
  const pgComposite = defineQuery<{ box: { a: number } }, { ok: number }, "one", "postgres">({
    dialect: "postgres",
    sql: "select 1 as ok where $1 is not null",
    params: ["box"],
    text: "select 1 as ok where $1 is not null",
    order: ["box"],
    inputs: { box: { type: record([field("a", pg("int4"))], "public.box"), nullable: false } },
    columns: [["ok", "int"]],
    cardinality: "one",
  });
  await assert.rejects(() => on(stubPg).run(pgComposite, { box: { a: 1 } }), (e) => e instanceof ParameterError && /is a row value of public\.box, which Postgres reads by position: take it in a ::row/.test(e.message));
  assert.equal(seen.length, 1, "a refused row value never reaches the driver");
});
