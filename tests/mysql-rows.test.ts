// mysql2, mariadb and PlanetScale hand the rows of Reylo's MySQL statements over as arrays, and the
// module's own row builder makes each row where the result's names say its columns are still the
// module's (src/decode-mysql.ts, `resultColumns`). Each test holds the rows to what the loop a query
// defined by hand builds them with, and counts the builder's calls: every row of a result in the
// module's layout, none of one a migration changed, or one whose names cannot say.
import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { execute, type QueryModule } from "./run.ts";
import { rowSource, type RowBuilder } from "../src/row.ts";
import { sqlModule } from "../src/loader.ts";
import type { Columns } from "../src/values.ts";
import { closeSessions, driver, MODULE, mysqlDatabase, mysqlLive, retypedWarnings } from "./helpers.ts";

/** The builder a build step writes for these names, as its source reads, counting its calls. */
function counted(names: readonly string[]): RowBuilder & { calls: number } {
  const generated = new Function(`return ${rowSource(names)};`)() as RowBuilder;
  const row = Object.assign((v: readonly unknown[]) => (row.calls++, generated(v)), { calls: 0 });
  return row;
}

/** A result as a driver reads it: each column's name in its metadata (none where `names` is undefined), and each row's values. */
type Result = { names?: string[]; rows: unknown[][] };

/** mysql2's protocol type of each kind a test declares, for its fields. */
const MYSQL2_TYPES: Record<string, number> = { int: 3, int8: 8, bool: 1, text: 253 };

/** mysql2's promise API: execute() resolves to [rows, fields]; `objects` as a client that took no rowsAsArray. */
const mysql2 = (r: Result, kinds: readonly string[], objects = false) => ({
  query: async () => [[], []],
  execute: async () => [objects ? r.rows.map((v) => Object.fromEntries(r.names!.map((n, i) => [n, v[i]]))) : r.rows, r.names?.map((name, i) => ({ name, columnType: MYSQL2_TYPES[kinds[i]!] ?? 253, decimals: 0 }))],
});

/** A server that refuses prepared statements, as Cloudflare Hyperdrive does: mysql2 runs query(), the values written into the text. */
const hyperdrive = (r: Result, kinds: readonly string[]) => ({
  ...mysql2(r, kinds),
  execute: async () => Promise.reject(Object.assign(new Error("prepare refused"), { sqlMessage: "Hyperdrive does not currently support MySQL COM_STMT_PREPARE messages" })),
  query: mysql2(r, kinds).execute,
});

/** mariadb's promise API: execute() resolves to the rows, with their `meta`. */
const mariadb = (r: Result) => ({ batch: async () => ({}), query: async () => [], execute: async () => Object.assign(r.rows, { meta: r.names?.map((name) => ({ name: () => name, type: "LONG" })) }) });

/** mariadb's callback API: execute() answers through its callback, with the meta beside the rows, and returns a command object. */
const mariadbCallback = (r: Result) => ({
  batch: () => {},
  query: () => {},
  execute: (_: unknown, __: unknown, done: (e: Error | null, rows: unknown, meta?: unknown) => void) => {
    setImmediate(() => done(null, r.rows, r.names?.map((name) => ({ name, type: "LONG" }))));
    return {};
  },
});

/** PlanetScale 1.x: execute() resolves to `{ rows, fields }`, the rows arrays where Reylo asks for them. */
const planetscale = (r: Result) => ({ execute: async (_: string, __: unknown, options: { as: string }) => ({ rows: options.as === "array" ? r.rows : r.rows.map((v) => Object.fromEntries(r.names!.map((n, i) => [n, v[i]]))), fields: r.names?.map((name) => ({ name, type: "INT32" })) ?? [], statement: "" }) });

/** A Drizzle database over `client`, whose session keeps it. */
const drizzle = <C>(client: C) => ({ $client: client, select() {}, execute() {}, session: { dialect: {}, client } });

/** Every way a client hands Reylo a result, by name. */
const FORMS: [string, (r: Result, kinds: readonly string[]) => unknown][] = [
  ["mysql2's promise API", (r, kinds) => mysql2(r, kinds)],
  ["mysql2's callback API, through promise()", (r, kinds) => ({ promise: () => mysql2(r, kinds) })],
  ["mysql2's query() on a server that refuses prepared statements", (r, kinds) => hyperdrive(r, kinds)],
  ["mariadb's promise API", (r) => mariadb(r)],
  ["mariadb's callback API", (r) => mariadbCallback(r)],
  ["PlanetScale", (r) => planetscale(r)],
  ["Drizzle over mysql2", (r, kinds) => drizzle(mysql2(r, kinds))],
  ["Drizzle over mariadb", (r) => drizzle(mariadb(r))],
  ["Drizzle over PlanetScale", (r) => drizzle(planetscale(r))],
];

