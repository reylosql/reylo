// mysql2, mariadb and PlanetScale hand the rows of Reylo's MySQL statements over as arrays, and the
// module's own row builder makes each row (src/drivers-mysql.ts, `read`). Each test holds the rows to
// the columns the module declares, whatever names the driver gives them and wherever a migration
// moved them.
import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { execute, on, through, type QueryModule } from "./run.ts";
import { sqlModule } from "../src/loader.ts";
import type { Columns } from "../src/values.ts";
import { closeSessions, driver, MODULE, mysqlDatabase, mysqlLive, retypedWarnings } from "./helpers.ts";

/** A result as a driver reads it: each column's name in its metadata (none where `names` is undefined), and each row's values. */
type Result = { names?: string[]; rows: unknown[][] };

/** mysql2's protocol type of each kind a test declares, for its fields. */
const MYSQL2_TYPES: Record<string, number> = { int: 3, int8: 8, bool: 1, text: 253 };

/** The table a result's column is read from, which MySQL leaves empty for an expression. */
const tableOf = (name: string) => (name.includes("(") ? "" : "t");

/** mysql2's promise API: execute() resolves to [rows, fields]. */
const mysql2 = (r: Result, kinds: readonly string[]) => ({
  query: async () => [[], []],
  execute: async () => [r.rows, r.names?.map((name, i) => ({ name, orgTable: tableOf(name), columnType: MYSQL2_TYPES[kinds[i]!] ?? 253, decimals: 0 }))],
});

/** reylo/mysql2-hyperdrive: query() runs the statement, its values written into the text. */
const hyperdrive = (r: Result, kinds: readonly string[]) => through({ query: mysql2(r, kinds).execute, execute: async () => assert.fail("a statement was prepared") }, "mysql2-hyperdrive");

/** mariadb's promise API: execute() resolves to the rows, with their `meta`. */
const mariadb = (r: Result) => ({ batch: async () => ({}), query: async () => [], execute: async () => Object.assign(r.rows, { meta: r.names?.map((name) => ({ name: () => name, orgTable: () => tableOf(name), columnType: 3 })) }) });

/** mariadb's callback API: execute() answers through its callback, with the meta beside the rows, and returns a command object. */
const mariadbCallback = (r: Result) => ({
  batch: () => {},
  query: () => {},
  execute: (_: unknown, __: unknown, done: (e: Error | null, rows: unknown, meta?: unknown) => void) => {
    setImmediate(() => done(null, r.rows, r.names?.map((name) => ({ name, orgTable: () => tableOf(name), columnType: 3 }))));
    return {};
  },
});

/** PlanetScale 1.x: execute() resolves to `{ rows, fields }`, the rows arrays as Reylo asks. */
const planetscale = (r: Result) => ({ execute: async () => ({ rows: r.rows, fields: r.names?.map((name) => ({ name, type: "INT32", ...(tableOf(name) && { orgTable: tableOf(name) }) })) ?? [], statement: "" }) });

/** A Drizzle database over `client`, whose session keeps it. */
const drizzle = <C>(client: C) => ({ $client: client, select() {}, execute() {}, session: { dialect: {}, client } });

/** Every way a client hands Reylo a result, by name. */
const FORMS: [string, (r: Result, kinds: readonly string[]) => unknown][] = [
  ["mysql2's promise API", (r, kinds) => mysql2(r, kinds)],
  ["mysql2's callback API, through promise()", (r, kinds) => ({ query: () => {}, execute: () => {}, promise: () => mysql2(r, kinds) })],
  ["mysql2's query(), through its Hyperdrive adapter", (r, kinds) => hyperdrive(r, kinds)],
  ["mariadb's promise API", (r) => mariadb(r)],
  ["mariadb's callback API", (r) => mariadbCallback(r)],
  ["PlanetScale", (r) => planetscale(r)],
  ["Drizzle over mysql2", (r, kinds) => drizzle(mysql2(r, kinds))],
  ["Drizzle over PlanetScale", (r) => drizzle(planetscale(r))],
];

