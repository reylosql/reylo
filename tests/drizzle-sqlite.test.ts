import { test, type TestContext } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { defineQuery } from "../src/index.ts";
import { DRIVERS, ROOT, driver, handWritten } from "./helpers.ts";
import { on, through } from "./run.ts";

// A Drizzle database over each of Drizzle's SQLite drivers, as lab/drivers installs drizzle-orm 1.0:
// a query runs on the database, on its $client and inside its transactions, which commit, roll back
// and keep a savepoint's rollback to the savepoint, at once where the driver answers at once;
// and TypeScript takes each database and transaction where run time does.
const DRIZZLE = join(DRIVERS, "drizzle-orm");
const skip = existsSync(DRIZZLE) ? false : "lab/drivers is not installed";

/**
 * Every SQLite driver drizzle-orm ships, by its directory: those this file runs (tursodatabase by its
 * Node entry), those Reylo runs on that are checked elsewhere, the one it checks Reylo refuses, and for
 * each other why it does not. A driver a new drizzle-orm adds fails a test below until it is one of them.
 */
const RUN = ["node-sqlite", "better-sqlite3", "sql-js", "libsql", "tursodatabase/database"] as const;
const REFUSED = ["tursodatabase-serverless"] as const;
const RUN_ELSEWHERE: Record<string, string> = {
  "bun-sqlite": "Bun's own SQLite, which this Node cannot load; the driver matrix runs drizzle-orm 0.45's under Bun",
  d1: "Cloudflare D1, which needs workerd; the driver matrix runs drizzle-orm 0.45's in Miniflare",
  "durable-sqlite": "a Durable Object's storage, which needs workerd; execute.test.ts runs its shape",
};
const ELSEWHERE: Record<string, string> = {
  "bun-sql/sqlite": "Bun.sql, which this Node cannot load",
  "tursodatabase-sync": "Turso's sync client, @tursodatabase/sync, which lab/drivers does not install",
  "sqlite-cloud": "SQLite Cloud, which needs a server",
  "sqlite-proxy": "a callback that sends SQL elsewhere, which holds no client Reylo can run on",
  "expo-sqlite": "React Native",
  "expo-sqlite/async": "React Native",
  "op-sqlite": "React Native",
  "effect-d1": "Effect, whose queries run through reylo/effect",
  "effect-libsql": "Effect, whose queries run through reylo/effect",
  "effect-sqlite-bun": "Effect, whose queries run through reylo/effect",
  "effect-sqlite-do": "Effect, whose queries run through reylo/effect",
  "effect-sqlite-node": "Effect, whose queries run through reylo/effect",
  "effect-sqlite-wasm": "Effect, whose queries run through reylo/effect",
};
/** Each driver of RUN and RUN_ELSEWHERE by the name the Drizzle guide's SQLite row gives it, in the row's order. */
const DOCUMENTED: Record<string, string> = {
  "better-sqlite3": "`better-sqlite3`",
  "node-sqlite": "`node:sqlite`",
  "bun-sqlite": "`bun:sqlite`",
  libsql: "libSQL",
  "tursodatabase/database": "Turso engine",
  "sql-js": "sql.js",
  d1: "D1",
  "durable-sqlite": "Durable Objects",
};

/**
 * Every SQLite column drizzle-orm builds, by its class: the builders that make it, each named in the
 * first column of the Drizzle guide's SQLite table, or why the table needs no row, since Drizzle
 * returns what Reylo infers for the type it declares. A column a new drizzle-orm adds fails a test
 * below until it is one of them.
 */
