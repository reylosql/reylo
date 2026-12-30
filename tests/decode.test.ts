import { test } from "node:test";
import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import { execute, type QueryModule } from "./run.ts";
import { bunSql, pgPool as textPool } from "./stand-ins.ts";
import { arrayReader } from "../src/postgres-values.ts";
import type { EngineType } from "../src/engine-type.ts";
import { jsonNumbers } from "../src/render.ts";
import { readsExactly, type Columns } from "../src/values.ts";
import { checked } from "./descriptors.ts";

// Fakes of the Postgres drivers that decode as the real ones do (checked against
// lab/drivers/node_modules and wiki/driver-decoding/spike/postgres.md): a result asks a types
// table (the query's own, else the client's) for one parser per field and applies it to the
// field's text. The app's own parsers are hostile here: an int8 its text, a timestamptz tagged,
// an interval an object, an enum upper-cased. Reylo's rows must not see any of them.
type Parser = (text: string) => unknown;
function noParse(x: string) {
  return String(x);
}
const parseArray = (text: string, element: Parser): unknown => arrayReader(element, ",", Infinity)(text, "", undefined);
const appTable: Record<number, Parser> = {
  20: (x) => x,
  23: (x) => parseInt(x, 10),
  1184: (x) => `app:${x}`,
  1186: (x) => ({ interval: x }),
  1231: (x) => parseArray(x, parseFloat),
};
const appTypes = { getTypeParser: (oid: number) => appTable[oid] ?? noParse };

// Oids the database created: an enum and its array, a domain's array, a row type's array, the
// array of a type whose delimiter is not a comma (PostGIS's geometry), pgvector's vector and an
// hstore and their arrays, and a type created after Reylo first read the catalog.
const ROLE_ARR = 70000, ROLE = 70001, POSINT_ARR = 70010, POSINT = 70011, PAIR_ARR = 70020, PAIR = 70021, LATE_ARR = 70030, LATE = 70031, SHAPE_ARR = 70040, SHAPE = 70041, VEC_ARR = 70050, VEC = 70051, HSTORE_ARR = 70060, HSTORE = 70061;
const COLUMNS: [string, number, string | null][] = [
  ["roles", ROLE_ARR, "{admin,member,NULL}"],
  ["role", ROLE, "admin"],
  ["names", 1003, "{a,b}"],
  ["posints", POSINT_ARR, "{1,2}"],
  ["pairs", PAIR_ARR, '{"(1,x)"}'],
  ["span", 1186, "1 year 2 mons"],
  ["spans", 1187, '{"1 day","02:00:00"}'],
  ["amounts", 1231, "{1.5,12345678901234567890.1}"],
  ["ints", 1007, "{1,NULL}"],
  ["ids", 6442, "{1,18446744073709551615}"],
  ["databases", 6491, "{postgres}"],
  ["big", 20, "9007199254740993"],
  ["at", 1184, "2024-01-15 10:30:00.123456+02"],
  ["wall", 1114, "2024-01-15 10:30:00.123456"],
  ["day", 1082, "2024-01-15"],
  ["doc", 3802, '{"a":[1,2]}'],
  ["bytes", 17, "\\x0102ff"],
  ["flag", 16, "t"],
  ["boxes", 1020, "{(1,1),(0,0);(2,2),(1,1)}"],
  ["shapes", SHAPE_ARR, "{0101:NULL:0102}"],
  ["embedding", VEC, "[1,2.5,-3,1e-07]"],
  ["embeddings", VEC_ARR, '{"[1,2]",NULL,"[3]"}'],
  ["prefs", HSTORE, String.raw`"a"=>"1", "b c"=>NULL, "q\""=>"\\"`],
  ["history", HSTORE_ARR, String.raw`{"\"a\"=>\"1\"",NULL,""}`],
  ["nothing", ROLE_ARR, null],
];
/** What Reylo returns for each column: src/values.ts. */
const declared = {
  roles: ["admin", "member", null],
  role: "admin",
  names: ["a", "b"],
  posints: [1, 2],
  pairs: '{"(1,x)"}',
  span: "P1Y2M",
  spans: ["P1D", "PT2H"],
  amounts: ["1.5", "12345678901234567890.1"],
  ints: [1, null],
  ids: ["1", "18446744073709551615"],
  databases: ["postgres"],
  big: 9007199254740993n,
  at: "2024-01-15T08:30:00.123456Z",
  wall: "2024-01-15T10:30:00.123456",
  day: "2024-01-15",
  doc: { a: [1, 2] },
  bytes: Uint8Array.from([1, 2, 255]),
  flag: true,
  boxes: [{ high: { x: 1, y: 1 }, low: { x: 0, y: 0 } }, { high: { x: 2, y: 2 }, low: { x: 1, y: 1 } }],
  shapes: ["0101", null, "0102"],
  embedding: [1, 2.5, -3, 1e-7],
  embeddings: [[1, 2], null, [3]],
  prefs: { a: "1", "b c": null, 'q"': "\\" },
  history: [{ a: "1" }, null, {}],
  nothing: null,
};
/** The module's columns for the same statement, as a build step writes them (src/loader.ts). */
const columns: Columns = [
  ["roles", "text[]"], ["role", "text"], ["names", "text[]"], ["posints", "int[]"], ["pairs", "text"], ["span", "interval"], ["spans", "interval[]"], ["amounts", "decimal[]"], ["ints", "int[]"], ["ids", "text[]"], ["databases", "text[]"],
  ["big", "int8"], ["at", "timestamptz"], ["wall", "timestamp"], ["day", "date"], ["doc", "json"], ["bytes", "bytes"], ["flag", "bool"], ["boxes", "box[]", ";"], ["shapes", "text[]", ":"], ["embedding", "vector"], ["embeddings", "vector[]"], ["prefs", "hstore"], ["history", "hstore[]"], ["nothing", "text[]"],
];