/** A module whose statement returns `columns`, with the builder a build step writes for them, and one defined by hand, without it, on a copy of them. */
function modules(columns: Columns) {
  const row = counted(columns.map(([name]) => name));
  const built: QueryModule<"mysql"> = { dialect: "mysql", sql: "select 1", params: [], cardinality: "many", columns, row };
  const byHand: QueryModule<"mysql"> = { dialect: "mysql", sql: "select 1", params: [], cardinality: "many", columns: columns.map((c) => [...c] as const) };
  return { row, built, byHand };
}

/** Rows with each one's names in their order, to hold the order to the loop's too. */
const withKeys = (rows: unknown) => (rows as Record<string, unknown>[]).map((r) => [Object.keys(r), r]);

test("MySQL: the module's builder makes every row where the result's names say its columns are the module's, and the loop's rows otherwise, on every driver", async () => {
  for (const [form, client] of FORMS) {
    const columns: Columns = [["id", "int"], ["label", "text"], ["CAST(? AS SIGNED) + 1", "int8"]];
    const kinds = columns.map(([, kind]) => kind);
    const { row, built, byHand } = modules(columns);
    const runs: [string, Result, number][] = [
      ["the module's layout", { names: ["id", "label", "CAST(? AS SIGNED) + 1"], rows: [[1, "a", "6"], [2, "b", "7"]] }, 2],
      // The driver writes the value into the text, and names the column after it: the module's name stands.
      ["a column the driver names after a value it wrote", { names: ["id", "label", "CAST(5 AS SIGNED) + 1"], rows: [[1, "a", "6"]] }, 1],
      // A migration under `select *`: a declared name at another position, and a column added.
      ["columns in another order", { names: ["label", "id", "CAST(? AS SIGNED) + 1"], rows: [["a", 1, "6"]] }, 0],
      ["a column added", { names: ["id", "label", "CAST(? AS SIGNED) + 1", "added"], rows: [[1, "a", "6", "x"]] }, 0],
      ["the module's layout again", { names: ["id", "label", "CAST(? AS SIGNED) + 1"], rows: [[3, "c", "8"]] }, 1],
      // A result of the module's width with no name for its values, as mariadb's callback API hands some over: the loop.
      ["no names", { rows: [[4, "d", "9"]] }, 0],
    ];
    for (const [what, result, calls] of runs) {
      const before = row.calls;
      const rows = await execute(client(result, kinds) as never, built);
      assert.deepEqual(withKeys(rows), withKeys(await execute(client(result, kinds) as never, byHand)), `${form}: ${what}`);
      assert.equal(row.calls - before, calls, `${form}: ${what}`);
    }
  }
});

test("MySQL: a result with no name for some of its values, or rows as objects, never takes the module's builder", async () => {
  const columns: Columns = [["id", "int"], ["n", "int8"]];
  const { row, built, byHand } = modules(columns);
  // mariadb's callback API hands some rows over with no metadata, and a driver may name fewer columns than a row holds: the module's names stand by position, built in a loop.
  const unnamed = [() => mariadbCallback({ rows: [[1, "5"]] }), () => mariadb({ names: ["id"], rows: [[1, "5"]] }), () => mysql2({ rows: [[1, "5"]] }, ["int", "int8"])];
  for (const client of unnamed) assert.deepEqual(withKeys(await execute(client() as never, built)), withKeys(await execute(client() as never, byHand)));
  assert.deepEqual(withKeys(await execute(unnamed[0]!() as never, built)), [[["id", "n"], { id: 1, n: 5n }]]);
  // A client that takes no rowsAsArray gives objects, kept as they are.
  assert.deepEqual(await execute(mysql2({ names: ["id", "n"], rows: [[1, "5"]] }, ["int", "int8"], true) as never, built), [{ id: 1, n: 5n }]);
  assert.deepEqual(await execute(drizzle(planetscale({ names: ["id", "n"], rows: [[1, "5"]] })) as never, { ...built, columns: [] }), [{ id: 1, n: "5" }]);
  assert.equal(row.calls, 0);
});