const COLUMNS: Record<string, string | [builder: string, make: (core: any) => unknown][]> = {
  SQLiteInteger: "an INTEGER column, a number in Drizzle and in Reylo",
  SQLiteBoolean: [[`integer({ mode: "boolean" })`, (c) => c.integer({ mode: "boolean" })]],
  SQLiteTimestamp: [
    [`integer({ mode: "timestamp" })`, (c) => c.integer({ mode: "timestamp" })],
    [`integer({ mode: "timestamp_ms" })`, (c) => c.integer({ mode: "timestamp_ms" })],
  ],
  SQLiteReal: "a REAL column, a number in Drizzle and in Reylo",
  SQLiteText: [[`text({ enum: [...] })`, (c) => c.text({ enum: ["a"] })]],
  SQLiteTextJson: [[`text({ mode: "json" })`, (c) => c.text({ mode: "json" })]],
  SQLiteBlobJson: [[`blob({ mode: "json" })`, (c) => c.blob({ mode: "json" })]],
  SQLiteBigInt: [[`blob({ mode: "bigint" })`, (c) => c.blob({ mode: "bigint" })]],
  SQLiteBlobBuffer: "a BLOB column, a Buffer in Drizzle and a Uint8Array, which a Buffer is, in Reylo",
  SQLiteNumeric: [[`numeric()`, (c) => c.numeric()]],
  SQLiteNumericNumber: [[`numeric({ mode: "number" })`, (c) => c.numeric({ mode: "number" })]],
  SQLiteNumericBigInt: [[`numeric({ mode: "bigint" })`, (c) => c.numeric({ mode: "bigint" })]],
  SQLiteCustomColumn: "customType(), whose values the app's own code maps",
};

const SETUP = "create table t (id integer primary key, name text not null); insert into t values (1, 'ada')";
const get = defineQuery<{ id: number }, { id: number; name: string }, "maybeOne", "sqlite">({ dialect: "sqlite", ...handWritten("select id, name from t where id = :id", "sqlite", ["id"]), cardinality: "maybeOne" });
const add = defineQuery<{ id: number; name: string }, { id: number }, "one", "sqlite">({ dialect: "sqlite", ...handWritten("insert into t (id, name) values (:id, :name) returning id", "sqlite", ["id", "name"]), cardinality: "one" });

/** A Drizzle database over each driver, in memory, and whether its transactions are synchronous. */
async function open(t: TestContext, name: (typeof RUN)[number]): Promise<{ db: any; sync: boolean }> {
  function own<T extends { close(): void | Promise<void> }>(client: T): T {
    t.after(() => client.close());
    return client;
  }
  if (name === "node-sqlite") {
    const client = own(new DatabaseSync(":memory:"));
    client.exec(SETUP);
    return { db: driver("drizzle-orm/node-sqlite").drizzle({ client }), sync: true };
  }
  if (name === "better-sqlite3") {
    const client = own(new (driver("better-sqlite3"))(":memory:"));
    client.exec(SETUP);
    return { db: driver("drizzle-orm/better-sqlite3").drizzle({ client }), sync: true };
  }
  if (name === "sql-js") {
    const SQL = await driver("sql.js")();
    const client = own(new SQL.Database());
    client.run(SETUP);
    return { db: driver("drizzle-orm/sql-js").drizzle(client), sync: true };
  }
  if (name === "libsql") {
    const client = own(driver("@libsql/client").createClient({ url: ":memory:" }));
    await client.executeMultiple(SETUP);
    return { db: driver("drizzle-orm/libsql").drizzle({ client }), sync: false };
  }
  const client = own(await driver("@tursodatabase/database").connect(":memory:"));
  await client.exec(SETUP);
  return { db: driver("drizzle-orm/tursodatabase/database").drizzle({ client }), sync: false };
}