/** A module that returns `columns`, of a statement a migration can move the columns of. */
const star = (columns: Columns, sql = "select * from t"): QueryModule<"mysql"> => ({ dialect: "mysql", sql, params: [], cardinality: "many", columns });

/** Rows with each one's names in their order. */
const withKeys = (rows: unknown) => (rows as Record<string, unknown>[]).map((r) => [Object.keys(r), r]);

test("MySQL: a row holds the columns the module declares, each from the one of its name, or from its place where the driver names it otherwise, on every driver", async () => {
  const columns: Columns = [["id", "int"], ["label", "text"], ["CAST(? AS SIGNED) + 1", "int8"]], names = columns.map(([name]) => name);
  const kinds = columns.map(([, kind]) => kind), row = (id: number, label: string, sum: bigint) => ({ id, label, "CAST(? AS SIGNED) + 1": sum });
  const runs: [string, Result, unknown[]][] = [
    ["the module's layout", { names, rows: [[1, "a", "6"], [2, "b", "7"]] }, [row(1, "a", 6n), row(2, "b", 7n)]],
    // The driver writes the value into the text, and names the column after it: the module's name stands.
    ["a column the driver names after a value it wrote", { names: ["id", "label", "CAST(5 AS SIGNED) + 1"], rows: [[1, "a", "6"]] }, [row(1, "a", 6n)]],
    ["a name written again in another case and spacing", { names: ["added", "id", "label", "cast(?  as signed)+1"], rows: [["x", 1, "a", "6"]] }, [row(1, "a", 6n)]],
    // A migration under `select *`: a declared name at another position, and a column added.
    ["columns in another order", { names: ["label", "id", "CAST(? AS SIGNED) + 1"], rows: [["a", 1, "6"]] }, [row(1, "a", 6n)]],
    ["a column added", { names: ["added", ...names], rows: [["x", 1, "a", "6"]] }, [row(1, "a", 6n)]],
    // A result with no name for its values, as mariadb's callback API hands some over: by place.
    ["no names", { rows: [[4, "d", "9"]] }, [row(4, "d", 9n)]],
  ];
  for (const [form, client] of FORMS) for (const [what, result, expected] of runs) assert.deepEqual(withKeys(await execute(client(result, kinds), star(columns, "select t.*, CAST(? AS SIGNED) + 1 from t"))), withKeys(expected), `${form}: ${what}`);
});

test("MySQL: a column whose name differs from another's by spaces or case alone is another column, there or gone, and an expression written again so is the same one", async () => {
  const columns: Columns = [["id", "int"], ["display name", "text"]], run = (names: string[], values: unknown[], sql?: string, of = columns) => execute(mysql2({ names, rows: [values] }, names.map(() => "text")), star(of, sql));
  assert.deepEqual(await run(["id", "display name", "displayname"], [1, "original", "Paris"]), [{ id: 1, "display name": "original" }]);
  assert.deepEqual(await run(["id", "displayname"], [1, "Paris"]), [{ id: 1, "display name": undefined }]);
  // The lost name in the statement's text, in a string and in a comment, says nothing of it.
  const kind: Columns = [["id", "int"], ["kind", "text"], ["display name", "text"]];
  assert.deepEqual(await run(["id", "kind", "displayname"], [1, "display name", "Paris"], "select * from people where kind = 'display name' /* display name */", kind), [{ id: 1, kind: "display name", "display name": undefined }]);
  assert.deepEqual(await run(["more", "id", "count(*)"], [0, 1, "6"], "select t.*, COUNT( * ) from t", [["id", "int"], ["COUNT( * )", "text"]]), [{ id: 1, "COUNT( * )": "6" }]);
});

test("MySQL: of columns that share a name the row holds the last one's value, at the first one's place, fixed by its kind alone, on every driver", async () => {
  for (const [form, client] of FORMS) {
    // A BIGINT's text a BigInt; a truth value's fix on it would refuse 5.
    const columns: Columns = [["k", "bool"], ["n", "int"], ["k", "int8"]];
    const rows = await execute(client({ names: ["k", "n", "k"], rows: [[1, 3, "5"], [0, 4, null]] }, ["bool", "int", "int8"]), star(columns));
    assert.deepEqual(withKeys(rows), [[["k", "n"], { k: 5n, n: 3 }], [["k", "n"], { k: null, n: 4 }]], form);
  }
});