test("MySQL: of columns that share a name the row holds the last one's value, at the first one's place, fixed by its kind alone, on every driver", async () => {
  for (const [form, client] of FORMS) {
    // A BIGINT's text a BigInt; a truth value's fix on it would refuse 5.
    const columns: Columns = [["k", "bool"], ["n", "int"], ["k", "int8"]];
    const { row, built, byHand } = modules(columns);
    const result = { names: ["k", "n", "k"], rows: [[1, 3, "5"], [0, 4, null]] };
    const rows = await execute(client(result, ["bool", "int", "int8"]) as never, built);
    assert.deepEqual(withKeys(rows), [[["k", "n"], { k: 5n, n: 3 }], [["k", "n"], { k: null, n: 4 }]], form);
    assert.deepEqual(withKeys(rows), withKeys(await execute(client(result, ["bool", "int", "int8"]) as never, byHand)), form);
    assert.equal(row.calls, 2, form);
  }
});

test("MySQL: the module's builder and the loop agree on names that are no identifier: __proto__, numbers, quotes and escapes", async () => {
  const names = ["__proto__", "12", "0", "2000", 'a"b', "x`y", "back\\slash", "line\nbreak", "éllo", "constructor", "toString", "hasOwnProperty", " padded "];
  for (const [form, client] of FORMS) {
    const columns: Columns = names.map((name) => [name, "text"] as const);
    const { row, built, byHand } = modules(columns);
    const result = { names, rows: [names.map((n) => `${n}!`)] };
    const [got] = (await execute(client(result, names.map(() => "text")) as never, built)) as Record<string, unknown>[];
    const [loop] = (await execute(client(result, names.map(() => "text")) as never, byHand)) as Record<string, unknown>[];
    assert.equal(row.calls, 1, form);
    assert.deepStrictEqual(got, loop, form);
    assert.deepEqual(Object.keys(got!), Object.keys(loop!), form);
    assert.deepEqual(Object.keys(got!), ["0", "12", "2000", "__proto__", 'a"b', "x`y", "back\\slash", "line\nbreak", "éllo", "constructor", "toString", "hasOwnProperty", " padded "], form);
    assert.equal(Object.getPrototypeOf(got), Object.prototype, form);
    assert.equal(Object.getOwnPropertyDescriptor(got, "__proto__")?.value, "__proto__!", form);
  }
});