for (const name of RUN) {
  test(`SQLite: a Drizzle database over ${name} runs a query, inside its transactions too`, { skip }, async (t) => {
    const { db, sync } = await open(t, name);
    const ada = { id: 1, name: "ada" };
    const first = on(db).run(get, { id: 1 });
    assert.equal(first instanceof Promise, !sync);
    assert.deepEqual({ ...(await first) }, ada);
    assert.deepEqual({ ...(await on(db.$client).run(get, { id: 1 })) }, ada);
    if (sync) {
      assert.deepEqual({ ...on(db).run(get, { id: 1 })! }, ada);
      db.transaction((tx: any) => void on(tx).run(add, { id: 2, name: "committed" }));
      assert.throws(() => db.transaction((tx: any) => (on(tx).run(add, { id: 3, name: "rolled back" }), tx.rollback())));
      db.transaction((tx: any) => {
        on(tx).run(add, { id: 4, name: "outer" });
        assert.throws(() => tx.transaction((sp: any) => (on(sp).run(add, { id: 5, name: "savepoint" }), sp.rollback())));
      });
    } else {
      await db.transaction(async (tx: any) => void (await on(tx).run(add, { id: 2, name: "committed" })));
      await assert.rejects(db.transaction(async (tx: any) => (await on(tx).run(add, { id: 3, name: "rolled back" }), tx.rollback())));
      await db.transaction(async (tx: any) => {
        await on(tx).run(add, { id: 4, name: "outer" });
        await assert.rejects(tx.transaction(async (sp: any) => (await on(sp).run(add, { id: 5, name: "savepoint" }), sp.rollback())));
      });
    }
    const names = await Promise.all([2, 3, 4, 5].map(async (id) => (await on(db).run(get, { id }))?.name ?? null));
    assert.deepEqual(names, ["committed", null, "outer", null]);
  });
}

test("SQLite: Turso Cloud's HTTP client, and a Drizzle database over it, are refused rather than run with one value bound", { skip }, async () => {
  const client = driver("@tursodatabase/serverless").connect({ url: "https://reylo.invalid", authToken: "t" });
  const refused = /Reylo does not run on @tursodatabase\/serverless/;
  await assert.rejects(async () => on(through(client, "turso")).run(add, { id: 2, name: "b" }), refused);
  await assert.rejects(async () => on(through(driver("drizzle-orm/tursodatabase-serverless").drizzle({ client }), "turso")).run(add, { id: 2, name: "b" }), refused);
  // Its Transaction, which transactionAsync() hands its callback after a round trip, by its shape.
  const transaction = { prepare() {}, all() {}, batch() {}, execute() {}, finish() {}, exec() {} };
  await assert.rejects(async () => on(through(transaction, "turso")).run(add, { id: 2, name: "b" }), refused);
});

