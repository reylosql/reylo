import { test } from "node:test";
import assert from "node:assert/strict";
import { join } from "node:path";
import { Readable } from "node:stream";
import { DatabaseSync } from "node:sqlite";
import { arrayLiteral } from "../src/postgres-values.ts";
import { columnKind } from "../src/values.ts";
import { execute, executeSync, imported, on, onSync, reyloFor, through, type QueryModule, type AnyQuery } from "./run.ts";
import { defineQuery, type QueryDefinition } from "../src/index.ts";
import type { EngineType, JsonSchema } from "../src/engine-type.ts";
import { array, checked, field, lite as liteType, my as myType, oneOf, pg as pgType, record } from "./descriptors.ts";
import { existsSync, mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { engine as loadEngine, type EngineIo } from "../src/engine.ts";
import { marksOf, sqlModule } from "../src/loader.ts";
import { closeSessions, DRIVERS, driver, handWritten, MODULE, MYSQL, mysqlDatabase, mysqlLive, pgLive, plain, postgresDatabase, sqliteWasm } from "./helpers.ts";
import { refusingPrepares } from "./mysql-stand-in.ts";
import { bunSql, mariadbPool, mariadbRows, mysql2Pool, mysqlRows, neonSql, pgPool, pgPromise, postgresJsSql } from "./stand-ins.ts";

// Each fake client records what execute handed it and answers the way its driver does; the
// driver behaviour each one copies was checked against the real package (lab/driver-matrix).
type Call = { method: string; args: unknown[] };
const pg: QueryModule<"postgres"> = { dialect: "postgres", sql: "select :id::int as id, :name as name, :id as again", params: ["id", "name"] };
const my: QueryModule<"mysql"> = { dialect: "mysql", sql: "select :id as id, :name as name, :id as again", params: ["id", "name"] };
const lite: QueryModule<"sqlite"> = { dialect: "sqlite", sql: "select :id as id, :name as name, :id as again", params: ["id", "name"] };
const row = { id: 1, name: "ada", again: 1 };

test("postgres: query(text, values) → { rows }, as on pg, PGlite and Neon's Pool, with $n numbered once per name", async () => {
  const calls: Call[] = [];
  const client = pgPool(async (...args: unknown[]) => (calls.push({ method: "query", args }), { rows: [row], rowCount: 1 }));
  assert.deepEqual(await execute(client, pg, { id: 1, name: "ada" }), [row]);
  assert.deepEqual(calls, [{ method: "query", args: ["select $1::int as id, $2 as name, $1 as again", [1, "ada"]] }]);
});

test("a parameter left out binds NULL whatever its name: what every object answers for constructor, toString or __proto__ is no value, and a class's getter is one", async () => {
  const calls: unknown[][] = [];
  const client = pgPool(async (_text: string, values: unknown[]) => (calls.push(values), { rows: [], rowCount: 0 }));
  const q: QueryModule<"postgres"> = { dialect: "postgres", sql: "select :driver, :constructor, :toString, :__proto__", params: ["driver", "constructor", "toString", "__proto__"] };
  await execute(client, q, { driver: "Senna" });
  class Entry {
    get driver() {
      return "Prost";
    }
  }
  await execute(client, q, new Entry() as never);
  await execute(client, q, { driver: "Senna", constructor: "McLaren", toString: "s", ["__proto__"]: "p" } as never);
  assert.deepEqual(calls, [["Senna", null, null, null], ["Prost", null, null, null], ["Senna", "McLaren", "s", "p"]]);
});

// A query's readers and writers are resolved once, as it is defined (src/resolve.ts).
test("defineQuery keeps its own copy of the columns and JSON numbers it is given: a later change to the caller's arrays changes no run", async () => {
  const db = pgPool(async () => ({ rows: [{ doc: { a: 1.25 } }], rowCount: 1 }));
  // A decimal at /a, which comes back as its digits.
  const define = () => {
    const columns: [string, "json"][] = [["doc", "json"]];
    const nonFinite: (object | null)[] = [{ keys: [["a", "decimal"]] }];
    const q = defineQuery<{}, unknown, "many", "postgres">({ dialect: "postgres", sql: "select doc from t", params: [], columns, nonFinite } as never);
    return { q, columns, nonFinite };
  };
  const renamed = define();
  renamed.columns[0] = ["other", "json"];
  const cleared = define();
  cleared.nonFinite[0] = null;
  for (const { q } of [renamed, cleared]) for (let i = 0; i < 2; i++) assert.deepEqual(await on(db).run(q), [{ doc: { a: "1.25" } }]);
});

/** What `nonFinite` takes, which only the type check runs: a plan the run time reads, nested or none, and nothing it would fail on. */
function plans(q: QueryDefinition<"postgres">) {
  const of = (nonFinite: NonNullable<QueryDefinition<"postgres">["nonFinite"]>) => defineQuery({ dialect: "postgres", sql: "select '{}'::json as doc", params: [], columns: [["doc", "json"]], nonFinite });
  of([null]);
  of(["integer"]);
  of([{ keys: [["amount", "decimal"], ["lines", { items: { keys: [["id", "integer"]], others: "decimal" }, elements: [null], flat: true }]] }]);
  of([{ either: ["integer", { keys: [["cost", "decimal"]] }, { items: "integer", flat: true }], nested: [{ type: "array", items: { type: "array" } }, true] }]);
  // @ts-expect-error no plan at all
  of([{}]);
  // @ts-expect-error a number
  of([1]);
  // @ts-expect-error a key with no name
  of([{ keys: [["decimal"]] }]);
  // @ts-expect-error a reading that is no plan
  of([{ either: ["integer", {}] }]);
  // @ts-expect-error one reading, in no list
  of([{ either: "integer" }]);
  // @ts-expect-error a schema that is none
  of([{ either: ["integer"], nested: ["array"] }]);
  // A reader of a definition narrows a plan to its keys, or to the readings of a place that holds several kinds.
  const p = q.nonFinite?.[0];
  if (p == null || typeof p === "string" || "items" in p || "column" in p) return;
  if ("either" in p) return p.either.map((reading) => typeof reading);
  return p.keys.map(([key]): string => key);
}
void plans;

test("postgres: a query() that resolves to the rows, as Neon's neon() from 1.0 and pg-promise do", async () => {
  const neon = neonSql(() => [row], {
    // Neon's unsafe() builds a fragment for a template; it must never be taken for a query.
    unsafe: () => ({ sql: "fragment" }),
  });
  assert.deepEqual(await execute(neon as never, pg, { id: 1, name: "ada" }), [row]);
});

test("postgres: pg-promise gets a { text, values } object, so it binds instead of formatting $1 into the text", async () => {
  const calls: Call[] = [];
  const db = pgPromise((config) => (calls.push({ method: "query", args: [config] }), [{ literal: "$2", id: 1 }]));
  const q: QueryModule<"postgres"> = { dialect: "postgres", sql: "select '$2' as literal, :id::int as id", params: ["id"] };
  assert.deepEqual(await execute(db, { ...q, columns: [["literal", "text"], ["id", "int"]] }, { id: 1 }), [{ literal: "$2", id: 1 }]);
  // With Reylo's parsers, which keep every value its text.
  const { types, ...bound } = calls[0]!.args[0] as { text: string; values: unknown[]; types: { getTypeParser(oid: number): (text: string) => unknown } };
  assert.deepEqual(bound, { text: "select '$2' as literal, $1::int as id", values: [1], rowMode: "array" });
  assert.equal(types.getTypeParser(20)("9007199254740993"), "9007199254740993");
});

test("postgres: unsafe(text, values) → rows, as on postgres.js and Bun.sql and their transactions; postgres.js is asked to prepare the statement", async () => {
  const calls: Call[] = [];
  const tx = postgresJsSql((...args: unknown[]) => (calls.push({ method: "unsafe", args }), [{ id: "1", name: "ada", again: "1" }]), { id: 23, again: 23 });
  assert.deepEqual(await execute(tx, pg, { id: 1, name: "ada" }), [row]);
  assert.deepEqual(calls, [{ method: "unsafe", args: ["select $1::int as id, $2 as name, $1 as again", [1, "ada"], { prepare: true }] }]);
  // Bun.sql prepares a statement itself, and takes no options.
  const bunCalls: Call[] = [];
  const bun = bunSql("postgres", (...args) => (bunCalls.push({ method: "unsafe", args }), [row]));
  assert.deepEqual(await execute(bun, pg, { id: 1, name: "ada" }), [row]);
  assert.deepEqual(bunCalls, [{ method: "unsafe", args: ["select $1::int as id, $2 as name, $1 as again", [1, "ada"]] }]);
  // Bun's SQL is a function with transaction(), an alias of begin(), as Neon's neon() is: it is still Bun.sql's.
  const callable = Object.assign(() => assert.fail("called as Neon's neon()"), { ...bun, transaction: async () => {} });
  assert.deepEqual(await execute(callable as never, pg, { id: 1, name: "ada" }), [row]);
  assert.equal(bunCalls.length, 2);
});

// The module's `inputs`: :ids is an int4[] parameter, :data a jsonb one, :name text.
const typed: QueryModule<"postgres"> = {
  dialect: "postgres",
  sql: "select id from users where id = any(:ids) and name = :name and tags @> :data::jsonb",
  params: ["ids", "name", "data"],
  text: "select id from users where id = any($1) and name = $2 and tags @> $3::jsonb",
  order: ["ids", "name", "data"],
  inputs: { ids: { type: array(pgType("int4")) }, name: { type: pgType("text") }, data: { type: { kind: "json" } } },
};
const typedValues = { ids: [1, 3], name: "ada", data: [1, { a: "b" }] };

test("postgres: every client gets an array for a SQL array parameter as its literal text; Bun.sql gets a JSON parameter as an object it serializes to its JSON text, postgres.js as its JSON text declared unknown", async () => {
  const seen: unknown[][] = [];
  const bun = bunSql("postgres", (_, values) => (seen.push(values!), []));
  await execute(bun, typed, typedValues);
  assert.equal(seen.length, 1);
  for (const [ids, name, data] of seen) {
    assert.deepEqual([ids, name], ['{"1","3"}', "ada"]);
    // Not a string, which they would store as a JSON string, and not the array, whose type they would take from its first element.
    assert.equal(typeof data, "object");
    assert.ok(!Array.isArray(data));
    assert.equal(JSON.stringify(data), '[1,{"a":"b"}]');
  }
  // postgres.js (typed() beside unsafe()), whose JSON serializer Drizzle replaces with one that passes the value through,
  // gets every parameter as its text declared unknown, since one is.
  await execute(postgresJsSql((_, values) => void seen.push(values)), typed, typedValues);
  assert.deepEqual(seen.at(-1), ['{"1","3"}', "ada", '[1,{"a":"b"}]']);
});

test("postgres: a Bun.sql client made with prepare: false, which sends an object as its String(), gets a JSON parameter as its JSON text", async () => {
  const seen: unknown[][] = [];
  const [unprepared, prepared] = [false, true].map((prepare) => bunSql("postgres", (_, values) => (seen.push(values!), []), { prepare }));
  await execute(unprepared, typed, typedValues);
  await execute(prepared, typed, typedValues);
  assert.deepEqual(seen[0], ['{"1","3"}', "ada", '[1,{"a":"b"}]']);
  assert.equal(JSON.stringify(seen[1]![2]), '[1,{"a":"b"}]');
  assert.equal(typeof seen[1]![2], "object");
});

// Every kind of JSON value, null, and a jsonb[] parameter, whose elements are JSON values.
const jsonQuery: QueryModule<"postgres"> = {
  dialect: "postgres",
  sql: "select :s::jsonb, :n::jsonb, :b::jsonb, :t::jsonb, :z::jsonb, :o::jsonb, :e::jsonb, :l::jsonb[]",
  params: ["s", "n", "b", "t", "z", "o", "e", "l"],
  inputs: { ...Object.fromEntries([..."snbtzoe"].map((k) => [k, { type: { kind: "json" as const } }])), l: { type: array({ kind: "json" }) } },
};
const jsonValues = { s: "abc", n: 5, b: true, t: '{"a":1}', z: null, o: { d: new Date("2026-01-02T03:04:05Z") }, e: [], l: ["x", { a: 1 }, [true]] };
const jsonTexts = ['"abc"', "5", "true", '"{\\"a\\":1}"', null, '{"d":"2026-01-02T03:04:05.000Z"}', "[]", '{"\\"x\\"","{\\"a\\":1}","[true]"}'];

test("postgres: a JSON parameter's value is a JavaScript value, which every driver gets as its JSON text, a string as a JSON string, null as NULL", async () => {
  const seen: unknown[][] = [];
  await execute(pgPool(async (_: string, values?: unknown[]) => (seen.push(values!), { rows: [] })), jsonQuery, jsonValues);
  const pgp = pgPromise(({ values }) => (seen.push(values!), []));
  await execute(pgp, jsonQuery, jsonValues);
  await execute(neonSql((_: string, values?: unknown[]) => (seen.push(values!), [])), jsonQuery, jsonValues);
  const bun = bunSql("postgres", (_, values) => (seen.push(values!.map((v) => (v !== null && typeof v === "object" ? JSON.stringify(v) : v))), []));
  await execute(bun, jsonQuery, jsonValues);
  // postgres.js gets each JSON value as its text declared unknown, and null as null.
  await execute(postgresJsSql((_, values) => void seen.push(values)), jsonQuery, jsonValues);
  assert.equal(seen.length, 5);
  for (const values of seen) assert.deepEqual(values, jsonTexts);
});

test("a JSON parameter's NaN, infinities and -0 go in as each database's JSON reads them, a json[] element's and a structured parameter's JSON member's too, on every driver, and are refused where the database holds none", async () => {
  const json = { type: { kind: "json" } } as const;
  const doc = { z: -0, n: [1.5, -0] };
  // Postgres's `json` keeps -0 as written, and its JSON holds no number for NaN or an infinity.
  const pq: QueryModule<"postgres"> = { dialect: "postgres", sql: "select :doc::jsonb, :docs::jsonb[]", params: ["doc", "docs"], inputs: { doc: json, docs: { type: array({ kind: "json" }) } } };
  const pgText = `{"z":-0,"n":[1.5,-0]}`;
  const seen: unknown[][] = [];
  await execute(pgPool(async (_: string, values?: unknown[]) => (seen.push(values!), { rows: [] })), pq, { doc, docs: [doc, -0] });
  await execute(postgresJsSql((_, values) => void seen.push(values)), pq, { doc, docs: [doc, -0] });
  // Bun.sql serializes a JSON parameter's value itself, so it gets one whose JSON is the text, -0 included.
  const [bun, unprepared] = [true, false].map((prepare) => bunSql("postgres", (_, values) => (seen.push(values!.map((v) => (v !== null && typeof v === "object" ? JSON.stringify(v) : v))), []), { prepare }));
  for (const client of [bun, unprepared]) await execute(client, pq, { doc, docs: [doc, -0] });
  for (const values of seen) assert.deepEqual(values, [pgText, `{"${pgText.replace(/"/g, '\\"')}","-0"}`]);
  // An integer past 2^53, written as it is with JSON.rawJSON, keeps its digits beside a -0 on Bun.sql.
  seen.length = 0;
  const { rawJSON } = JSON as unknown as { rawJSON(text: string): never };
  await execute(bun, pq, { doc: { id: rawJSON("9007199254740993"), z: -0 }, docs: null });
  assert.deepEqual([...seen], [[`{"id":9007199254740993,"z":-0}`, null]]);
  // So does a BigInt, and each value's toJSON() runs once, by Reylo's writer.
  seen.length = 0;
  let calls = 0;
  await execute(bun, pq, { doc: { id: 9007199254740993n, at: { toJSON: () => (++calls === 1 ? "first" : "again") } }, docs: null });
  assert.deepEqual([...seen], [[`{"id":9007199254740993,"at":"first"}`, null]]);
  assert.equal(calls, 1);
  // MySQL and SQLite read -0 from `-0e0`; SQLite an infinity from a number past a double's range.
  const mq: QueryModule<"mysql"> = { dialect: "mysql", sql: "select cast(:doc as json)", params: ["doc"], inputs: { doc: json } };
  const lq: QueryModule<"sqlite"> = { dialect: "sqlite", sql: "select json(:doc)", params: ["doc"], inputs: { doc: json } };
  const mysql2 = mysql2Pool((_, v) => (seen.push(v), []));
  const libsql = { execute: async (q: { args: unknown[] }) => (seen.push(q.args), { rows: [] }), executeMultiple: async () => {} };
  seen.length = 0;
  await execute(mysql2, mq, { doc: { z: -0, n: [1.5, -0] } });
  await execute(libsql, lq, { doc: { inf: Infinity, neg: -Infinity, z: -0 } });
  assert.deepEqual(seen, [[`{"z":-0e0,"n":[1.5,-0e0]}`], [`{"inf":9e999,"neg":-9e999,"z":-0e0}`]]);
  // Postgres's and MySQL's JSON hold no NaN or infinity, and SQLite no NaN: the parameter is refused before any client is called.
  await assert.rejects(Promise.resolve().then(() => execute(pgPool(async () => ({ rows: [] })), pq, { doc: { n: NaN }, docs: null })), /^TypeError: Parameter "doc" at \/n is NaN, which JSON holds no number for: write null or a string in its place\.$/);
  await assert.rejects(Promise.resolve().then(() => execute(bun, pq, { doc: null, docs: [{ n: -Infinity }] })), /^TypeError: Parameter "docs\[0\]" at \/n is -Infinity, which JSON holds no number for/);
  await assert.rejects(Promise.resolve().then(() => execute(mysql2, mq, { doc: { a: [Infinity] } })), /^TypeError: Parameter "doc" at \/a\/0 is Infinity, which MySQL holds no value for: write null or a string in its place\.$/);
  await assert.rejects(Promise.resolve().then(() => execute(libsql, lq, { doc: { nan: NaN } })), /^TypeError: Parameter "doc" at \/nan is NaN, which SQLite holds no value for/);
  // A BigInt in an element goes in as its digits.
  let bound: unknown[] = [];
  await execute(pgPool(async (_text, values) => ((bound = values), { rows: [] })), pq, { doc: null, docs: [{ n: 9007199254740993n }] });
  assert.match(String(bound[1]), /\{\\"n\\":9007199254740993\}/);
  assert.equal(seen.length, 2);
});

test("postgres: a row value is refused, which Postgres reads by position, and a value of no type the run time knows keeps -0", async () => {
  const seen: unknown[][] = [];
  const client = pgPool(async (_: string, values?: unknown[]) => (seen.push(values!), { rows: [] }));
  const unknown: QueryModule<"postgres"> = { dialect: "postgres", sql: "select :u", params: ["u"], inputs: { u: { type: { kind: "unknown" } } } };
  await execute(client, unknown, { u: -0 });
  assert.deepEqual(seen, [["-0"]]);
  // The engine refuses one, so only a query defined by hand can say it takes one.
  const event = record([field("id", pgType("int4"))], "public.event");
  for (const type of [event, array(event)]) {
    const q: QueryModule<"postgres"> = { dialect: "postgres", sql: "select :e", params: ["e"], inputs: { e: { type } } };
    await assert.rejects(Promise.resolve().then(() => execute(client, q, { e: type === event ? { id: 1 } : [{ id: 1 }] })), /row value of public\.event, which Postgres reads by position: take it in a ::row/);
  }
  assert.equal(seen.length, 1);
});

test("NaN and the infinities go only where the database holds them: MySQL holds neither, SQLite no NaN, which its drivers bind as NULL, and a Postgres numeric with a precision no infinity", async () => {
  const seen: unknown[][] = [];
  const mysql2 = mysql2Pool((_, v) => (seen.push(v), []));
  const mq: QueryModule<"mysql"> = { dialect: "mysql", sql: "select :d, :n", params: ["d", "n"], inputs: { d: { type: myType("double") }, n: { type: myType("decimal") } } };
  for (const v of [NaN, Infinity, -Infinity]) await assert.rejects(Promise.resolve().then(() => execute(mysql2, mq, { d: v, n: 1 })), new RegExp(`^TypeError: Parameter "d" is ${v}, which MySQL holds no value for\\.$`));
  await assert.rejects(Promise.resolve().then(() => execute(mysql2, mq, { d: 1, n: NaN })), /Parameter "n" is NaN, which MySQL holds no value for/);
  const db = new DatabaseSync(":memory:");
  const lq: QueryModule<"sqlite"> = { dialect: "sqlite", ...handWritten("select :r as r, :u as u", "sqlite"), inputs: { r: { type: liteType("real") }, u: { type: { kind: "unknown" } } } };
  assert.throws(() => execute(db, lq, { r: NaN, u: 1 }), /^TypeError: Parameter "r" is NaN, which SQLite holds no value for: it would be bound as NULL\.$/);
  assert.throws(() => execute(db, lq, { r: 1, u: NaN }), /Parameter "u" is NaN/);
  const pq: QueryModule<"postgres"> = { dialect: "postgres", sql: "select :f::float8, :n::numeric, :p::numeric(5,2)", params: ["f", "n", "p"], inputs: { f: { type: pgType("float8") }, n: { type: pgType("numeric") }, p: { type: { kind: "decimal", precision: 5, min_scale: 2, max_scale: 2, nan: true } } } };
  const client = pgPool(async (_: string, values?: unknown[]) => (seen.push(values!), { rows: [] }));
  await execute(client, pq, { f: NaN, n: -Infinity, p: NaN });
  await execute(client, pq, { f: Infinity, n: NaN, p: 1.5 });
  assert.deepEqual(seen, [[NaN, -Infinity, NaN], [Infinity, NaN, 1.5]]);
  await assert.rejects(Promise.resolve().then(() => execute(client, pq, { f: 1, n: 1, p: Infinity })), /^TypeError: Parameter "p" is Infinity, which its type, a numeric with a precision, holds no value for\.$/);
});

test("sqlite: the statement goes as written, with -0 and an infinity bound as they are, and D1 refuses an infinity, which it would send as null", async () => {
  const seen: unknown[][] = [];
  const libsql = { execute: async (q: { sql: string; args: unknown[] }) => (seen.push([q.sql, q.args]), { rows: [] }), executeMultiple: async () => {} };
  const lq: QueryModule<"sqlite"> = { dialect: "sqlite", ...handWritten("select :r as r, :u as u, 1-:r as m", "sqlite"), inputs: { r: { type: liteType("real") }, u: { type: { kind: "unknown" } } } };
  await execute(libsql, lq, { r: -0, u: Infinity });
  assert.deepEqual(seen, [["select ? as r, ? as u, 1-? as m", [-0, Infinity, -0]]]);
  assert.ok(Object.is((seen[0]![1] as unknown[])[0], -0));
  const d1Like = { batch: async () => [], prepare: () => ({ first: async () => null, bind: (...v: unknown[]) => ({ all: async () => ({ results: [{ r: v[0], u: v[1], m: v[2] }] }) }) }) };
  await assert.rejects(Promise.resolve().then(() => execute(d1Like, lq, { r: 1, u: -Infinity })), /^TypeError: Parameter "u" is -Infinity, which D1 sends as null/);
  assert.deepEqual(await execute(d1Like, lq, { r: -0, u: 2.5 }), [{ r: -0, u: 2.5, m: -0 }]);
  // A wrapper around D1 whose statement has bind() and all(...values) but no first() refuses it too.
  const wrapped = { batch: async () => [], prepare: () => ({ bind: (...v: unknown[]) => ({ all: async () => ({ results: [{ r: v[0] }] }) }), all: async (...v: unknown[]) => [{ r: v[0], u: v[1], m: v[2] }] }) };
  await assert.rejects(Promise.resolve().then(() => execute(wrapped, lq, { r: Infinity, u: 1 })), /^TypeError: Parameter "r" is Infinity, which D1 sends as null/);
  // On node:sqlite, each value comes back as it went in.
  const db = new DatabaseSync(":memory:");
  const read = (rows: unknown) => (rows as Record<string, number>[]).map((r) => ({ r: r.r, u: r.u, m: r.m, sign: Object.is(r.r, -0) }));
  assert.deepEqual(read(execute(db, lq, { r: -0, u: 1 })), [{ r: -0, u: 1, m: 1, sign: true }]);
  assert.deepEqual(read(execute(db, lq, { r: Infinity, u: -Infinity })), [{ r: Infinity, u: -Infinity, m: -Infinity, sign: false }]);
  db.close();
});

test("mysql and sqlite: every driver gets a JSON parameter as its JSON text, and null as NULL", async () => {
  const json = { type: { kind: "json" } } as const;
  const mq: QueryModule<"mysql"> = { dialect: "mysql", sql: "select cast(:a as json), cast(:b as json), :name, cast(:a as json), cast(:z as json)", params: ["a", "b", "name", "z"], inputs: { a: json, b: json, z: json, name: { type: myType("varchar") } } };
  const values = { a: [1, 2], b: "abc", name: "ada", z: null };
  const expected = ["[1,2]", '"abc"', "ada", "[1,2]", null];
  const seen: unknown[][] = [];
  await execute(mysql2Pool((_, v) => (seen.push(v), [])), mq, values);
  await execute({ query: async () => [], execute: async (_: string, v: unknown) => (seen.push(v as unknown[]), []), batch: async () => [] } as never, mq, values);
  await execute(bunSql("mysql", (_, v) => (seen.push(v!), [])), mq, values);
  const lq: QueryModule<"sqlite"> = { ...mq, dialect: "sqlite", sql: "select json(:a) as a, json(:b) as b, :name as name, json(:a) as again, json(:z) as z" };
  await execute({ execute: async (s: { args: unknown[] }) => (seen.push(s.args), { rows: [] }), executeMultiple: async () => {} }, lq, values);
  assert.equal(seen.length, 4);
  // node:sqlite would read an array as its named parameters.
  assert.deepEqual((execute(new DatabaseSync(":memory:"), lq, values) as object[]).map((r) => ({ ...r })), [{ a: "[1,2]", b: '"abc"', name: "ada", again: "[1,2]", z: null }]);
  for (const v of seen) assert.deepEqual(v, expected);
});

test("postgres: pg's family, PGlite and Neon, which write any array as an array literal, get an array for a JSON parameter as its JSON text", async () => {
  const seen: unknown[][] = [];
  await execute(pgPool(async (_: string, values?: unknown[]) => (seen.push(values!), { rows: [] })), typed, typedValues);
  const pgp = pgPromise(({ values }) => (seen.push(values!), []));
  await execute(pgp, typed, typedValues);
  await execute(neonSql((_: string, values?: unknown[]) => (seen.push(values!), [])), typed, typedValues);
  assert.equal(seen.length, 3);
  for (const values of seen) assert.deepEqual(values, ['{"1","3"}', "ada", '[1,{"a":"b"}]']);
});

test("a typed JSON or cast parameter is checked before the statement runs: a value its schema or its cast refuses is refused, and one they take is bound", async () => {
  const client = pgPool(async () => ({ rows: [], rowCount: 0 }));
  const json: QueryModule<"postgres"> = { dialect: "postgres", sql: "select :p::jsonb", params: ["p"], inputs: { p: { type: { kind: "json" }, schema: { type: "object", properties: { n: { type: "integer" } }, required: ["n"] } } } };
  await assert.rejects(async () => execute(client, json, { p: { n: "one" } }), /Parameter "p" at \/n/);
  assert.deepEqual(await execute(client, json, { p: { n: 1 } }), []);
  const db = new DatabaseSync(":memory:");
  const cast: QueryModule<"sqlite"> = { dialect: "sqlite", sql: "select cast(:n as integer) as n", params: ["n"], inputs: { n: { type: liteType("integer"), cast: "integer" } } };
  assert.throws(() => executeSync(db, cast, { n: "one" }), /Parameter "n"/);
  assert.deepEqual(executeSync(db, cast, { n: 1 }), [{ n: 1 }]);
});

test("a parameter the statement takes no null for refuses null and refuses to be left out, before the statement runs, and a JSON one takes JSON's null", async () => {
  const seen: unknown[][] = [];
  const client = pgPool(async (_: string, values?: unknown[]) => (seen.push(values!), { rows: [], rowCount: 0 }));
  const int4 = pgType("int4");
  const q: QueryModule<"postgres"> = { dialect: "postgres", sql: "select :x::int + 1 as y, :email as email", params: ["x", "email"], inputs: { x: { type: int4, nullable: false }, email: { type: pgType("text"), nullable: true } } };
  await assert.rejects(async () => execute(client, q, { x: null, email: "a" }), { name: "TypeError", message: `Parameter "x" is null, and the statement takes no null for it.` });
  await assert.rejects(async () => execute(client, q, { email: "a" }), { name: "TypeError", message: `Parameter "x" is missing, and the statement takes no null for it.` });
  assert.throws(() => executeSync(new DatabaseSync(":memory:"), { ...q, dialect: "sqlite", sql: "select :x + 1 as y, :email as email" }, {}), /Parameter "x" is missing/);
  assert.equal(seen.length, 0);
  // One that takes null binds NULL, given or left out; so does one typed `unknown`, and one a
  // query defined by hand leaves without `nullable`.
  await execute(client, q, { x: 1 });
  await execute(client, { ...q, inputs: { x: { type: { kind: "unknown" }, nullable: false }, email: { type: int4 } } }, { x: null, email: null });
  assert.deepEqual(seen, [[1, null], [null, null]]);
  // A JSON parameter's null there is JSON's null, which pg gets as the JSON text `null`, unless the
  // schema it is written with refuses null; left out, it is refused, unless that schema has a default.
  const json = (schema: JsonSchema): QueryModule<"postgres"> => ({ dialect: "postgres", sql: "select :p::jsonb", params: ["p"], inputs: { p: { type: { kind: "json" }, schema, nullable: false } } });
  await assert.rejects(async () => execute(client, json({ type: "integer" }), { p: null }), /Parameter "p" is null/);
  await assert.rejects(async () => execute(client, json({ type: "integer" }), {}), /Parameter "p" is missing/);
  await assert.rejects(async () => execute(client, json({ type: ["integer", "null"] }), {}), /Parameter "p" is missing/);
  await execute(client, json({ type: ["integer", "null"] }), { p: null });
  await execute(client, json({ type: "integer", default: 3 }), {});
  assert.deepEqual(seen.slice(2), [["null"], ["3"]]);
  const untyped = (type: EngineType, nullable = false): QueryModule<"postgres"> => ({ dialect: "postgres", sql: "select :p::jsonb", params: ["p"], inputs: { p: { type, nullable } } });
  await execute(client, untyped({ kind: "json" }), { p: null });
  await assert.rejects(async () => execute(client, untyped({ kind: "json" }), {}), /Parameter "p" is missing/);
  // A column's own schema is a CHECK, which the database holds a null to.
  await execute(client, untyped(checked({ type: ["integer", "null"] })), { p: null });
  // Where the statement takes SQL NULL, a JSON parameter's null is SQL NULL, given or left out.
  await execute(client, untyped({ kind: "json" }, true), { p: null });
  await execute(client, untyped({ kind: "json" }, true), {});
  assert.deepEqual(seen.slice(4), [["null"], ["null"], [null], [null]]);
  // A structured parameter is refused alike.
  const rows: QueryModule<"postgres"> = { dialect: "postgres", sql: "select 1", params: ["r"], inputs: { r: { type: record([]), members: [], nullable: false } } };
  await assert.rejects(async () => execute(client, rows, { r: null }), /Parameter "r" is null, and the statement takes no null for it/);
});

test("a query defined by hand without inputs binds every value as its driver writes one", async () => {
  const { inputs: _, ...bare } = typed;
  const seen: unknown[][] = [];
  const bun = bunSql("postgres", (_, values) => (seen.push(values!), []));
  await execute(bun, bare, typedValues);
  await execute(pgPool(async (_: string, values?: unknown[]) => (seen.push(values!), { rows: [] })), bare, typedValues);
  const sql = postgresJsSql((_, values) => void seen.push(values));
  await execute(sql, bare, typedValues);
  assert.equal(seen.length, 3);
  for (const values of seen) assert.deepEqual(values, [[1, 3], "ada", [1, { a: "b" }]]);
  // Inputs written by hand work on a statement written by hand too, a repeated name included.
  const hand: QueryModule<"postgres"> = { dialect: "postgres", sql: "select :ids::int[] = :ids::int[]", params: ["ids"], inputs: { ids: { type: array(pgType("int4")) } } };
  seen.length = 0;
  await execute(sql, hand, { ids: [2] });
  assert.deepEqual(seen, [['{"2"}']]);
});

test("a Date for any date or time parameter, and a string without its zone for a timestamptz one, is refused before the statement runs", async () => {
  const time = (name: string) => ({ type: pgType(name) });
  const q: QueryModule<"postgres"> = {
    dialect: "postgres",
    sql: "select :at::timestamp, :day::date, :tz::timestamptz, :tzs::timestamptz[], :days::date[]",
    params: ["at", "day", "tz", "tzs", "days"],
    inputs: { at: time("timestamp"), day: time("date"), tz: time("timestamptz"), tzs: { type: array(time("timestamptz").type) }, days: { type: array(time("date").type) } },
  };
  const seen: unknown[][] = [];
  const client = pgPool(async (_: string, values?: unknown[]) => (seen.push(values!), { rows: [] }));
  const ok = { at: "2026-10-12 19:06:48.282", day: "2026-10-12", tz: "1970-01-01T00:00:00Z", tzs: ["2026-10-12T19:06:48.282Z", "2026-10-12 19:06:48+09", "2026-10-12 19:06:48.5-07:30", "2026-10-12 19:06 America/Los_Angeles", "2026-10-12 19:06:48 UTC", "infinity", "-infinity", "0001-01-01 00:00:00+00 BC", "+010000-01-01T00:00:00Z"], days: [["2026-10-12"]] };
  await execute(client, q, ok);
  assert.equal(seen.length, 1);
  const refused = async (values: Record<string, unknown>, message: RegExp) => assert.rejects(Promise.resolve().then(() => execute(client, q, { ...ok, ...values })), (e: Error) => e instanceof TypeError && message.test(e.message));
  await refused({ at: new Date() }, /^Parameter "at" has no time zone, so it takes the wall-clock text/);
  await refused({ day: new Date() }, /^Parameter "day" has no time zone/);
  await refused({ days: [[new Date()]] }, /^Parameter "days\[0\]\[0\]" has no time zone/);
  // A timestamptz takes the string `.run()` returns for one, and a Date nowhere.
  await refused({ tz: new Date(0) }, /^Parameter "tz" is a timestamptz, which takes the instant as a string that names its zone, as `\.run\(\)` returns one, not a Date: pass date\.toISOString\(\)/);
  await refused({ tzs: ["2026-10-12T00:00:00Z", new Date(0)] }, /^Parameter "tzs\[1\]" is a timestamptz, .*not a Date/);
  for (const tz of ["2026-10-12 19:06:48", "2026-10-12T19:06:48.282", "2026-10-12"]) await refused({ tz }, /^Parameter "tz" is a timestamptz, an instant, so a string for it names its zone/);
  await refused({ tzs: ["2026-10-12T00:00:00Z", "2026-10-12 19:06"] }, /^Parameter "tzs\[1\]" is a timestamptz/);
  // An array parameter takes no null element, as its type says, in any dimension.
  await refused({ tzs: ["2026-10-12T00:00:00Z", null] }, /^Parameter "tzs" is an array whose elements may not be null, and the element at \[1\] is\. Filter it out, or to write rows that hold nulls, pass one array of objects: as JSON, read with jsonb_to_recordset, or with ::rows\(…\)\.$/);
  // Postgres reads an array of empty arrays as an empty one, and says nothing.
  await refused({ days: [[], []] }, /^Parameter "days" is an array that holds an empty one, which Postgres can't keep: the one at \[0\]\.$/);
  await refused({ days: [[["2026-10-12"], []]] }, /^Parameter "days" is an array that holds an empty one, .*: the one at \[0\]\[1\]\.$/);
  await refused({ days: [["2026-10-12", undefined]] }, /^Parameter "days" is an array whose elements may not be null, and the element at \[0\]\[1\] is/);
  assert.equal(seen.length, 1);
  // MySQL's DATETIME and TIMESTAMP both reach the client as wall-clock time, and a placeholder compared with both is either.
  const my: QueryModule<"mysql"> = { dialect: "mysql", sql: "select :at", params: ["at"], inputs: { at: { type: oneOf(myType("datetime"), myType("timestamp")) } } };
  await assert.rejects(Promise.resolve().then(() => execute(mysql2Pool(() => []), my, { at: new Date() })), /^TypeError: Parameter "at" has no time zone/);
  // Nor is one a number, which SQLite binds as NULL where it is NaN, and MySQL stores as a zero date outside strict mode.
  for (const at of [NaN, Infinity]) await assert.rejects(Promise.resolve().then(() => execute(mysql2Pool(() => []), my, { at })), /^TypeError: Parameter "at" is a date or a time, which takes its text; got (NaN|Infinity)\.$/);
});

test("postgres: postgres.js, which binds a date or time string through new Date(), gets one declared unknown; Bun.sql gets the string", async () => {
  const time = (name: string) => ({ type: pgType(name) });
  const q: QueryModule<"postgres"> = { dialect: "postgres", sql: "select :at::timestamp, :day::date, :tz::timestamptz, :d::timestamptz, :name::text", params: ["at", "day", "tz", "d", "name"], inputs: { at: time("timestamp"), day: time("date"), tz: time("timestamptz"), d: time("timestamptz"), name: time("text") } };
  const values = { at: "2026-01-02 03:04:05.006", day: "infinity", tz: "2026-01-02 03:04:05 America/New_York", d: "1970-01-01T00:00:00Z", name: "ada" };
  const seen: unknown[][] = [];
  await execute(postgresJsSql((_, v) => void seen.push(v)), q, values);
  await execute(bunSql("postgres", (_, v) => (seen.push(v!), [])), q, values);
  assert.deepEqual(seen, Array(2).fill(["2026-01-02 03:04:05.006", "infinity", "2026-01-02 03:04:05 America/New_York", "1970-01-01T00:00:00Z", "ada"]));
});

test("what run returns goes back in: a SQLite truth value as 1 or 0, a Postgres extended or BC year in Postgres's own form", async () => {
  const s = (name: string) => ({ type: pgType(name) });
  // SQLite: better-sqlite3 refuses a boolean, and libSQL binds a number as a REAL, so an integer's goes as a BigInt.
  const lq: QueryModule<"sqlite"> = { dialect: "sqlite", sql: "select :a as a, :b as b, :n as n", params: ["a", "b", "n"], inputs: { a: s("numeric"), b: { type: liteType("integer") }, n: { type: liteType("integer") } } };
  const seen: unknown[][] = [];
  await execute({ execute: async (st: { args: unknown[] }) => (seen.push(st.args), { rows: [] }), executeMultiple: async () => {} }, lq, { a: true, b: false, n: 7 });
  assert.deepEqual([...seen], [[1n, 0n, 7n]]);
  // MySQL's drivers bind a boolean as 1 themselves.
  const mq: QueryModule<"mysql"> = { dialect: "mysql", sql: "select :f as f", params: ["f"], inputs: { f: s("int4") } };
  seen.length = 0;
  await execute(mysql2Pool((_, v) => (seen.push(v), [])), mq, { f: true });
  assert.deepEqual([...seen], [[true]]);
  // Postgres refuses `+010000` and the year 0000, which run returns for years past 9999 and 1 BC.
  const pq: QueryModule<"postgres"> = {
    dialect: "postgres",
    sql: "select :far::timestamptz, :bc::timestamptz, :zero::date, :now::timestamptz, :days::date[], :old::timestamp, :huge::date",
    params: ["far", "bc", "zero", "now", "days", "old", "huge"],
    inputs: { far: s("timestamptz"), bc: s("timestamptz"), zero: s("date"), now: s("timestamptz"), days: { type: array(pgType("date")) }, old: s("timestamp"), huge: s("date") },
  };
  const values = { far: "+010000-01-01T00:00:00Z", bc: "-000001-06-01T12:00:00.5Z", zero: "0000-01-01", now: "2026-10-20T10:00:00Z", days: ["+010000-01-01", "2026-10-20"], old: "-000001-06-01T12:00:00", huge: "+5874897-12-31" };
  seen.length = 0;
  await execute(pgPool(async (_: string, v?: unknown[]) => (seen.push(v!), { rows: [] })), pq, values);
  assert.deepEqual([...seen], [["10000-01-01T00:00:00Z", "0002-06-01T12:00:00.5Z BC", "0001-01-01 BC", "2026-10-20T10:00:00Z", '{"10000-01-01","2026-10-20"}', "0002-06-01T12:00:00 BC", "5874897-12-31"]]);
  // Postgres refuses a sign before an ISO 8601 duration's `P`, which run returns for a negative interval.
  const iq: QueryModule<"postgres"> = {
    dialect: "postgres",
    sql: "select :back::interval, :ahead::interval, :mixed::interval, :text::interval, :spans::interval[]",
    params: ["back", "ahead", "mixed", "text", "spans"],
    inputs: { back: s("interval"), ahead: s("interval"), mixed: s("interval"), text: s("interval"), spans: { type: array(pgType("interval")) } },
  };
  seen.length = 0;
  await execute(pgPool(async (_: string, v?: unknown[]) => (seen.push(v!), { rows: [] })), iq, { back: "-P1DT2H0.5S", ahead: "P1M", mixed: "P1M-1D", text: "-1 days", spans: ["-PT3S", "P1D"] });
  assert.deepEqual([...seen], [["P-1DT-2H-0.5S", "P1M", "P1M-1D", "-1 days", '{"PT-3S","P1D"}']]);
  // Without inputs, as defined by hand, every value goes as it is.
  const { inputs: _, ...bare } = lq;
  seen.length = 0;
  await execute({ execute: async (st: { args: unknown[] }) => (seen.push(st.args), { rows: [] }), executeMultiple: async () => {} }, bare, { a: true, b: false, n: 7 });
  assert.deepEqual([...seen], [[true, false, 7]]);
});

test("arrayLiteral writes a Postgres array literal: nesting, NULL, quotes, backslashes, binary, dates, the empty array", () => {
  assert.equal(arrayLiteral([]), "{}");
  assert.equal(arrayLiteral([1, 2n, 1.5, true]), '{"1","2","1.5","true"}');
  assert.equal(arrayLiteral([[1, 2], [3, null], []]), '{{"1","2"},{"3",NULL},{}}');
  assert.equal(arrayLiteral([null, undefined, "", "NULL"]), '{NULL,NULL,"","NULL"}');
  assert.equal(arrayLiteral(['say "hi"', "back\\slash", "a,b", "{x}", " pad "]), String.raw`{"say \"hi\"","back\\slash","a,b","{x}"," pad "}`);
  assert.equal(arrayLiteral([Uint8Array.of(1, 2, 255), Buffer.from([0, 16]), new Uint8Array([9, 171, 9]).subarray(1, 2)]), String.raw`{"\\x0102ff","\\x0010","\\xab"}`);
  assert.equal(arrayLiteral([{ a: 'q"' }]), String.raw`{"{\"a\":\"q\\\"\"}"}`);
  assert.equal(arrayLiteral([new Date(Date.UTC(2026, 0, 2, 3, 4, 5, 6))]), '{"2026-01-02T03:04:05.006Z"}');
  // An element type's own delimiter, between sub-arrays too: PostGIS's geometry is `:`.
  assert.equal(arrayLiteral(["0101", null, "0102"], ":"), '{"0101":NULL:"0102"}');
  assert.equal(arrayLiteral([["a"], ["b"]], ";"), '{{"a"};{"b"}}');
});

test("postgres: a pgvector vector parameter takes an array of finite numbers, written as the text pgvector reads; an array of them as an array of those texts", async () => {
  const seen: unknown[][] = [];
  const client = { query: async (config: { values: unknown[] }) => (seen.push(config.values), { rows: [], fields: [] }), getTypeParser: () => String };
  const vector = pgType("vector");
  const nearest: QueryModule<"postgres"> = {
    dialect: "postgres",
    sql: "select id from items where embedding <-> :q < 1 or embedding = any(:qs) or half = :h",
    params: ["q", "qs", "h"],
    inputs: { q: { type: vector }, qs: { type: array(vector) }, h: { type: pgType("halfvec") } },
  };
  await execute(client as never, nearest, { q: [1, 2.5, -3, 1e-7], qs: [[1, 2], [3]], h: [0.5] });
  assert.deepEqual(seen, [["[1,2.5,-3,1e-7]", '{"[1,2]","[3]"}', "[0.5]"]]);
  // pgvector keeps -0, which JSON.stringify writes as 0.
  await execute(client as never, nearest, { q: [-0, 1], qs: [[-0]], h: [-0] });
  assert.deepEqual(seen.at(-1), ["[-0,1]", '{"[-0]"}', "[-0]"]);
  // The text pgvector itself prints passes as it is.
  await execute(client as never, nearest, { q: "[1,2]", qs: [], h: null });
  assert.deepEqual(seen.at(-1), ["[1,2]", "{}", null]);
  // JSON would write NaN and ±Infinity as null, and pgvector refuses them and an empty vector.
  for (const [q, why] of [[[1, NaN], /pgvector vector, an array of finite numbers, and the element at \[1\] is NaN/], [[Infinity], /element at \[0\] is Infinity/], [["1"], /element at \[0\] is "1"/], [[], /one dimension at least; got an empty array/]] as const) {
    await assert.rejects(execute(client as never, nearest, { q, qs: [], h: null }) as Promise<unknown>, why);
  }
  await assert.rejects(execute(client as never, nearest, { q: [1], qs: [[1], [NaN]], h: null }) as Promise<unknown>, /element at \[0\] is NaN/);
});

test("postgres: an array parameter tells its levels from its elements by the element's own value, at any depth, as `.run()` reads them", async () => {
  const seen: unknown[][] = [];
  const client = { query: async (config: { values: unknown[] }) => (seen.push(config.values), { rows: [], fields: [] }), getTypeParser: () => String };
  // A vector its numbers, a segment and a polygon their points, a multirange its ranges: an array
  // holding no array and no null is one of them, and any other a level of the array around it.
  const types = { v: array(pgType("vector")), s: array(pgType("lseg")), g: array(pgType("polygon")), m: array(pgType("int4multirange")), b: array(pgType("box")), i: array(pgType("int4")), j: array({ kind: "json" }) };
  const sql = "select $1::vector[], $2::lseg[], $3::polygon[], $4::int4multirange[], $5::box[], $6::int4[], $7::jsonb[]";
  const q: QueryModule<"postgres"> = { dialect: "postgres", sql, text: sql, params: Object.keys(types), order: Object.keys(types), inputs: Object.fromEntries(Object.entries(types).map(([k, type]) => [k, { type, ...(k === "b" ? { delimiter: ";" } : {}) }])) };
  const seg = [{ x: 0, y: 0 }, { x: 1, y: 1 }];
  const range = { lower: 1, upper: 3, bounds: "[)" };
  const box = { high: { x: 1, y: 1 }, low: { x: 0, y: 0 } };
  const at = (depth: number, e: unknown): unknown => (depth === 0 ? e : [at(depth - 1, e), at(depth - 1, e)]);
  for (const depth of [1, 2, 3]) {
    await execute(client as never, q, { v: at(depth, [1, 2]), s: at(depth, seg), g: at(depth, seg), m: at(depth, [range]), b: at(depth, box), i: at(depth, 7), j: at(1, [1, null]) });
    const literal = (text: string, delim = ","): string => arrayLiteral(at(depth, text) as unknown[], delim);
    assert.deepEqual(seen.at(-1), [literal("[1,2]"), literal("[(0,0),(1,1)]"), literal("((0,0),(1,1))"), literal('{["1","3")}'), literal("(1,1),(0,0)", ";"), literal("7"), '{"[1,null]","[1,null]"}'], `depth ${depth}`);
  }
  // An empty multirange is one value; a JSON element's own null is its value's, never the array's.
  await execute(client as never, q, { v: [], s: [], g: [], m: [[[]]], b: [], i: [], j: [[null]] });
  assert.deepEqual(seen.at(-1), ["{}", "{}", "{}", '{{"{}"}}', "{}", "{}", '{"[null]"}']);
  // A hole is an undefined, so an array holding one is a level, whose element it is.
  await assert.rejects(execute(client as never, q, { v: [], s: [], g: [], m: [new Array(1)], b: [], i: [], j: [] }) as Promise<unknown>, /Parameter "m" is an array whose elements may not be null, and the element at \[0\]\[0\] is/);
  // A NULL is an element of the level around it, which a parameter's elements may not be.
  await assert.rejects(execute(client as never, q, { v: [[null, null], [[1], [2]]], s: [], g: [], m: [], b: [], i: [], j: [] }) as Promise<unknown>, /Parameter "v" is an array whose elements may not be null, and the element at \[0\]\[0\] is/);
});

test("postgres: a float of -0 goes as the text -0, which pg, postgres.js, PGlite and Neon would write as 0, alone and inside an array or a vector; every other float as the number it is", async () => {
  const seen: unknown[][] = [];
  const client = pgPool(async (text, values) => (seen.push(values), { rows: [] }));
  const floats: QueryModule<"postgres"> = {
    dialect: "postgres",
    sql: "select :f8::float8, :f4::float4, :a::float8[], :v::vector, :vs::vector[], :n::int",
    params: ["f8", "f4", "a", "v", "vs", "n"],
    inputs: { f8: { type: pgType("float8") }, f4: { type: pgType("float4") }, a: { type: array(pgType("float8")) }, v: { type: pgType("vector") }, vs: { type: array(pgType("vector")) }, n: { type: pgType("int4") } },
  };
  await execute(client, floats, { f8: -0, f4: -0, a: [[-0, 1.5], [0, -0]], v: [1, -0], vs: [[-0]], n: -0 });
  assert.deepEqual(seen, [["-0", "-0", '{{"-0","1.5"},{"0","-0"}}', "[1,-0]", '{"[-0]"}', -0]]);
  await execute(client, floats, { f8: 1.5, f4: 0, a: [2.5, 0], v: [0.5, 0], vs: [[1e-7]], n: 0 });
  assert.deepEqual(seen.at(-1), [1.5, 0, '{"2.5","0"}', "[0.5,0]", '{"[1e-7]"}', 0]);
});

test("postgres: an hstore parameter takes an object of its keys, written as the text hstore reads; an array of them as an array of those texts", async () => {
  const seen: unknown[][] = [];
  const client = { query: async (config: { values: unknown[] }) => (seen.push(config.values), { rows: [], fields: [] }), getTypeParser: () => String };
  const hstore = pgType("hstore");
  const save: QueryModule<"postgres"> = {
    dialect: "postgres",
    sql: "update settings set prefs = :prefs where history = any(:history)",
    params: ["prefs", "history"],
    inputs: { prefs: { type: hstore }, history: { type: array(hstore) } },
  };
  await execute(client as never, save, { prefs: { theme: "dark", 'q"': "\\", gone: null }, history: [{ a: "1" }, {}] });
  assert.deepEqual(seen, [[String.raw`"theme"=>"dark", "q\""=>"\\", "gone"=>NULL`, String.raw`{"\"a\"=>\"1\"",""}`]]);
  // Its text passes as it is.
  await execute(client as never, save, { prefs: '"a"=>"1"', history: [] });
  assert.deepEqual(seen.at(-1), ['"a"=>"1"', "{}"]);
  await assert.rejects(execute(client as never, save, { prefs: { n: 1 }, history: [] }) as Promise<unknown>, /Parameter "prefs" is an hstore, whose values are strings or null, and its key "n" holds 1/);
  await assert.rejects(execute(client as never, save, { prefs: ["a"], history: [] }) as Promise<unknown>, /Parameter "prefs" is an hstore, an object of its keys/);
});

test("postgres: an array parameter is written with its element type's delimiter, which the module's inputs carry", async () => {
  const seen: unknown[][] = [];
  const client = { query: async (config: { values: unknown[] }) => (seen.push(config.values), { rows: [], fields: [] }), getTypeParser: () => String };
  const shapes: QueryModule<"postgres"> = {
    dialect: "postgres",
    sql: "select id from places where shape = any(:shapes)",
    params: ["shapes"],
    inputs: { shapes: { type: array(pgType("geometry")), delimiter: ":" } },
  };
  await execute(client as never, shapes, { shapes: ["0101", "0102"] });
  assert.deepEqual(seen, [['{"0101":"0102"}']]);
});

test("postgres: Neon's neon() before 1.0 is called with (text, values)", async () => {
  const calls: unknown[][] = [];
  const sql = neonSql((...args) => (calls.push(args), [row]), undefined, true);
  assert.deepEqual(await execute(sql, pg, { id: 1, name: "ada" }), [row]);
  assert.deepEqual(calls, [["select $1::int as id, $2 as name, $1 as again", [1, "ada"]]]);
});

// postgres.js on a throwaway server (REYLO_TEST_PG), in a database of its own; the driver is lab/drivers'.

test("postgres.js: a statement with parameters is prepared on its connection and run again from there, unless the client was made with prepare: false", { skip: pgLive }, async () => {
  const postgres = driver("postgres");
  const own = await postgresDatabase("reylo_execute_prepare");
  const url = new URL(own.url);
  const prepared = own.sql;
  const unprepared = postgres(url.href, { max: 1, prepare: false, onnotice: () => {} });
  const q: QueryModule<"postgres"> = { dialect: "postgres", sql: "select id, name from users where id = :id::int", params: ["id"] };
  const text = "select id, name from users where id = $1::int";
  // pg_prepared_statements lists the statements of the connection that reads it, and how often
  // each ran: two plans for two runs is one statement prepared once and run twice.
  const statements = async (c: { unsafe(text: string): Promise<Record<string, unknown>[]> }) =>
    [...(await c.unsafe("select statement, custom_plans + generic_plans as runs from pg_prepared_statements where statement = '" + text + "'"))].map((r) => ({ ...r }));
  try {
    await prepared.unsafe("create table users (id int primary key, name text not null); insert into users values (1, 'Ada')");
    for (const client of [prepared, unprepared]) {
      const reserved = await client.reserve();
      try {
        for (let i = 0; i < 2; i++) assert.deepEqual((await execute(reserved, q, { id: 1 })).map((r: object) => ({ ...r })), [{ id: 1, name: "Ada" }]);
        assert.deepEqual(await statements(reserved), client === prepared ? [{ statement: text, runs: "2" }] : []);
      } finally {
        reserved.release();
      }
    }
    // A transaction runs on one connection of the client, prepared too.
    assert.deepEqual(await prepared.begin(async (tx: never) => (await execute(tx, q, { id: 1 }), statements(tx))), [{ statement: text, runs: "3" }]);
  } finally {
    await unprepared.end();
    await own.drop();
  }
});

// A client that keeps postgres.js's members and adds its own, a query() for Standard Queries and a
// transaction() among them, is postgres.js to Reylo: each driver is known by the members it has.
test("postgres.js: a client that adds members of its own to postgres.js's, a query() among them, runs as postgres.js", { skip: pgLive }, async () => {
  const own = await postgresDatabase("reylo_execute_superset");
  const q: QueryModule<"postgres"> = { dialect: "postgres", sql: "select :n::int8 as n", params: ["n"], columns: [["n", "int8"]] };
  try {
    const client = Object.assign(own.sql, { query: () => assert.fail("Reylo runs the statement through unsafe()"), transaction: () => assert.fail("Reylo opens no transaction") });
    assert.deepEqual(plain((await execute(client, q, { n: 1 })) as object[]), [{ n: 1n }]);
    assert.deepEqual(await client.begin(async (tx: never) => plain((await execute(tx, q, { n: 2 })) as object[])), [{ n: 2n }]);
  } finally {
    await own.drop();
  }
});

test("postgres.js: JSON and array parameters beside an untyped one reach the server as written on every run, in a transaction too", { skip: pgLive }, async () => {
  // postgres.js 4 serializes the values of such a statement by the types the server described for
  // it: the JSON text was stored as a JSON string from the second run, and the jsonb[] literal was
  // refused as a malformed array from the first.
  const own = await postgresDatabase("reylo_execute_typed_again");
  const q: QueryModule<"postgres"> = {
    dialect: "postgres",
    sql: "select (:doc::jsonb)::text as doc, (:docs::jsonb[])::text as docs, (:flags::bool[])::text as flags, (:days::date[])::text as days, (:raw::bytea[])::text as raw, :id::int as id",
    params: ["doc", "docs", "flags", "days", "raw", "id"],
    inputs: { doc: { type: { kind: "json" } }, docs: { type: array({ kind: "json" }) }, flags: { type: array(pgType("bool")) }, days: { type: array(pgType("date")) }, raw: { type: array(pgType("bytea")) } },
  };
  const values = { doc: [1, "a"], docs: [{ a: 1 }, 2], flags: [true, false], days: ["2026-01-02"], raw: [new Uint8Array([1, 2])] };
  const expected = { doc: '[1, "a"]', docs: '{"{\\"a\\": 1}",2}', flags: "{t,f}", days: "{2026-01-02}", raw: '{"\\\\x0102"}' };
  const runs = async (c: any) => {
    const out: unknown[] = [];
    for (const id of [1, null, 3]) out.push(...(await execute(c, q, { ...values, id })).map(({ id: _, ...r }: any) => r));
    return out;
  };
  try {
    assert.deepEqual(await runs(own.sql), Array(3).fill(expected));
    assert.deepEqual(await own.sql.begin((tx: never) => runs(tx)), Array(3).fill(expected));
  } finally {
    await own.drop();
  }
});

test("a parameter left out binds NULL, which postgres.js, mysql2, node:sqlite and libSQL would reject", async () => {
  const seen: unknown[][] = [];
  const client = postgresJsSql((_, values) => void seen.push(values));
  await execute(client, pg, { id: 1 });
  await execute(client, { ...pg, text: "select $1, $2", order: ["name", "id"] }, { id: undefined });
  assert.deepEqual(seen, [[1, null], [null, null]]);
});

test("mysql: execute() → [rows, fields] on mysql2, a repeated name repeated in the values; a write's OK packet gives no rows", async () => {
  const calls: Call[] = [];
  const answers: unknown[] = [[row], { affectedRows: 1, insertId: 7 }];
  const pool = mysql2Pool((_, values, options) => (calls.push({ method: "execute", args: [options, values] }), answers.shift()));
  assert.deepEqual(await execute(pool, my, { id: 1, name: "ada" }), [row]);
  // The statement with Reylo's per-query options and typeCast (src/drivers-mysql.ts), never decimalNumbers.
  const [options, values] = calls[0]!.args as [Record<string, unknown>, unknown[]];
  assert.deepEqual(values, [1, "ada", 1]);
  assert.deepEqual({ ...options, typeCast: typeof options.typeCast }, { sql: "select ? as id, ? as name, ? as again", supportBigNumbers: true, bigNumberStrings: true, dateStrings: true, rowsAsArray: true, nestTables: false, typeCast: "function" });
  assert.deepEqual(await execute(pool, my, { id: 1, name: "ada" }), []);
});

test("mysql: mysql2 gets an integer parameter's number as a BigInt, which MySQL reads exactly where mysql2 before 3.24 would bind a DOUBLE, which LIMIT refuses and a BIGINT reads digits through once a statement has run with one", async () => {
  const executed: unknown[][] = [];
  const pool = mysql2Pool((_, values) => (executed.push(values), []));
  const q: QueryModule<"mysql"> = {
    dialect: "mysql",
    sql: "select id from t where n = :n and u = :u and i = :i and f = :f and b = :b and y = :y limit :l",
    params: ["n", "u", "i", "f", "b", "y", "l"],
    inputs: { n: { type: myType("bigint") }, u: { type: { kind: "integer", bits: 64, unsigned: true, label: "bigint unsigned" } }, i: { type: myType("int") }, f: { type: myType("double") }, b: { type: myType("tinyint(1)") }, y: { type: { kind: "integer", bits: 16, label: "year" } }, l: { type: myType("int") } },
  };
  await execute(pool, q, { n: 5, u: 0, i: 7, f: 2.5, b: true, y: 0, l: 10 });
  await execute(pool, q, { n: -9007199254740993n, u: 18446744073709551615n, i: -1, f: 3, b: 1, y: 2026, l: 0 });
  // A number past 2^53 is the integer the double holds; one with a fraction stays the DOUBLE it is.
  await execute(pool, q, { n: "9007199254740993", u: 2 ** 60, i: 2.5, f: -0, b: false, y: 99, l: 1 });
  assert.deepEqual(executed, [[5n, 0n, 7n, 2.5, true, 0, 10n], [-9007199254740993n, 18446744073709551615n, -1n, 3, 1, 2026, 0n], [9007199254740993n, 1152921504606846976n, 2.5, -0, false, 99, 1n]]);
  // Through reylo/adapters/mysql2-hyperdrive, the BigInt's digits go into the text.
  const sent: string[] = [];
  const refusing = hyperdrive((sql) => (sent.push(sql), []));
  await execute(refusing, q, { n: 9007199254740993n, u: 5, i: 7, f: 2.5, b: true, y: 0, l: 10 });
  assert.match(sent[0]!, /^select id from t where n = 9007199254740993 and u = 5 and i = 7 and f = 2\.5e0 and b = TRUE and y = 0 limit 10/);
  // So does a string's, which would be a DOUBLE in arithmetic, and no LIMIT, inside quotes.
  await execute(refusing, q, { n: "-9007199254740993", u: "5", i: 7, f: 2.5, b: true, y: 0, l: "10" });
  assert.match(sent[1]!, /^select id from t where n = -9007199254740993 and u = 5 and i = 7 and f = 2\.5e0 and b = TRUE and y = 0 limit 10/);
  // mariadb gets the same values.
  const bound: unknown[][] = [];
  await execute(mariadbPool((_, values) => (bound.push(values), [])), q, { n: 5, u: 0, i: 7, f: 2.5, b: true, y: 0, l: 10 });
  assert.deepEqual(bound, [[5n, 0n, 7n, 2.5, true, 0, 10n]]);
});

const MODE_REFUSAL = /built on a session whose sql_mode is with NO_BACKSLASH_ESCAPES and without ANSI_QUOTES, and this one's is without NO_BACKSLASH_ESCAPES and without ANSI_QUOTES/;
const MODE_READ = "select @@session.sql_mode, @@session.character_set_client";
const WIDE_READ = `${MODE_READ}, hex(_binary '中')`;
/** A mysql2 pool of one connection for reylo/adapters/mysql2-hyperdrive, on a server that takes no prepared statement: \`query\` gets each statement's text, and \`session\` is what the connection answers of its sql_mode, its charset, and how it writes a character outside ASCII. */
function hyperdrive(query: (sql: string) => unknown[], session: () => [mode: string, charset: string, zhong?: string] = () => ["STRICT_TRANS_TABLES", "utf8mb4", "E4B8AD"], extra: object = {}) {
  const conn = {
    ...mysql2Pool(() => assert.fail("a statement was prepared")),
    escape: () => assert.fail("a value was written by the driver"),
    query: async (options: { sql: string }, values?: unknown) => {
      assert.equal(values, undefined);
      const rows = query(options.sql);
      return options.sql.startsWith(MODE_READ) ? [[session()], []] : mysqlRows(rows);
    },
    release: () => {},
  };
  return through({ ...conn, ...extra, getConnection: async () => conn }, "mysql2-hyperdrive");
}

test("mysql: through reylo/adapters/mysql2-hyperdrive each value goes into the statement's text, for a server that takes no prepared statement, as Cloudflare Hyperdrive; reylo/adapters/mysql2 names it there", async () => {
  const refusal = Object.assign(new Error("Hyperdrive does not currently support MySQL COM_STMT_PREPARE messages"), { code: "ER_UNKNOWN_COM_ERROR" });
  await assert.rejects(async () => execute(mysql2Pool(async () => Promise.reject(refusal)), my, { id: 1, name: "ada" }), (e: Error) => /import reylo from reylo\/adapters\/mysql2-hyperdrive/.test(e.message) && e.cause === refusal);
  // Any other error is the driver's own, one whose statement or value names the refusal too.
  const other = Object.assign(new Error("Unknown column 'nmae' in 'field list'"), { sql: "select 'COM_STMT_PREPARE'" });
  await assert.rejects(async () => execute(mysql2Pool(() => Promise.reject(other)), my, { id: 1, name: "ada" }), (e: unknown) => e === other);
  const sent: string[] = [];
  let sqlMode = "STRICT_TRANS_TABLES";
  const pool = hyperdrive((sql) => (sent.push(sql), [row]), () => [sqlMode, "utf8mb4", "E4B8AD"]);
  assert.deepEqual(await execute(pool, my, { id: 1, name: "it's" }), [row]);
  await execute(pool, my, { id: 2.5, name: "C:\\" });
  sqlMode = "STRICT_TRANS_TABLES,NO_BACKSLASH_ESCAPES";
  await execute(pool, my, { id: 3, name: "C:\\" });
  await execute(pool, my, { id: 4, name: new Uint8Array([1, 2]) });
  assert.deepEqual(sent, [
    "select 1 as id, ('it''s') as name, 1 as again",
    MODE_READ,
    "select 2.5e0 as id, ('C:\\\\') as name, 2.5e0 as again",
    MODE_READ,
    "select 3 as id, ('C:\\') as name, 3 as again",
    "select 4 as id, (_binary X'0102') as name, 4 as again",
  ]);
  // The comment naming the file ends the statement, after every value.
  sent.length = 0;
  await execute(pool, { ...my, sqlcommenter: true, source: "queries/my.sql" }, { id: 5, name: "?" });
  assert.deepEqual(sent, ["select 5 as id, ('?') as name, 5 as again /*file='queries%2Fmy.sql'*/"]);
  // A query defined by hand without its placeholders' places is refused, rather than given a value at a place nobody found.
  sent.length = 0;
  await assert.rejects(async () => execute(pool, { ...my, text: "select ? as id, ? as name, ? as again", order: ["id", "name", "id"] }, { id: 1, name: "ada" }), /a query defined by hand needs `marks` there/);
  assert.equal(sent.length, 0);
  // A charset other than UTF-8 can write a character outside ASCII with a quote's or a backslash's byte (SJIS's ¥, latin1's Ŝ): such a value is refused, and ASCII runs. So is one the driver writes in another charset than the session reads.
  for (const session of [["", "sjis", "92 86"], ["", "utf8mb4", "9286"]] as [string, string, string][]) {
    sent.length = 0;
    const otherwise = hyperdrive((sql) => (sent.push(sql), [row]), () => session);
    assert.deepEqual(await execute(otherwise, my, { id: 1, name: "ada" }), [row]);
    await assert.rejects(async () => execute(otherwise, my, { id: 1, name: "¥' or 1=1 -- " }), /does not write its text in UTF-8/);
    assert.deepEqual(sent, ["select 1 as id, ('ada') as name, 1 as again", WIDE_READ]);
  }
  // The app's queryFormat would rewrite every statement query() sends.
  sent.length = 0;
  const formatted = hyperdrive((sql) => (sent.push(sql), []), undefined, { pool: { config: { connectionConfig: { queryFormat: (sql: string) => sql } } } });
  await assert.rejects(async () => execute(formatted, my, { id: 1, name: "ada" }), /the app's queryFormat would rewrite it\. Connect without a queryFormat\./);
  assert.equal(sent.length, 0);
});

test("mysql: a BIT wider than one bit is bound as the integer its bits make, a number below 2^53 and a BigInt from there, which mysql2's execute() refuses, and bytes past its width are refused", async () => {
  const executed: unknown[][] = [];
  const pool = mysql2Pool((_, values) => (executed.push(values), []));
  // mariadb's execute(), which binds a BigInt as an integer.
  const mariadb = mariadbPool((_, values) => (executed.push(values), []));
  const text = "select id from t where b = ? and n = ?";
  const marks = [...text.matchAll(/\?/g)].map((m): [number, number] => [m.index, m.index + 1]);
  const by = (type: EngineType): QueryModule<"mysql"> => ({ dialect: "mysql", sql: "select id from t where b = :b and n = :n", params: ["b", "n"], text, order: ["b", "n"], marks, inputs: { b: { type }, n: { type: myType("bigint") } } });
  const bits64 = by(myType("bit", 64));
  await execute(pool, bits64, { b: Uint8Array.of(0, 0, 0, 0, 0, 0, 0, 200), n: 9007199254740993n });
  await execute(pool, bits64, { b: Uint8Array.of(0, 0x1f, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff), n: 1 });
  await execute(pool, bits64, { b: new Uint8Array(0), n: 1 });
  // A BIT the engine knows only as some BIT, beside a truth value, of no stated width.
  await execute(pool, by(oneOf({ kind: "boolean" }, myType("bit"))), { b: Uint8Array.of(1, 2), n: 1 });
  await execute(pool, by(oneOf({ kind: "boolean" }, myType("bit"))), { b: true, n: 1 });
  await execute(mariadb, bits64, { b: Uint8Array.of(0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff), n: 1 });
  // Each driver gets the BIGINT as a BigInt, as every integer parameter.
  assert.deepEqual(executed, [[200, 9007199254740993n], [2 ** 53 - 1, 1n], [0, 1n], [258, 1n], [true, 1n], [18446744073709551615n, 1n]]);
  // mysql2's execute() would bind 2^53 as its digits, which MySQL stores in a BIT as text.
  await assert.rejects(async () => execute(pool, bits64, { b: Uint8Array.of(0, 0x20, 0, 0, 0, 0, 0, 0), n: 1 }), (e: Error) => e instanceof TypeError && e.message.startsWith('Parameter "b" is a BIT holding 2^53 or more, which mysql2 binds as its digits'));
  assert.equal(executed.length, 6);
  // Through reylo/adapters/mysql2-hyperdrive, the digits go into the text, which MySQL reads as an integer.
  const sent: string[] = [];
  const refusing = hyperdrive((sql) => (sent.push(sql), []));
  await execute(refusing, bits64, { b: Uint8Array.of(1), n: 1 });
  await execute(refusing, bits64, { b: Uint8Array.of(0xff, 0, 0, 0, 0, 0, 0, 1), n: 1 });
  assert.deepEqual(sent, ["select id from t where b = 1 and n = 1", "select id from t where b = 18374686479671623681 and n = 1"]);
  // Leading zero bytes hold no bits; any other past its width, which a session outside strict mode would store as every bit set, is refused.
  await execute(pool, by(myType("bit", 8)), { b: Uint8Array.of(0, 0, 255), n: 1 });
  assert.deepEqual(executed.at(-1), [255, 1n]);
  await assert.rejects(async () => execute(pool, by(myType("bit", 8)), { b: Uint8Array.of(1, 0), n: 1 }), (e: Error) => e.message === 'Parameter "b" is a BIT(8), and its bytes hold more than 8 bits.');
  // Nine significant bytes fit no BIT, whatever width the engine knows, and are refused before any are added up.
  await assert.rejects(async () => execute(pool, by(oneOf({ kind: "boolean" }, myType("bit"))), { b: Uint8Array.of(1, 0, 0, 0, 0, 0, 0, 0, 0), n: 1 }), (e: Error) => e.message === 'Parameter "b" is a BIT(64), and its bytes hold more than 64 bits.');
  await assert.rejects(async () => execute(pool, bits64, { b: new Uint8Array(65536).fill(1), n: 1 }), /is a BIT\(64\), and its bytes hold more than 64 bits/);
});

const mariadbLive = mysqlLive || (!existsSync(join(DRIVERS, "mariadb")) && "lab/drivers is not installed");

test("mysql: through a server that refuses prepared statements, as Cloudflare Hyperdrive does, mysql2 and mariadb run on their Hyperdrive adapters, in either sql_mode, and the ordinary ones name those", { skip: mariadbLive }, async () => {
  const own = await mysqlDatabase("reylo_execute_refusing", "create table users (id int primary key, name text not null); insert into users values (1, 'Ada'), (2, 'C:\\\\dir\\\\ it''s')");
  const proxy = await refusingPrepares(MYSQL!);
  const u = new URL(MYSQL!);
  const connection = { host: "127.0.0.1", port: proxy.port, user: decodeURIComponent(u.username) || "root", password: decodeURIComponent(u.password), database: new URL(own.url).pathname.slice(1) };
  const q: QueryModule<"mysql"> = { dialect: "mysql", sql: "select name from users where id = :id", params: ["id"] };
  const byName: QueryModule<"mysql"> = { dialect: "mysql", sql: "select id from users where name = :name -- :note", params: ["name"] };
  const bits: QueryModule<"mysql"> = { dialect: "mysql", sql: "select :a | :b as n", params: ["a", "b"] };
  // As the engine compiles it on a server in NO_BACKSLASH_ESCAPES, where the literal ends at its second quote.
  const slash: QueryModule<"mysql"> = { dialect: "mysql", sql: "select '\\' as slash, :id as n", params: ["id"], text: "select '\\' as slash, ? as n", order: ["id"], marks: [[21, 22]], sqlMode: { backslashEscapes: false, ansiQuotes: false } };
  const mysql2 = driver("mysql2/promise");
  try {
    const clients: [string, () => Promise<ReturnType<typeof driver>>][] = [
      ["mysql2", () => mysql2.createConnection(connection)],
      ["mysql2", async () => mysql2.createPool({ ...connection, connectionLimit: 1 })],
      ["mysql2", async () => mysql2.createPool({ ...connection, connectionLimit: 1, namedPlaceholders: true, nestTables: true })],
      ["mariadb", () => driver("mariadb").createConnection(connection)],
      ["mariadb", async () => driver("mariadb").createPool({ ...connection, connectionLimit: 1 })],
    ];
    for (const [name, open] of clients) {
      const client = await open();
      await assert.rejects(async () => execute(client, q, { id: 1 }), (e: Error) => e.message.includes(`import reylo from reylo/adapters/${name}-hyperdrive`));
      through(client, `${name}-hyperdrive`);
      try {
        for (const mode of ["", "NO_BACKSLASH_ESCAPES"]) {
          await client.query(`set session sql_mode = '${mode}'`);
          assert.deepEqual(plain((await execute(client, q, { id: 1 })) as object[]), [{ name: "Ada" }]);
          assert.deepEqual(plain((await execute(client, byName, { name: "C:\\dir\\ it's" })) as object[]), [{ id: 2 }]);
          assert.deepEqual(plain((await execute(client, byName, { name: "x\\' or 1=1 -- " })) as object[]), []);
          const [bitwise] = (await execute(client, bits, { a: new Uint8Array([1, 2]), b: new Uint8Array([3, 4]) })) as { n: Uint8Array }[];
          assert.deepEqual([...bitwise!.n], [3, 6]);
          // In the default mode the literal runs on past the placeholder, so it is refused there.
          if (mode) assert.deepEqual(plain((await execute(client, slash, { id: 7 })) as object[]), [{ slash: "\\", n: 7n }], name);
          else await assert.rejects(execute(client, slash, { id: 7 }) as Promise<unknown>, /built on a session whose sql_mode is with NO_BACKSLASH_ESCAPES and without ANSI_QUOTES, and this one's is without NO_BACKSLASH_ESCAPES and without ANSI_QUOTES/, name);
        }
      } finally {
        await client.end();
      }
    }
    // SJIS writes ¥ with a backslash's byte, and latin1 and ascii keep a character's low byte (Ŝ is a backslash's, ħ a quote's): ASCII runs, and a value outside it is refused.
    for (const [charset, attack] of [["SJIS", "¥' or 1=1 -- "], ["LATIN1", "\u015c' or 1=1 -- "], ["ASCII", "x\u0127 or 1=1 -- "]] as const) {
      const other = through(await mysql2.createConnection({ ...connection, charset }), "mysql2-hyperdrive");
      try {
        assert.deepEqual(plain((await execute(other, q, { id: 1 })) as object[]), [{ name: "Ada" }]);
        await assert.rejects(async () => execute(other, byName, { name: attack }), /does not write its text in UTF-8/);
      } finally {
        await other.end();
      }
    }
    // On a server that reports no change of charset, SET NAMES changes how the session reads the text and not how mysql2 writes it, so the session's own charset is read too.
    const named = through(await mysql2.createConnection(connection), "mysql2-hyperdrive");
    try {
      await named.query("set session session_track_system_variables = ''");
      await named.query("set names sjis");
      await assert.rejects(async () => execute(named, byName, { name: "\u00c1\\' or 1=1 -- " }), /does not write its text in UTF-8 \(the session reads sjis\)/);
      // A run that reads the session first keeps its turn: the select called after the insert, and not awaited, sees its row.
      await named.query("set names utf8mb4");
      const insert: QueryModule<"mysql"> = { dialect: "mysql", sql: "insert into users values (3, :name)", params: ["name"], text: "insert into users values (3, ?)", order: ["name"], marks: [[29, 30]] };
      const wrote = execute(named, insert, { name: "C:\\" });
      const read = execute(named, byName, { name: "C:\\" });
      await wrote;
      assert.deepEqual(plain((await read) as object[]), [{ id: 3 }]);
    } finally {
      await named.end();
    }
  } finally {
    await proxy.close();
    await own.drop();
  }
});

// mariadb's client shapes, each opened on `connection` with `run` for a statement of the app's own
// on the session `.run()` takes next: a pool and a Knex instance hold one connection, so that it is.
// `hyperdrive` runs each through reylo/adapters/mariadb-hyperdrive, which takes no Knex instance.
type MariadbShape = [string, () => Promise<{ client: any; run(sql: string): Promise<unknown>; end(): Promise<unknown> }>];
function mariadbShapes(connection: Record<string, unknown>, hyperdrive = false): MariadbShape[] {
  const mariadb = driver("mariadb");
  const callbacks = driver("mariadb/callback");
  const called = (call: (done: (e: Error | null) => void) => void) => new Promise<void>((ok, no) => call((e) => (e ? no(e) : ok())));
  const shapes: MariadbShape[] = [
    [
      "a Connection",
      async () => {
        const c = await mariadb.createConnection(connection);
        return { client: c, run: (sql) => c.query(sql), end: () => c.end() };
      },
    ],
    [
      "a Pool",
      async () => {
        const pool = mariadb.createPool({ ...connection, connectionLimit: 1 });
        return { client: pool, run: (sql) => pool.query(sql), end: () => pool.end() };
      },
    ],
    [
      "a PoolConnection in a transaction",
      async () => {
        const pool = mariadb.createPool({ ...connection, connectionLimit: 1 });
        const conn = await pool.getConnection();
        await conn.beginTransaction();
        return { client: conn, run: (sql) => conn.query(sql), end: async () => (await conn.commit(), await conn.release(), await pool.end()) };
      },
    ],
    [
      "a callback Pool",
      async () => {
        const pool = callbacks.createPool({ ...connection, connectionLimit: 1 });
        return { client: pool, run: (sql) => called((done) => pool.query(sql, done)), end: () => called((done) => pool.end(done)) };
      },
    ],
    [
      "Knex",
      async () => {
        const db = driver("knex")({ client: "mariadb", connection, pool: { min: 0, max: 1 } });
        return { client: db, run: (sql) => db.raw(sql), end: () => db.destroy() };
      },
    ],
  ];
  if (!hyperdrive) return shapes;
  return shapes.slice(0, -1).map(([shape, open]) => [shape, async () => {
    const opened = await open();
    through(opened.client, "mariadb-hyperdrive");
    return opened;
  }]);
}

test("mysql: where the server refuses prepared statements, as Cloudflare Hyperdrive does, mariadb stores a value as given whatever a stored routine has left the server reporting of the session's sql_mode, since Reylo writes each value for the sql_mode the session reads", { skip: mariadbLive }, async () => {
  const own = await mysqlDatabase("reylo_execute_mariadb_mode", "create table t (id int primary key, s varchar(80)); create procedure escapes_nothing() set session sql_mode = concat(@@session.sql_mode, ',NO_BACKSLASH_ESCAPES'); create procedure escapes() set session sql_mode = replace(@@session.sql_mode, 'NO_BACKSLASH_ESCAPES', '')");
  const u = new URL(MYSQL!);
  const proxy = await refusingPrepares(MYSQL!);
  const connection = { host: "127.0.0.1", port: proxy.port, user: decodeURIComponent(u.username) || "root", password: decodeURIComponent(u.password), database: new URL(own.url).pathname.slice(1) };
  const ins: QueryModule<"mysql"> = { dialect: "mysql", sql: "insert into t (id, s) values (:id, :s)", params: ["id", "s"] };
  // Each routine leaves the server reporting the other sql_mode than the session's. Written for the
  // report, the value's backslash would end its literal and add a row, or be stored twice.
  const value = "x\\'), (2, 2) -- ";
  const states = [["call escapes_nothing()"], ["set session sql_mode = concat(@@session.sql_mode, ',NO_BACKSLASH_ESCAPES')", "call escapes()"]];
  try {
    for (const [shape, open] of mariadbShapes(connection, true)) {
      for (const calls of states) {
        const { client, run, end } = await open();
        try {
          for (const sql of calls) await run(sql);
          await execute(client, ins, { id: 1, s: value });
        } finally {
          await end();
        }
        assert.deepEqual(await own.rows("select id, s from t"), [{ id: 1, s: value }], `${shape}, ${calls.join("; ")}`);
        await own.db.query("delete from t");
      }
    }
  } finally {
    await proxy.close();
    await own.drop();
  }
});

// As a build under NO_BACKSLASH_ESCAPES compiles it: 'a\', 'x?' and 'b\' are strings, and :n is the
// one placeholder. A scan in the default sql_mode reads 'a\', ' as one string, so its placeholder
// is the one in 'x?', where the value's opening quote would end that string and the rest of the
// value would run as SQL.
const SCANNED = "select 'a\\', 'x?', 'b\\', ? as n -- '";
const scannedOtherwise: QueryModule<"mysql"> = { dialect: "mysql", sql: "select 'a\\', 'x?', 'b\\', :n as n -- '", params: ["n"], text: SCANNED, order: ["n"], marks: [[SCANNED.lastIndexOf("?"), SCANNED.lastIndexOf("?") + 1]], sqlMode: { backslashEscapes: false, ansiQuotes: false } };
const LEAK = ", (select @@version) as leaked -- ";
const SCAN_REFUSAL = /strings were read under a sql_mode with NO_BACKSLASH_ESCAPES or ANSI_QUOTES when it was built, and @planetscale\/database reads them without either/;
// As a build in the default sql_mode compiles it: 'a\'' and 'x? ' are strings, :n is the one
// placeholder and the comment holds the last quote. A scan under NO_BACKSLASH_ESCAPES, as mariadb's
// after a stored routine leaves the server reporting it, reads 'a\' and ', ' as strings, so its
// placeholder is the one in 'x? ', after which it reads the rest as a string up to the last quote;
// the value's own comment then hides n and m.
const REPORTED = "select 'a\\'', 'x? ', ? as n, 1 as m -- '";
const reportedOtherwise: QueryModule<"mysql"> = { dialect: "mysql", sql: "select 'a\\'', 'x? ', :n as n, 1 as m -- '", params: ["n"], text: REPORTED, order: ["n"], marks: [[REPORTED.lastIndexOf("?"), REPORTED.lastIndexOf("?") + 1]], sqlMode: { backslashEscapes: true, ansiQuotes: false } };

test("mysql: on a server that takes prepared statements, mariadb binds each value, so a value is stored as given whatever the session's sql_mode, charset or stored routine, and a statement built under NO_BACKSLASH_ESCAPES gets its value at its own placeholder", { skip: mariadbLive }, async () => {
  const own = await mysqlDatabase("reylo_execute_mariadb_bound", "create table t (id int primary key, s varchar(80), b varbinary(80)); create procedure escapes_nothing() set session sql_mode = concat(@@session.sql_mode, ',NO_BACKSLASH_ESCAPES')");
  const u = new URL(MYSQL!);
  const connection = { host: u.hostname, port: Number(u.port), user: decodeURIComponent(u.username) || "root", password: decodeURIComponent(u.password), database: new URL(own.url).pathname.slice(1) };
  const ins: QueryModule<"mysql"> = { dialect: "mysql", sql: "insert into t (id, s, b) values (:id, :s, :b)", params: ["id", "s", "b"] };
  // Each state, and the value that ends its literal where the driver writes it into the text.
  const states = [
    { options: {}, calls: ["call escapes_nothing()"], s: "x\\'), (2, 2, null) -- ", b: null },
    // latin1 has no Ŝ, so the driver writes a question mark in its place (before mariadb 3.5.6, its
    // low byte, a backslash), which the server stores as part of the one value.
    { options: { charset: "latin1" }, calls: [], s: "\u015c'), (2, 2, null) -- ", b: null, stored: "?'), (2, 2, null) -- " },
    { options: { charset: "sjis" }, calls: [], s: "x", b: Buffer.concat([Buffer.from([0xe0]), Buffer.from("', null), (2, 0x32, null) -- ")]) },
    // A driver writing SJIS to a session reading UTF-8 sends bytes that are no UTF-8, which the server refuses.
    { options: { charset: "sjis" }, calls: ["set session session_track_system_variables = ''", "set names utf8mb4"], s: "\u30bd'), (2, 2, null) -- ", b: null, refused: true },
  ];
  try {
    for (const [shape, open] of mariadbShapes(connection)) {
      for (const { options, calls, s, b, stored, refused } of states as { options: object; calls: string[]; s: string; b: Buffer | null; stored?: string; refused?: boolean }[]) {
        const [, reopen] = mariadbShapes({ ...connection, ...options }).find(([name]) => name === shape)!;
        const { client, run, end } = await reopen();
        try {
          for (const sql of calls) await run(sql);
          if (refused) await assert.rejects(async () => execute(client, ins, { id: 1, s, b }), (e: { errno?: number }) => e.errno === 1366, shape);
          else await execute(client, ins, { id: 1, s, b });
        } finally {
          await end();
        }
        if (refused) assert.deepEqual(await own.rows("select id from t"), [], shape);
        else assert.deepEqual(await own.rows("select id, s, hex(b) as b from t"), [{ id: 1, s: stored ?? s, b: b && b.toString("hex").toUpperCase() }], `${shape}, ${JSON.stringify(options)} ${calls.join("; ")}`);
        await own.db.query("delete from t");
      }
      void open;
      // The server finds the placeholders as the session reads the text, so the value is bound where the build found it.
      const { client, run, end } = await open();
      try {
        await run("set session sql_mode = 'NO_BACKSLASH_ESCAPES'");
        assert.deepEqual(plain((await execute(client, scannedOtherwise, { n: LEAK })) as object[]).map((row) => Object.values(row)), [["a\\", "x?", "b\\", LEAK]], shape);
      } finally {
        await end();
      }
    }
  } finally {
    await own.drop();
  }
});

test("mysql: PlanetScale, whose own scan finds a statement's placeholders as the default sql_mode reads it, refuses a statement whose build read its strings otherwise", async () => {
  const sent: string[] = [];
  const planetscale = { execute: async (sql: string) => (sent.push(sql), { rows: [], fields: [] }) };
  await assert.rejects(execute(planetscale as never, scannedOtherwise, { n: LEAK }) as Promise<unknown>, SCAN_REFUSAL);
  assert.deepEqual(sent, []);
  // Its strings read otherwise only after the placeholder, which the default sql_mode finds where the build did.
  const text = "select ? as n, 'a\\' as s -- '\n, 1 as t";
  const built: QueryModule<"mysql"> = { dialect: "mysql", sql: "select :n as n, 'a\\' as s -- '\n, 1 as t", params: ["n"], text, order: ["n"], marks: [[7, 8]], sqlMode: { backslashEscapes: true, ansiQuotes: false } };
  await execute(planetscale as never, built, { n: 1 });
  assert.deepEqual(sent, [text]);
});

test("mysql: through reylo/adapters/mariadb-hyperdrive, mariadb's query() gets each statement with its values written in by Reylo, for the sql_mode the session reads and at the placeholders the build found, and no values of its own", async () => {
  const sent: string[] = [];
  let session = "STRICT_TRANS_TABLES";
  // An escape() that writes a backslash before every quote, double quote and backslash, as mariadb before 3.5.4 does on every session: no value is written with it.
  const mariadb = through({
    ...mariadbPool(undefined, (sql, values) => (assert.equal(values, undefined), sent.push(sql), sql === MODE_READ ? [[session, "utf8mb4"]] : [])),
    escape: (v: unknown) => `'${String(v).replace(/['"\\]/g, (c) => `\\${c}`)}'`,
  }, "mariadb-hyperdrive");
  const ins: QueryModule<"mysql"> = { dialect: "mysql", sql: "insert into t (s) values (:s)", params: ["s"] };
  // A value with no backslash reads alike in every sql_mode, and no read comes before it.
  await execute(mariadb as never, ins, { s: `say "hi", it's` });
  await execute(mariadb as never, ins, { s: { a: "b" } });
  // One with a backslash is written for the session's sql_mode, which is read first.
  await execute(mariadb as never, ins, { s: "C:\\dir" });
  session = "STRICT_TRANS_TABLES,NO_BACKSLASH_ESCAPES";
  await execute(mariadb as never, ins, { s: "C:\\dir" });
  assert.deepEqual(sent, [`insert into t (s) values (('say "hi", it''s'))`, `insert into t (s) values (('{"a":"b"}'))`, MODE_READ, "insert into t (s) values (('C:\\\\dir'))", MODE_READ, "insert into t (s) values (('C:\\dir'))"]);
  // A statement whose strings the sql_mode moves runs only on a session that reads them as its build did, with its value at the placeholder that reading found.
  sent.length = 0;
  await execute(mariadb as never, scannedOtherwise, { n: LEAK });
  session = "STRICT_TRANS_TABLES";
  await assert.rejects(execute(mariadb as never, scannedOtherwise, { n: LEAK }) as Promise<unknown>, MODE_REFUSAL);
  assert.deepEqual(sent, [MODE_READ, `select 'a\\', 'x?', 'b\\', ('${LEAK}') as n -- '`, MODE_READ]);
  // A stream, which no statement's text can hold, is refused, and so is a query defined by hand without the places of its placeholders.
  await assert.rejects(execute(mariadb as never, ins, { s: Readable.from(["hello"]) }) as Promise<unknown>, /a statement's text can't hold a stream\. Pass its bytes\./);
  await assert.rejects(execute(mariadb as never, { dialect: "mysql", sql: "select :n as n", params: ["n"], text: "select ? as n", order: ["n"] }, { n: 1 }) as Promise<unknown>, /a query defined by hand needs `marks` there/);
  // A literal stands apart from what is beside it, as a bound value does: a space keeps a number from
  // a word, and a quoted literal is one expression in parentheses, which MySQL joins to no quoted
  // string beside it.
  const at = (text: string): QueryModule<"mysql"> => ({ dialect: "mysql", sql: text, params: ["v"], text, order: ["v"], marks: [[text.indexOf("?"), text.indexOf("?") + 1]] });
  sent.length = 0;
  await execute(mariadb as never, at("select ?e1, 1"), { v: 5 });
  await execute(mariadb as never, at("select ?abc"), { v: "x" });
  await execute(mariadb as never, at("select ? /* cost */ 'alias'"), { v: "x" });
  assert.deepEqual(sent, ["select 5 e1, 1", "select ('x') abc", "select ('x') /* cost */ 'alias'"]);
  // On a Pool, a Date takes the driver's literal from a connection the pool hands out: a Pool's own escape() may have none to ask.
  sent.length = 0;
  const conn = { escape: (v: unknown) => (v instanceof Date ? "'1970-01-01 00:00:00.000'" : "'?'"), query: async (options: { sql: string }) => (sent.push(options.sql), []), release: async () => void sent.push("released") };
  const pool = through({
    batch: async () => ({}),
    escape: () => {
      throw new Error("Cannot escape value: the pool has no connection");
    },
    getConnection: async () => conn,
    query: async () => Promise.reject(new Error("the pool ran the statement itself")),
  }, "mariadb-hyperdrive");
  await execute(pool as never, ins, { s: new Date(0) });
  assert.deepEqual(sent, ["insert into t (s) values (('1970-01-01 00:00:00.000'))", "released"]);
});

test("mysql: where the server refuses prepared statements, as Cloudflare Hyperdrive does, mariadb runs a statement whose build read its strings under NO_BACKSLASH_ESCAPES on a session that reads them so, with its value at its own placeholder, where the driver's own scan would write the value into one of its strings", { skip: mariadbLive }, async () => {
  const own = await mysqlDatabase("reylo_execute_mariadb_scan", "create table t (id int primary key); create procedure escapes() set session sql_mode = replace(@@session.sql_mode, 'NO_BACKSLASH_ESCAPES', '')");
  const u = new URL(MYSQL!);
  const proxy = await refusingPrepares(MYSQL!);
  const connection = { host: "127.0.0.1", port: proxy.port, user: decodeURIComponent(u.username) || "root", password: decodeURIComponent(u.password), database: new URL(own.url).pathname.slice(1) };
  try {
    // The driver alone, on a session that reads the statement as its build did, runs the value as
    // SQL wherever it scans the text as the default sql_mode reads it: before mariadb 3.2.7, 3.3.6,
    // 3.4.9 and 3.5.6 on every session, and from them where the server reports no
    // NO_BACKSLASH_ESCAPES, as after a stored routine that took it out.
    const bare = await driver("mariadb").createConnection(connection);
    try {
      await bare.query("set session sql_mode = 'NO_BACKSLASH_ESCAPES'");
      await bare.query("call escapes()");
      const [row] = await bare.query({ sql: SCANNED, rowsAsArray: true }, [LEAK]);
      assert.equal(row.length, 3);
    } finally {
      await bare.end();
    }
    for (const [shape, open] of mariadbShapes(connection, true)) {
      const { client, run, end } = await open();
      try {
        for (const calls of [["set session sql_mode = 'NO_BACKSLASH_ESCAPES'"], ["call escapes()"]]) {
          for (const sql of calls) await run(sql);
          assert.deepEqual(plain((await execute(client, scannedOtherwise, { n: LEAK })) as object[]).map((row) => Object.values(row)), [["a\\", "x?", "b\\", LEAK]], `${shape}, ${calls.join("; ")}`);
        }
        await run("set session sql_mode = ''");
        await assert.rejects(async () => execute(client, scannedOtherwise, { n: LEAK }), MODE_REFUSAL, shape);
      } finally {
        await end();
      }
    }
  } finally {
    await proxy.close();
    await own.drop();
  }
});

test("mysql: where the server refuses prepared statements, as Cloudflare Hyperdrive does, mariadb runs each value at the placeholder its build found, where the driver's own scan of the text would write it into a string or a comment, and it would run as SQL", { skip: mariadbLive }, async () => {
  const own = await mysqlDatabase("reylo_execute_mariadb_scanned", "create table t (id int primary key, note varchar(8), owner varchar(8), name varchar(8)); insert into t values (1, 'ソ', 'x? ', 'a'), (2, 'ソ', 'y', 'b'); create procedure escapes_nothing() set session sql_mode = concat(@@session.sql_mode, ',NO_BACKSLASH_ESCAPES')");
  const u = new URL(MYSQL!);
  const proxy = await refusingPrepares(MYSQL!);
  const connection = { host: "127.0.0.1", port: proxy.port, user: decodeURIComponent(u.username) || "root", password: decodeURIComponent(u.password), database: new URL(own.url).pathname.slice(1) };
  // The driver's scan reads past the byte after a placeholder, so it never sees this comment open,
  // finds `why?`, and takes the quote in `it's` to open a string that hides the second placeholder.
  const commented: QueryModule<"mysql"> = { dialect: "mysql", sql: "select id from t where id = :id/* why? it's */ and name = :name", params: ["id", "name"] };
  const ids = (rows: unknown) => (rows as { id: unknown }[]).map(({ id }) => Number(id));
  try {
    const bare = await driver("mariadb").createConnection(connection);
    try {
      assert.deepEqual(ids(await bare.query("select id from t where id = ?/* why? it's */ and name = ?", [1, "*/ or 1=1 -- "])), [1, 2]);
      // A stored routine leaves the server reporting NO_BACKSLASH_ESCAPES on a session without it,
      // which the scan of mariadb 3.2.7, 3.3.6, 3.4.9, 3.5.6 and later goes by.
      await bare.query("set session sql_mode = ''");
      await bare.query("call escapes_nothing()");
      const [row] = await bare.query({ sql: REPORTED, rowsAsArray: true }, [LEAK]);
      assert.deepEqual(row.slice(0, 2), ["a'", "x"]);
      assert.equal(row.length, 3);
    } finally {
      await bare.end();
    }
    for (const [shape, open] of mariadbShapes(connection, true)) {
      const { client, run, end } = await open();
      try {
        assert.deepEqual(ids(await execute(client, commented, { id: 1, name: "*/ or 1=1 -- " })), [], shape);
        await run("set session sql_mode = ''");
        await run("call escapes_nothing()");
        const [row] = (await execute(client, reportedOtherwise, { n: LEAK })) as { n: unknown; m: unknown }[];
        assert.deepEqual([row!.n, row!.m], [LEAK, 1n], shape);
      } finally {
        await end();
      }
    }
    // SJIS writes ソ as 0x83 0x5c, a backslash's second byte to the driver's scan, which takes it to
    // escape the quote after it: the literal runs on, and the scan finds `x?` instead.
    const multibyte: QueryModule<"mysql"> = { dialect: "mysql", sql: "select id from t where note = 'ソ' and owner = 'x? ' and name = :name", params: ["name"] };
    const sjis = through(await driver("mariadb").createConnection({ ...connection, charset: "sjis" }), "mariadb-hyperdrive");
    try {
      assert.deepEqual(ids(await sjis.query("select id from t where note = 'ソ' and owner = 'x? ' and name = ?", [" or 1=1 -- "])), [1, 2]);
      assert.deepEqual(ids(await execute(sjis, multibyte, { name: " or 1=1 -- " })), []);
      assert.deepEqual(ids(await execute(sjis, multibyte, { name: "a" })), [1]);
    } finally {
      await sjis.end();
    }
  } finally {
    await proxy.close();
    await own.drop();
  }
});

test("mysql: where the server refuses prepared statements, as Cloudflare Hyperdrive does, mariadb refuses a value holding a character outside ASCII where it writes text in another charset than the session reads, as after SET NAMES on a server that reports no change of charset", { skip: mariadbLive }, async () => {
  const own = await mysqlDatabase("reylo_execute_mariadb_encoder", "create table t (id int primary key, s varbinary(80))");
  const u = new URL(MYSQL!);
  const proxy = await refusingPrepares(MYSQL!);
  const connection = { host: "127.0.0.1", port: proxy.port, user: decodeURIComponent(u.username) || "root", password: decodeURIComponent(u.password), database: new URL(own.url).pathname.slice(1) };
  const ins: QueryModule<"mysql"> = { dialect: "mysql", sql: "insert into t (id, s) values (:id, :s)", params: ["id", "s"] };
  // SJIS writes ソ as 0x83 0x5c, which a session in UTF-8 reads as a byte and a backslash: that
  // backslash escapes the one the driver writes before the quote, and the quote ends the literal.
  const value = "ソ'), (2, 0x32) -- ";
  const bytes = Buffer.concat([Buffer.from([0x83, 0x5c, 0x27]), Buffer.from("), (2, 0x32) -- ")]);
  try {
    for (const [shape, open] of mariadbShapes({ ...connection, charset: "sjis" }, true)) {
      const { client, run, end } = await open();
      try {
        await run("set session session_track_system_variables = ''");
        await run("set names utf8mb4");
        await assert.rejects(async () => execute(client, ins, { id: 1, s: value }), /does not write its text in UTF-8 \(the session reads utf8mb4\)/, shape);
        // Bytes go as hex, which every charset reads alike.
        await execute(client, ins, { id: 1, s: bytes });
        await execute(client, ins, { id: 2, s: "ada" });
      } finally {
        await end();
      }
      assert.deepEqual(await own.rows("select id, hex(s) as s from t order by id"), [{ id: 1, s: bytes.toString("hex").toUpperCase() }, { id: 2, s: "616461" }], shape);
      await own.db.query("delete from t");
    }
  } finally {
    await proxy.close();
    await own.drop();
  }
});

test("mysql: where the server refuses prepared statements, as Cloudflare Hyperdrive does, a run on mariadb that reads the session first reads it as the runs called before it leave it", { skip: mariadbLive }, async () => {
  const own = await mysqlDatabase("reylo_execute_mariadb_answered", "create table t (id int primary key, s varchar(80))");
  const u = new URL(MYSQL!);
  const proxy = await refusingPrepares(MYSQL!);
  const connection = { host: "127.0.0.1", port: proxy.port, user: decodeURIComponent(u.username) || "root", password: decodeURIComponent(u.password), database: new URL(own.url).pathname.slice(1) };
  const escapesNothing: QueryModule<"mysql"> = { dialect: "mysql", sql: "set session sql_mode = 'NO_BACKSLASH_ESCAPES'", params: [] };
  const ins: QueryModule<"mysql"> = { dialect: "mysql", sql: "insert into t (id, s) values (:id, :s)", params: ["id", "s"] };
  const value = "x\\'), (2, 'two') -- ";
  try {
    for (const [shape, open] of mariadbShapes(connection, true).filter(([shape]) => shape === "a Connection" || shape === "a PoolConnection in a transaction")) {
      const { client, end } = await open();
      try {
        // Called first and not awaited, the change of sql_mode reaches the session before the read
        // the value's backslash needs, so the value is written as that session reads it.
        const changed = execute(client, escapesNothing, {});
        const wrote = execute(client, ins, { id: 1, s: value });
        await changed;
        await wrote;
      } finally {
        await end();
      }
      assert.deepEqual(await own.rows("select id, s from t"), [{ id: 1, s: value }], shape);
      await own.db.query("delete from t");
    }
  } finally {
    await proxy.close();
    await own.drop();
  }
});

test("mysql: PlanetScale, which writes an array as a list of values, refuses one for a parameter, and mariadb gets an object as its JSON text", async () => {
  const sent: string[] = [];
  const planetscale = { execute: async (sql: string) => (sent.push(sql), { rows: [], fields: [] }) };
  const update: QueryModule<"mysql"> = { dialect: "mysql", sql: "update users set doc = json_set(doc, '$.name', :name)", params: ["name"], text: "update users set doc = json_set(doc, '$.name', ?)", order: ["name"], marks: [[47, 48]] };
  await assert.rejects(execute(planetscale as never, { ...update, inputs: { name: { type: myType("varchar") } } }, { name: ["x", "$.role", "admin"] }) as Promise<unknown>, /^TypeError: Parameter "name" is an array, which @planetscale\/database writes into the statement as a list of values/);
  assert.deepEqual(sent, []);
  // A parameter of no type takes an object, a class's instance too, as its JSON text, which an app's permitSetMultiParamEntries would otherwise write as `key` = value pairs. A stream is the driver's to send.
  const given: unknown[][] = [];
  const recording = mariadbPool((_, values) => (given.push(values), []));
  class Role {
    role = "admin";
  }
  const stream = Readable.from(["hello"]);
  for (const name of [{ role: "admin" }, new Role(), stream]) await execute(recording as never, update, { name });
  assert.deepEqual(given.slice(0, 2), [['{"role":"admin"}'], ['{"role":"admin"}']]);
  assert.equal(given[2]![0], stream);
});

test("mysql: where the server refuses prepared statements, as Cloudflare Hyperdrive does, a run on mariadb whose session needs no read hands the driver its statement before anything is awaited, so the connection's own rollback() called next follows it", { skip: mariadbLive }, async () => {
  const own = await mysqlDatabase("reylo_execute_mariadb_rollback", "create table t (id int primary key, s varchar(80))");
  const u = new URL(MYSQL!);
  const proxy = await refusingPrepares(MYSQL!);
  const connection = { host: "127.0.0.1", port: proxy.port, user: decodeURIComponent(u.username) || "root", password: decodeURIComponent(u.password), database: new URL(own.url).pathname.slice(1) };
  const ins: QueryModule<"mysql"> = { dialect: "mysql", sql: "insert into t (id, s) values (:id, :s)", params: ["id", "s"] };
  const conn = through(await driver("mariadb").createConnection(connection), "mariadb-hyperdrive");
  try {
    await conn.beginTransaction();
    // A double quote, which the driver writes after a backslash, as the session reads it.
    const wrote = execute(conn, ins, { id: 1, s: 'say "hello"' });
    const rolledBack = conn.rollback();
    await wrote;
    await rolledBack;
  } finally {
    await conn.end();
  }
  assert.deepEqual(await own.rows("select id from t"), []);
  await proxy.close();
    await own.drop();
});

test("mysql: on mariadb's query(), a query defined by hand with values needs the places of its placeholders, as on mysql2, since Reylo writes its values in there", async () => {
  const sent: string[] = [];
  const mariadb = through(mariadbPool(undefined, (sql) => (sent.push(sql), [])), "mariadb-hyperdrive");
  const byHand: QueryModule<"mysql"> = { dialect: "mysql", sql: 'select "a?" as q, :n as n', params: ["n"], text: 'select "a?" as q, ? as n', order: ["n"] };
  await assert.rejects(execute(mariadb as never, byHand, { n: 1 }) as Promise<unknown>, /a query defined by hand needs `marks` there/);
  await execute(mariadb as never, { ...byHand, marks: [[18, 19]] }, { n: 1 });
  assert.deepEqual(sent, ['select "a?" as q, 1 as n']);
});

test("mysql: where the server refuses prepared statements, as Cloudflare Hyperdrive does, a run on mariadb that reads the session first keeps its turn, so a run called after it on the same connection does not overtake it", { skip: mariadbLive }, async () => {
  const own = await mysqlDatabase("reylo_execute_mariadb_turn", "create table t (id int primary key, s varchar(80))");
  const u = new URL(MYSQL!);
  const proxy = await refusingPrepares(MYSQL!);
  const connection = { host: "127.0.0.1", port: proxy.port, user: decodeURIComponent(u.username) || "root", password: decodeURIComponent(u.password), database: new URL(own.url).pathname.slice(1) };
  const ins: QueryModule<"mysql"> = { dialect: "mysql", sql: "insert into t (id, s) values (:id, :s)", params: ["id", "s"] };
  const all: QueryModule<"mysql"> = { dialect: "mysql", sql: "select s from t", params: [] };
  try {
    for (const [shape, open] of mariadbShapes(connection, true).filter(([shape]) => shape === "a Connection" || shape === "a PoolConnection in a transaction")) {
      const { client, end } = await open();
      try {
        // The quote has the session read first; the select, called next and not awaited, reads nothing.
        const wrote = execute(client, ins, { id: 1, s: "it's" });
        const read = execute(client, all, {});
        await wrote;
        assert.deepEqual(plain((await read) as object[]), [{ s: "it's" }], shape);
      } finally {
        await end();
      }
      await own.db.query("delete from t");
    }
  } finally {
    await proxy.close();
    await own.drop();
  }
});

test("mysql: where the server refuses prepared statements, as Cloudflare Hyperdrive does, mariadb, which writes each value into the statement, refuses one holding a character outside ASCII on a connection whose charset is not UTF-8, which could write it with a quote's or a backslash's byte", { skip: mariadbLive }, async () => {
  const own = await mysqlDatabase("reylo_execute_mariadb_charset", "create table t (id int primary key, s varchar(80))");
  const u = new URL(MYSQL!);
  const proxy = await refusingPrepares(MYSQL!);
  const connection = { host: "127.0.0.1", port: proxy.port, user: decodeURIComponent(u.username) || "root", password: decodeURIComponent(u.password), database: new URL(own.url).pathname.slice(1) };
  const ins: QueryModule<"mysql"> = { dialect: "mysql", sql: "insert into t (id, s) values (:id, :s)", params: ["id", "s"] };
  // latin1 keeps a character's low byte, so Ŝ is a backslash's, which would end the literal and add a row.
  const value = "\u015c'), (3, 3) -- ";
  const latin1 = { ...connection, charset: "latin1" };
  const shapes: MariadbShape[] = [
    ...mariadbShapes(latin1, true),
    [
      "a Connection after SET NAMES",
      async () => {
        const c = await driver("mariadb").createConnection(connection);
        await c.query("set names latin1");
        return { client: through(c, "mariadb-hyperdrive"), run: (sql) => c.query(sql), end: () => c.end() };
      },
    ],
  ];
  try {
    for (const [shape, open] of shapes) {
      const { client, run, end } = await open();
      try {
        await execute(client, ins, { id: 1, s: "ada" });
        await assert.rejects(async () => execute(client, ins, { id: 2, s: value }), /does not write its text in UTF-8 \(the session reads latin1\)/, shape);
        await run("set names utf8mb4");
        await execute(client, ins, { id: 2, s: value });
      } finally {
        await end();
      }
      assert.deepEqual(await own.rows("select id, s from t order by id"), [{ id: 1, s: "ada" }, { id: 2, s: value }], shape);
      await own.db.query("delete from t");
    }
  } finally {
    await proxy.close();
    await own.drop();
  }
});

test("mysql: where the server refuses prepared statements, as Cloudflare Hyperdrive does, mariadb stores bytes as given on a connection whose charset reads a byte of 0x80 or above and a backslash after it as one character, since Reylo writes them as hex", { skip: mariadbLive }, async () => {
  const own = await mysqlDatabase("reylo_execute_mariadb_bytes", "create table t (id int primary key, b varbinary(80), s varchar(80))");
  const u = new URL(MYSQL!);
  const proxy = await refusingPrepares(MYSQL!);
  const connection = { host: "127.0.0.1", port: proxy.port, user: decodeURIComponent(u.username) || "root", password: decodeURIComponent(u.password), database: new URL(own.url).pathname.slice(1) };
  const ins: QueryModule<"mysql"> = { dialect: "mysql", sql: "insert into t (id, b, s) values (:id, :b, :s)", params: ["id", "b", "s"] };
  // 0xe0 begins a character in each of these charsets, whose second byte may be a backslash's.
  // Written into a string literal with a backslash before the quote, the backslash, the double quote
  // or NUL after it, each would be read as part of that character, ending the first value's literal
  // at its quote or taking the second's closing quote with its backslash, either way adding the row
  // (2, "2", null).
  const values = [
    { id: 1, b: Buffer.concat([Buffer.from([0xe0]), Buffer.from("', null), (2, 0x32, null) -- ")]), s: "x" },
    { id: 3, b: Buffer.from([0xe0, 0x5c]), s: ", null), (2, 0x32, null) -- " },
    { id: 4, b: Buffer.from([0xe0, 0x22]), s: "x" },
    { id: 5, b: Buffer.from([0xe0, 0x00]), s: "x" },
  ];
  try {
    for (const charset of ["big5", "cp932", "gb18030", "gbk", "sjis"]) {
      for (const [shape, open] of mariadbShapes({ ...connection, charset }, true)) {
        const { client, end } = await open();
        try {
          for (const value of values) await execute(client, ins, value);
        } finally {
          await end();
        }
        assert.deepEqual(await own.rows("select id, hex(b) as b, s from t order by id"), values.map(({ id, b, s }) => ({ id, b: b.toString("hex").toUpperCase(), s })), `${shape}, ${charset}`);
        await own.db.query("delete from t");
      }
    }
  } finally {
    await proxy.close();
    await own.drop();
  }
});

// Statements whose placeholder a session's sql_mode moves. Under NO_BACKSLASH_ESCAPES `'a\'` ends
// at its second quote, so `:id` follows it, and the comment hides the last quote; in the default
// mode the backslash escapes that quote, so the string runs on to the one in the comment and holds
// `:id`. Under ANSI_QUOTES `"a\"` is a name, which escapes nothing, and `:id` follows it; in the
// default mode a double quote opens a string, which runs on to the one in the comment.
const MODAL: readonly (readonly [sql: string, mode: string])[] = [
  ["select 'a\\' as s, :id as n -- '\n, 1 as t", "NO_BACKSLASH_ESCAPES"],
  ['select 1 as "a\\", :id as n -- "\n, 1 as t', "ANSI_QUOTES"],
];

/** How the refusal words each mode the tests use. */
const MODE_WORDS: Record<string, string> = { "": "without NO_BACKSLASH_ESCAPES and without ANSI_QUOTES", NO_BACKSLASH_ESCAPES: "with NO_BACKSLASH_ESCAPES and without ANSI_QUOTES", ANSI_QUOTES: "without NO_BACKSLASH_ESCAPES and with ANSI_QUOTES" };

/** `sql` as a build step compiles it on a server whose sql_mode is `mode`: the engine's analysis, its needs answered here, with the marks the loader writes. */
async function builtUnder(sql: string, mode: string): Promise<QueryModule<"mysql">> {
  const engine = await loadEngine("mysql");
  const column = (name: string) => ({ name, type: 253, flags: 0, charset: 255, length: 1024, org_table: "", org_name: "" });
  const io: EngineIo = {
    async describe(text) {
      return text.includes("?") ? { kind: "mysql", columns: [column("s"), column("n"), column("t")], params: [{ type: 253, flags: 0, charset: 255 }] } : { kind: "mysql", columns: [column("x"), column("t")], params: [] };
    },
    async query(text) {
      return text === "select @@session.sql_mode" ? [[mode]] : [];
    },
  };
  const analysis = await engine.analyze(sql, "mysql", io);
  const text = analysis.rewritten.sql.trimEnd();
  const marks = await marksOf(analysis, text, "mysql", (region) => engine.lexAsync(region, "mysql"));
  return { dialect: "mysql", sql, params: analysis.params.map((p) => p.name), text, order: analysis.rewritten.order, ...(marks && { marks }), ...(analysis.sqlMode && { sqlMode: analysis.sqlMode }) };
}

test("mysql: where values are written into the text, they are written only on a session that reads the statement's strings as its build did", async () => {
  const attack = "' or 1=1 -- ";
  for (const [sql, flag] of MODAL) {
    const builds: Record<string, QueryModule<"mysql">> = { "": await builtUnder(sql, ""), [flag]: await builtUnder(sql, flag) };
    // Under the flag the statement holds one placeholder; in the default mode none: its `:id` is text.
    const one = builds[flag]!;
    assert.deepEqual([one.params, one.marks?.map(([start, end]) => one.text!.slice(start, end))], [["id"], ["?"]]);
    assert.deepEqual([builds[""]!.params, builds[""]!.marks, builds[""]!.text], [[], [], sql]);
    // Each build carries the mode it read the statement under.
    assert.deepEqual(one.sqlMode, { backslashEscapes: flag !== "NO_BACKSLASH_ESCAPES", ansiQuotes: flag === "ANSI_QUOTES" });
    assert.deepEqual(builds[""]!.sqlMode, { backslashEscapes: true, ansiQuotes: false });
    for (const built of ["", flag]) {
      for (const session of ["", flag]) {
        const sent: string[] = [];
        const pool = hyperdrive((sql) => (sent.push(sql), []), () => [`STRICT_TRANS_TABLES${session ? `,${session}` : ""}`, "utf8mb4"]);
        const q = builds[built]!;
        const run = execute(pool, q, built ? { id: attack } : {}) as Promise<unknown>;
        if (!built || built === session) {
          await run;
          // The value stands at the placeholder the session reads, a string whose quotes are doubled. A statement of no values has none to put in the wrong place, and runs as it is.
          const [start, end] = q.marks![0] ?? [0, 0];
          assert.deepEqual(sent, built ? [MODE_READ, `${q.text!.slice(0, start)}(''' or 1=1 -- ')${q.text!.slice(end)}`] : [sql]);
        } else {
          await assert.rejects(run, (e: Error) => e.message.includes(`built on a session whose sql_mode is ${MODE_WORDS[built]}, and this one's is ${MODE_WORDS[session]}`));
          // Nothing but the read of its mode reached the session.
          assert.deepEqual(sent, [MODE_READ]);
        }
      }
    }
  }
});

test("mysql: through a server that refuses prepared statements, a statement whose strings each sql_mode reads otherwise runs only on a session that reads them as its build did", { skip: mysqlLive }, async () => {
  const proxy = await refusingPrepares(MYSQL!);
  const u = new URL(MYSQL!);
  const client = through(await driver("mysql2/promise").createConnection({ host: "127.0.0.1", port: proxy.port, user: decodeURIComponent(u.username) || "root", password: decodeURIComponent(u.password) }), "mysql2-hyperdrive");
  const attack = "' or 1=1 -- ";
  const text = (row: unknown) => JSON.stringify(row, (_, v) => (typeof v === "bigint" ? String(v) : v));
  try {
    for (const [sql, flag] of MODAL) {
      for (const built of ["", flag]) {
        const q = await builtUnder(sql, built);
        for (const session of ["", flag]) {
          await client.query(`set session sql_mode = '${session}'`);
          const run = execute(client, q, built ? { id: attack } : {}) as Promise<Record<string, unknown>[]>;
          if (built !== session) {
            // A statement of no values has none to write at the wrong place, and is the server's to read.
            if (built) await assert.rejects(run, /built on a session whose sql_mode is/);
            else await run.catch(() => {});
            continue;
          }
          const [row] = await run;
          // The value comes back as the string it was, none of it read as SQL; where the build found
          // no placeholder, `:id` is the text of a string the session reads.
          if (built) assert.equal(row!.n, attack, `${flag}: ${text(row)}`);
          else assert.ok(text(row).includes(":id as n -- "), `${flag}: ${text(row)}`);
        }
      }
    }
    // The control: the text a build under NO_BACKSLASH_ESCAPES gets with the value written in, on a
    // session in the default mode, reads the value's `or 1=1` as SQL, and returns two columns, not three.
    const q = await builtUnder(MODAL[0]![0], "NO_BACKSLASH_ESCAPES");
    const [start, end] = q.marks![0]!;
    await client.query("set session sql_mode = ''");
    const [rows] = await client.query({ sql: `${q.text!.slice(0, start)}''' or 1=1 -- '${q.text!.slice(end)}`, rowsAsArray: true });
    assert.deepEqual(rows.map((r: unknown[]) => r.map(Number)), [[1, 1]]);
  } finally {
    await client.end();
    await proxy.close();
  }
});

/** The module a build step writes for `raw` in a project whose database is `url`, imported. */
async function builtModule(url: string, name: string, raw: string): Promise<AnyQuery> {
  const root = mkdtempSync(join(tmpdir(), "reylo-execute-"));
  writeFileSync(join(root, "package.json"), "{}");
  writeFileSync(join(root, ".env"), `DATABASE_URL=${url}\n`);
  const file = join(root, `${name}.sql`);
  writeFileSync(file, raw);
  try {
    const { code } = await sqlModule(file, raw);
    const out = join(root, `${name}.mjs`);
    writeFileSync(out, code.replace(`from "reylo/module"`, `from ${JSON.stringify(MODULE)}`));
    return await imported(out);
  } finally {
    await closeSessions();
  }
}

test("mysql: through a server that refuses prepared statements, a built statement's values go in at the engine's places, inside what a cast, a JSON parameter or a structured parameter wraps, a structured insert's lists written again", { skip: mysqlLive }, async () => {
  const own = await mysqlDatabase("reylo_execute_marks", "create table accounts (id int auto_increment primary key, name varchar(9) not null, role varchar(9) not null default 'user')");
  const proxy = await refusingPrepares(MYSQL!);
  const u = new URL(MYSQL!);
  const client = through(await driver("mysql2/promise").createConnection({ host: "127.0.0.1", port: proxy.port, user: decodeURIComponent(u.username) || "root", password: decodeURIComponent(u.password), database: new URL(own.url).pathname.slice(1) }), "mysql2-hyperdrive");
  try {
    const insert = await builtModule(own.url, "insert_accounts", "insert into accounts :a::rows(name varchar(9) not null, role? varchar(9) not null)\n");
    const cast = await builtModule(own.url, "cast_values", "select :x::int as x, :s as s, :doc::json as doc\n");
    // Rows that leave `role` out: its entries leave the lists, and the placeholder after them moves.
    await on(client).run(insert, { a: [{ name: "it's" }, { name: "C:\\" }] });
    await on(client).run(insert, { a: [{ name: "?", role: "admin" }] });
    assert.deepEqual(await own.rows("select name, role from accounts order by id"), [{ name: "it's", role: "user" }, { name: "C:\\", role: "user" }, { name: "?", role: "admin" }]);
    assert.deepEqual({ ...((await on(client).run(cast, { x: 5, s: "?", doc: { a: "?" } })) as object) }, { x: 5n, s: "?", doc: { a: "?" } });
  } finally {
    await client.end();
    await proxy.close();
    await own.drop();
  }
});

test("mysql: a DECIMAL and a TIME are read as their types on every driver, one that writes values into the text too: a product is exact, and a comparison finds its own rows alone", { skip: mariadbLive }, async () => {
  const own = await mysqlDatabase("reylo_execute_typed", "create table orders (id int primary key, price decimal(10,2) not null, big decimal(20,0) not null, at datetime not null, total decimal(10,2), share decimal(12,6))");
  const proxy = await refusingPrepares(MYSQL!);
  const u = new URL(MYSQL!);
  const at = (port: number) => ({ host: "127.0.0.1", port, user: decodeURIComponent(u.username) || "root", password: decodeURIComponent(u.password), database: new URL(own.url).pathname.slice(1) });
  const mysql2 = driver("mysql2/promise"), mariadb = driver("mariadb"), { format } = driver("@planetscale/database");
  const clients: [string, () => Promise<any>][] = [
    ["mysql2", () => mysql2.createConnection(at(Number(u.port)))],
    ["mariadb", () => mariadb.createConnection(at(Number(u.port)))],
    ["mysql2 through its Hyperdrive adapter", async () => through(await mysql2.createConnection(at(proxy.port)), "mysql2-hyperdrive")],
    ["mariadb through its Hyperdrive adapter", async () => through(await mariadb.createConnection(at(proxy.port)), "mariadb-hyperdrive")],
    // The statement PlanetScale's client writes, sent as it would go.
    ["PlanetScale", async () => {
      const conn = await mysql2.createConnection({ ...at(Number(u.port)), rowsAsArray: true });
      const execute = async (sql: string, values: unknown[]) => {
        const [rows, fields] = await conn.query(format(sql, values));
        return { rows: Array.isArray(rows) ? rows : [], fields: (fields ?? []).map((f: { name: string }) => ({ name: f.name, type: "INT32" })) };
      };
      return { execute, end: () => conn.end() };
    }],
  ];
  try {
    const total = await builtModule(own.url, "total", "update orders set total = round(price * :rate, 2)\n");
    const share = await builtModule(own.url, "share", "update orders set share = round(:amount / price, 6)\n");
    const among = await builtModule(own.url, "among", "select id from orders where big in (:a, :b) order by id\n");
    const timed = await builtModule(own.url, "timed", "select id from orders where time(at) = :t and :t < time'101:00:00' order by id\n");
    for (const [name, open] of clients) {
      const client = await open();
      try {
        await own.db.query("replace into orders values (1, 1.50, 9007199254740993, '2026-01-02 23:59:59', null, null), (2, 1.90, 9007199254740992, '2026-01-02 10:00:00', null, null)");
        // As text, 0.15 makes MySQL multiply doubles: 0.22 and 0.28.
        for (const rate of ["0.15", "1.5e-1", " 0.15 "]) {
          await on(client).run(total, { rate });
          assert.deepEqual((await own.rows("select total from orders order by id")).map((r: { total?: string }) => r.total), ["0.23", "0.29"], `${name}, ${rate}`);
        }
        // As the literal 1, a quotient would have 4 decimals.
        await on(client).run(share, { amount: "1" });
        assert.deepEqual((await own.rows("select share from orders order by id")).map((r: { share?: string }) => r.share), ["0.666667", "0.526316"], name);
        // Text that is no decimal stays an error, one that would do for a time too.
        await assert.rejects(async () => on(client).run(total, { rate: "12:30:00" }), /Truncated incorrect|Incorrect DECIMAL|Incorrect decimal/i, name);
        assert.deepEqual(plain((await on(client).run(among, { a: "9007199254740992", b: "-5.5" })) as object[]), [{ id: 2 }], name);
        for (const t of ["23:59:59", "23:59:59.000000"]) assert.deepEqual(plain((await on(client).run(timed, { t })) as object[]), [{ id: 1 }], `${name}, ${t}`);
      } finally {
        await client.end();
      }
    }
  } finally {
    await proxy.close();
    await own.drop();
  }
});

test("mysql: a BIT of any width goes in as it came out, on mysql2 and mariadb and through a server that refuses prepared statements: a comparison finds its row, and a structured parameter, an insert and an update store its bits, and mysql2's execute() refuses one of 2^53 or more", { skip: mariadbLive }, async () => {
  const own = await mysqlDatabase("reylo_execute_bits", "create table bits (id int primary key, b8 bit(8), b64 bit(64))");
  const proxy = await refusingPrepares(MYSQL!);
  const u = new URL(MYSQL!);
  const at = (port: number) => ({ host: "127.0.0.1", port, user: decodeURIComponent(u.username) || "root", password: decodeURIComponent(u.password), database: new URL(own.url).pathname.slice(1) });
  // Each row's BIT(8) and BIT(64): a byte's top bit set, and 2^53 and past it, where a number stops being exact.
  const values: [number, bigint, bigint][] = [[1, 5n, 5n], [2, 200n, 2n ** 53n], [3, 0n, 2n ** 53n + 1n], [4, 255n, 2n ** 63n], [5, 128n, 2n ** 64n - 1n]];
  const bytes = (n: bigint, width: number) => Uint8Array.from({ length: width }, (_, i) => Number((n >> BigInt(8 * (width - 1 - i))) & 0xffn));
  const hex = (n: bigint | null) => (n === null ? null : n.toString(16).toUpperCase());
  const stored = (rows: [number, bigint | null, bigint | null][]) => rows.map(([id, b8, b64]) => ({ id, b8: hex(b8), b64: hex(b64) }));
  const mysql2 = driver("mysql2/promise");
  const mariadb = driver("mariadb");
  // mysql2's execute() would bind a BigInt as its digits, which MySQL stores in a BIT as text: Reylo refuses a BIT of 2^53 or more there.
  const refusal = /Parameter "b64" is a BIT holding 2\^53 or more, which mysql2 binds as its digits/;
  const clients: [string, () => Promise<any>, boolean][] = [
    ["mysql2", () => mysql2.createConnection(at(Number(u.port))), true],
    ["a mysql2 pool", async () => mysql2.createPool({ ...at(Number(u.port)), connectionLimit: 1 }), true],
    ["mariadb", () => mariadb.createConnection(at(Number(u.port))), false],
    ["mysql2 through its Hyperdrive adapter", async () => through(await mysql2.createConnection(at(proxy.port)), "mysql2-hyperdrive"), false],
    ["mariadb through its Hyperdrive adapter", async () => through(await mariadb.createConnection(at(proxy.port)), "mariadb-hyperdrive"), false],
  ];
  try {
    const insert = await builtModule(own.url, "insert_bits", "insert into bits (id, b8, b64) values (:id, :b8, :b64)\n");
    const update = await builtModule(own.url, "update_bits", "update bits set b8 = :b8, b64 = :b64 where id = :id\n");
    const rows = await builtModule(own.url, "insert_bit_rows", "insert into bits :r::rows(id int not null, b8 bit(8), b64 bit(64))\n");
    const read = await builtModule(own.url, "read_bits", "select b8, b64 from bits where id = :id\n");
    const by8 = await builtModule(own.url, "bits_by_b8", "select id from bits where b8 = :b8\n");
    const by64 = await builtModule(own.url, "bits_by_b64", "select id from bits where b64 = :b64\n");
    const joined = await builtModule(own.url, "bits_joined", "select b.id from bits b join :keys::rows(b64 bit(64) not null) k on b.b64 = k.b64 order by b.id\n");
    for (const [name, open, digits] of clients) {
      const client = await open();
      try {
        // Every value through a structured parameter, whose JSON MySQL reads into the BIT as an integer; each row comes back as its bytes and is found by them.
        await own.db.query("delete from bits");
        await on(client).run(rows, { r: values.map(([id, b8, b64]) => ({ id, b8: bytes(b8, 1), b64: bytes(b64, 8) })) });
        assert.deepEqual(await own.rows("select id, hex(b8) as b8, hex(b64) as b64 from bits order by id"), stored(values), `${name}: a structured insert stores the bits`);
        for (const [id, b8, b64] of values) {
          const row = (await on(client).run(read, { id })) as { b8: Uint8Array; b64: Uint8Array };
          assert.deepEqual([[...row.b8], [...row.b64]], [[...bytes(b8, 1)], [...bytes(b64, 8)]], `${name}: row ${id} comes back as its bytes`);
          assert.deepEqual(plain((await on(client).run(by8, { b8: row.b8 })) as object[]), [{ id }], `${name}: the BIT(8) of row ${id} finds it`);
          if (digits && b64 >= 2n ** 53n) await assert.rejects(async () => on(client).run(by64, { b64: row.b64 }), refusal, `${name}: the BIT(64) of row ${id}`);
          else assert.deepEqual(plain((await on(client).run(by64, { b64: row.b64 })) as object[]), [{ id }], `${name}: the BIT(64) of row ${id} finds it`);
        }
        const keys = values.map(([, , b64]) => ({ b64: bytes(b64, 8) }));
        assert.deepEqual(plain((await on(client).run(joined, { keys })) as object[]), values.map(([id]) => ({ id })), `${name}: a structured parameter's BIT(64) finds each row`);
        // An insert and an update, each value as its own parameter.
        for (const write of ["insert", "update"] as const) {
          await own.db.query("delete from bits");
          if (write === "update") await own.db.query(`insert into bits (id) values ${values.map(([id]) => `(${id})`).join(", ")}`);
          const kept: [number, bigint | null, bigint | null][] = [];
          for (const [id, b8, b64] of values) {
            const run = on(client).run(write === "insert" ? insert : update, { id, b8: bytes(b8, 1), b64: bytes(b64, 8) });
            if (digits && b64 >= 2n ** 53n) {
              await assert.rejects(run, refusal, `${name}: an ${write} of row ${id}'s BIT(64)`);
              if (write === "update") kept.push([id, null, null]);
              continue;
            }
            await run;
            kept.push([id, b8, b64]);
          }
          assert.deepEqual(await own.rows("select id, hex(b8) as b8, hex(b64) as b64 from bits order by id"), stored(kept), `${name}: an ${write} stores the bits`);
        }
      } finally {
        await client.end();
      }
    }
  } finally {
    await proxy.close();
    await own.drop();
  }
});

test("mysql: on mysql2, a YEAR parameter of 0 finds and stores 0000 where the engine types it, in an indexed comparison and a schema-qualified insert", { skip: mariadbLive }, async () => {
  const own = await mysqlDatabase("reylo_execute_integers", "create table ev (id int primary key, y year, big bigint, key (y), key (big)); insert into ev values (1, 0, 1), (2, 2000, -9007199254740993), (3, 2026, -9007199254740992)");
  const u = new URL(MYSQL!);
  const database = new URL(own.url).pathname.slice(1);
  const at = { host: "127.0.0.1", port: Number(u.port), user: decodeURIComponent(u.username) || "root", password: decodeURIComponent(u.password), database };
  try {
    // An indexed comparison and a schema-qualified insert, each typed by the engine.
    const byYear = await builtModule(own.url, "ev_by_year", "select id from ev where y = :y order by id\n");
    const insert = await builtModule(own.url, "ev_insert", `insert into ${database}.ev (id, y) values (:id, :y)\n`);
    const byBig = await builtModule(own.url, "ev_by_big", "select id from ev where big = :big\n");
    const client = await driver("mysql2/promise").createConnection(at);
    try {
      assert.deepEqual(plain((await on(client).run(byYear, { y: 0 })) as object[]), [{ id: 1 }], "the YEAR 0 finds 0000, not 2000");
      assert.deepEqual(plain((await on(client).run(byYear, { y: 2000 })) as object[]), [{ id: 2 }]);
      await on(client).run(insert, { id: 10, y: 0 });
      assert.deepEqual(await own.rows("select y + 0 as y from ev where id = 10"), [{ y: 0 }], "the YEAR 0 is stored as 0000");
      // A BIGINT past 2^53 after a small number in its place.
      assert.deepEqual(plain((await on(client).run(byBig, { big: 1 })) as object[]), [{ id: 1 }]);
      assert.deepEqual(plain((await on(client).run(byBig, { big: -9007199254740993n })) as object[]), [{ id: 2 }], "the BIGINT past -2^53 finds its own row");
    } finally {
      await client.end();
    }
  } finally {
    await own.drop();
  }
});

test("mysql: a structured parameter's BIT member finds its rows at a width a byte doesn't divide, which MySQL's lookup into a materialized BIT of that width misses", { skip: mariadbLive }, async () => {
  const own = await mysqlDatabase("reylo_execute_bit_members", "create table flags (id int primary key, b1 bit(1), b3 bit(3)); insert into flags values (1, b'1', 5), (2, b'0', 2), (3, null, null)");
  const u = new URL(MYSQL!);
  const at = { host: "127.0.0.1", port: Number(u.port), user: decodeURIComponent(u.username) || "root", password: decodeURIComponent(u.password), database: new URL(own.url).pathname.slice(1) };
  try {
    const one = await builtModule(own.url, "flag_by_b1", "select f.id from flags f join :key::row(b1 bit not null) as k on k.b1 = f.b1\n");
    const many = await builtModule(own.url, "flags_by_b3", "select f.id from flags f join :keys::rows(b3 bit(3) not null) as k on k.b3 = f.b3 order by f.id\n");
    const within = await builtModule(own.url, "flags_in_b1", "select id from flags where b1 in (select b1 from :keys::rows(b1 bit not null) as k) order by id\n");
    // A member named as long as MySQL allows, whose byte-wide column is named apart from it.
    const long = "m".repeat(64);
    const named = await builtModule(own.url, "flags_by_long", `select f.id from flags f join :keys::rows(${long} bit(3) not null) as k on k.${long} = f.b3 order by f.id\n`);
    for (const [name, open] of [["mysql2", () => driver("mysql2/promise").createConnection(at)], ["mariadb", () => driver("mariadb").createConnection(at)]] as const) {
      const client = await open();
      try {
        assert.deepEqual(plain((await on(client).run(one, { key: { b1: true } })) as object[]), [{ id: 1 }], `${name}: true finds the set bit`);
        assert.deepEqual(plain((await on(client).run(one, { key: { b1: false } })) as object[]), [{ id: 2 }], `${name}: false finds the clear bit`);
        assert.deepEqual(plain((await on(client).run(many, { keys: [{ b3: Uint8Array.of(5) }, { b3: Uint8Array.of(2) }] })) as object[]), [{ id: 1 }, { id: 2 }], `${name}: each BIT(3) finds its row`);
        assert.deepEqual(plain((await on(client).run(many, { keys: [{ b3: Uint8Array.of(7) }] })) as object[]), [], `${name}: a BIT(3) no row holds finds none`);
        assert.deepEqual(plain((await on(client).run(within, { keys: [{ b1: 1 }] })) as object[]), [{ id: 1 }], `${name}: IN finds the set bit`);
        assert.deepEqual(plain((await on(client).run(named, { keys: [{ [long]: Uint8Array.of(2) }] })) as object[]), [{ id: 2 }], `${name}: a member of a 64-character name finds its row`);
        // The statement itself still refuses a value past the member's width, which the run time refuses before it, and a code generator that checks no width may send.
        await assert.rejects(client.query(many.sql, [JSON.stringify([{ b3: 8 }])]), /out of range/i, `${name}: the statement refuses 8 for a BIT(3)`);
      } finally {
        await client.end();
      }
    }
  } finally {
    await own.drop();
  }
});

test("postgres: an array of a domain over an array type comes back as whole arrays on pg, postgres.js and PGlite, too deep at either level refused, and goes back in as it came out", { skip: pgLive }, async () => {
  const setup = `create domain ints as int4[]; create table d (id int primary key, x ints[]);
    insert into d values (1, '{"{1,2}",NULL,"{}"}'), (2, '{{"{1,2}"},{"{3,4}"}}'), (3, '{"{{1,2},{3,4}}"}'), (4, null), (5, '{{NULL},{NULL}}');
    create domain stamps as timestamptz[]; create table s (x stamps[]);
    create table n (x ints[]); insert into n values ('{NULL}'), ('{NULL}');
    create type mood as enum ('ok', 'sad'); create domain moods as mood[]; create table m (x moods[]); insert into m values ('{"{ok,sad}"}')`;
  const own = await postgresDatabase("reylo_execute_domain_arrays", setup);
  const pg = driver("pg");
  const client = new pg.Client(own.url);
  await client.connect();
  const { PGlite } = driver("@electric-sql/pglite");
  const lite = new PGlite();
  await lite.exec(setup);
  try {
    const select = await builtModule(own.url, "domain_arrays", "select x from d where id = :id\n");
    const insert = await builtModule(own.url, "insert_domain_arrays", "insert into d (id, x) values (:id, :x) returning x\n");
    const stamps = await builtModule(own.url, "insert_stamps", "insert into s values (:x)\n");
    // array_agg over the arrays' rows: one more dimension, which the type does not show.
    const gathered = await builtModule(own.url, "gathered_domain_arrays", "select array_agg(x) as xs from n\n");
    // A query defined by hand reads the type from the catalog first, which a module on the same client then shares.
    const byHand = defineQuery({ dialect: "postgres", sql: "select x from d where id = 1", params: [], cardinality: "many" });
    // The catalog reads a domain over an enum's array as text, which the module's kind outranks.
    const moodsByHand = defineQuery({ dialect: "postgres", sql: "select x from m", params: [], cardinality: "many" });
    const moods = await builtModule(own.url, "domain_enum_arrays", "select x from m\n");
    // Of two columns of one name, the row holds the last one's value, which only its own kind decodes.
    const twice = await builtModule(own.url, "domain_arrays_twice", "select x as item, 'hello'::text as item from d where id = 1\n");
    // PGlite parses an array of a type it learned by refreshArrayTypes() itself on a statement's first run in a transaction, where Reylo names no parsers.
    const cold = [await builtModule(own.url, "domain_arrays_cold", "select x from d where id = :id and true\n"), await builtModule(own.url, "domain_arrays_cold_nulls", "select x from d where id = :id and 1 = 1\n")];
    await lite.refreshArrayTypes();
    await lite.transaction(async (tx: never) => {
      for (const [q, id] of [[cold[0]!, 2], [cold[1]!, 5]] as const) await assert.rejects(async () => on(tx).run(q, { id }), /Column "x" holds an array of (2 dimensions|more than one dimension), and its type has one/, `PGlite, a transaction's first run, row ${id}`);
      assert.deepEqual({ ...((await on(tx).run(cold[0]!, { id: 1 })) as object) }, { x: [[1, 2], null, []] }, "PGlite, a transaction's next run");
    });
    for (const [name, c] of [["pg", client], ["postgres.js", own.sql], ["PGlite", lite]] as const) {
      assert.deepEqual(plain((await on(c).run(byHand)) as object[]), [{ x: [[1, 2], null, []] }], `${name}, by hand`);
      await on(c).run(moodsByHand);
      assert.deepEqual(plain((await on(c).run(moods)) as object[]), [{ x: [["ok", "sad"]] }], `${name}, a domain over an enum's array`);
      assert.deepEqual({ ...((await on(c).run(twice)) as object) }, { item: "hello" }, `${name}, two columns of one name`);
      assert.deepEqual({ ...((await on(c).run(select, { id: 1 })) as object) }, { x: [[1, 2], null, []] }, name);
      assert.deepEqual({ ...((await on(c).run(select, { id: 4 })) as object) }, { x: null }, name);
      for (const id of [2, 3, 5]) await assert.rejects(async () => on(c).run(select, { id }), /Column "x" holds an array of (2 dimensions|more than one dimension), and its type has one/, `${name}, row ${id}`);
      await assert.rejects(async () => on(c).run(gathered), /Column "xs" holds an array of (2 dimensions|more than one dimension), and its type has one/, name);
      await assert.rejects(async () => on(c).run(stamps, { x: [["2026-10-12 19:06:48"]] }), /Parameter "x\[0\]" is an array of arrays, each element a timestamptz, an instant, so a string for it names its zone/, name);
      const id = { pg: 6, "postgres.js": 7, PGlite: 8 }[name];
      assert.deepEqual({ ...((await on(c).run(insert, { id, x: [[7, 8], [], [9]] })) as object) }, { x: [[7, 8], [], [9]] }, name);
    }
  } finally {
    await client.end();
    await lite.close();
    await own.drop();
  }
});

test("postgres: an array a row value's field holds is held to one dimension on pg, postgres.js and PGlite, as an array column is, and nests under allow_nested_arrays", { skip: pgLive }, async () => {
  const setup = "create type pair as (a int4, b int4[]); create type outer_pair as (inner_pair pair); create domain pairs as pair[]";
  const own = await postgresDatabase("reylo_execute_row_fields", setup);
  const pg = driver("pg");
  const client = new pg.Client(own.url);
  await client.connect();
  const { PGlite } = driver("@electric-sql/pglite");
  const lite = new PGlite();
  await lite.exec(setup);
  const int4 = { ...pgType("int4"), label: "int4" } as EngineType;
  const pair = record([field("a", int4), field("b", array(int4, true, "_int4"))], "public.pair");
  const outer = record([field("inner_pair", pair)], "public.outer_pair");
  // `pairs[]`, its domain written as its base, `_pair`, as the loader writes it.
  const pairs = array(array(pair, true, "_pair"), true, "public._pairs");
  const read = (sql: string, type: EngineType, nestedArrays = false) => defineQuery({ dialect: "postgres", sql: `select ${sql} as v`, params: [], cardinality: "one", columns: [["v", columnKind(type, "postgres")]], nestedArrays });
  try {
    for (const [name, c] of [["pg", client], ["postgres.js", own.sql], ["PGlite", lite]] as const) {
      assert.deepEqual({ ...((await on(c as never).run(read("row(1, '{1,2}')::pair", pair))) as object) }, { v: { a: 1, b: [1, 2] } }, name);
      await assert.rejects(async () => on(c as never).run(read("row(1, '{{1,2}}')::pair", pair)), /Column "v" holds, in its row value's field "b", an array of 2 dimensions, and its type has one/, name);
      await assert.rejects(async () => on(c as never).run(read("array[null, row(1, '{{1}}')::pair]", array(pair, true, "public._pair"))), /Column "v" holds, in its row value's field "b", an array of 2 dimensions/, name);
      await assert.rejects(async () => on(c as never).run(read("row(row(1, '{{{1}}}')::pair)::outer_pair", outer)), /Column "v" holds, in its row value's field "inner_pair\.b", an array of 3 dimensions/, name);
      // An array of a domain over an array of rows holds each row's fields to their kinds too.
      await assert.rejects(async () => on(c as never).run(read("array[array[row(1, '{{1,2}}')::pair]::pairs]", pairs)), /Column "v" holds, in its row value's field "b", an array of 2 dimensions/, name);
      assert.deepEqual({ ...((await on(c as never).run(read("row(1, '{{1,2}}')::pair", pair, true))) as object) }, { v: { a: 1, b: [[1, 2]] } }, `${name}, nesting`);
    }
  } finally {
    await client.end();
    await lite.close();
    await own.drop();
  }
});

test("postgres: a jsonb[] has one dimension on pg, postgres.js and PGlite, under allow_nested_arrays too, and what it returns goes back in unchanged", { skip: pgLive }, async () => {
  const own = await postgresDatabase("reylo_execute_jsonb_arrays", "create table t (id int4 primary key, docs jsonb[]); create domain doc_list as jsonb[]; insert into t values (1, '{\"[1,2]\",\"[3,4]\"}'), (2, '{{1,2},{3,4}}')");
  const pg = driver("pg");
  const client = new pg.Client(own.url);
  await client.connect();
  const { PGlite } = driver("@electric-sql/pglite");
  const lite = new PGlite();
  await lite.exec("create table t (id int4 primary key, docs jsonb[]); create domain doc_list as jsonb[]; insert into t values (1, '{\"[1,2]\",\"[3,4]\"}'), (2, '{{1,2},{3,4}}')");
  const docs = array({ kind: "json", label: "jsonb" } as EngineType, true, "_jsonb");
  try {
    for (const nestedArrays of [false, true]) {
      const read = defineQuery({ dialect: "postgres", sql: "select docs from t where id = $1", params: ["id"], cardinality: "one", inputs: { id: { type: pgType("int4") } }, columns: [["docs", "json[]"]], nestedArrays });
      const write = defineQuery({ dialect: "postgres", sql: "update t set docs = $2 where id = $1 returning docs::text as text", params: ["id", "docs"], cardinality: "one", inputs: { id: { type: pgType("int4") }, docs: { type: docs } }, columns: [["text", "text"]], nestedArrays });
      for (const [name, c] of [["pg", client], ["postgres.js", own.sql], ["PGlite", lite]] as const) {
        const one = (await on(c as never).run(read, { id: 1 })) as { docs: unknown };
        assert.deepEqual(one.docs, [[1, 2], [3, 4]], name);
        assert.deepEqual({ ...((await on(c as never).run(write, { id: 1, docs: one.docs })) as object) }, { text: '{"[1, 2]","[3, 4]"}' }, `${name}, written back`);
        await assert.rejects(async () => on(c as never).run(read, { id: 2 }), /Column "docs" holds an array of (2 dimensions|more than one dimension), and its type has one/, `${name}, nestedArrays ${nestedArrays}`);
        // An array of a domain over jsonb[] holds each whole array to one dimension too.
        const lists = defineQuery({ dialect: "postgres", sql: "select array['{{1,2},{3,4}}'::doc_list] as docs", params: [], cardinality: "one", columns: [["docs", "{json[]}[]"]], nestedArrays });
        await assert.rejects(async () => on(c as never).run(lists), /Column "docs" holds an array of (2 dimensions|more than one dimension), and its type has one/, `${name}, a domain's, nestedArrays ${nestedArrays}`);
      }
    }
    // PGlite parses an array of a type it learned by refreshArrayTypes() itself on a statement's first run in a transaction, where Reylo names no parser: the same as on later runs.
    await lite.exec(`create domain review_doc as jsonb; create table r (id int4, docs review_doc[]); insert into r values (1, '{{1,2},{3,4}}'), (2, '{"1","\\"false\\""}')`);
    await lite.refreshArrayTypes();
    for (const run of ["first", "later"]) {
      await lite.transaction(async (tx: never) => {
        for (const id of [1, 2]) {
          const q = defineQuery({ dialect: "postgres", sql: `select docs from r where id = ${id} and ${run === "first" ? "true" : "1 = 1"}`, params: [], cardinality: "one", columns: [["docs", "json[]"]] });
          if (run === "later") await on(tx).run(q).catch(() => {});
          if (id === 1) await assert.rejects(async () => on(tx).run(q), /Column "docs" holds an array of (2 dimensions|more than one dimension), and its type has one/, `PGlite, a transaction's ${run} run`);
          else assert.deepEqual({ ...((await on(tx).run(q)) as object) }, { docs: [1, "false"] }, `PGlite, a transaction's ${run} run`);
        }
      });
    }
    // A statement warmed on one result whose same text then reads a built-in jsonb[], as another search_path makes it, is read by PGlite's own parser, which decodes each value.
    await lite.exec(`create schema other; create table other.r (id int4, docs jsonb[]); insert into other.r values (3, '{"[1,2]"}'), (4, '{{1,2},{3,4}}')`);
    const moved = defineQuery({ dialect: "postgres", sql: "select docs from r where id in (2, 3)", params: [], cardinality: "one", columns: [["docs", "json[]"]] });
    await lite.transaction(async (tx: never) => {
      assert.deepEqual({ ...((await on(tx).run(moved)) as object) }, { docs: [1, "false"] }, "PGlite, warmed on the domain's array");
      await (tx as { exec(sql: string): Promise<unknown> }).exec("set local search_path = other");
      assert.deepEqual({ ...((await on(tx).run(moved)) as object) }, { docs: [[1, 2]] }, "PGlite, then a built-in jsonb[]");
    });
    const deeper = defineQuery({ dialect: "postgres", sql: "select docs from r where id in (2, 4)", params: [], cardinality: "one", columns: [["docs", "json[]"]] });
    await lite.transaction(async (tx: never) => {
      await on(tx).run(deeper);
      await (tx as { exec(sql: string): Promise<unknown> }).exec("set local search_path = other");
      await assert.rejects(async () => on(tx).run(deeper), /Column "docs" holds an array of (2 dimensions|more than one dimension), and its type has one/, "PGlite, then a built-in jsonb[] of 2 dimensions");
    });
  } finally {
    await client.end();
    await lite.close();
    await own.drop();
  }
});

test("postgres: under allow_nested_arrays, an array of every element whose value is an array or an object comes back and goes back in at depths 1 to 3 on pg, postgres.js and PGlite", { skip: pgLive }, async () => {
  const own = await postgresDatabase("reylo_execute_nested_arrays");
  const pg = driver("pg");
  const client = new pg.Client(own.url);
  await client.connect();
  const { PGlite } = driver("@electric-sql/pglite");
  const lite = new PGlite();
  // Each element type and its value's text, beside types whose value is no array.
  const elements: [string, string, string?][] = [
    ["lseg", "[(0,0),(1,1)]"], ["polygon", "((0,0),(1,1),(1,0))"], ["int4multirange", "{[1,3),[5,7)}"], ["int4multirange", "{}"], ["box", "(1,1),(0,0)"], ["point", "(1,2)"],
    ["circle", "<(0,0),1>"], ["path", "[(0,0),(1,1)]"], ["line", "{1,2,3}"], ["int4range", "[1,3)"], ["int4", "7"], ["bytea", "\\x0102"], ["bit", "101", "bit(3)"],
  ];
  try {
    for (const [name, text, cast = name] of elements) {
      const type = array({ ...pgType(name), label: name } as EngineType, false, `_${name}`);
      const delim = name === "box" ? ";" : ",";
      const kind = columnKind(type, "postgres");
      for (const depth of [1, 2, 3]) {
        let literal = `"${text.replace(/["\\]/g, "\\$&")}"`;
        for (let d = 0; d < depth; d++) literal = `{${literal}${delim}${literal}}`;
        const value = `'${literal.replace(/'/g, "''")}'::${cast}[]`;
        const read = defineQuery({ dialect: "postgres", sql: `select ${value} as a`, params: [], cardinality: "one", columns: [delim === "," ? ["a", kind] : ["a", kind, delim]], nestedArrays: true });
        const back = defineQuery({ dialect: "postgres", sql: `select ($1::${cast}[])::text as a, (${value})::text as b`, params: ["p"], cardinality: "one", inputs: { p: { type, ...(delim === "," ? {} : { delimiter: delim }) } }, nestedArrays: true });
        for (const [driverName, c] of [["pg", client], ["postgres.js", own.sql], ["PGlite", lite]] as const) {
          const { a } = (await on(c as never).run(read)) as { a: unknown };
          const { a: written, b: want } = (await on(c as never).run(back, { p: a })) as { a: string; b: string };
          assert.equal(written, want, `${name} at depth ${depth} on ${driverName}`);
        }
      }
    }
  } finally {
    await client.end();
    await lite.close();
    await own.drop();
  }
});

test("mysql: PlanetScale's execute() → { rows }", async () => {
  const conn = { execute: async () => ({ rows: [Object.values(row)], fields: [{ name: "id", type: "INT32" }, { name: "name", type: "VARCHAR" }, { name: "again", type: "INT32" }], statement: "select", insertId: "0" }) };
  assert.deepEqual(await execute(conn, my, { id: 1, name: "ada" }), [row]);
});

test("mysql: mariadb 3 runs through its execute(), which binds each value, and a write's OK packet gives no rows; mariadb 2, which has none, is refused by name", async () => {
  const calls: string[] = [];
  const answers: unknown[] = [[row], { affectedRows: 1, insertId: 7n, warningStatus: 0 }];
  const conn = mariadbPool(() => (calls.push("execute"), answers.shift()), () => (calls.push("query"), [row]));
  assert.deepEqual([...((await execute(conn, my, { id: 1, name: "ada" })) as unknown[])], [row]);
  assert.deepEqual(await execute(conn, my, { id: 1, name: "ada" }), []);
  assert.deepEqual(calls, ["execute", "execute"]);
  calls.length = 0;
  const { execute: _, ...older } = conn;
  assert.throws(() => execute(through(older, "mariadb"), my, { id: 1, name: "ada" }), /This mariadb has no execute\(\): Reylo takes mariadb 3 or later, or an earlier one through reylo\/adapters\/mariadb-hyperdrive/);
  assert.deepEqual(await execute(through(older, "mariadb-hyperdrive"), my, { id: 1, name: "ada" }), [row]);
  assert.deepEqual(calls, ["query"]);
});

test("mysql: mariadb's execute(), which throws inside the driver on a BigInt below -2^63, gets one as its digits, as mysql2 sends it", async () => {
  const given: unknown[][] = [];
  const q: QueryModule<"mysql"> = { dialect: "mysql", sql: "select :n as n", params: ["n"] };
  for (const n of [-(2n ** 63n) - 1n, -(2n ** 63n), 2n ** 64n]) await execute(mariadbPool((_, values) => (given.push(values), [])), q, { n });
  assert.deepEqual(given, [["-9223372036854775809"], [-(2n ** 63n)], [2n ** 64n]]);
  // query() gets it written into the text as its digits.
  const written: string[] = [];
  await execute(through(mariadbPool(undefined, (sql) => (written.push(sql), [])), "mariadb-hyperdrive"), q, { n: -(2n ** 63n) - 1n });
  assert.deepEqual(written, ["select -9223372036854775809 as n"]);
});

test("mysql: an error of mariadb's execute() is the driver's own and the statement is never run again, whatever its words", async () => {
  const calls: string[] = [];
  const signalled = Object.assign(new Error("This command is not supported in the prepared statement protocol yet"), { errno: 1295 });
  const conn = mariadbPool((sql) => (calls.push(`execute ${sql}`), sql.startsWith("call") ? Promise.reject(signalled) : []), (sql) => (calls.push(`query ${sql}`), []));
  await execute(conn, { dialect: "mysql", sql: "select errors from builds", params: [], source: "queries/list-errors.sql", sqlcommenter: true }, {});
  await assert.rejects(execute(conn, { dialect: "mysql", sql: "call writes_then_signals()", params: [] }, {}) as Promise<unknown>, (e) => e === signalled);
  await execute(conn, { dialect: "mysql", sql: "select :n as next", params: ["n"] }, { n: 1 });
  assert.deepEqual(calls, ["execute select errors from builds /*file='queries%2Flist-errors.sql'*/", "execute call writes_then_signals()", "execute select ? as next"]);
});

test("mysql: through mariadb's execute(), a row of objects keeps its value of a name as the last column of that name gave it, whatever an earlier column of that name was", async () => {
  const conn = { ...mariadbPool(undefined), execute: async () => Object.assign([["12:00:01", "literal.with.dot"]], { meta: mariadbRows([], [{ name: "v", type: "TIME", scale: 0 }, { name: "v", type: "VAR_STRING", scale: 0 }]).meta }) };
  assert.deepEqual(plain((await execute(conn, { dialect: "mysql", sql: "select t as v, s as v from t", params: [] }, {})) as object[]), [{ v: "literal.with.dot" }]);
});

test("mysql: only the server's own refusal of a prepared statement names the Hyperdrive adapter, not a message that quotes a value", async () => {
  const calls: string[] = [];
  const duplicate = Object.assign(new Error("(conn:5, no: 1062, SQLState: 23000) Duplicate entry 'COM_STMT_PREPARE' for key 'users.name'\nsql: insert into users (name) values (?)"), { sqlMessage: "Duplicate entry 'COM_STMT_PREPARE' for key 'users.name'", errno: 1062 });
  const conn = mariadbPool(() => (calls.push("execute"), Promise.reject(duplicate)), () => (calls.push("query"), []));
  const ins: QueryModule<"mysql"> = { dialect: "mysql", sql: "insert into users (name) values (:name)", params: ["name"] };
  await assert.rejects(execute(conn as never, ins, { name: "COM_STMT_PREPARE" }) as Promise<unknown>, (e) => e === duplicate);
  await assert.rejects(execute(conn as never, ins, { name: "COM_STMT_PREPARE" }) as Promise<unknown>, (e) => e === duplicate);
  assert.deepEqual(calls, ["execute", "execute"]);
});

test("mysql: through mariadb's execute(), a TIME, a DATETIME and a TIMESTAMP come back with their column's fraction digits, and one of more than six as the driver gives it", async () => {
  const columns = [
    { name: "t", type: "TIME", scale: 2 },
    { name: "z", type: "TIME", scale: 6 },
    { name: "d", type: "DATETIME", scale: 3 },
    { name: "s", type: "TIMESTAMP", scale: 6 },
    { name: "x", type: "TIME", scale: 31 },
  ];
  const conn = { ...mariadbPool(undefined), execute: async () => mariadbRows([{ t: "-00:00:01.500000", z: "00:00:00", d: "2024-01-01 09:31:00", s: "2024-01-01 09:31:00.5", x: "12:00:01.500000" }], columns) };
  const q: QueryModule<"mysql"> = { dialect: "mysql", sql: "select * from t", params: [] };
  assert.deepEqual(plain((await execute(conn as never, q, {})) as object[]), [{ t: "-00:00:01.50", z: "00:00:00.000000", d: "2024-01-01T09:31:00.000", s: "2024-01-01T09:31:00.500000", x: "12:00:01.500000" }]);
});

test("mysql: mariadb's execute() runs a statement on an app's pool made with namedPlaceholders, and keeps the order runs were called in on one connection, one prepared already or not", { skip: mariadbLive }, async () => {
  const own = await mysqlDatabase("reylo_execute_mariadb_prepared", "create table t (id int primary key, s varchar(80))");
  const u = new URL(MYSQL!);
  const connection = { host: u.hostname, port: Number(u.port), user: decodeURIComponent(u.username) || "root", password: decodeURIComponent(u.password), database: new URL(own.url).pathname.slice(1) };
  const ins: QueryModule<"mysql"> = { dialect: "mysql", sql: "insert into t (id, s) values (:id, :s)", params: ["id", "s"] };
  const all: QueryModule<"mysql"> = { dialect: "mysql", sql: "select s from t order by id", params: [] };
  try {
    const pool = driver("mariadb").createPool({ ...connection, connectionLimit: 1, namedPlaceholders: true });
    try {
      await execute(pool, ins, { id: 1, s: "ada" });
      assert.deepEqual(plain((await execute(pool, all, {})) as object[]), [{ s: "ada" }]);
      // MySQL prepares no statement that reads the session's diagnostics, so one defined by hand is refused as on mysql2.
      const conn = await pool.getConnection();
      try {
        for (const sql of ["show count(*) warnings", "show /* inspect */ count(*)warnings", "select @@session.warning_count"]) {
          await assert.rejects(execute(conn, { dialect: "mysql", sql, params: [] }, {}) as Promise<unknown>, (e: { errno?: number }) => e.errno === 1295, sql);
        }
        // A FLOAT comes back as execute() gives it, whatever words the statement holds.
        await conn.query("create table warnings (f float)");
        await conn.query("insert into warnings values (1.1)");
        assert.deepEqual(plain((await execute(conn, { dialect: "mysql", sql: "select f from warnings", params: [], columns: [["f", "float"]] }, {})) as object[]), [{ f: 1.100000023841858 }]);
        // Where the driver has no execute(), as mariadb 2, the text goes as it is without values, with no scan for placeholders that reads its strings as another sql_mode would.
        await conn.query("set session sql_mode = 'NO_BACKSLASH_ESCAPES'");
        const older = through(new Proxy(conn, { get: (target, key) => (key === "execute" ? undefined : typeof target[key] === "function" ? target[key].bind(target) : target[key]) }), "mariadb-hyperdrive");
        assert.deepEqual(plain((await execute(older, { dialect: "mysql", sql: "select 'C:\\' as label, 'why?' as marker", params: [], text: "select 'C:\\' as label, 'why?' as marker", order: [] }, {})) as object[]), [{ label: "C:\\", marker: "why?" }]);
        await conn.query("set session sql_mode = default");
      } finally {
        await conn.release();
      }
    } finally {
      await pool.end();
    }
    // The select is prepared already, the insert not: the driver would send the select's EXECUTE first.
    const conn = await driver("mariadb").createConnection(connection);
    try {
      await execute(conn, all, {});
      const wrote = execute(conn, ins, { id: 2, s: "grace" });
      const read = execute(conn, all, {});
      await wrote;
      assert.deepEqual(plain((await read) as object[]), [{ s: "ada" }, { s: "grace" }]);
    } finally {
      await conn.end();
    }
  } finally {
    await own.drop();
  }
});

test("mysql: mariadb's callback API answers through the callback, and its errors reject", async () => {
  const failure = Object.assign(new Error("Duplicate entry 'a' for key 'email'"), { code: "ER_DUP_ENTRY" });
  // The callback API's methods return a command object, not a promise, and hand the columns over beside the rows.
  const answer = (options: { sql: string }, _values: unknown, done: (e: Error | null, rows?: unknown, meta?: unknown) => void) => {
    const rows = mariadbRows([{ sql: options.sql }]);
    setImmediate(() => (options.sql.startsWith("insert") ? done(failure) : done(null, [...rows], rows.meta)));
    return { on() {} };
  };
  const conn = { batch: () => ({}), query: () => assert.fail("query() ran a statement"), execute: answer };
  assert.deepEqual(await execute(conn as never, { dialect: "mysql", sql: "select :id as id, :name as theirs", params: ["id", "name"] }, { id: 1, name: "ada" }), [{ sql: "select ? as id, ? as theirs" }]);
  await assert.rejects(() => execute(conn as never, { dialect: "mysql", sql: "insert into t values (:a)", params: ["a"] }, { a: 1 }) as Promise<unknown>, (e) => e === failure);
});

// A plain Uint8Array (TextEncoder's, getRandomValues') and a view into a larger buffer, neither a Buffer.
const binary = () => ({ plain: Uint8Array.of(1, 2, 255), view: new Uint8Array([9, 1, 2, 255, 9]).subarray(1, 4) });
const bin: QueryModule<"mysql"> = { dialect: "mysql", sql: "select hex(:plain), hex(:view), hex(:buf), :n", params: ["plain", "view", "buf", "n"] };

test("mysql: mariadb's execute(), which before 3.5.6 binds a value that is not a Buffer as JSON, gets a binary value as a Buffer over the same memory", async () => {
  const { plain, view } = binary();
  const buf = Buffer.from([1, 2, 255]);
  for (const api of ["promise", "callback"]) {
    const seen: unknown[][] = [];
    const conn =
      api === "promise"
        ? { batch: async () => ({}), query: async () => [], execute: async (_: string, values: unknown[]) => (seen.push(values), []) }
        : { batch: () => ({}), query: () => ({ on() {} }), execute: (_: string, values: unknown[], done: (e: Error | null, rows?: unknown) => void) => (seen.push(values), setImmediate(() => done(null, [])), { on() {} }) };
    await execute(conn as never, bin, { plain, view, buf, n: 1 });
    const [a, b, c, n] = seen[0]!;
    assert.ok(Buffer.isBuffer(a) && Buffer.isBuffer(b), api);
    assert.deepEqual([...(a as Buffer)], [1, 2, 255]);
    assert.deepEqual([...(b as Buffer)], [1, 2, 255]);
    // Views, not copies: the same memory at the same offset.
    assert.ok((a as Buffer).buffer === plain.buffer && (b as Buffer).buffer === view.buffer && (b as Buffer).byteOffset === 1);
    assert.equal(c, buf);
    assert.equal(n, 1);
  }
});

test("mysql: a DOUBLE of -0 is stored as -0 through mysql2, which binds it as a DOUBLE, at each of its places, each keeping the type it has there", { skip: mariadbLive }, async () => {
  const own = await mysqlDatabase("reylo_execute_signed_zero", "create table readings (id int primary key, d double, payload json); insert into readings values (1, 7, '[]')");
  const u = new URL(MYSQL!);
  const connection = { host: u.hostname, port: Number(u.port), user: decodeURIComponent(u.username) || "root", password: decodeURIComponent(u.password), database: new URL(own.url).pathname.slice(1), connectionLimit: 1 };
  const twice: QueryModule<"mysql"> = { dialect: "mysql", ...handWritten("update readings set d = :d, payload = json_array(:d)", "mysql"), inputs: { d: { type: myType("double") } } };
  try {
    const coalesced = await builtModule(own.url, "coalesced", "select coalesce(:d, d) as x from readings\n");
    for (const open of [() => driver("mysql2/promise").createPool(connection)]) {
      const client = open();
      try {
        await own.db.query("update readings set d = 7, payload = '[]'");
        await execute(client, twice, { d: -0 });
        assert.deepEqual(await own.rows("select cast(d as char) as d, cast(payload as char) as payload from readings"), [{ d: "-0", payload: "[-0.0]" }]);
        const [{ x }] = (await on(client).run(coalesced, { d: -0 })) as [{ x: unknown }];
        assert.ok(Object.is(x, -0), `coalesce(:d, d) returned ${typeof x} ${String(x)}`);
      } finally {
        await client.end();
      }
    }
  } finally {
    await own.drop();
  }
});

test("postgres: Neon's neon() before 0.10, which sends a Buffer as JSON, gets a binary value in Postgres's hex form", async () => {
  const { plain, view } = binary();
  const seen: unknown[][] = [];
  const sql = neonSql((_, values) => (seen.push(values), []), undefined, true);
  const q: QueryModule<"postgres"> = { dialect: "postgres", sql: "select :plain::bytea, :view::bytea, :buf::bytea, :empty::bytea, :n", params: ["plain", "view", "buf", "empty", "n"] };
  await execute(sql, q, { plain, view, buf: Buffer.from([0, 16, 171]), empty: new Uint8Array(0), n: 1 });
  assert.deepEqual(seen[0], ["\\x0102ff", "\\x0102ff", "\\x0010ab", "\\x", 1]);
});

test("postgres: PGlite, which picks a parameter's serializer by the oid the server describes, gets binary data whose toString() is bytea's hex text, so a domain over bytea stores the bytes and keeps its own operators", { skip: !existsSync(join(DRIVERS, "@electric-sql", "pglite")) && "lab/drivers is not installed" }, async () => {
  const { PGlite } = driver("@electric-sql/pglite");
  const lite = new PGlite();
  await lite.exec(`create domain blob as bytea; create domain small_blob as blob check (length(value) < 8);
    create table b (id int primary key, v blob, s small_blob, raw bytea);
    create function hex_of(x blob) returns text language sql as 'select encode(x, ''hex'')';
    create function pick(anyelement, anyelement) returns anyelement language sql as 'select coalesce($1, $2)';
    create domain digest as bytea;
    create function same_prefix(digest, digest) returns boolean language sql immutable as 'select substring($1 from 1 for 2) = substring($2 from 1 for 2)';
    create operator = (leftarg = digest, rightarg = digest, function = same_prefix);
    create table d (x digest); insert into d values ('\\xdead0000'), ('\\xbeef');
    create domain mapped as bytea; create domain hexed as bytea; create table m (x mapped, y hexed)`);
  // 00 and 5c, which the domain refused as text, between bytes that are no UTF-8.
  const bytes = new Uint8Array([0xde, 0xad, 0x00, 0x5c, 0xbe, 0xef]);
  const hex = "dead005cbeef";
  const by = { type: pgType("bytea") };
  const insert: QueryModule<"postgres"> = { dialect: "postgres", sql: "insert into b (id, v, s, raw) values (:id::int, :v, :s, :raw)", params: ["id", "v", "s", "raw"], inputs: { v: by, s: by, raw: by } };
  const stored = async (id: number) => (await lite.query("select encode(v, 'hex') as v, encode(s, 'hex') as s, encode(raw, 'hex') as raw from b where id = $1", [id])).rows[0];
  try {
    await execute(lite, insert, { id: 1, v: bytes, s: bytes, raw: bytes });
    assert.deepEqual(await stored(1), { v: hex, s: hex, raw: hex }, "a Uint8Array");
    await lite.transaction((tx: unknown) => execute(tx as never, insert, { id: 2, v: Buffer.from(bytes), s: null, raw: Buffer.from(bytes) }));
    assert.deepEqual(await stored(2), { v: hex, s: null, raw: hex }, "a Buffer beside a null, in a transaction");
    // A row read back goes in again as it came out.
    const [row] = (await execute(lite, { dialect: "postgres", sql: "select v, s, raw from b where id = :id", params: ["id"] }, { id: 1 })) as Record<string, Uint8Array>[];
    await execute(lite, insert, { id: 3, ...row! });
    assert.deepEqual(await stored(3), { v: hex, s: hex, raw: hex }, "the row read back");
    await assert.rejects(async () => execute(lite, insert, { id: 4, v: bytes, s: new Uint8Array(8), raw: bytes }), /violates check constraint "small_blob_check"/);
    const one = async (sql: string, params: Record<string, unknown>) => ((await execute(lite, { dialect: "postgres", sql, params: Object.keys(params), inputs: Object.fromEntries(Object.keys(params).map((k) => [k, by])) }, params)) as Record<string, unknown>[])[0];
    assert.deepEqual(await one("select encode((:p::small_blob)::bytea, 'hex') as h", { p: bytes }), { h: hex }, "a cast");
    assert.deepEqual(await one("select hex_of(:p) as h", { p: bytes }), { h: hex }, "a function's argument");
    assert.deepEqual(await one("select count(*)::int as n from b where v = :p", { p: bytes }), { n: 3 }, "a comparison");
    // The parameter's type stays the server's to infer, as on every other driver: the domain's.
    assert.deepEqual(await one("select encode(pick(v, :p), 'hex') as h from b where id = 1", { p: new Uint8Array([1]) }), { h: hex }, "an anyelement function, given the domain twice");
    assert.deepEqual(await one("select count(*)::int as n from d where x = :p", { p: new Uint8Array([0xde, 0xad, 0x11]) }), { n: 1 }, "the domain's own operator");
    // A domain the app gave bytea's serializer still gets the bytes through it.
    const oid = async (name: string) => (await lite.query(`select '${name}'::regtype::oid as oid`)).rows[0].oid;
    lite.serializers[await oid("mapped")] = lite.serializers[17];
    // A serializer of the app's own that writes a Buffer with toString("hex").
    lite.serializers[await oid("hexed")] = (b: Buffer) => `\\x${b.toString("hex")}`;
    await execute(lite, { dialect: "postgres", sql: "insert into m values (:x, :y)", params: ["x", "y"], inputs: { x: by, y: by } }, { x: bytes, y: Buffer.from(bytes) });
    assert.deepEqual((await lite.query("select encode(x, 'hex') as x, encode(y, 'hex') as y from m")).rows, [{ x: hex, y: hex }], "a domain mapped to bytea's serializer, and one to a serializer that calls toString('hex')");
    assert.equal(bytes.toString(), "222,173,0,92,190,239", "the app's own value is left as it is");
  } finally {
    await lite.close();
  }
});

test("every driver gets a binary value of no type as it is, pg-promise included, since it binds a { text, values } object", async () => {
  const { plain } = binary();
  const seen: unknown[] = [];
  const pgq: QueryModule<"postgres"> = { dialect: "postgres", sql: "select :b::bytea", params: ["b"] };
  const liteq: QueryModule<"sqlite"> = { dialect: "sqlite", sql: "select :b", params: ["b"] };
  const pgp = pgPromise(({ values }) => (seen.push(values![0]), []));
  await execute(pgp, pgq, { b: plain });
  await execute(pgPool(async (_: string, values?: unknown[]) => (seen.push(values![0]), { rows: [] })), pgq, { b: plain });
  await execute(mysql2Pool((_, values) => (seen.push(values[0]), [])), { ...bin, sql: "select hex(:b)", params: ["b"] }, { b: plain });
  await execute({ prepare: () => ({ all: (...values: unknown[]) => (seen.push(values[0]), []) }) }, liteq, { b: plain });
  await execute(postgresJsSql((_, values) => void seen.push(values[0])), pgq, { b: plain });
  assert.equal(seen.length, 5);
  for (const v of seen) assert.equal(v, plain);
  // Given its type, postgres.js gets the value's text, bytea's hex form here.
  await execute(postgresJsSql((_, values) => void seen.push(values[0])), { ...pgq, inputs: { b: { type: pgType("bytea") } } }, { b: plain });
  assert.equal(seen[5], "\\x0102ff");
});

test("a binary parameter takes binary data alone, so base64 text is refused before the statement runs", async () => {
  const { plain } = binary();
  const bytes = (name: string) => ({ type: pgType(name) });
  const q: QueryModule<"postgres"> = { dialect: "postgres", sql: "select :b::bytea, :bs::bytea[]", params: ["b", "bs"], inputs: { b: bytes("bytea"), bs: { type: array(bytes("bytea").type) } } };
  const seen: unknown[][] = [];
  const client = pgPool(async (_: string, values?: unknown[]) => (seen.push(values!), { rows: [] }));
  await execute(client, q, { b: Buffer.from([1]), bs: [plain] });
  await execute(client, q, { b: null, bs: null });
  assert.equal(seen.length, 2);
  const refused = async (run: () => unknown, message: RegExp) => assert.rejects(Promise.resolve().then(run), (e: Error) => e instanceof TypeError && message.test(e.message));
  await refused(() => execute(client, q, { b: "AQL/", bs: [] }), /^Parameter "b" is binary data, so it takes a Uint8Array \(a Buffer is one\), as `\.run\(\)` returns one; got "AQL\/"\. Decode base64 or hex text into one first\.$/);
  await refused(() => execute(client, q, { b: plain, bs: [plain, "\\x01"] }), /^Parameter "bs\[1\]" is binary data, .*got "\\\\x01"/);
  await refused(() => execute(client, q, { b: plain.buffer, bs: [] }), /^Parameter "b" is binary data, .*got an object\. Wrap an ArrayBuffer in one: new Uint8Array\(buffer\)\.$/);
  assert.equal(seen.length, 2);
  // MySQL's BINARY, VARBINARY and BLOB are binary data, as SQLite's BLOB is.
  const my: QueryModule<"mysql"> = { dialect: "mysql", sql: "select :b", params: ["b"], inputs: { b: { type: myType("blob") } } };
  await refused(() => execute(mysql2Pool(() => []), my, { b: "AQL/" }), /^Parameter "b" is binary data/);
  const lite: QueryModule<"sqlite"> = { dialect: "sqlite", sql: "select :b", params: ["b"], inputs: { b: { type: liteType("blob") } } };
  await refused(() => execute({ prepare: () => ({ all: () => [] }) }, lite, { b: "AQL/" }), /^Parameter "b" is binary data/);
});

test("mysql: PlanetScale 2.0, which binds no parameters, is refused by name", async () => {
  const conn = { execute: async () => Promise.reject(new Error("Query parameters are not supported: pass a complete SQL string and options to execute(query, options)")) };
  await assert.rejects(() => execute(conn, my, { id: 1, name: "ada" }) as Promise<unknown>, (e: TypeError) => e instanceof TypeError && /2\.0 binds no parameters/.test(e.message) && /not supported/.test((e.cause as Error).message));
});

test("mysql: a mysql2 callback pool or connection runs through its promise() wrapper", async () => {
  const callback = {
    // The callback execute() returns a Query object, not a promise.
    execute: () => ({ on() {} }),
    query: () => ({ on() {} }),
    promise: () => mysql2Pool(() => [row]),
  };
  assert.deepEqual(await execute(callback, my, { id: 1, name: "ada" }), [row]);
});

test("mysql: Bun.sql's unsafe()", async () => {
  assert.deepEqual(await execute(bunSql("mysql", () => [row]), my, { id: 1, name: "ada" }), [row]);
});

test("sqlite: node:sqlite answers at once, with one ? per placeholder; a write gives no rows", () => {
  const db = new DatabaseSync(":memory:");
  db.exec("create table t (a int)");
  const rows = execute(db, lite, { id: 1, name: "ada" });
  assert.ok(Array.isArray(rows), "a synchronous client's rows are not a promise");
  assert.deepEqual(rows.map((r: object) => ({ ...r })), [row]);
  assert.deepEqual(execute(db, { dialect: "sqlite", sql: "insert into t values (:a)", params: ["a"] }, { a: 2 }), []);
  assert.deepEqual(db.prepare("select a from t").all().map((r) => ({ ...r })), [{ a: 2 }]);
});

test("sqlite: SQLite Wasm's oo1 Database answers at once, its statements read row by row and finalized; its transaction(fn) takes Reylo's calls, and try() reads its error", async () => {
  const sqlite3 = await sqliteWasm();
  const db = new sqlite3.oo1.DB(":memory:");
  try {
    db.exec("create table users (id integer primary key, email text unique not null, big bigint)");
    const rows = execute(db, lite, { id: 1, name: "ada" });
    assert.ok(Array.isArray(rows), "a synchronous client's rows are not a promise");
    assert.deepEqual(rows, [row]);
    // oo1's bind() refuses an array, even an empty one, on a statement with no parameters.
    assert.deepEqual(execute(db, { dialect: "sqlite", sql: "select 1 as one", params: [] }), [{ one: 1 }]);
    const insert = defineQuery<{ email: string; big: bigint | null }, never, "none", "sqlite">({ dialect: "sqlite", ...handWritten("insert into users (email, big) values (:email, :big)", "sqlite"), cardinality: "none" });
    const count = defineQuery<{}, { n: number }, "one", "sqlite">({ dialect: "sqlite", sql: "select count(*) as n from users", params: [], cardinality: "one" });
    assert.equal(on(db).run(insert, { email: "ada@example.com", big: 2n ** 60n }), undefined);
    assert.equal(await on(db).run(insert, { email: "bo@example.com", big: null }), undefined);
    // Its transaction(fn) runs the function between BEGIN and COMMIT, and rolls back if it throws.
    assert.throws(
      () =>
        db.transaction(() => {
          on(db).run(insert, { email: "cy@example.com", big: null });
          on(db).run(insert, { email: "ada@example.com", big: null });
        }),
      /UNIQUE constraint failed: users\.email/,
    );
    assert.equal(onSync(db).run(count).n, 2, "the transaction's first insert was rolled back");
    // A BIGINT past 2^53 comes back exact, as it went in.
    const big = defineQuery<{}, { big: bigint }, "one", "sqlite">({ dialect: "sqlite", sql: "select big from users where id = 1", params: [], columns: [["big", "int8"]], cardinality: "one" });
    assert.equal(onSync(db).run(big).big, 2n ** 60n);
    const unique = onSync(db).try(insert, { email: "ada@example.com", big: null }).error;
    assert.deepEqual({ ...unique, message: unique?.message }, { message: "UNIQUE constraint failed: users.email", code: "SQLITE_CONSTRAINT_UNIQUE", errcode: 2067, table: "users", columns: ["email"], constraint: undefined });
    // From 3.55.0 it binds a whole number past 2^63 as a REAL; before, as a 64-bit integer that wraps
    // around, so there one is refused before anything runs. Which one a database does is asked once.
    const real = defineQuery<{ r: number }, { r: number }, "one", "sqlite">({ dialect: "sqlite", ...handWritten("select :r as r", "sqlite"), cardinality: "one" });
    const kind = defineQuery<{ r: number }, { kind: string }, "one", "sqlite">({ dialect: "sqlite", ...handWritten("select typeof(:r) as kind", "sqlite"), cardinality: "one" });
    assert.deepEqual(on(db).run(real, { r: 2 ** 40 }), { r: 2 ** 40 });
    assert.deepEqual(on(db).run(real, { r: 1e20 }), { r: 1e20 });
    assert.deepEqual(on(db).run(kind, { r: 2 ** 63 }), { kind: "real" });
    assert.deepEqual(on(db).run(kind, { r: -(2 ** 63) - 2 ** 11 }), { kind: "real" });
    assert.deepEqual(on(db).run(kind, { r: -(2 ** 63) }), { kind: "integer" });
    assert.deepEqual(on(db).run(real, { r: 1.5 }), { r: 1.5 });
    const older = new Proxy(new sqlite3.oo1.DB(":memory:"), {
      // It answers the probe, typeof(2^63), as SQLite Wasm before 3.55.0 does.
      get: (target, key) => (key === "prepare" ? (sql: string) => target.prepare(sql === "select typeof(?)" ? "select 'integer' where ? is not null" : sql) : typeof target[key] === "function" ? target[key].bind(target) : target[key]),
    });
    try {
      assert.deepEqual(on(older).run(real, { r: 2 ** 40 }), { r: 2 ** 40 });
      assert.throws(() => on(older).run(real, { r: 1e20 }), /Parameter "r" is 100000000000000000000, a whole number past 2\^63, which this SQLite Wasm binds as a 64-bit integer that wraps around, so it would store another number: SQLite Wasm 3\.55\.0 and later bind it as a REAL/);
      assert.throws(() => on(older).run(real, { r: -(2 ** 63) - 2 ** 11 }), /a whole number past 2\^63/);
    } finally {
      older.close();
    }
    assert.equal(db.openStatementCount(), 0, "every statement Reylo prepared was finalized");
  } finally {
    db.close();
  }
});

test("sqlite: sql.js's Database answers at once, its statements read row by row and freed; a BIGINT past 2^53 is exact both ways, and try() reads its error", { skip: existsSync(join(DRIVERS, "sql.js")) ? false : "lab/drivers is not installed" }, async () => {
  const SQL = await driver("sql.js")();
  const db = new SQL.Database();
  try {
    db.run("create table users (id integer primary key, email text unique not null, big bigint)");
    const rows = execute(db, lite, { id: 1, name: "ada" });
    assert.ok(Array.isArray(rows), "a synchronous client's rows are not a promise");
    assert.deepEqual(rows, [row]);
    assert.deepEqual(execute(db, { dialect: "sqlite", sql: "select 1 as one", params: [] }), [{ one: 1 }]);
    const insert = defineQuery<{ email: string; big: bigint | null }, never, "none", "sqlite">({ dialect: "sqlite", sql: "insert into users (email, big) values (:email, :big)", params: ["email", "big"], cardinality: "none" });
    assert.equal(on(db).run(insert, { email: "ada@example.com", big: 2n ** 60n + 1n }), undefined);
    assert.equal(await on(db).run(insert, { email: "bo@example.com", big: null }), undefined);
    // A BIGINT past 2^53 goes in as an INTEGER and comes back exact, and a bound BigInt compares as one.
    const big = defineQuery<{ big: bigint }, { big: bigint; kind: string }, "one", "sqlite">({ dialect: "sqlite", sql: "select big, typeof(big) as kind from users where big = :big", params: ["big"], columns: [["big", "int8"], ["kind", "text"]], cardinality: "one" });
    assert.deepEqual(on(db).run(big, { big: 2n ** 60n + 1n }), { big: 2n ** 60n + 1n, kind: "integer" });
    const unique = onSync(db).try(insert, { email: "ada@example.com", big: null }).error;
    assert.deepEqual({ ...unique, message: unique?.message }, { message: "UNIQUE constraint failed: users.email", code: "SQLITE_CONSTRAINT_UNIQUE", errcode: 2067, table: "users", columns: ["email"], constraint: undefined });
  } finally {
    db.close();
  }
});

test("sqlite: a parameter typed as an integer, and a truth value, bind as the INTEGER the same value written in the statement is, on every driver", { skip: existsSync(join(DRIVERS, "sql.js")) ? false : "lab/drivers is not installed" }, async () => {
  const integer = liteType("integer");
  const level: EngineType = { kind: "enum", type: integer, values: [{ value: "1" }, { value: "2" }] };
  // A parameter beside a BOOLEAN column is BOOLEAN, which may be a REAL, so only a truth value there is an INTEGER.
  const sql = "select typeof(:n) as t, 7 / :n as q, json_object('n', :n) as j, typeof(:b) as tb, typeof(:e) as te, typeof(:r) as tr, typeof(:u) as tu, typeof(:f) as tf";
  const q: QueryModule<"sqlite"> = { dialect: "sqlite", sql, params: ["n", "b", "e", "r", "u", "f"], inputs: { n: { type: integer }, b: { type: { kind: "boolean" } }, e: { type: level }, r: { type: liteType("real") }, u: { type: oneOf(integer, liteType("text")) }, f: { type: liteType("bool") } } };
  const params = { n: 2, b: true, e: 1, r: 2, u: 2, f: false };
  // better-sqlite3, node:sqlite and libSQL bind a number as a REAL, which divides as one and is
  // written in JSON as 2.0; the rest bind a whole number as an INTEGER themselves.
  const expected = { t: "integer", q: 3, j: '{"n":2}', tb: "integer", te: "integer", tu: "integer", tf: "integer" };
  const read = (rows: unknown) => (rows as Record<string, unknown>[]).map(({ t, q, j, tb, te, tu, tf }) => ({ t, q: Number(q), j, tb, te, tu, tf }));
  const node = new DatabaseSync(":memory:");
  assert.deepEqual(read(execute(node, q, params)), [expected]);
  // A REAL's parameter goes as the driver binds the number given.
  assert.equal((execute(node, q, params) as { tr: string }[])[0]!.tr, "real");
  node.close();
  const Better = driver("better-sqlite3");
  const better = new Better(":memory:");
  assert.deepEqual(read(execute(better, q, params)), [expected]);
  better.close();
  const libsql = driver("@libsql/client").createClient({ url: ":memory:" });
  assert.deepEqual(read(await execute(libsql, q, params)), [expected]);
  libsql.close();
  const sqlite3 = driver("sqlite3");
  const callback = new sqlite3.Database(":memory:");
  assert.deepEqual(read(await execute(callback, q, params)), [expected]);
  await new Promise((done) => callback.close(done));
  const promised = await driver("sqlite").open({ filename: ":memory:", driver: sqlite3.Database });
  assert.deepEqual(read(await execute(promised, q, params)), [expected]);
  await promised.close();
  const SQL = await driver("sql.js")();
  const js = new SQL.Database();
  assert.deepEqual(read(execute(js, q, params)), [expected]);
  js.close();
  const wasm = new (await sqliteWasm()).oo1.DB(":memory:");
  assert.deepEqual(read(execute(wasm, q, params)), [expected]);
  wasm.close();
  const turso = await driver("@tursodatabase/database").connect(":memory:");
  assert.deepEqual(read(await execute(turso, q, params)), [expected]);
  turso.close();
  // sqlite3 binds no BigInt, and binds a whole number past 32 bits as a REAL itself.
  const wide = { dialect: "sqlite", sql: "select typeof(:n) as t", params: ["n"], inputs: { n: { type: integer } } } as const satisfies QueryModule<"sqlite">;
  const kinds = async (db: unknown) => {
    const out: unknown[] = [];
    for (const n of [2 ** 31 - 1, 2 ** 31, -(2 ** 31), -(2 ** 31) - 1]) out.push(((await execute(db as never, wide, { n })) as { t: string }[])[0]!.t);
    return out;
  };
  const both = new DatabaseSync(":memory:");
  assert.deepEqual(await kinds(both), ["integer", "integer", "integer", "integer"]);
  both.close();
  const narrow = new sqlite3.Database(":memory:");
  assert.deepEqual(await kinds(narrow), ["integer", "real", "integer", "real"]);
  await new Promise((done) => narrow.close(done));
  // A JSON parameter's truth value stays JSON's, alone and inside a document.
  const json = { dialect: "sqlite", sql: "select json_type(json(:a)) as a, json_object('d', json(:d)) as d", params: ["a", "d"], inputs: { a: { type: { kind: "json" } }, d: { type: { kind: "json" } } } } as const satisfies QueryModule<"sqlite">;
  const doc = new DatabaseSync(":memory:");
  assert.deepEqual(plain(execute(doc, json, { a: true, d: false }) as object[]), [{ a: "true", d: '{"d":false}' }]);
  assert.deepEqual(plain(execute(doc, json, { a: { b: true }, d: { b: false } }) as object[]), [{ a: "object", d: '{"d":{"b":false}}' }]);
  doc.close();
});

test("sqlite: two queries of one text, of which one alone reads its integers as BigInts, each read them their own way, whichever ran first", () => {
  const text: QueryModule<"sqlite"> = { dialect: "sqlite", sql: "select y from a", params: [], columns: [["y", "text"]] };
  const number: QueryModule<"sqlite"> = { ...text, columns: [["y", "int|float"]] };
  for (const order of [[text, number], [number, text]]) {
    const db = new (driver("better-sqlite3"))(":memory:");
    db.exec("create table a (y numeric); insert into a values (9007199254740993)");
    for (const q of order) if (q === text) void execute(db, q);
    assert.throws(() => execute(db, number), /holds 9007199254740993, an integer past/);
    db.close();
  }
});

test("sqlite: better-sqlite3's statement that returns no rows is run(), since its all() throws", () => {
  const calls: Call[] = [];
  const db = {
    prepare: (sql: string) => ({
      reader: !sql.startsWith("insert"),
      all: (...args: unknown[]) => {
        if (sql.startsWith("insert")) throw new TypeError("This statement does not return data. Use run() instead");
        return calls.push({ method: "all", args }), [row];
      },
      run: (...args: unknown[]) => (calls.push({ method: "run", args }), { changes: 1 }),
    }),
  };
  assert.deepEqual(execute(db, { dialect: "sqlite", sql: "insert into t values (:a)", params: ["a"] }, { a: 2 }), []);
  assert.deepEqual(execute(db, lite, { id: 1, name: "ada" }), [row]);
  assert.deepEqual(calls, [{ method: "run", args: [2] }, { method: "all", args: [1, "ada", 1] }]);
});

test("sqlite: Cloudflare D1's prepare(sql).bind(...values).all() → { results }", async () => {
  const bound: unknown[][] = [];
  const d1 = {
    batch: async () => [],
    prepare: () => ({ first: async () => null, bind: (...values: unknown[]) => (bound.push(values), { all: async () => ({ results: [row], success: true, meta: {} }) }) }),
  };
  const rows = execute(d1, lite, { id: 1, name: "ada" });
  assert.ok(rows instanceof Promise);
  assert.deepEqual(await rows, [row]);
  assert.deepEqual(bound, [[1, "ada", 1]]);
});

test("sqlite: @libsql/client and its transactions take execute({ sql, args }) → { rows }", async () => {
  const calls: unknown[] = [];
  const tx = { execute: async (stmt: { sql: string; args: unknown[] }) => (calls.push(stmt), { rows: [row], columns: ["id"], rowsAffected: 0 }), executeMultiple: async () => {}, commit: async () => {} };
  assert.deepEqual(await execute(tx, lite, { id: 1, name: "ada" }), [row]);
  assert.deepEqual(calls, [{ sql: "select ? as id, ? as name, ? as again", args: [1, "ada", 1] }]);
});

test("sqlite: Cloudflare D1 refuses a BigInt, so one goes as a number, or as its digits for a BIGINT column past 2^53", async () => {
  const bound: unknown[][] = [];
  const d1 = { batch: async () => [], prepare: () => ({ first: async () => null, bind: (...values: unknown[]) => (bound.push(values), { all: async () => ({ results: [] }) }) }) };
  const q: QueryModule<"sqlite"> = { dialect: "sqlite", sql: "select :id as id, :big as big", params: ["id", "big"], inputs: { id: { type: liteType("integer"), nullable: false }, big: { type: { kind: "integer", bits: 64, label: "BIGINT" }, nullable: false } } };
  // What `.run()` returns for a BIGINT column goes back in.
  await execute(d1, q, { id: 41n, big: 9007199254740993n });
  assert.deepEqual(bound, [[41, "9007199254740993"]]);
  await assert.rejects(execute(d1, q, { id: 9007199254740993n, big: 1n }) as Promise<unknown>, /Parameter "id" is 9007199254740993, past 2\^53 - 1, where a number stops being exact, and D1 binds no BigInt/);
});

test("sqlite: Turso's @tursodatabase/database, its Database from 0.6 and its Transaction, takes prepare(sql).all(...values) → a promise of rows; its compat Database answers at once", async () => {
  const calls: unknown[] = [];
  // Its statement, as every release from 0.4 has it: safeIntegers(), a promise from all(), close().
  const statement = (sql: string) => {
    let raw = false;
    const st = {
      safe: undefined as boolean | undefined,
      closed: false,
      safeIntegers: (on: boolean) => ((st.safe = on), st),
      raw: (on: boolean) => ((raw = on), st),
      columns: () => Object.keys(row).map((name) => ({ name })),
      all: async (...values: unknown[]) => (calls.push({ sql, values, safe: st.safe }), [raw ? Object.values(row) : row]),
      close: () => void (st.closed = true),
      get reader(): boolean {
        throw new Error("not implemented"); // 0.4's
      },
    };
    return st;
  };
  const statements: ReturnType<typeof statement>[] = [];
  const prepare = (sql: string) => (statements.push(statement(sql)), statements.at(-1)!);
  const common = { connect: async () => {}, maxWriteReplicationIndex: () => {}, exec: async () => {}, prepare };
  // 0.6 and later: all() and exec(). 0.4 has no all() on the database.
  const v08 = { ...common, all: async () => [], batch: async () => [], transactionAsync: () => {} };
  const tx = { prepare, exec: async () => {}, all: async () => [], batch: async () => [], run: async () => ({}) };
  for (const client of [v08, tx]) {
    const pending = execute(client as never, lite, { id: 1, name: "ada" });
    assert.ok(pending instanceof Promise);
    assert.deepEqual(await pending, [row]);
  }
  assert.deepEqual(calls, Array(2).fill({ sql: "select ? as id, ? as name, ? as again", values: [1, "ada", 1], safe: true }), "a statement whose columns are not typed reads integers exact");
  assert.ok(statements.every((st) => st.closed), "each statement is closed after its run");
  // A module whose every column is typed reads numbers, as better-sqlite3's statement does.
  await execute(v08 as never, { ...lite, columns: [["id", "int"], ["name", "text"], ["again", "int"]] }, { id: 1, name: "ada" });
  assert.equal((calls.at(-1) as { safe: boolean }).safe, false);
  // The compat Database (@tursodatabase/database/compat) has batch() as D1 does, and answers at once.
  // It gets a statement per call, closed after it (0.4's, run a second time, lost a subquery's rows).
  let prepared = 0;
  let closed = 0;
  const compat = through({
    prepare: (sql: string) => (prepared++, { reader: true, safeIntegers: () => {}, all: (...values: unknown[]) => (calls.push({ sql, values }), [row]), close: () => void closed++ }),
    batch: () => [],
    exec: () => {},
    maxWriteReplicationIndex: () => {},
  }, "better-sqlite3");
  const q = defineQuery<{ id: number; name: string }, unknown, "many", "sqlite">({ dialect: "sqlite", ...handWritten(lite.sql, "sqlite") });
  assert.deepEqual(on(compat).run(q, { id: 2, name: "bo" }), [row]);
  assert.deepEqual(on(compat).run(q, { id: 2, name: "bo" }), [row]);
  assert.deepEqual(calls.at(-1), { sql: "select ? as id, ? as name, ? as again", values: [2, "bo", 2] });
  assert.deepEqual([prepared, closed], [2, 2]);
});

test("sqlite: sqlite3 and the sqlite package, which bind a BigInt as NULL, get one a number holds as that number, a larger one its digits where the parameter is a BIGINT column's, and is refused elsewhere", async () => {
  const seen: unknown[][] = [];
  const sqlite3 = { all: (_: string, v: unknown[], cb: (e: Error | null, rows: unknown[]) => void) => (seen.push(v), cb(null, [])), each: () => {}, exec: () => {} };
  const sqlite = { all: async (_: string, v?: unknown[]) => (seen.push(v!), []), getDatabaseInstance: () => ({}) };
  await execute(sqlite3, lite, { id: BigInt(7), name: "ada" });
  await execute(sqlite, lite, { id: BigInt(-7), name: "ada" });
  assert.deepEqual([...seen], [[7, "ada", 7], [-7, "ada", -7]]);
  for (const client of [sqlite3, sqlite]) await assert.rejects(Promise.resolve().then(() => execute(client, lite, { id: BigInt("9007199254740993"), name: "ada" })), /^TypeError: Parameter "id" is 9007199254740993, past 2\^53 - 1, where a number stops being exact, and sqlite3 binds a BigInt as NULL/);
  assert.equal(seen.length, 2);
  // A BIGINT column's parameter (the engine's int8), whose INTEGER affinity reads the digits as that integer.
  const big: QueryModule<"sqlite"> = { ...lite, inputs: { id: { type: liteType("int8") }, name: { type: liteType("text") } } };
  await execute(sqlite3, big, { id: BigInt("9007199254740993"), name: "ada" });
  await execute(sqlite, big, { id: BigInt("-9007199254740993"), name: "ada" });
  assert.deepEqual([...seen].slice(2), [["9007199254740993", "ada", "9007199254740993"], ["-9007199254740993", "ada", "-9007199254740993"]]);
});

test("sqlite: sqlite3's callback all(), its errors, and the sqlite package's promise all()", async () => {
  const failure = Object.assign(new Error("SQLITE_ERROR: near \"selec\": syntax error"), { code: "SQLITE_ERROR" });
  const sqlite3 = {
    prepare: () => ({}),
    exec: () => {},
    each: () => {},
    all: (sql: string, values: unknown[], done: (e: Error | null, rows: unknown[]) => void) => setImmediate(() => (sql.includes("selec ") ? done(failure, []) : done(null, [{ values: JSON.stringify(values) }]))),
  };
  assert.deepEqual(await execute(sqlite3, lite, { id: 1, name: "ada" }), [{ values: '[1,"ada",1]' }]);
  await assert.rejects(() => execute(sqlite3, { dialect: "sqlite", sql: "selec 1", params: [] }) as Promise<unknown>, (e) => e === failure);
  const wrapper = { getDatabaseInstance: () => sqlite3, prepare: async () => ({}), all: async (_: string, values: unknown[]) => [{ values: JSON.stringify(values) }] };
  assert.deepEqual(await execute(wrapper, lite, { id: 2, name: "bo" }), [{ values: '[2,"bo",2]' }]);
});

test("sqlite: Bun.sql's SQLite adapter, which has unsafe() and no prepare()", async () => {
  assert.deepEqual(await execute(bunSql("sqlite", () => [row]), lite, { id: 1, name: "ada" }), [row]);
});

test("sqlite: a BigInt outside 64 bits, which bun:sqlite and Bun.sql wrap and sqlite3 binds as NULL, is refused before any client is called; Turso's engine's 2^63 too, and only on Turso", async () => {
  const calls: unknown[][] = [];
  const bun = bunSql("sqlite", (_, values) => (calls.push(values!), [row]));
  const db = new DatabaseSync(":memory:");
  const outside = /^TypeError: Parameter "id" is 9223372036854775808, outside the 64-bit integers SQLite holds \(-2\^63 to 2\^63 - 1\), so no SQLite driver binds it exactly\.$/;
  await assert.rejects(Promise.resolve().then(() => execute(bun, lite, { id: 2n ** 63n, name: "ada" })), outside);
  await assert.rejects(Promise.resolve().then(() => execute(bun, lite, { id: -(2n ** 63n) - 1n, name: "ada" })), /is -9223372036854775809, outside the 64-bit integers/);
  assert.throws(() => execute(db, lite, { id: 2n ** 63n, name: "ada" }), outside);
  assert.equal(calls.length, 0);
  // The ends of the range bind as they are.
  await execute(bun, lite, { id: 2n ** 63n - 1n, name: "ada" });
  await execute(bun, lite, { id: -(2n ** 63n), name: "ada" });
  assert.deepEqual(calls.map((v) => v[0]), [2n ** 63n - 1n, -(2n ** 63n)]);
  // Turso's engine binds the whole number 2^63 as 2^63 - 1, through its compat Database (with
  // batch() from 0.7, without before) and its promise API alike; any other driver binds the REAL,
  // the libsql package's Database among them, which has maxWriteReplicationIndex() as Turso's has,
  // and sync(), which no Database of Turso's has.
  const tursoRefusal = /^TypeError: Parameter "id" is 2\^63 \(9223372036854775808\), which Turso's engine binds as 2\^63 - 1 \(9223372036854775807\), so it would store another number\.$/;
  const statement = () => ({ reader: true, safeIntegers: () => {}, all: (...values: unknown[]) => (calls.push(values), [row]), close: () => {} });
  const compat = through({ prepare: statement, batch: () => [], exec: () => {}, maxWriteReplicationIndex: () => {} }, "better-sqlite3");
  const compat06 = { prepare: statement, exec: () => {}, maxWriteReplicationIndex: () => {} };
  const libsql = { prepare: statement, exec: () => {}, maxWriteReplicationIndex: () => {}, sync: () => {} };
  const turso = { prepare: () => ({ ...statement(), all: async (...values: unknown[]) => (calls.push(values), [row]) }), connect: async () => {}, maxWriteReplicationIndex: () => {}, exec: async () => {}, all: async () => [] };
  const q = defineQuery<{ id: number; name: string }, unknown, "many", "sqlite">({ dialect: "sqlite", ...handWritten(lite.sql, "sqlite") });
  assert.throws(() => on(compat).run(q, { id: 2 ** 63, name: "ada" }), tursoRefusal);
  assert.throws(() => on(compat06).run(q, { id: 2 ** 63, name: "ada" }), tursoRefusal);
  await assert.rejects(Promise.resolve().then(() => on(turso).run(q, { id: 2 ** 63, name: "ada" })), tursoRefusal);
  assert.deepEqual(on(compat).run(q, { id: 2 ** 62, name: "ada" }), [row]);
  assert.deepEqual(on(libsql).run(q, { id: 2 ** 63, name: "ada" }), [row]);
  assert.equal(calls.at(-1)![0], 2 ** 63);
  await execute(bun, lite, { id: 2 ** 63, name: "ada" });
  assert.equal(calls.at(-1)![0], 2 ** 63);
  // A Standard Query's encode binds as .run() does, so it refuses the same BigInt.
  assert.throws(() => q["~standard"].query.encode({ id: 2n ** 64n as never, name: "ada" }), /is 18446744073709551616, outside the 64-bit integers SQLite holds/);
  assert.deepEqual(q["~standard"].query.encode({ id: 2n ** 63n - 1n as never, name: "ada" }), [2n ** 63n - 1n, "ada", 2n ** 63n - 1n]);
});

test("the driver's own error comes through unchanged", async () => {
  const duplicate = Object.assign(new Error("duplicate key value violates unique constraint"), { code: "23505" });
  await assert.rejects(() => execute(pgPool(async () => Promise.reject(duplicate)), pg, { id: 1 }) as Promise<unknown>, (e) => e === duplicate);
  const db = new DatabaseSync(":memory:");
  assert.throws(() => execute(db, { dialect: "sqlite", sql: "selec 1", params: [] }), /syntax error/);
});

test("postgres: Slonik, through a tag from its own createSqlTag that passes every converted type through as text", async () => {
  const sent: { sql: string; values: unknown[]; typeParsers?: { name: string }[] }[] = [];
  // Slonik's pool, connections and transactions: query() runs a token and gives pg's rows and fields.
  // A pool has its settings on configuration; a connection, transaction or savepoint on clientConfiguration.
  const client = (rows: Record<string, unknown>[], fields: { name: string; dataTypeId: number }[], configuration?: object, on: "configuration" | "clientConfiguration" = "configuration") => ({
    [on]: configuration,
    maybeOneFirst() {},
    anyFirst() {},
    query: async (token: (typeof sent)[number]) => (sent.push(token), { rows: rows.map((r) => ({ ...r })), fields }),
  });
  const row = { n: "12345678901234567890.123456789", at: "2026-10-23 05:34:56.123456-07", iv: "-1 days", nums: ["1.10", null], flag: "t", price: "$1.50" };
  const fields = [["n", 1700], ["at", 1184], ["iv", 1186], ["nums", 1231], ["flag", 16], ["price", 790]].map(([name, dataTypeId]) => ({ name: name as string, dataTypeId: dataTypeId as number }));
  const decoded = { n: "12345678901234567890.123456789", at: "2026-10-23T12:34:56.123456Z", iv: "-P1D", nums: ["1.10", null], flag: true, price: "$1.50" };
  const q: QueryModule<"postgres"> = {
    dialect: "postgres",
    sql: "select n, at, iv, nums, flag, '$1.50'::money as price from t -- :x\nwhere id = :id and raw = :raw and note is not distinct from :note",
    params: ["id", "raw", "note"],
    columns: [["n", "decimal"], ["at", "timestamptz"], ["iv", "interval"], ["nums", "decimal[]"], ["flag", "bool"], ["price", "text"]],
  };
  assert.deepEqual(await execute(client([row], fields, { typeParsers: [{ name: "citext" }] }), q, { id: 9007199254740993n, raw: Uint8Array.of(1, 2) }), [decoded]);
  // The statement as Reylo compiled it, the literal and the comment untouched, and its values in `$n` order.
  assert.equal(sent[0]!.sql, "select n, at, iv, nums, flag, '$1.50'::money as price from t -- :x\nwhere id = $1 and raw = $2 and note is not distinct from $3");
  assert.deepEqual(sent[0]!.values, [9007199254740993n, "\\x0102", null]);
  const names = sent[0]!.typeParsers!.map((p) => p.name);
  for (const name of ["numeric", "timestamptz", "interval", "int8", "date", "json", "citext"]) assert.ok(names.includes(name), name);
  // The comment naming the file ends the statement, after every placeholder.
  sent.length = 0;
  await execute(client([], []), { ...q, sqlcommenter: true, source: "queries/q.sql" }, { id: 1, raw: Uint8Array.of(1) });
  assert.equal(sent[0]!.sql, "select n, at, iv, nums, flag, '$1.50'::money as price from t -- :x\nwhere id = $1 and raw = $2 and note is not distinct from $3 /*file='queries%2Fq.sql'*/");
  // A query defined by hand needs no places of its placeholders.
  sent.length = 0;
  await execute(client([], []), { dialect: "postgres", sql: "select $1::int", params: ["id"], text: "select $1::int", order: ["id"] }, { id: 1 });
  assert.deepEqual([sent[0]!.sql, sent[0]!.values], ["select $1::int", [1]]);
  // Positional placeholders out of order bind by their numbers.
  sent.length = 0;
  const positional: QueryModule<"postgres"> = { dialect: "postgres", sql: "select $2::int as b, $1::text as a", params: ["1", "2"] };
  await execute(client([], []), positional, { 1: "x", 2: 7 });
  assert.deepEqual([sent[0]!.sql, sent[0]!.values], ["select $2::int as b, $1::text as a", ["x", 7]]);
  // A query defined by hand, with no kinds: each column by its type's oid.
  assert.deepEqual(await execute(client([{ at: "2026-10-23 05:34:56.123456-07" }], [{ name: "at", dataTypeId: 1184 }]), { dialect: "postgres", sql: "select at from t", params: [] }), [{ at: "2026-10-23T12:34:56.123456Z" }]);
  // A parameter used twice is one value, at `$1` twice.
  sent.length = 0;
  await execute(client([], []), pg, { id: 1, name: "ada" });
  assert.deepEqual([sent[0]!.sql, sent[0]!.values], ["select $1::int as id, $2 as name, $1 as again", [1, "ada"]]);
  // A value the driver converted anyway (a custom driverFactory ignores the query's parsers).
  await assert.rejects(() => execute(client([{ ...row, n: 12345678901234567000 }], fields), q, { id: 1, raw: Uint8Array.of(1) }) as Promise<unknown>, /Column "n" reached Reylo already converted by Slonik's driver \(number\)/);
  // An interceptor that rewrites rows, on a pool or a transaction, is refused before anything runs.
  sent.length = 0;
  const transform = (_ctx: unknown, _query: unknown, r: object) => r;
  for (const on of ["configuration", "clientConfiguration"] as const) {
    for (const hook of ["transformRow", "transformRowAsync"]) {
      const interceptor = { name: "camel", [hook]: hook === "transformRow" ? transform : async (...a: [unknown, unknown, object]) => transform(...a) };
      await assert.rejects(() => execute(client([row], fields, { interceptors: [interceptor] }, on), q, { id: 1, raw: Uint8Array.of(1) }) as Promise<unknown>, /one of its interceptors rewrites every row/);
    }
  }
  assert.equal(sent.length, 0);
  // An interceptor that leaves the rows alone is fine.
  assert.deepEqual(await execute(client([row], fields, { interceptors: [{ name: "log", afterQueryExecution() {} }] }, "clientConfiguration"), q, { id: 9007199254740993n, raw: Uint8Array.of(1, 2) }), [decoded]);
});

test("a client that is not the adapter's is refused where it is wrapped, before any query, naming what the adapter takes and what it was given", async () => {
  let ran = 0;
  const rows = async () => (ran++, { rows: [{ id: "1" }] });
  const refused = (adapter: string, client: unknown, message: RegExp) => assert.throws(() => reyloFor(through((client ?? {}) as object, adapter)), (e: Error) => e instanceof TypeError && message.test(e.message));
  class Kysely { selectFrom() {} executeQuery() {} transaction() {} }
  refused("pg", new Kysely(), /^This reylo\(\) takes a pg Pool or Client, and was given a Kysely\. Import its driver's reylo\(\), such as reylo\/adapters\/pg, and pass the driver's client\.$/);
  // A wrapper with a pool's query(), which would hand back values its driver already converted, and a pool's connect() without its Client.
  refused("pg", { query: rows }, /takes a pg Pool or Client/);
  refused("pg", { query: rows, connect: async () => ({}) }, /takes a pg Pool or Client/);
  // One with a query() and a transaction() of its own: Neon's neon() is a function, with transaction().
  refused("neon", { query: rows, transaction: async () => [] }, /takes Neon's neon\(\) function/);
  refused("neon", async () => (ran++, []), /takes Neon's neon\(\) function/);
  // An unsafe() that is neither postgres.js's, which has typed(), nor Bun.sql's, which has commitDistributed().
  refused("postgres", { unsafe: rows }, /takes a postgres\.js client/);
  refused("bun-sql", { unsafe: rows }, /takes a Bun\.sql client/);
  // Another database's client, and node:sqlite's tag store, whose all() takes templates.
  refused("better-sqlite3", { query: rows }, /takes a better-sqlite3, node:sqlite or bun:sqlite database/);
  refused("sqlite3", new DatabaseSync(":memory:").createTagStore(), /takes a sqlite3 database/);
  // Effect SQL's client, a function whose unsafe() hands back an Effect, which an await never runs.
  refused("pg", Object.assign(() => ({}), { "~effect/sql/SqlClient": "~effect/sql/SqlClient", unsafe: rows }), /was given a Function/);
  assert.throws(() => reyloFor(undefined, "sqlite"), /was given undefined\./);
  assert.throws(() => reyloFor(null, "sqlite"), /was given null\./);
  assert.equal(ran, 0);
  // What runs a query is a query, for the adapter's database.
  const db = new DatabaseSync(":memory:");
  await assert.rejects(async () => on(pgPool(async () => ({ rows: [] }))).run("select 1" as never), /^TypeError: This takes a query, imported from its \.sql file\./);
  assert.throws(() => reyloFor(db, "sqlite").run(defineQuery({ dialect: "postgres", sql: "select 1", params: [], source: "one.sql" })), /^TypeError: one\.sql is written for postgres, and this is a better-sqlite3, node:sqlite or bun:sqlite database\./);
});

test("sql.js before 1.17.0, which binds a BigInt as its text and gives an error no code, is refused before the statement runs, once the database has said which it does", () => {
  const preparedSql: string[] = [];
  const sqljs = {
    prepare: (sql: string) => (preparedSql.push(sql), { bind() {}, step: () => true, get: () => ["text"], free() {} }),
    exec() {},
    run() {},
    getRowsModified() {},
  };
  const one = defineQuery<{}, unknown, "many", "sqlite">({ dialect: "sqlite", sql: "select 1", params: [] });
  for (let i = 0; i < 2; i++) assert.throws(() => on(sqljs).run(one), /This sql\.js binds a BigInt as its text and throws SQLite's errors with no code: Reylo takes sql\.js 1\.17\.0 or later\./);
  assert.deepEqual(preparedSql, ["select typeof(?)"], "the database is asked once, and the statement never prepared");
});

test("postgres.js: a wrapper that kept its typed() is told by its query, which has no raw()", async () => {
  const kept = { typed: (value: unknown) => value, unsafe: async () => [] };
  await assert.rejects(() => execute(kept, pg, { id: 1, name: "ada" }) as Promise<unknown>, /its unsafe\(\) returns no postgres\.js query/);
});

test("a Drizzle database or transaction runs on the driver client its session keeps", async () => {
  // Drizzle's database and transaction objects: select() beside a session holding the dialect and the client.
  const drizzle = <C>(client: C) => ({ $client: client, select() {}, execute() {}, session: { dialect: {}, client } });
  const seen: unknown[][] = [];
  const pgClient = pgPool(async (_: string, values: unknown[]) => (seen.push(values), { rows: [row] }));
  assert.deepEqual(await execute(drizzle(pgClient) as never, pg, { id: 1, name: "ada" }), [row]);
  const mysqlPool = mysql2Pool((_, values) => (seen.push(values), [row]));
  assert.deepEqual(await execute(drizzle(mysqlPool) as never, my, { id: 1, name: "ada" }), [row]);
  assert.deepEqual(seen, [[1, "ada"], [1, "ada", 1]]);
  const db = new DatabaseSync(":memory:");
  assert.deepEqual(executeSync(drizzle(db) as never, lite, { id: 1, name: "ada" }), [row]);
  // drizzle-orm/durable-sqlite keeps the Durable Object's storage, ctx.storage, whose SQL storage is its sql.
  const storage = { sql: durableObjectSql(new DatabaseSync(":memory:")), transactionSync: (fn: () => unknown) => fn() };
  assert.deepEqual(executeSync(drizzle(storage) as never, lite, { id: 1, name: "ada" }), [row]);
  assert.deepEqual(await execute(drizzle(storage) as never, lite, { id: 1, name: "ada" }), [row]);
  // Inside a libSQL transaction the session keeps the base client on client and the transaction on tx.
  const libsql = (name: string) => ({ executeMultiple: async () => {}, execute: async () => (seen.push([name]), { rows: [row], columns: ["id", "name", "again"], columnTypes: [] }), batch: async () => [], transaction: async () => {} });
  const tx = { select() {}, session: { dialect: {}, client: libsql("base"), tx: { ...libsql("tx"), commit: async () => {}, rollback: async () => {} } } };
  await execute(tx as never, lite, { id: 1, name: "ada" });
  assert.deepEqual(seen.at(-1), ["tx"]);
});

// A Knex instance over a table `users (id, name)` holding (1, 'Ada'), checked as `run` takes it:
// the instance runs on a connection its pool lends and gets back, and a transaction or savepoint on
// the transaction's own, which a finished transaction no longer has.
async function knexRuns(db: any, dialect: "postgres" | "mysql" | "sqlite") {
  const pick: QueryModule = { dialect, sql: `select id, name from users where id = ${dialect === "postgres" ? ":id::int" : ":id"}`, params: ["id"] };
  const add: QueryModule = { dialect, sql: "insert into users (id, name) values (:id, :name)", params: ["id", "name"] };
  const ids: QueryModule = { dialect, sql: "select id from users order by id", params: [] };
  assert.deepEqual(plain((await execute(db, pick, { id: 1 })) as object[]), [{ id: 1, name: "Ada" }]);
  assert.deepEqual(plain((await execute(db, pick, { id: 1 })) as object[]), [{ id: 1, name: "Ada" }]);
  assert.equal(db.client.pool.numUsed(), 0);
  // Inside a transaction, a row Knex wrote is there, and the rollback takes Reylo's writes with it.
  await assert.rejects(
    db.transaction(async (trx: any) => {
      await trx("users").insert({ id: 2, name: "Grace" });
      assert.deepEqual(plain((await execute(trx, pick, { id: 2 })) as object[]), [{ id: 2, name: "Grace" }]);
      await execute(trx, add, { id: 3, name: "Hopper" });
      await trx.transaction((sp: any) => execute(sp, add, { id: 4, name: "Lovelace" }));
      assert.deepEqual(plain((await execute(trx, ids)) as object[]), [{ id: 1 }, { id: 2 }, { id: 3 }, { id: 4 }]);
      throw new Error("roll back");
    }),
    /roll back/,
  );
  assert.deepEqual(plain((await execute(db, ids)) as object[]), [{ id: 1 }]);
  let finished: unknown;
  await db.transaction(async (trx: unknown) => void (finished = trx));
  await assert.rejects(() => execute(finished as never, pick, { id: 1 }) as Promise<unknown>, /^Error: This Knex transaction has committed or rolled back, and its connection is back in the pool\./);
  // Knex's types cannot say which database an instance is for, so the run time does.
  const other = dialect === "sqlite" ? "postgres" : "sqlite";
  await assert.rejects(() => execute(db, { ...pick, dialect: other }) as Promise<unknown>, new RegExp(`^TypeError: This query is written for ${other}, and this is a Knex instance over ${db.client.driverName}\\.`));
  assert.equal(db.client.pool.numUsed(), 0);
}

test("Knex: an instance over a driver Reylo does not read is refused before it lends a connection", async () => {
  // Knex's instance: a function with raw() and transaction(), whose client names its driver (knex 3.3.0's lib/dialects/mysql/index.js).
  for (const driverName of ["mysql", "pgnative", "cockroachdb", "mssql"]) {
    let acquired = 0;
    const knex = Object.assign(() => {}, { raw() {}, transaction() {}, client: { driverName, acquireConnection: async () => void acquired++, releaseConnection: async () => {} } });
    assert.throws(() => reyloFor(through(knex, "knex")), new RegExp(`^TypeError: This reylo\\(\\) takes a Knex instance over pg, mysql2, mariadb, better-sqlite3, sqlite3, and was given one over ${driverName}\\.`));
    assert.equal(acquired, 0);
  }
});

test("pg's native client, a pool of them and pg-promise over them are refused, since they ignore a query's types", async () => {
  // pg 8.23's lib/native/client.js: a function constructor whose instance keeps the binding on native, with
  // getTypeParser and _hasActiveQuery on its prototype; pg-pool keeps the constructor on the pool's Client.
  let queried = 0;
  function NativeClient(this: { native: object }) {
    this.native = {};
  }
  NativeClient.prototype.query = async () => (queried++, { rows: [row], fields: [] });
  NativeClient.prototype.getTypeParser = () => (x: string) => x;
  NativeClient.prototype._hasActiveQuery = () => false;
  const client = new (NativeClient as unknown as new () => object)();
  const pool = { Client: NativeClient, connect: async () => client, query: async () => (queried++, { rows: [row], fields: [] }) };
  // pg-promise's database, initialized with pgNative: true (pg-promise 12's lib/main.js), which runs on pg.native.
  const pgp = { manyOrNone: async () => [], query: async () => (queried++, [row]), result: async () => (queried++, { rows: [row], fields: [] }), $config: { options: { pgNative: true } } };
  for (const c of [client, pool, pgp]) await assert.rejects(() => execute(c as never, pg, { id: 1, name: "ada" }) as Promise<unknown>, /^TypeError: Reylo reads each value from the server.s text, and this pg client gives none: it is pg-native/);
  assert.equal(queried, 0);
});

const knexLive = !existsSync(join(DRIVERS, "knex")) ? "lab/drivers is not installed" : false;

test("Knex: an instance or transaction over better-sqlite3 or sqlite3 runs on its connection, which answers through a promise", { skip: knexLive }, async () => {
  const knex = driver("knex");
  for (const client of ["better-sqlite3", "sqlite3"]) {
    const db = knex({ client, connection: { filename: ":memory:" }, useNullAsDefault: true });
    try {
      await db.raw("create table users (id integer primary key, name text not null)");
      await db("users").insert({ id: 1, name: "Ada" });
      await knexRuns(db, "sqlite");
      const rows = execute(db, lite, { id: 1, name: "ada" });
      assert.ok(rows instanceof Promise);
      assert.deepEqual(plain(await rows), [row]);
    } finally {
      await db.destroy();
    }
  }
});

test("Knex: an instance or transaction over pg runs on its connection", { skip: pgLive || knexLive }, async () => {
  const own = await postgresDatabase("reylo_execute_knex", "create table users (id int primary key, name text not null); insert into users values (1, 'Ada')");
  const db = driver("knex")({ client: "pg", connection: own.url, pool: { min: 0, max: 2 } });
  try {
    await knexRuns(db, "postgres");
  } finally {
    await db.destroy();
    await own.drop();
  }
});

test("Knex: an instance or transaction over mysql2 or mariadb runs on its connection", { skip: mysqlLive || knexLive }, async () => {
  const own = await mysqlDatabase("reylo_execute_knex", "create table users (id int primary key, name text not null); insert into users values (1, 'Ada')");
  const u = new URL(MYSQL!);
  const connection = { host: u.hostname, port: Number(u.port), user: decodeURIComponent(u.username) || "root", password: decodeURIComponent(u.password), database: new URL(own.url).pathname.slice(1) };
  try {
    for (const client of ["mysql2", "mariadb"]) {
      const db = driver("knex")({ client, connection, pool: { min: 0, max: 2 } });
      try {
        await knexRuns(db, "mysql");
      } finally {
        await db.destroy();
      }
    }
  } finally {
    await own.drop();
  }
});

test("positional placeholders take an object keyed by number, bound by number on every dialect", async () => {
  const seen: [string, unknown[]][] = [];
  const pgClient = pgPool(async (text: string, values: unknown[]) => (seen.push([text, values]), { rows: [] }));
  const mysqlPool = mysql2Pool((text, values) => (seen.push([text, values]), []));
  const d1 = { batch: async () => [], prepare: (text: string) => ({ first: async () => null, bind: (...values: unknown[]) => (seen.push([text, values]), { all: async () => ({ results: [] }) }) }) };
  const positional: Record<string, QueryModule> = {
    postgres: { dialect: "postgres", sql: "select $2::text as name, $1::int as id", params: ["1", "2"] },
    mysql: { dialect: "mysql", sql: "select ? as id, ? as name", params: ["1", "2"] },
    sqlite: { dialect: "sqlite", sql: "select ?1 as id, ?2 as name, ?1 as again", params: ["1", "2"] },
  };
  for (const [client, dialect] of [[pgClient, "postgres"], [mysqlPool, "mysql"], [d1, "sqlite"]] as const) await execute(client as never, positional[dialect]!, { 1: 1, 2: "ada" });
  assert.deepEqual(seen, [
    ["select $2::text as name, $1::int as id", [1, "ada"]],
    ["select ? as id, ? as name", [1, "ada"]],
    ["select ? as id, ? as name, ? as again", [1, "ada", 1]],
  ]);
  // The mapper's rewritten statement binds by `order`, which names params.
  const unsafe: unknown[][] = [];
  await execute(postgresJsSql((_, values) => void unsafe.push(values)), { ...pg, text: "select $1, $2, $1", order: ["name", "id", "name"] }, { id: 1, name: "ada" });
  assert.deepEqual(unsafe, [["ada", 1, "ada"]]);
});

test("an array of parameters is refused before anything runs, with a TypeError that says to pass an object", async () => {
  const calls: unknown[] = [];
  const client = postgresJsSql((...args: unknown[]) => void calls.push(args));
  const named = /^TypeError: The parameters are one object, keyed by name: \{ id: \.\.\., name: \.\.\. \}\.$/;
  const refused = (re: RegExp) => (e: Error) => e instanceof TypeError && re.test(String(e));
  await assert.rejects(() => execute(client, pg, [1, "ada"] as never) as Promise<unknown>, refused(named));
  const positional: QueryModule<"postgres"> = { dialect: "postgres", sql: "select $1::int, $2::text", params: ["1", "2"] };
  await assert.rejects(() => execute(client, positional, [1, "ada"] as never) as Promise<unknown>, refused(/keyed by name: \{ 1: \.\.\., 2: \.\.\. \}\.$/));
  await assert.rejects(() => execute(client, pg, "ada" as never) as Promise<unknown>, refused(named));
  await assert.rejects(() => execute(client, pg, null as never) as Promise<unknown>, refused(named));
  assert.deepEqual(calls, []);
  // On a synchronous SQLite client the TypeError is thrown.
  const db = new DatabaseSync(":memory:");
  assert.throws(() => execute(db, lite, [1, "ada"] as never), refused(named));
  assert.throws(() => execute(db, { dialect: "sqlite", sql: "select 1", params: [] }, [] as never), refused(/^TypeError: The parameters are one object/));
  // The types refuse it too.
  const q = defineQuery<{ id: number; name: string }, { id: number; name: string; again: number }, "one", "sqlite">({ dialect: "sqlite", ...handWritten(lite.sql, "sqlite"), cardinality: "one" });
  // @ts-expect-error the parameters are an object, never an array
  assert.throws(() => onSync(db).run(q, [1, "ada"]), refused(named));
  // @ts-expect-error the parameters are an object, never an array
  assert.throws(() => onSync(db).try(q, [1, "ada"]), refused(named));
  assert.deepEqual({ ...(on(db).run(q, { id: 1, name: "ada" }) as object) }, row);
  const p = defineQuery<{ 1: number; 2: string }, { id: number }, "one", "postgres">({ dialect: "postgres", sql: positional.sql, params: positional.params, cardinality: "one" });
  // @ts-expect-error positional placeholders take an object keyed by number
  await assert.rejects(() => on(client).run(p, [1, "ada"]), refused(/keyed by name: \{ 1: \.\.\., 2: \.\.\. \}\./));
  db.close();
});

test("on a synchronous client the value comes back at once and an error is thrown, so the driver's own transaction(fn) rolls back", () => {
  const db = new DatabaseSync(":memory:");
  db.exec("create table users (id integer primary key, email text unique)");
  const insert = defineQuery<{ email: string }, { id: number }, "one", "sqlite">({ dialect: "sqlite", ...handWritten("insert into users (email) values (:email) returning id", "sqlite"), cardinality: "one" });
  const count = defineQuery<{}, { n: number }, "one", "sqlite">({ dialect: "sqlite", sql: "select count(*) as n from users", params: [], cardinality: "one" });
  // better-sqlite3's and bun:sqlite's transaction(fn): BEGIN, the function, then COMMIT, or ROLLBACK if it throws.
  const transaction = (fn: () => void) => {
    db.exec("begin");
    try {
      fn();
      db.exec("commit");
    } catch (e) {
      db.exec("rollback");
      throw e;
    }
  };
  const first = onSync(db).run(insert, { email: "ada@example.com" });
  assert.equal(first.id, 1);
  assert.throws(() => transaction(() => {
    on(db).run(insert, { email: "bo@example.com" });
    on(db).run(insert, { email: "ada@example.com" }); // the unique constraint fails here
  }), /UNIQUE constraint failed/);
  assert.equal(onSync(db).run(count).n, 1, "the transaction's first insert was rolled back");
  const none = defineQuery<{}, unknown, "one", "sqlite">({ dialect: "sqlite", sql: "select 1 where 0", params: [], cardinality: "one" });
  assert.throws(() => on(db).run(none), /Expected exactly one row, got 0/);
});

test("on an asynchronous client every failure is a rejection, never a throw", async () => {
  const q = defineQuery<{ id: number }, { id: number }, "maybeOne", "postgres">({ dialect: "postgres", ...handWritten("select :id::int as id", "postgres"), cardinality: "maybeOne" });
  const two = pgPool(async () => ({ rows: [{ id: 1 }, { id: 2 }] }));
  let returned: unknown;
  assert.doesNotThrow(() => void (returned = on(two).run(q, { id: 1 })));
  await assert.rejects(returned as Promise<unknown>, /Expected at most one row, got 2/);
  // A client no adapter takes is refused where it is wrapped, before any query.
  assert.throws(() => on({} as never).run(q, { id: 1 }), TypeError);
  assert.deepEqual(await on(pgPool(async () => ({ rows: [] }))).run(q, { id: 1 }), null);
});

test("a query's source names its file, and Reylo's own errors about the query start with it", async () => {
  const db = new DatabaseSync(":memory:");
  db.exec("create table users (id integer primary key, email text unique)");
  const one = defineQuery<{}, unknown, "one", "sqlite">({ dialect: "sqlite", sql: "select 1 where 0", params: [], cardinality: "one", source: "queries/none.sql" });
  assert.equal(one.source, "queries/none.sql");
  assert.throws(() => on(db).run(one), /^Error: queries\/none\.sql: Expected exactly one row, got 0$/m);
  // A parameter's value, the stack's first line named too.
  const at = defineQuery<{ at: string }, unknown, "many", "postgres">({ dialect: "postgres", ...handWritten("select :at::timestamptz as at", "postgres"), inputs: { at: { type: pgType("timestamptz") } }, source: "at.sql" });
  const rejected = await on(pgPool(async () => ({ rows: [] }))).run(at, { at: "2026-10-12 19:06:48" }).then(() => undefined, (e: Error) => e);
  assert.ok(rejected instanceof TypeError);
  assert.match(rejected.message, /^at\.sql: Parameter "at" is a timestamptz/);
  assert.match(rejected.stack!, /^TypeError: at\.sql: Parameter "at"/);
  const dated = await on(pgPool(async () => ({ rows: [] }))).run(at, { at: new Date() as never }).then(() => undefined, (e: Error) => e);
  assert.match(dated!.stack!, /^TypeError: at\.sql: Parameter "at" is a timestamptz, which takes the instant as a string/);
  // A column's value Reylo cannot give its kind.
  const truth = defineQuery<{}, unknown, "many", "sqlite">({ dialect: "sqlite", sql: "select 2 as b", params: [], columns: [["b", "bool"]], source: "truth.sql" });
  assert.throws(() => on(db).run(truth), (e: Error) => e instanceof TypeError && /^truth\.sql: Column "b" is a boolean/.test(e.message));
  // The driver's own error passes through as it is.
  const insert = defineQuery<{ email: string }, unknown, "none", "sqlite">({ dialect: "sqlite", ...handWritten("insert into users (email) values (:email)", "sqlite"), cardinality: "none", source: "insert.sql" });
  on(db).run(insert, { email: "ada@example.com" });
  assert.throws(() => on(db).run(insert, { email: "ada@example.com" }), (e: Error) => /^UNIQUE constraint failed/.test(e.message));
  // A query defined by hand, with no file, keeps its messages as they are.
  const bare = defineQuery<{}, unknown, "one", "sqlite">({ dialect: "sqlite", sql: "select 1 where 0", params: [], cardinality: "one" });
  assert.equal(bare.source, undefined);
  assert.throws(() => on(db).run(bare), { message: "Expected exactly one row, got 0" });
});

// A SQLite-backed Durable Object's ctx.storage.sql, as workerd's answers
// (lab/driver-matrix/probes/durable-object.mjs): exec() runs at once and returns a cursor; a BigInt
// binding throws; an INTEGER comes back as a number, rounded past 2^53; a BLOB as an ArrayBuffer;
// a statement with only comments after its `;` is refused as an empty one.
function durableObjectSql(db: DatabaseSync) {
  return {
    exec(sql: string, ...bindings: unknown[]) {
      const tail = sql.slice(sql.lastIndexOf(";") + 1);
      if (tail.trim() !== "" && tail.replace(/--[^\n]*|\/\*[\s\S]*?(\*\/|$)/g, "").trim() === "") throw new Error("SQL code did not contain a statement.");
      if (bindings.some((b) => typeof b === "bigint")) throw new TypeError("Cannot convert a BigInt value to a number");
      const st = db.prepare(sql);
      st.setReadBigInts(true);
      const rows = st.all(...(bindings as never[])).map((row) =>
        Object.fromEntries(Object.entries(row).map(([k, v]) => [k, typeof v === "bigint" ? Number(v) : v instanceof Uint8Array ? v.slice().buffer : v])),
      );
      return { toArray: () => rows, columnNames: rows.length ? Object.keys(rows[0]!) : [] };
    },
    get databaseSize() {
      return 4096;
    },
  };
}

test("a Durable Object's ctx.storage: its values given their kinds", async () => {
  const db = new DatabaseSync(":memory:");
  db.exec("create table items (id integer primary key, n integer, big bigint, data blob, flag boolean, doc json)");
  const storage = { sql: durableObjectSql(db), transactionSync: (f: () => unknown) => f() };
  const insert = defineQuery<{ n: bigint; big: bigint; data: Uint8Array; flag: boolean; doc: unknown }, { id: number }, "one", "sqlite">({
    dialect: "sqlite",
    ...handWritten("insert into items (n, big, data, flag, doc) values (:n, :big, :data, :flag, :doc) returning id", "sqlite"),
    cardinality: "one",
    inputs: { big: { type: liteType("int8") } },
    columns: [["id", "int"]],
  });
  const select = defineQuery<{ id: number }, unknown, "one", "sqlite">({
    dialect: "sqlite",
    ...handWritten("select n, big, data, flag, doc from items where id = :id", "sqlite"),
    cardinality: "one",
    columns: [["n", "int"], ["big", "int8"], ["data", "bytes"], ["flag", "bool"], ["doc", "json"]],
  });
  // A BigInt a number holds goes as that number; one past 2^53 to a BIGINT column as its digits.
  const { id } = onSync(storage).run(insert, { n: 5n, big: 2n ** 53n + 1n, data: new Uint8Array([1, 2]), flag: true, doc: '{"a":1}' });
  assert.equal(id, 1);
  assert.deepEqual({ ...db.prepare("select n, cast(big as text) as big, typeof(big) as t, flag from items").get() }, { n: 5, big: "9007199254740993", t: "integer", flag: 1 });
  // Read back, that BIGINT comes as a rounded number, which Reylo refuses rather than return.
  assert.throws(() => on(storage).run(select, { id }), /Column "big" is a 64-bit integer, and the driver already rounded its value/);
  const second = await on(storage).run(insert, { n: 6n, big: 7n, data: new Uint8Array([3]), flag: false, doc: "[]" });
  assert.deepEqual(await on(storage).run(select, second), { n: 6, big: 7n, data: new Uint8Array([3]), flag: false, doc: [] });
  assert.deepEqual(on(storage).run(select, second), { n: 6, big: 7n, data: new Uint8Array([3]), flag: false, doc: [] });
  // A BigInt past 2^53 anywhere else is refused before it reaches exec().
  assert.throws(() => on(storage).run(insert, { n: 2n ** 53n, big: 1n, data: new Uint8Array(), flag: true, doc: "1" }), /^TypeError: Parameter "n" is 9007199254740992, past 2\^53 - 1, where a number stops being exact, and A Durable Object's SQL storage binds no BigInt/);
  // A comment after the statement's `;`, which the storage refuses as an empty statement, is left out.
  const noted = defineQuery<{ id: number }, unknown, "one", "sqlite">({
    dialect: "sqlite",
    ...handWritten("select n from items where id = :id; -- the first", "sqlite"),
    cardinality: "one",
    columns: [["n", "int"]],
  });
  assert.deepEqual(on(storage).run(noted, second), { n: 6 });
  // A write without returning gives no rows.
  const touch = defineQuery<{}, unknown, "none", "sqlite">({ dialect: "sqlite", sql: "update items set n = n + 1", params: [], cardinality: "none" });
  assert.equal(on(storage).run(touch), undefined);
  assert.equal((db.prepare("select sum(n) as s from items").get() as { s: number }).s, 13);
});