test("mysql: a built module's rows on mysql2, mariadb and Drizzle, through each migration under select *, are the loop's, its builder taken only where the layout is the module's", { skip: mysqlLive, timeout: 120_000 }, async (t) => {
  const own = await mysqlDatabase("reylo_mysql_rows", "create table items (id int primary key, sku varchar(24) not null, qty int, code bigint not null, flag tinyint(1) not null, made datetime(3)); insert into items values (1, 'a', 2, 9007199254740993, 1, '2026-12-15 09:31:00.500'), (2, 'b', null, -3, 0, null)");
  // What the test opens is closed after it, the last opened first, however far it got.
  const closers: (() => unknown)[] = [() => own.drop(), () => closeSessions()];
  t.after(async () => {
    retypedWarnings.expected = false;
    for (const close of closers.reverse()) await close();
  });
  const root = mkdtempSync(join(tmpdir(), "reylo-mysql-rows-"));
  writeFileSync(join(root, "package.json"), "{}");
  writeFileSync(join(root, ".env"), `DATABASE_URL=${own.url}\n`);
  // Each module twice: as built, its builder counting its rows, and without the builder, as a query defined by hand builds its rows.
  const built = { calls: 0 };
  (globalThis as { mysqlRowsBuilt?: typeof built }).mysqlRowsBuilt = built;
  const statements: Record<string, string> = {
    all: "select * from items order by id",
    expressions: "select id, qty > 1, current_date = current_date, case when flag then 'y' else 'n' end, code + 0 from items order by id",
    shared: "select id as k, sku as k, code as n, flag as n from items order by id",
    names: "select id as `__proto__`, sku as `12`, qty as `0`, code as `2000`, flag as `a\"b`, id as `x``y`, sku as `back\\slash`, id as `éllo`, sku as `constructor` from items order by id",
  };
  const load = async (name: string) => {
    const sql = statements[name]!;
    writeFileSync(join(root, `${name}.sql`), sql);
    const { code } = await sqlModule(join(root, `${name}.sql`), sql);
    const source = code.replace(`from "reylo/module"`, `from ${JSON.stringify(MODULE)}`);
    assert.match(source, /row: \(v\) => \(\{/);
    writeFileSync(join(root, `${name}.mjs`), source.replace("row: (v) => ({", "row: (v) => (globalThis.mysqlRowsBuilt.calls++, {"));
    writeFileSync(join(root, `${name}-loop.mjs`), source.replace("row: (v) => ({", "row: undefined && ({"));
    return [(await import(pathToFileURL(join(root, `${name}.mjs`)).href)).default, (await import(pathToFileURL(join(root, `${name}-loop.mjs`)).href)).default];
  };
  const modules = Object.fromEntries(await Promise.all(Object.keys(statements).map(async (name) => [name, await load(name)] as const)));
  const u = new URL(own.url);
  const connection = { host: u.hostname, port: Number(u.port), user: decodeURIComponent(u.username) || "root", password: decodeURIComponent(u.password), database: u.pathname.slice(1) };
  const mysql2Pool = driver("mysql2/promise").createPool({ ...connection, connectionLimit: 1 });
  closers.push(() => mysql2Pool.end());
  const mysql2Callback = driver("mysql2").createPool({ ...connection, connectionLimit: 1 });
  closers.push(() => new Promise((done) => mysql2Callback.end(done)));
  const maria = await driver("mariadb").createConnection({ ...connection, allowPublicKeyRetrieval: true });
  closers.push(() => maria.end());
  const mariaCallback = driver("mariadb/callback").createConnection({ ...connection, allowPublicKeyRetrieval: true });
  closers.push(() => new Promise((done) => mariaCallback.end(done)));
  await new Promise<void>((ok, no) => mariaCallback.connect((e: Error | null) => (e ? no(e) : ok())));
  const db = driver("drizzle-orm/mysql2").drizzle({ client: mysql2Pool });
  const clients: [string, unknown][] = [
    ["mysql2's promise pool", mysql2Pool],
    ["mysql2's callback pool", mysql2Callback],
    ["mariadb's connection", maria],
    ["mariadb's callback connection", mariaCallback],
    ["Drizzle over mysql2", db],
  ];
  // Runs every module on every client, holding its rows to the loop's, and returns how many rows its builder made.
  const runAll = async (names: string[]) => {
    const before = built.calls;
    let rows = 0;
    for (const [client, c] of clients) {
      for (const name of names) {
        const [module, loop] = modules[name]!;
        const got = await module.run(c);
        assert.deepEqual(withKeys(got), withKeys(await loop.run(c)), `${client}: ${name}`);
        rows += got.length;
        // And in a transaction Drizzle hands out, on its own connection.
        if (c === db) {
          const [inside, loopInside] = await db.transaction(async (tx: unknown) => [await module.run(tx), await loop.run(tx)]);
          assert.deepEqual(withKeys(inside), withKeys(loopInside), `a Drizzle transaction: ${name}`);
          rows += inside.length;
        }
      }
    }
    return [built.calls - before, rows];
  };
  // Every layout the module declares, on every client: the builder makes every row.
  const [calls, rows] = await runAll(Object.keys(statements));
  assert.equal(calls, rows);
  const [first] = await modules.names![0].run(maria);
  assert.equal(Object.getOwnPropertyDescriptor(first, "__proto__")?.value, 1);
  assert.deepEqual((await modules.shared![0].run(mysql2Pool))[0], { k: "a", n: true });
  // Each migration under `select *`: the result's own layout, built in a loop, until one leaves the table as the build had it. A
  // column renamed in place, or retyped, keeps the module's name, as one a driver names otherwise does (`namesInResult`).
  retypedWarnings.expected = true;
  const migrations: [string, boolean][] = [
    ["alter table items add column extra int default 3", false],
    ["alter table items drop column extra", true],
    ["alter table items rename column sku to tag", true],
    ["alter table items add column sku varchar(24)", false],
    ["alter table items drop column sku", true],
    ["alter table items rename column tag to sku", true],
    ["alter table items modify qty bigint", true],
    ["alter table items drop column flag, add column flag tinyint(1) not null default 1", false],
  ];
  for (const [sql, layout] of migrations) {
    await own.db.query(sql);
    const [calls, rows] = await runAll(["all"]);
    assert.equal(calls, layout ? rows : 0, sql);
  }
});