test("SQLite: TypeScript takes a Drizzle database over each driver, and its transactions, where run time does", { skip, timeout: 120_000 }, () => {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "reylo-drizzle-types-")));
  writeFileSync(join(root, "package.json"), `{ "type": "module" }`);
  // lab/drivers' packages, and reylo itself, as an app's install holds them.
  mkdirSync(join(root, "node_modules"));
  for (const entry of readdirSync(DRIVERS)) if (!entry.startsWith(".")) symlinkSync(join(DRIVERS, entry), join(root, "node_modules", entry));
  symlinkSync(ROOT, join(root, "node_modules", "reylo"));
  const compilerOptions = { target: "esnext", module: "nodenext", lib: ["esnext"], types: ["node"], strict: true, noEmit: true, skipLibCheck: true, allowImportingTsExtensions: true };
  writeFileSync(join(root, "tsconfig.json"), JSON.stringify({ compilerOptions, include: ["main.ts"] }));
  writeFileSync(
    join(root, "main.ts"),
    [
      `import { DatabaseSync } from "node:sqlite";`,
      `import Database from "better-sqlite3";`,
      `import type { Database as SqlJsDatabase } from "sql.js";`,
      `import { createClient } from "@libsql/client";`,
      `import { connect } from "@tursodatabase/database";`,
      `import { defineQuery } from "reylo";`,
      `import { reylo as reyloSqlite } from "reylo/adapters/better-sqlite3";`,
      `import { reylo as reyloNode } from "reylo/adapters/node-sqlite";`,
      `import { reylo as reyloSqlJs } from "reylo/adapters/sql.js";`,
      `import { reylo as reyloLibsql } from "reylo/adapters/libsql";`,
      `import { reylo as reyloTurso } from "reylo/adapters/turso";`,
      `import { drizzle as nodeSqlite } from "drizzle-orm/node-sqlite";`,
      `import { drizzle as betterSqlite3 } from "drizzle-orm/better-sqlite3";`,
      `import { drizzle as sqlJs } from "drizzle-orm/sql-js";`,
      `import { drizzle as libsql } from "drizzle-orm/libsql";`,
      `import { drizzle as turso } from "drizzle-orm/tursodatabase/database";`,
      `import { connect as cloud } from "@tursodatabase/serverless";`,
      `import { drizzle as tursoCloud } from "drizzle-orm/tursodatabase-serverless";`,
      `const get = defineQuery<{ id: number }, { id: number; name: string }, "maybeOne", "sqlite">({ dialect: "sqlite", sql: "select id, name from t where id = :id", params: ["id"] });`,
      `const pg = defineQuery<{ id: number }, { id: number }, "maybeOne", "postgres">({ dialect: "postgres", sql: "select :id::int as id", params: ["id"] });`,
      `declare const sqlJsClient: SqlJsDatabase;`,
      // Turso Cloud's HTTP client, which run time refuses, bare and under Drizzle.
      `const cloudClient = cloud({ url: "https://example.turso.io" });`,
      `// @ts-expect-error Turso Cloud's HTTP client`,
      `reyloTurso(cloudClient);`,
      `// @ts-expect-error a Drizzle database over it`,
      `reyloTurso(tursoCloud({ client: cloudClient }));`,
      // One block per database: a refusal checked against a union of them would pass on any one member's.
      ...([["reyloNode", `nodeSqlite({ client: new DatabaseSync("app.db") })`], ["reyloSqlite", `betterSqlite3({ client: new Database("app.db") })`], ["reyloSqlJs", `sqlJs(sqlJsClient)`]] as const).flatMap(([reylo, make]) => [
        `{`,
        `  const drizzled = ${make};`,
        `  const db = ${reylo}(drizzled);`,
        `  const row: { id: number; name: string } | null = db.run(get, { id: 1 });`,
        `  ${reylo}(drizzled.$client).run(get, { id: 1 });`,
        `  drizzled.transaction((tx) => ${reylo}(tx).run(get, { id: 1 }));`,
        `  // @ts-expect-error a parameter of the wrong type`,
        `  db.run(get, { id: "1" });`,
        `  // @ts-expect-error a Postgres query`,
        `  db.run(pg, { id: 1 });`,
        `  // @ts-expect-error an async callback`,
        `  db.transaction(async (tx) => tx.run(get, { id: 1 }));`,
        `  void row;`,
        `}`,
      ]),
      ...([["reyloLibsql", `libsql({ client: createClient({ url: "file:app.db" }) })`], ["reyloTurso", `turso({ client: await connect("app.db") })`]] as const).flatMap(([reylo, make]) => [
        `{`,
        `  const drizzled = ${make};`,
        `  const db = ${reylo}(drizzled);`,
        `  const row: { id: number; name: string } | null = await db.run(get, { id: 1 });`,
        `  await ${reylo}(drizzled.$client).run(get, { id: 1 });`,
        `  await drizzled.transaction(async (tx) => ${reylo}(tx).run(get, { id: 1 }));`,
        `  // @ts-expect-error a result that comes through a promise`,
        `  const now: { id: number; name: string } | null = db.run(get, { id: 1 });`,
        `  // @ts-expect-error a Postgres query`,
        `  db.run(pg, { id: 1 });`,
        `  void [row, now];`,
        `}`,
      ]),
      ``,
    ].join("\n"),
  );
  const r = spawnSync(process.execPath, [join(ROOT, "node_modules", "typescript", "bin", "tsc"), "-p", "tsconfig.json", "--pretty", "false"], { cwd: root, encoding: "utf8" });
  assert.equal((r.stdout + r.stderr).trim(), "");
});