test("MySQL: a row holds names that are no identifier as its own: __proto__, numbers, quotes and escapes", async () => {
  const names = ["__proto__", "12", "0", "2000", 'a"b', "x`y", "back\\slash", "line\nbreak", "éllo", "constructor", "toString", "hasOwnProperty", " padded "];
  for (const [form, client] of FORMS) {
    const [got] = (await execute(client({ names, rows: [names.map((n) => `${n}!`)] }, names.map(() => "text")), star(names.map((name) => [name, "text"] as const)))) as Record<string, unknown>[];
    assert.deepEqual(Object.keys(got!), ["0", "12", "2000", "__proto__", 'a"b', "x`y", "back\\slash", "line\nbreak", "éllo", "constructor", "toString", "hasOwnProperty", " padded "], form);
    for (const name of names) assert.equal(Object.getOwnPropertyDescriptor(got, name)?.value, `${name}!`, form);
    assert.equal(Object.getPrototypeOf(got), Object.prototype, form);
  }
});

test("mysql: a built module's rows on mysql2, mariadb and Drizzle, hold the columns their types declare, through each migration under select *", { skip: mysqlLive, timeout: 120_000 }, async (t) => {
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
    writeFileSync(join(root, `${name}.mjs`), code.replace(`from "reylo/module"`, `from ${JSON.stringify(MODULE)}`));
    return (await import(pathToFileURL(join(root, `${name}.mjs`)).href)).default;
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
  /** Every client's rows of a module, and those of a transaction Drizzle hands out, on its own connection. */
  const each = async (name: string, expected: unknown[], where: string) => {
    for (const [client, c] of clients) assert.deepEqual(withKeys(await on(c).run(modules[name])), withKeys(expected), `${client}: ${where}`);
    assert.deepEqual(withKeys(await db.transaction((tx: unknown) => on(tx).run(modules[name]))), withKeys(expected), `a Drizzle transaction: ${where}`);
  };
  const items = [{ id: 1, sku: "a", qty: 2, code: 9007199254740993n, flag: true, made: "2026-12-15T09:31:00.500" }, { id: 2, sku: "b", qty: null, code: -3n, flag: false, made: null }];
  await each("all", items, "as built");
  await each("shared", items.map((r) => ({ k: r.sku, n: r.flag })), "shared names");
  const names = (await on(maria).run(modules.names))[0];
  assert.deepEqual(Object.keys(names), ["0", "12", "2000", "__proto__", 'a"b', "x`y", "back\\slash", "éllo", "constructor"]);
  assert.equal(Object.getOwnPropertyDescriptor(names, "__proto__")?.value, 1);
  await each("names", (await on(maria).run(modules.names)) as unknown[], "names that are no identifier");
  await each("expressions", (await on(maria).run(modules.expressions)) as unknown[], "expressions");
  // Each migration under `select *`, and what the module's rows hold of it. A column renamed is another column, in its place or not.
  retypedWarnings.expected = true;
  const without = (name: string) => items.map((row) => ({ ...row, [name]: undefined }));
  const migrations: [string, unknown[]][] = [
    ["alter table items add column extra int default 3", items],
    ["alter table items drop column extra", items],
    ["alter table items rename column sku to tag", without("sku")],
    ["alter table items add column other varchar(24)", without("sku")],
    ["alter table items drop column other", without("sku")],
    ["alter table items rename column tag to sku", items],
    ["alter table items modify qty bigint", items.map((row) => ({ ...row, qty: row.qty === null ? null : BigInt(row.qty) }))],
    ["alter table items modify qty int, drop column flag, add column flag tinyint(1) not null default 1", items.map((row) => ({ ...row, flag: true }))],
  ];
  for (const [sql, expected] of migrations) {
    await own.db.query(sql);
    await each("all", expected, sql);
  }
});