// The catalog, as src/postgres-live.ts reads it: [array oid, element's base oid, a row type's array (kept as
// text), delimiter, element oid, base type's name], for a type or an array type it asks about.
function database() {
  const db = {
    types: [
      [ROLE_ARR, ROLE, false, ",", ROLE, "role"],
      [POSINT_ARR, 23, false, ",", POSINT, "int4"],
      [PAIR_ARR, PAIR, true, ",", PAIR, "pair"],
      [SHAPE_ARR, SHAPE, false, ":", SHAPE, "geometry"],
      [VEC_ARR, VEC, false, ",", VEC, "vector"],
      [HSTORE_ARR, HSTORE, false, ",", HSTORE, "hstore"],
    ] as [number, number, boolean, string, number, string][],
    catalogQueries: [] as string[],
    late() {
      db.types.push([LATE_ARR, LATE, false, ",", LATE, "late"]);
    },
    answer(text: string): { fields: { name: string; dataTypeID: number }[]; raw: (string | null)[][] } {
      if (text.includes("pg_catalog.pg_type")) {
        db.catalogQueries.push(text);
        const wanted = /any\('\{([\d,]+)\}'/.exec(text)![1]!.split(",").map(Number);
        // An array oid asked about also brings the array type's own row after its element's, as a
        // query matching every requested oid would return it.
        const rows = db.types
          .flatMap(([array, base, isText, delim, element, name]) => [
            ...(wanted.includes(array) || wanted.includes(element) ? [[array, base, isText, delim, element, name]] : []),
            ...(wanted.includes(array) ? [[0, array, true, ",", array, `_${name}`]] : []),
          ])
          .map((row) => row.map(String));
        return { fields: [0, 1, 2, 3, 4, 5].map((i) => ({ name: `c${i}`, dataTypeID: 25 })), raw: rows };
      }
      const cols = [...COLUMNS];
      if (text.includes("late")) cols.push(["lates", LATE_ARR, "{x,y}"], ["late", LATE, "x"]);
      return { fields: cols.map(([name, dataTypeID]) => ({ name, dataTypeID })), raw: [cols.map(([, , v]) => v)] };
    },
  };
  return db;
}
type Db = ReturnType<typeof database>;

/** Rows compared by value, binary data by its bytes (a Buffer is a Uint8Array, with its own prototype). */
const bytes = (v: unknown): unknown => (v instanceof Uint8Array ? { bytes: [...v] } : Array.isArray(v) ? v.map(bytes) : v !== null && typeof v === "object" && !(v instanceof Date) ? Object.fromEntries(Object.entries(v).map(([k, x]) => [k, bytes(x)])) : v);
const same = (actual: unknown, expected: unknown) => assert.deepEqual(bytes(actual), bytes(expected));

type Config = { text: string; values?: unknown[]; types?: { getTypeParser(oid: number, format?: string): Parser }; rowMode?: string };

/** pg's Client: a query's own table, else the client's setTypeParser over the app's global table. */
function pgClient(db: Db, options: { binary?: boolean } = {}) {
  const overrides: Record<number, Parser> = {};
  const client = Object.assign(new EventEmitter(), {
    binary: options.binary ?? false,
    calls: [] as unknown[],
    setTypeParser: (oid: number, fn: Parser) => void (overrides[oid] = fn),
    getTypeParser: (oid: number, _format?: string) => overrides[oid] ?? appTypes.getTypeParser(oid),
    async query(config: string | Config, values?: unknown[]) {
      client.calls.push(config);
      const c: Config = typeof config === "string" ? { text: config, ...(values ? { values } : {}) } : config;
      const types = c.types ?? client;
      const answer = db.answer(c.text);
      const parsers = answer.fields.map((f) => types.getTypeParser(f.dataTypeID, client.binary ? "binary" : "text"));
      const rows = answer.raw.map((raw) => {
        const values = raw.map((v, i) => (v === null ? null : parsers[i]!(v)));
        return c.rowMode === "array" ? values : Object.fromEntries(answer.fields.map((f, i) => [f.name, values[i]]));
      });
      return { fields: answer.fields, rows };
    },
  });
  return client;
}

const probe: QueryModule<"postgres"> = { dialect: "postgres", sql: "select * from probe where id = :id", params: ["id"] };
const built: QueryModule<"postgres"> = { ...probe, columns };
const bare: QueryModule<"postgres"> = { dialect: "postgres", sql: "select t.* from probe t", params: [] };
const lateProbe: QueryModule<"postgres"> = { dialect: "postgres", sql: "select *, late from probe where id = :id", params: ["id"] };

test("Bun.sql: a row value, a geometric type, a range and a MySQL SET are their text, which Reylo reads by the module's kinds", async () => {
  const row = { pair: "(1,x)", pt: "(1.5,-2)", boxes: "{(3,4),(1,2)}", seats: "[1,5)", many: "{[1,3)}", tags: "a,c", name: "(not,a,row)" };
  const kinds: Columns = [["pair", '(["a","int"],["b","text"])'], ["pt", "point"], ["boxes", "box[]", ";"], ["seats", "range:int"], ["many", "multirange:int8"], ["tags", "set"], ["name", "text"]];
  const { tags: _, ...pg } = row;
  assert.deepEqual(await execute(bunSql("mysql", () => [{ tags: row.tags }]), { dialect: "mysql", sql: "select tags from t", params: [], columns: [["tags", "set"]] }), [{ tags: new Set(["a", "c"]) }]);
  assert.deepEqual(await execute(bunSql("postgres", () => [pg]), { ...bare, columns: kinds.filter(([name]) => name !== "tags") }), [{
    pair: { a: 1, b: "x" },
    pt: { x: 1.5, y: -2 },
    boxes: [{ high: { x: 3, y: 4 }, low: { x: 1, y: 2 } }],
    seats: { lower: 1, upper: 5, bounds: "[)" },
    many: [{ lower: 1n, upper: 3n, bounds: "[)" }],
    name: "(not,a,row)",
  }]);
});

/** Bun.sql over MySQL, whose rows come with the `columns` Bun 1.4.4 and later describe, which no row lists. */
function bunMysql(row: Record<string, unknown>, columns?: object[]) {
  const described = (rows: unknown[]) => Promise.resolve(columns ? Object.defineProperty(rows, "columns", { value: columns }) : rows);
  return { ...bunSql("mysql", () => []), unsafe: () => Object.assign(described([{ ...row }]), { values: () => described([Object.values(row)]) }) };
}

test("Bun.sql on MySQL: the result's column type tells a BIGINT's digits from a DECIMAL's, and its length a DATETIME's fraction digits", async () => {
  const q: QueryModule<"mysql"> = { dialect: "mysql", sql: "select * from t", params: [], columns: [["n", "int8|decimal"], ["d", "int8|decimal"], ["at", "timestamp"], ["at3", "timestamp"], ["at0", "timestamp"], ["zero", "timestamp"]] };
  const row = () => ({ n: "12", d: "12", at: new Date("2026-01-02T03:04:05.5Z"), at3: new Date("2026-01-02T03:04:05Z"), at0: new Date("2026-01-02T03:04:05Z"), zero: new Date("2026-01-02T03:04:05Z") });
  const columns = [
    { name: "n", type: 8, table: "", length: 21, flags: 128 },
    { name: "d", type: 246, table: "", length: 11, flags: 128 },
    { name: "at", type: 12, table: "", length: 26, flags: 128 },
    { name: "at3", type: 7, table: "t", length: 23, flags: 128 },
    { name: "at0", type: 12, table: "", length: 19, flags: 128 },
    { name: "zero", type: 12, table: "", length: 26, flags: 128 },
  ];
  assert.deepEqual(await execute(bunMysql(row(), columns), q), [{ n: 12n, d: "12", at: "2026-01-02T03:04:05.500000", at3: "2026-01-02T03:04:05.000", at0: "2026-01-02T03:04:05", zero: "2026-01-02T03:04:05.000000" }]);
  // Before Bun 1.4.4, which describes no columns: digits without a point are a BIGINT's, and the fraction is what the Date kept.
  assert.deepEqual(await execute(bunMysql(row()), q), [{ n: 12n, d: 12n, at: "2026-01-02T03:04:05.5", at3: "2026-01-02T03:04:05", at0: "2026-01-02T03:04:05", zero: "2026-01-02T03:04:05" }]);
  // A table whose columns are in another order than the one the query was built against: each column's type is the one of its name.
  assert.deepEqual(await execute(bunMysql(Object.fromEntries(Object.entries(row()).reverse()), [...columns].reverse()), q), [{ n: 12n, d: "12", at: "2026-01-02T03:04:05.500000", at3: "2026-01-02T03:04:05.000", at0: "2026-01-02T03:04:05", zero: "2026-01-02T03:04:05.000000" }]);
});

test("Bun.sql on MySQL: a query defined by hand reads each column by the type the result describes, as on the other drivers", async () => {
  const row = { big: "9007199254740993", day: new Date("2026-01-02T00:00:00Z"), at: new Date("2026-01-02T03:04:05Z"), price: "12", n: 3 };
  const columns = [
    { name: "big", type: 8, table: "t", length: 20, flags: 0 },
    { name: "day", type: 10, table: "t", length: 10, flags: 0 },
    { name: "at", type: 7, table: "t", length: 26, flags: 0 },
    { name: "price", type: 246, table: "t", length: 11, flags: 0 },
    { name: "n", type: 3, table: "t", length: 11, flags: 0 },
  ];
  assert.deepEqual(await execute(bunMysql(row, columns), { dialect: "mysql", sql: "select * from t", params: [] }), [{ big: 9007199254740993n, day: "2026-01-02", at: "2026-01-02T03:04:05.000000", price: "12", n: 3 }]);
});

test("an array's text: quoting, escapes, NULL, nesting, bounds and box's delimiter", () => {
  assert.deepEqual(parseArray("{}", String), []);
  assert.deepEqual(parseArray('{a,"b,c","NULL",NULL,"",\"q\\"x\\\\y\"}', String), ["a", "b,c", "NULL", null, "", 'q"x\\y']);
  assert.deepEqual(parseArray("{{1,2},{3,NULL}}", Number), [[1, 2], [3, null]]);
  assert.deepEqual(parseArray("[0:1]={7,8}", Number), [7, 8]);
  assert.deepEqual(parseArray('{"(1,x)","(2,\\"y,z\\")"}', String), ["(1,x)", '(2,"y,z")']);
  assert.deepEqual(arrayReader(undefined, ";", 1)("{(1,1),(0,0);(2,2),(1,1)}", "", undefined), ["(1,1),(0,0)", "(2,2),(1,1)"]);
});

test("pg Client: Reylo's table answers every oid, so no parser of the app's applies to its query, and the app's next query is unchanged", async () => {
  const db = database();
  const client = pgClient(db);
  client.setTypeParser(1082, (x) => `client:${x}`);
  client.setTypeParser(ROLE, (x) => x.toUpperCase());
  const control = (await client.query("select * from probe")).rows[0] as Record<string, unknown>;
  // The failing control: the app's own table, whose int8 parser returns the text.
  assert.equal(control.big, "9007199254740993");
  assert.equal(control.at, "app:2024-01-15 10:30:00.123456+02");
  assert.equal(control.day, "client:2024-01-15");
  assert.equal(control.roles, "{admin,member,NULL}");
  assert.deepEqual(control.span, { interval: "1 year 2 mons" });
  // A query defined by hand: the types the database created through one catalog query.
  const [row] = (await execute(client, probe, { id: 1 })) as Record<string, unknown>[];
  same(row, declared);
  assert.equal(db.catalogQueries.length, 1);
  assert.match(db.catalogQueries[0]!, new RegExp(`any\\('\\{${ROLE_ARR},${ROLE},${POSINT_ARR},${PAIR_ARR},${SHAPE_ARR},${VEC},${VEC_ARR},${HSTORE},${HSTORE_ARR}\\}'`));
  await execute(client, probe, { id: 1 });
  assert.equal(db.catalogQueries.length, 1, "what the catalog said is kept per client");
  assert.deepEqual((await client.query("select * from probe")).rows[0], control, "the app's own queries keep its parsers");
  const sent = client.calls.find((c) => typeof c === "object" && (c as Config).text === "select * from probe where id = $1") as Config;
  assert.deepEqual(sent.values, [1]);
});

test("pg Client: a module's columns give the created types their kinds, so no catalog query runs", async () => {
  const db = database();
  const client = pgClient(db);
  const [row] = (await execute(client, built, { id: 1 })) as Record<string, unknown>[];
  same(row, declared);
  assert.equal(db.catalogQueries.length, 0);
  // What the columns said holds for their query alone: one defined by hand reads the catalog, once for the client.
  same((await execute(client, probe, { id: 1 }))[0], declared);
  assert.equal(db.catalogQueries.length, 1);
  same((await execute(client, probe, { id: 1 }))[0], declared);
  same((await execute(client, built, { id: 1 }))[0], declared);
  assert.equal(db.catalogQueries.length, 1);
});

test("pg Client: a type created after Reylo read the catalog comes back decoded, after one lookup of that oid", async () => {
  const db = database();
  const client = pgClient(db);
  await execute(client, probe, { id: 1 });
  db.late();
  const [row] = (await execute(client, lateProbe, { id: 1 })) as Record<string, unknown>[];
  assert.deepEqual([row!.lates, row!.late], [["x", "y"], "x"]);
  assert.equal(db.catalogQueries.length, 2);
  assert.match(db.catalogQueries[1]!, /any\('\{70030,70031\}'::pg_catalog\.oid\[\]\)/);
  await execute(client, lateProbe, { id: 1 });
  assert.equal(db.catalogQueries.length, 2, "a learned oid is not looked up again");
});

test("pg: a client set up with binary: true is refused, before the query and if pg asks for a binary parser", async () => {
  const db = database();
  await assert.rejects(execute(pgClient(db, { binary: true }), built, { id: 1 }) as Promise<unknown>, /has binary: true/);
  // Whatever pg takes for true, on a client and a pool alike, and before pg is called: a write would
  // otherwise commit and then report an error.
  for (const binary of [true, 1, "true"] as boolean[]) {
    const client = pgClient(db, { binary });
    const pool = pgPool(db);
    pool.options.binary = binary;
    for (const c of [client, pool]) await assert.rejects(Promise.resolve().then(() => execute(c, built, { id: 1 })), /has binary: true/);
    assert.deepEqual([client.calls, pool.clients], [[], []], `binary: ${JSON.stringify(binary)} is refused before the query`);
  }
  // pg.defaults.binary, which the client does not show: pg asks the table for the binary format.
  const sneaky = pgClient(db, { binary: true });
  Object.defineProperty(sneaky, "binary", { get: () => false });
  const asked: string[] = [];
  const original = sneaky.query;
  sneaky.query = async (config: string | Config, values?: unknown[]) => {
    if (typeof config === "object" && config.types) {
      const types = config.types;
      config = { ...config, types: { getTypeParser: (oid: number) => (asked.push("binary"), types.getTypeParser(oid, "binary")) } };
    }
    return original(config, values);
  };
  await assert.rejects(execute(sneaky, built, { id: 1 }) as Promise<unknown>, /binary: true/);
  assert.ok(asked.length > 0);
});

/** pg's Pool: no getTypeParser; query() runs on a client it checks out, whose `connect` listeners set parsers. */
function pgPool(db: Db) {
  const clients: ReturnType<typeof pgClient>[] = [];
  const pool = Object.assign(new EventEmitter(), {
    options: { max: 2 } as { max: number; binary?: boolean },
    Client: class {},
    clients,
    async connect() {
      const c = pgClient(db);
      pool.emit("connect", c);
      clients.push(c);
      return Object.assign(c, { release: () => {} });
    },
    async query(config: string | Config, values?: unknown[]) {
      const c = await pool.connect();
      return c.query(config, values);
    },
  });
  return pool;
}

test("pg Pool: pool.query with Reylo's table, so a connect listener's parsers do not apply either", async () => {
  const db = database();
  const pool = pgPool(db);
  pool.on("connect", (c: ReturnType<typeof pgClient>) => c.setTypeParser(1184, (x) => `conn:${x}`));
  const [row] = (await execute(pool, built, { id: 1 })) as Record<string, unknown>[];
  same(row, declared);
  assert.ok((pool.clients[0]!.calls[0] as Config).types, "the statement went through pool.query with types");
  pool.options.binary = true;
  await assert.rejects(execute(pool, built, { id: 1 }) as Promise<unknown>, /binary: true/);
});

test("pg-promise: result({ text, values, types }) on the database, a task and a transaction; its receive event is refused", async () => {
  const db = database();
  const conn = pgClient(db);
  const calls: unknown[] = [];
  const make = (receive?: (e: { data: Record<string, unknown>[] }) => void) => ({
    manyOrNone: async () => [],
    query: async (q: Config): Promise<any> => (calls.push(q), (await conn.query(q)).rows),
    result: async (q: Config): Promise<any> => {
      calls.push(q);
      const r = await conn.query(q);
      receive?.({ data: r.rows as Record<string, unknown>[] });
      return r;
    },
  });
  const pgp = Object.assign(make(), { $config: { options: {} } });
  const [row] = (await execute(pgp as never, built, { id: 1 }) as Record<string, unknown>[]);
  same(row, declared);
  assert.deepEqual(Object.keys(calls.at(-1) as object), ["text", "values", "rowMode", "types"]);
  // On the database the receive event can be read: refused before anything runs.
  const camel = (e: { data: Record<string, unknown>[] }) => e.data.forEach((r) => Object.keys(r).forEach((k) => ((r[k.toUpperCase()] = r[k]), delete r[k])));
  const withReceive = Object.assign(make(camel), { $config: { options: { receive: camel } } });
  const before = calls.length;
  await assert.rejects(execute(withReceive as never, built, { id: 1 }) as Promise<unknown>, /receive event rewrites every result/);
  assert.equal(calls.length, before);
  // A task exposes no options; a receive that renamed the columns is caught by the rows' keys.
  const task = make(camel);
  await assert.rejects(execute(task as never, built, { id: 1 }) as Promise<unknown>, /receive event rewrites every result/);
});

/** PGlite: a query's parsers merged over the instance's, as its parse.ts does. */
function pglite(db: Db, instance: Record<number, Parser> | undefined) {
  const lite = {
    ...(instance ? { parsers: instance, refreshArrayTypes: async () => {} } : { rollback: async () => {}, closed: false }),
    exec: async () => [],
    seen: [] as Record<number, Parser>[],
    async query(text: string, _values?: unknown[], options?: { parsers?: Record<number, Parser>; rowMode?: string }) {
      if (options?.parsers) lite.seen.push(options.parsers);
      const answer = db.answer(text);
      const parsers = { ...(instance ?? {}), ...options?.parsers };
      const rows = answer.raw.map((raw) => {
        const values = raw.map((v, i) => (v === null ? null : parsers[answer.fields[i]!.dataTypeID] ? parsers[answer.fields[i]!.dataTypeID]!(v) : v));
        return options?.rowMode === "array" ? values : Object.fromEntries(answer.fields.map((f, i) => [f.name, values[i]]));
      });
      return { fields: answer.fields, rows };
    },
  };
  return lite;
}

test("PGlite: per-query parsers that name every oid the instance parses; a transaction too", async () => {
  const db = database();
  // The instance's table: the app's parsers, and PGlite's array parsers built at start.
  const instance: Record<number, Parser> = { ...appTable, 1082: (x) => new Date(x), 1184: (x) => new Date(x), [POSINT_ARR]: (x) => parseArray(x, String), [ROLE]: (x) => x.toUpperCase() };
  const lite = pglite(db, instance);
  const q = { ...built, sql: "select * from probe where id = :id -- pglite" };
  const [row] = (await execute(lite as never, q, { id: 1 })) as Record<string, unknown>[];
  same(row, declared);
  const first = Object.keys(lite.seen[0]!).map(Number);
  assert.ok(first.includes(20) && first.includes(1082) && first.includes(POSINT_ARR) && first.includes(ROLE), "a first run names every oid the instance parses");
  await execute(lite as never, q, { id: 1 });
  assert.deepEqual(Object.keys(lite.seen[1]!), Object.keys(lite.seen[0]!), "a later run names them too, even where another search_path changes a result");
  // A transaction exposes no table; what it does not name went through the instance's parser, and is decoded from what it gave.
  const [inTx] = (await execute(pglite(db, undefined) as never, { ...built, sql: "select * from probe where id = :id -- tx" }, { id: 1 })) as Record<string, unknown>[];
  same(inTx, declared);
});

test("Neon's neon(): query(text, params, { fullResults, types }), which replaces Neon's whole table", async () => {
  const db = database();
  const conn = pgClient(db);
  const calls: unknown[][] = [];
  const neon = Object.assign(() => Promise.reject(new Error("not a template")), {
    transaction: () => {},
    unsafe: () => ({}),
    query: async (text: string, values: unknown[], options: { fullResults?: boolean; arrayMode?: boolean; types?: Config["types"] }) => {
      calls.push([text, values, options]);
      const r = await conn.query({ text, values, ...(options.types ? { types: options.types } : {}), ...(options.arrayMode ? { rowMode: "array" } : {}) });
      return options.fullResults ? r : r.rows;
    },
  });
  const [row] = (await execute(neon as never, probe, { id: 1 })) as Record<string, unknown>[];
  same(row, declared);
  assert.deepEqual(Object.keys(calls[0]![2] as object), ["arrayMode", "fullResults", "types"]);
});

/** postgres.js: `.raw()` gives each value's bytes and the result's columns; a row transform runs on raw rows too. */
function postgresJs(db: Db, rowTransform?: (row: unknown[]) => unknown) {
  return {
    typed: (value: unknown, type: number) => ({ value, type }),
    unsafe: (text: string) => ({
      raw: async () => {
        const answer = db.answer(text);
        const rows = answer.raw.map((r) => r.map((v) => (v === null ? null : Buffer.from(v))));
        return Object.assign(rowTransform ? rows.map(rowTransform) : rows, { columns: answer.fields.map((f) => ({ name: f.name.toUpperCase(), type: f.dataTypeID })) });
      },
    }),
  };
}

test("postgres.js: .raw() and Reylo's text parsers, the rows built with the module's names, which a column transform does not rename", async () => {
  const db = database();
  // The fake's columns are upper-cased, as an app's transform.column would rename them.
  const [row] = (await execute(postgresJs(db) as never, built, { id: 1 })) as Record<string, unknown>[];
  same(row, declared);
  // A query defined by hand has the server's names, and the catalog for the created types.
  const [bare] = (await execute(postgresJs(db) as never, probe, { id: 1 })) as Record<string, unknown>[];
  assert.deepEqual(bare!.ROLES, declared.roles);
  await assert.rejects(execute(postgresJs(db, (r) => [...r, "ROW-TRANSFORMED"]) as never, built, { id: 1 }) as Promise<unknown>, /transform\.row rewrites every row/);
});

/** postgres.js's query from `from`: 4.1 has parsers() without transform(), and the app's transforms run on what they give. */
function postgresJsQuery(db: Db, from: "4.1" | "4.2", calls: string[]) {
  return {
    typed: (value: unknown, type: number) => ({ value, type }),
    unsafe: (text: string) => {
      const answer = db.answer(text);
      let keep: ((c: object, i: number) => (v: string) => unknown) | undefined;
      let untransformed = false;
      const columns = answer.fields.map((f) => ({ name: f.name, type: f.dataTypeID, parser: (v: string) => `app:${v}` }));
      const query = {
        raw: () => (calls.push("raw"), Promise.resolve(Object.assign(answer.raw.map((r) => r.map((v) => (v === null ? null : Buffer.from(v)))), { columns }))),
        values: () => (calls.push("values"), query),
        parsers: (f: typeof keep) => ((keep = f), calls.push("parsers"), query),
        ...(from === "4.2" ? { transform: (on: boolean) => (calls.push(`transform(${on})`), (untransformed = on === false), query) } : {}),
        then: (ok: (v: unknown) => unknown, no: (e: unknown) => unknown) =>
          Promise.resolve()
            .then(() => Object.assign(answer.raw.map((r) => r.map((v, i) => (v === null ? null : untransformed ? keep!(columns[i]!, i)(v) : `app:${v}`))), { columns }))
            .then(ok, no),
      };
      return query;
    },
  };
}

test("postgres.js: from 4.2 each value is the server's text, past the app's types and transforms; before it, .raw()", async () => {
  const calls: string[] = [];
  const [row] = (await execute(postgresJsQuery(database(), "4.2", calls) as never, built, { id: 1 })) as Record<string, unknown>[];
  same(row, declared);
  assert.deepEqual([...new Set(calls)], ["values", "parsers", "transform(false)"]);
  calls.length = 0;
  const [bare] = (await execute(postgresJsQuery(database(), "4.2", calls) as never, probe, { id: 1 })) as Record<string, unknown>[];
  assert.deepEqual(bare!.roles, declared.roles);
  assert.deepEqual([...new Set(calls)], ["values", "parsers", "transform(false)"], "a query with no columns names its rows from the result, as the server does");
  calls.length = 0;
  const [old] = (await execute(postgresJsQuery(database(), "4.1", calls) as never, built, { id: 1 })) as Record<string, unknown>[];
  same(old, declared);
  assert.deepEqual([...new Set(calls)], ["raw"]);
});

test("Bun.sql: its values are given their kinds after the fact", async () => {
  const bunRow = {
    big: 9007199254740993n,
    day: new Date("2024-01-15T00:00:00Z"),
    wall: new Date("2024-01-15T10:30:00.120Z"),
    old: new Date("-000043-03-15T12:00:00Z"),
    far: new Date("+012345-06-01T12:00:00Z"),
    ints: Int32Array.of(1, 2),
    roles: "{admin,member}",
    shapes: "{0101:0102}",
    embedding: "[1,2.5]",
    prefs: '"a"=>"1"',
    at: new Date("2024-01-15T08:30:00Z"),
    forever: Infinity,
  };
  const bun = bunSql("postgres", () => [{ ...bunRow }]);
  const q: QueryModule<"postgres"> = { ...probe, columns: [["big", "int8"], ["day", "date"], ["wall", "timestamp"], ["old", "timestamp"], ["far", "timestamp"], ["ints", "int[]"], ["roles", "text[]"], ["shapes", "text[]", ":"], ["embedding", "vector"], ["prefs", "hstore"], ["at", "timestamptz"], ["forever", "date"]] };
  // The failing control: Bun.sql's timestamptz is a Date; Reylo's the instant's text, to Bun's millisecond.
  assert.ok(bunRow.at instanceof Date);
  assert.deepEqual(await execute(bun, q, { id: 1 }), [{ big: 9007199254740993n, day: "2024-01-15", wall: "2024-01-15T10:30:00.120000", old: "-000043-03-15T12:00:00.000000", far: "+012345-06-01T12:00:00.000000", ints: [1, 2], roles: ["admin", "member"], shapes: ["0101", "0102"], embedding: [1, 2.5], prefs: { a: "1" }, at: "2024-01-15T08:30:00.000000Z", forever: "infinity" }]);
  // Without bigint: true, Bun's int8 is its text.
  const plain = bunSql("postgres", () => [{ big: "9007199254740993", at: new Date("2024-01-15T08:30:00.5Z") }]);
  assert.deepEqual(await execute(plain, { ...probe, columns: [["big", "int8"], ["at", "timestamptz"]] }, { id: 1 }), [{ big: 9007199254740993n, at: "2024-01-15T08:30:00.500000Z" }]);
  // A query defined by hand without its columns gets each value as Bun gave it, since nothing names its type.
  assert.deepEqual(await execute(bun, probe, { id: 1 }), [bunRow]);
});

test("Bun.sql: a whole float past 2^53 is a number, and a decimal in a document Bun parsed itself, whose digits it rounded, is refused, in an array of documents too", async () => {
  const floats = { a: 1e16, b: -1.5e20, c: Float64Array.of(1e16, 0.5), d: 1e300 };
  const q: QueryModule<"postgres"> = { ...probe, columns: [["a", "float"], ["b", "float"], ["c", "float[]"], ["d", "float"]] };
  assert.deepEqual(await execute(bunSql("postgres", () => [{ ...floats }]), q, { id: 1 }), [{ a: 1e16, b: -1.5e20, c: [1e16, 0.5], d: 1e300 }]);
  const doc = checked({ type: "object", properties: { total: { type: "number", format: "decimal" }, note: { type: "string" } } });
  for (const [type, value] of [[doc, { total: 12345678901234567890.1, note: "5" }], [{ kind: "array", element: { type: doc }, label: "_json" } as EngineType, [{ total: 19.9 }]]] as const) {
    const of: QueryModule<"postgres"> = { ...probe, columns: [["doc", type === doc ? "json" : "json[]"]], nonFinite: [jsonNumbers(type)!] };
    assert.ok(readsExactly("json", jsonNumbers(type)), "the plan reads a decimal");
    await assert.rejects(async () => execute(bunSql("postgres", () => [{ doc: value }]), of, { id: 1 }), /holds, inside its JSON at \/(0\/)?total, the decimal [\d.]+, whose digits were read as a JavaScript number before Reylo could read their text/);
  }
  // Beside it, a document with no decimal is as Bun gave it, a string that reads as another value too.
  assert.deepEqual(await execute(bunSql("postgres", () => [{ a: "5", b: { n: 1 }, c: null }]), { ...probe, columns: [["a", "json"], ["b", "json"], ["c", "json"]] }, { id: 1 }), [{ a: "5", b: { n: 1 }, c: null }]);
});

test("Bun.sql on MySQL: a BIT(1) of an expression typed as bytes, which Bun gives as a truth value, is its byte", async () => {
  assert.deepEqual(await execute(bunSql("mysql", () => [{ m: true, n: false }]), { dialect: "mysql", sql: "select max(b) as m, min(b) as n from t", params: [], columns: [["m", "bytes"], ["n", "bytes"]] }), [{ m: Uint8Array.of(1), n: Uint8Array.of(0) }]);
});

test("Bun.sql 1.4.4 on Postgres: .raw()'s binary and text forms give the same rows, with every microsecond and year", async () => {
  // Each column's oid, its binary form as Postgres 18 sent it through Bun 1.4.4's .raw(), and its text.
  const cells: [name: string, oid: number, binary: string, text: string][] = [
    ["n", 23, "000004d2", "1234"],
    ["ok", 16, "01", "t"],
    ["f8", 701, "3ff8000000000000", "1.5"],
    ["wide", 701, "4341c37937e08000", "1e+16"],
    ["f4", 700, "3f8ccccd", "1.1"],
    ["minus", 700, "80000000", "-0"],
    ["bytes", 17, "01ff", "\\x01ff"],
    ["bounded", 1007, "00000001000000010000001700000002000000000000000400000001ffffffff", "[0:1]={1,NULL}"],
    ["grid", 1021, "0000000200000000000002bc00000002000000010000000200000001000000043fc00000000000044000000000000004404000000000000440800000", "{{1.5,2},{3,4}}"],
    ["midnight", 1083, "000000141dd76000", "24:00:00"],
    ["noon", 1083, "0000000a0eec7350", "12:00:00.05"],
    ["price", 1700, "0002000040000001000c1388", "-12.5"],
    ["nan", 1700, "00000000c0000000", "NaN"],
    ["small", 1700, "0001fffe0000000604b0", "0.000012"],
    ["far", 1114, "0380e70b913b8000", "10000-01-01 00:00:00"],
    ["bc", 1114, "ff1fb57638929000", "0002-06-01 12:00:00 BC"],
    ["at", 1184, "0002ea5dbb16f580", "2026-01-02 03:04:05.123456+00"],
    ["forever", 1184, "7fffffffffffffff", "infinity"],
  ];
  // Bun's .raw() hands over each value as a Buffer.
  const bytes = (hex: string) => Buffer.from(hex, "hex");
  const query = (raw: () => Promise<unknown[]>) => Object.assign(Promise.resolve([] as unknown[]), { raw });
  const client = (prepare: boolean) => {
    // Bun's rule: binary on a client that prepares, but for a simple query and the first run of a
    // statement without parameters, which Bun prepares as it runs it.
    const prepared = new Set<string>();
    return {
      options: { prepare },
      commitDistributed: async () => {},
      unsafe: (text: string, params: unknown[]) => {
        let simple = false;
        const q = query(async () => {
          const binary = prepare && !simple && (params.length > 0 || prepared.has(text));
          prepared.add(text);
          const row = cells.map(([, , b, t]) => (binary ? bytes(b) : Buffer.from(t)));
          return Object.assign([row], { columns: cells.map(([name, type]) => ({ name, type, table: 0, number: 0 })) });
        });
        return Object.assign(q, { simple: () => ((simple = true), q) });
      },
    };
  };
  const g = globalThis as { Bun?: unknown };
  const before = g.Bun;
  g.Bun = { version: "1.4.4" };
  try {
    const fromBinary = await execute(client(true), probe, { id: 1 });
    const fromText = await execute(client(false), probe, { id: 1 });
    assert.deepEqual(fromBinary, fromText);
    // A statement without parameters is text on every run, as a simple query.
    const unprepared = client(true);
    for (let i = 0; i < 2; i++) assert.deepEqual(await execute(unprepared, bare), fromText);
    // A float4 that takes nine digits to read back reads as its text does.
    const nine = { ...client(true), unsafe: () => query(async () => Object.assign([[Buffer.from("7660266d", "hex")]], { columns: [{ name: "r", type: 700, table: 0, number: 0 }] })) };
    const nineText = { ...client(false), unsafe: () => query(async () => Object.assign([[Buffer.from("1.13657604e+33")]], { columns: [{ name: "r", type: 700, table: 0, number: 0 }] })) };
    assert.deepEqual(await execute(nine, probe, { id: 1 }), await execute(nineText, probe, { id: 1 }));
    assert.deepEqual(fromBinary, [{
      n: 1234, ok: true, f8: 1.5, wide: 1e16, f4: 1.1, minus: -0, bytes: Buffer.of(1, 255), bounded: [1, null], grid: [[1.5, 2], [3, 4]], midnight: "24:00:00", noon: "12:00:00.05",
      price: "-12.5", nan: "NaN", small: "0.000012", far: "+010000-01-01T00:00:00.000000", bc: "-000001-06-01T12:00:00.000000", at: "2026-01-02T03:04:05.123456Z", forever: "infinity",
    }]);
    // A value whose length is not its type's binary form is refused, not misread.
    const odd = { ...client(true), unsafe: () => query(async () => Object.assign([[Buffer.of(0, 1, 2)]], { columns: [{ name: "n", type: 23, table: 0, number: 0 }] })) };
    await assert.rejects(async () => execute(odd, probe, { id: 1 }), /Column "n" came from Bun\.sql in 3 bytes, which is not the binary form of its type \(oid 23\)/);
    // Bun before 1.4.4 keeps its own decoding, which Reylo converts.
    g.Bun = { version: "1.4.3" };
    const old = { ...client(true), unsafe: async () => [{ at: new Date("2026-01-02T03:04:05.123Z") }] };
    assert.deepEqual(await execute(old, { ...probe, columns: [["at", "timestamptz"]] }, { id: 1 }), [{ at: "2026-01-02T03:04:05.123000Z" }]);
  } finally {
    g.Bun = before;
  }
});

test("a Postgres array column holds one dimension, and an array the statement builds of arrays the levels it declares", async () => {
  // Each value as the server writes it.
  const client = (rows: Record<string, string | null>[]) => textPool(async () => ({ rows }));
  const flat: QueryModule<"postgres"> = { ...probe, columns: [["tags", "int[]"]] };
  assert.deepEqual(await execute(client([{ tags: "{1,NULL}" }, { tags: "{}" }, { tags: null }]), flat, { id: 1 }), [{ tags: [1, null] }, { tags: [] }, { tags: null }]);
  await assert.rejects(
    async () => execute(client([{ tags: "{1}" }, { tags: "{{1,2},{3,4}}" }]), flat, { id: 1 }),
    /^TypeError: Column "tags" holds an array of more than one dimension, and its type has one: Postgres doesn't enforce the dimensions a type declares\. Select to_jsonb\("tags"\) to read it as JSON, or, unless it holds JSON, set allow_nested_arrays: true in \.reylo\.yaml to type it at any depth\.$/,
  );
  // array_agg(tags) over an int4[] column: two levels, the elements' own arrays.
  const built: QueryModule<"postgres"> = { ...probe, columns: [["all_tags", "int[][]"]] };
  assert.deepEqual(await execute(client([{ all_tags: "{{1,2},{3,4}}" }]), built, { id: 1 }), [{ all_tags: [[1, 2], [3, 4]] }]);
  await assert.rejects(async () => execute(client([{ all_tags: "{{{1}}}" }]), built, { id: 1 }), /^TypeError: Column "all_tags" holds an array of more than 2 dimensions/);
  // Under `allow_nested_arrays: true` the module says so, and nothing is refused.
  const nesting: QueryModule<"postgres"> = { ...flat, nestedArrays: true };
  assert.deepEqual(await execute(client([{ tags: "{{1,2},{3,4}}" }]), nesting, { id: 1 }), [{ tags: [[1, 2], [3, 4]] }]);
  // An array of NULLs at the top is one dimension: a NULL is never a nested array.
  assert.deepEqual(await execute(client([{ tags: "{NULL,NULL}" }]), flat, { id: 1 }), [{ tags: [null, null] }]);
  // A vector is an array itself, and a JSON value may be one at any depth.
  const deep = /Column "\w+" holds an array of (2 dimensions|more than one dimension), and its type has one:/;
  const vectors: QueryModule<"postgres"> = { ...probe, columns: [["v", "vector[]"]] };
  assert.deepEqual(await execute(client([{ v: '{NULL,"[1,2]"}' }]), vectors, { id: 1 }), [{ v: [null, [1, 2]] }]);
  await assert.rejects(async () => execute(client([{ v: '{{"[1,2]"}}' }]), vectors, { id: 1 }), deep);
  // A level of NULL vectors is a level: `{{NULL,NULL}}` has two dimensions.
  await assert.rejects(async () => execute(client([{ v: "{{NULL,NULL}}" }]), vectors, { id: 1 }), deep);
  const segments: QueryModule<"postgres"> = { ...probe, columns: [["s", "lseg[]"], ["m", "multirange:int[]"]] };
  assert.deepEqual(await execute(client([{ s: '{"[(0,0),(1,1)]",NULL}', m: '{"{}","{[1,3)}"}' }]), segments, { id: 1 }), [{ s: [[{ x: 0, y: 0 }, { x: 1, y: 1 }], null], m: [[], [{ lower: 1, upper: 3, bounds: "[)" }]] }]);
  await assert.rejects(async () => execute(client([{ s: "{{NULL}}", m: null }]), segments, { id: 1 }), deep);
  const docs: QueryModule<"postgres"> = { ...probe, columns: [["docs", "json[]"]] };
  assert.deepEqual(await execute(client([{ docs: String.raw`{"[[1], {\"a\": [2]}]"}` }]), docs, { id: 1 }), [{ docs: [[[1], { a: [2] }]] }]);
  // An array a row value's field holds is held to the field's kind, in a column of rows, an array of them and a row inside a row.
  const pair = `(${JSON.stringify(["a", "int"])},${JSON.stringify(["b", "int[]"])})`;
  const rows: QueryModule<"postgres"> = { ...probe, columns: [["p", pair], ["ps", `${pair}[]`], ["outer", `(${JSON.stringify(["inner", pair])})`]] };
  const plain = { p: '(1,"{1,2}")', ps: '{"(1,{3})",NULL}', outer: '("(1,)")' };
  assert.deepEqual(await execute(client([plain]), rows, { id: 1 }), [{ p: { a: 1, b: [1, 2] }, ps: [{ a: 1, b: [3] }, null], outer: { inner: { a: 1, b: null } } }]);
  await assert.rejects(async () => execute(client([{ ...plain, p: '(1,"{{1,2}}")' }]), rows, { id: 1 }), /^TypeError: Column "p" holds, in its row value's field "b", an array of 2 dimensions, and its type has one:/);
  // A field of a row inside an array is read off the column only once the row is, so the error offers no field to select.
  await assert.rejects(async () => execute(client([{ ...plain, ps: '{NULL,"(1,{{3}})"}' }]), rows, { id: 1 }), /Column "ps" holds, in its row value's field "b", an array of 2 dimensions, and its type has one: [^]* doesn't enforce\. Set allow_nested_arrays: true/);
  await assert.rejects(async () => execute(client([{ ...plain, outer: '("(1,{{{1}}})")' }]), rows, { id: 1 }), /Column "outer" holds, in its row value's field "inner\.b", an array of 3 dimensions/);
  // The field to select is written with each name quoted, a keyword or mixed case included.
  const quoted: QueryModule<"postgres"> = { ...probe, columns: [["row", `(${JSON.stringify(["B", "int[]"])})`]] };
  await assert.rejects(async () => execute(client([{ row: "({{1}})" }]), quoted, { id: 1 }), /Select to_jsonb\(\("row"\)\."B"\) to read that field as JSON/);
  // Of two fields of one name the row holds the last one's value, which only its own kind holds to its dimensions.
  const twice: QueryModule<"postgres"> = { ...probe, columns: [["r", `(${JSON.stringify(["y", "int[]"])},${JSON.stringify(["y", "int[][]"])})`]] };
  assert.deepEqual(await execute(client([{ r: "({{1}},{{2}})" }]), twice, { id: 1 }), [{ r: { y: [[2]] } }]);
  await assert.rejects(async () => execute(client([{ r: "({1},{{{2}}})" }]), twice, { id: 1 }), /Column "r" holds, in its row value's field "y", an array of 3 dimensions, and its type has 2: .* Select to_jsonb\(\("r"\)\."y"\) to read that field as JSON/);
  // Under `allow_nested_arrays: true` each field is typed at any depth, and nothing is refused.
  assert.deepEqual((await execute(client([{ ...plain, p: '(1,"{{1,2}}")' }]), { ...rows, nestedArrays: true }, { id: 1 }))[0].p, { a: 1, b: [[1, 2]] });
});