test("SQLite: every SQLite driver drizzle-orm ships is run here, or says why not", { skip }, () => {
  // A driver is a directory, at any depth, whose session is over the SQLite dialect.
  const shipped: string[] = [];
  const walk = (dir: string) => {
    for (const entry of readdirSync(join(DRIZZLE, dir), { withFileTypes: true })) {
      if (!entry.isDirectory() || entry.name === "node_modules" || (dir === "" && entry.name === "sqlite-core")) continue;
      const path = dir ? `${dir}/${entry.name}` : entry.name;
      const session = join(DRIZZLE, path, "session.d.ts");
      if (existsSync(session) && /sqlite-core/.test(readFileSync(session, "utf8"))) shipped.push(path);
      walk(path);
    }
  };
  walk("");
  const run: string[] = RUN.map((path) => (path.startsWith("tursodatabase/") ? "tursodatabase" : path));
  const known = [...run, ...Object.keys(RUN_ELSEWHERE), ...REFUSED, ...Object.keys(ELSEWHERE)];
  const missing = shipped.filter((dir) => !known.includes(dir));
  assert.deepEqual(missing, [], "a SQLite driver this file neither runs nor explains");
  const gone = known.filter((dir) => !shipped.includes(dir));
  assert.deepEqual(gone, [], "a driver drizzle-orm no longer ships");
});

test("SQLite: the Drizzle guide lists every driver a Drizzle database runs on", () => {
  assert.deepEqual(Object.keys(DOCUMENTED).sort(), [...RUN, ...Object.keys(RUN_ELSEWHERE)].sort(), "a driver Reylo runs on, named in the guide");
  const page = readFileSync(join(ROOT, "site/content/docs/drizzle.mdx"), "utf8");
  const row = /^\| \[SQLite\]\(\/docs\/sqlite#drizzle\) \| (.+?) \|/m.exec(page)?.[1];
  assert.ok(row, "the guide's driver table has no SQLite row");
  assert.deepEqual(row.split(", "), Object.values(DOCUMENTED));
});

test("SQLite: the Drizzle guide's SQLite table names every column drizzle-orm builds, or this file says why it needs no row", { skip }, () => {
  const core = driver("drizzle-orm/sqlite-core");
  const { entityKind } = driver("drizzle-orm");
  // A column is a class whose chain reaches SQLiteColumn; SQLiteBaseInteger is the base of the integer modes, which none builds itself.
  const built = Object.values(core).flatMap((value: any) => {
    const chain: string[] = [];
    for (let c = value; typeof c === "function" && Object.hasOwn(c, entityKind); c = Object.getPrototypeOf(c)) chain.push(c[entityKind]);
    return chain.length > 1 && chain.includes("SQLiteColumn") && !["SQLiteColumn", "SQLiteBaseInteger"].includes(chain[0]!) ? [chain[0]!] : [];
  });
  assert.deepEqual([...new Set(built)].sort(), Object.keys(COLUMNS).sort(), "a column drizzle-orm builds, named here");

  // A checkout on Windows can hold the page with CRLF line endings, which the section's pattern reads as LF.
  const page = readFileSync(join(ROOT, "site/content/docs/drizzle.mdx"), "utf8").replaceAll("\r\n", "\n");
  const section = /^### SQLite\n([\s\S]*?)^#/m.exec(page)?.[1] ?? "";
  const cells = [...section.matchAll(/^\| (.+?) \|/gm)].map((m) => m[1]!.replaceAll("`", ""));
  for (const [kind, builders] of Object.entries(COLUMNS)) {
    if (typeof builders === "string") continue;
    for (const [builder, make] of builders) {
      const column = core.getTableConfig(core.sqliteTable("t", { x: make(core) })).columns[0];
      assert.equal(column.constructor[entityKind], kind, `${builder} builds ${kind}`);
      assert.ok(cells.some((cell) => cell.includes(builder)), `the guide's SQLite table has a row for ${builder}`);
    }
  }
});
