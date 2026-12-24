// The type side of the matrix: generates cases.ts, which passes every client and transaction
// object of every typed driver major to its own adapter and to every other one, runs a Postgres, a
// MySQL and a SQLite query on it, and checks what the adapter's methods are typed to take and
// return, then runs the repository's tsc (TypeScript 7.1) over it and maps each diagnostic back to
// its case. A case is accepted when its line has no error. Writes typecheck/results.json and typecheck/RESULTS.md.
//
// Usage: node typecheck/check.ts
import { spawnSync } from "node:child_process";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

type Dialect = "postgres" | "mysql" | "sqlite";
const ALL: Dialect[] = ["postgres", "mysql", "sqlite"];
type Entry = {
  pkg: string;
  shape: string;
  type: string;
  /** The adapter that takes it, by subpath, or null where none does. */
  adapter: string | null;
  note?: string;
};
type Adapter = {
  /** The dialects whose queries it runs; every other dialect's must be rejected. */
  dialects: Dialect[];
  /** Its methods answer at once, and are typed as the row; every other adapter's are a promise. */
  sync?: true;
  batch?: true;
  stream?: true;
  /** It has no transaction(). */
  noTransaction?: true;
  /** The adapters over drivers of one API, whose clients it takes too, as its run time does. */
  family?: string;
};
const ADAPTERS: Record<string, Adapter> = {
  pg: { dialects: ["postgres"], stream: true },
  postgres: { dialects: ["postgres"], stream: true },
  neon: { dialects: ["postgres"], batch: true, noTransaction: true },
  pglite: { dialects: ["postgres"] },
  "pg-promise": { dialects: ["postgres"] },
  slonik: { dialects: ["postgres"] },
  drizzle: { dialects: ["postgres"] },
  knex: { dialects: ALL },
  "bun-sql": { dialects: ALL },
  mysql2: { dialects: ["mysql"], family: "mysql2" },
  "mysql2-hyperdrive": { dialects: ["mysql"], family: "mysql2" },
  mariadb: { dialects: ["mysql"], family: "mariadb" },
  "mariadb-hyperdrive": { dialects: ["mysql"], family: "mariadb" },
  planetscale: { dialects: ["mysql"] },
  // One API, prepare() and all(), and one half of the run time.
  "better-sqlite3": { dialects: ["sqlite"], sync: true, family: "sync SQLite" },
  "node-sqlite": { dialects: ["sqlite"], sync: true, family: "sync SQLite" },
  "bun-sqlite": { dialects: ["sqlite"], sync: true, family: "sync SQLite" },
  "sqlite-wasm": { dialects: ["sqlite"], sync: true },
  "sql.js": { dialects: ["sqlite"], sync: true },
  "durable-objects": { dialects: ["sqlite"], sync: true },
  libsql: { dialects: ["sqlite"], batch: true },
  turso: { dialects: ["sqlite"], batch: true },
  d1: { dialects: ["sqlite"], batch: true, noTransaction: true },
  sqlite: { dialects: ["sqlite"] },
  sqlite3: { dialects: ["sqlite"] },
};
const fnFor = (adapter: string) => `on_${adapter.replace(/\W/g, "_")}`;

const here = new URL(".", import.meta.url).pathname;
const repo = join(here, "../../..");

const imports = `import type * as pg8 from "pg-8";
import type * as pg7 from "pg-7";
import type postgres from "postgres-3";
import type { PGlite as PGlite05, Transaction as PGliteTx05 } from "pglite-05";
import type { PGlite as PGlite04, Transaction as PGliteTx04 } from "pglite-04";
import type { PGlite as PGlite03, Transaction as PGliteTx03 } from "pglite-03";
import type { PGlite as PGlite02, Transaction as PGliteTx02 } from "pglite-02";
import type * as neon1 from "neon-1";
import type * as neon010 from "neon-010";
import type * as neon09 from "neon-09";
import type { IDatabase, ITask } from "pg-promise";
import type { DatabasePool, DatabasePoolConnection, DatabaseTransactionConnection } from "slonik";
import type { SQL, TransactionSQL, SavepointSQL, ReservedSQL } from "bun";
import type * as my3p from "mysql2-3/promise";
import type * as my3c from "mysql2-3";
import type * as my315p from "mysql2-315/promise";
import type * as my315c from "mysql2-315";
import type * as my2p from "mysql2-2/promise";
import type * as my2c from "mysql2-2";
import type * as ma3 from "mariadb-3";
import type * as ma3cb from "mariadb-3/callback";
import type * as ma34 from "mariadb-34";
import type * as ma34cb from "mariadb-34/callback";
import type * as ma2 from "mariadb-2";
import type * as ps2 from "planetscale-2";
import type * as ps1 from "planetscale-1";
import type BetterSqlite3 from "better-sqlite3";
import type { DatabaseSync, SQLTagStore } from "node:sqlite";
import type { Database as BunDatabase } from "bun:sqlite";
import type * as ls017 from "libsql-017";
import type * as ls018 from "libsql-018";
import type * as ls015 from "libsql-015";
import type * as ls014 from "libsql-014";
import type * as tu08 from "turso-08";
import type * as tu08c from "turso-08/compat";
import type * as tu07 from "turso-07";
import type * as tu07c from "turso-07/compat";
import type * as tu06 from "turso-06";
import type * as tu06c from "turso-06/compat";
import type * as s3v5 from "sqlite3-5";
import type * as s3v6 from "sqlite3-6";
import type { Database as SqliteDatabase } from "sqlite";
import type { D1Database, D1DatabaseSession } from "@cloudflare/workers-types";
import type { NodePgDatabase, NodePgQueryResultHKT } from "drizzle-orm/node-postgres";
import type { PostgresJsDatabase } from "drizzle-orm/postgres-js";
import type { MySql2Database } from "drizzle-orm/mysql2";
import type { BetterSQLite3Database } from "drizzle-orm/better-sqlite3";
import type { LibSQLDatabase } from "drizzle-orm/libsql";
import type { PgTransaction } from "drizzle-orm/pg-core";
import type { MySqlTransaction } from "drizzle-orm/mysql-core";
import type { SQLiteTransaction } from "drizzle-orm/sqlite-core";
import type { NeonDatabase } from "drizzle-orm/neon-serverless";
import type { NeonHttpDatabase } from "drizzle-orm/neon-http";
import type { PgliteDatabase } from "drizzle-orm/pglite";
import type { BunSQLDatabase } from "drizzle-orm/bun-sql";
import type { PlanetScaleDatabase } from "drizzle-orm/planetscale-serverless";
import type { DrizzleD1Database } from "drizzle-orm/d1";
import type { BunSQLiteDatabase } from "drizzle-orm/bun-sqlite";
import type { DrizzleSqliteDODatabase } from "drizzle-orm/durable-sqlite";
import type { Pool as DrizzlePool, Connection as DrizzleConnection } from "drizzle-orm-1/postgres/client";
import type { PostgresDatabase as DrizzlePostgresDatabase, PostgresTransaction as DrizzlePostgresTransaction } from "drizzle-orm-1/postgres";
import type { PostgresAuroraTransaction } from "drizzle-orm-1/postgres/aurora";
import type { DurableObjectStorage } from "@cloudflare/workers-types";
import type { Database as SqliteWasmDb, OpfsDatabase, OpfsSAHPoolDatabase } from "@sqlite.org/sqlite-wasm";
import type * as SqlJs from "sql.js";`;

const entries: Entry[] = [];
const add = (adapter: string | null) => (pkg: string, shape: string, type: string, note?: string) => void entries.push({ pkg, shape, type, adapter, ...(note ? { note } : {}) });
/** The adapter of a Drizzle database's driver, which takes the database too. */
const over: Record<string, string> = { "node-postgres": "pg", "postgres-js": "postgres", "neon-serverless": "pg", "neon-http": "neon", pglite: "pglite", "bun-sql": "bun-sql", mysql2: "mysql2", "planetscale-serverless": "planetscale", "better-sqlite3": "better-sqlite3", "bun-sqlite": "bun-sqlite", libsql: "libsql", d1: "d1", "durable-sqlite": "durable-objects" };
const pg = add("pg");
const my = add("mysql2");
const ma = add("mariadb");
for (const [ns, v] of [["pg8", "pg@8 (@types/pg 8.23.1)"], ["pg7", "pg@7 (@types/pg 7.14.11)"]] as const) {
  pg(v, "Pool", `${ns}.Pool`);
  pg(v, "Client", `${ns}.Client`);
  pg(v, "PoolClient", `${ns}.PoolClient`);
}
add("postgres")("postgres@3.4.9", "Sql", "postgres.Sql<{}>");
add("postgres")("postgres@3.4.9", "TransactionSql (begin, savepoint)", "postgres.TransactionSql<{}>");
add("postgres")("postgres@3.4.9", "ReservedSql (reserve)", "postgres.ReservedSql<{}>");
for (const [s, v] of [["05", "0.5.8"], ["04", "0.4.6"], ["03", "0.3.16"], ["02", "0.2.17"]]) {
  add("pglite")(`@electric-sql/pglite@${v}`, "PGlite", `PGlite${s}`);
  add("pglite")(`@electric-sql/pglite@${v}`, "Transaction", `PGliteTx${s}`);
}
for (const [ns, v] of [["neon1", "1.1.0"], ["neon010", "0.10.4"], ["neon09", "0.9.5"]]) {
  pg(`@neondatabase/serverless@${v}`, "Pool", `${ns}.Pool`);
  pg(`@neondatabase/serverless@${v}`, "Client", `${ns}.Client`);
  pg(`@neondatabase/serverless@${v}`, "PoolClient", `${ns}.PoolClient`);
  add("neon")(`@neondatabase/serverless@${v}`, "neon()", `${ns}.NeonQueryFunction<false, false>`);
  add("neon")(`@neondatabase/serverless@${v}`, "neon(url, { fullResults: true })", `${ns}.NeonQueryFunction<false, true>`);
}
add("pg-promise")("pg-promise@12.7.1", "IDatabase (db)", "IDatabase<{}>");
add("pg-promise")("pg-promise@12.7.1", "ITask (task, tx)", "ITask<{}>");
add("slonik")("slonik@49.12.0", "DatabasePool", "DatabasePool");
add("slonik")("slonik@49.12.0", "DatabasePoolConnection (connect)", "DatabasePoolConnection");
add("slonik")("slonik@49.12.0", "DatabaseTransactionConnection (transaction, savepoint)", "DatabaseTransactionConnection");
for (const [shape, type] of [["SQL", "SQL"], ["TransactionSQL (begin)", "TransactionSQL"], ["SavepointSQL (savepoint)", "SavepointSQL"], ["ReservedSQL (reserve)", "ReservedSQL"]]) {
  add("bun-sql")("Bun.sql@1.3.14 (bun-types)", shape!, type!, "one class for the three databases");
}
for (const [p, c, v] of [["my3p", "my3c", "3.24.5"], ["my315p", "my315c", "3.15.3"], ["my2p", "my2c", "2.3.3"]]) {
  my(`mysql2@${v}`, "promise Pool", `${p}.Pool`);
  my(`mysql2@${v}`, "promise Connection", `${p}.Connection`);
  my(`mysql2@${v}`, "promise PoolConnection", `${p}.PoolConnection`);
  my(`mysql2@${v}`, "callback Pool", `${c}.Pool`);
  my(`mysql2@${v}`, "callback Connection", `${c}.Connection`);
  my(`mysql2@${v}`, "callback PoolConnection", `${c}.PoolConnection`);
}
for (const [ns, cb, v] of [["ma3", "ma3cb", "3.5.4"], ["ma34", "ma34cb", "3.4.5"], ["ma2", "", "2.5.6"]]) {
  ma(`mariadb@${v}`, "Pool", `${ns}.Pool`);
  ma(`mariadb@${v}`, "Connection", `${ns}.Connection`);
  ma(`mariadb@${v}`, "PoolConnection", `${ns}.PoolConnection`);
  if (cb) {
    ma(`mariadb@${v}`, "callback Pool (mariadb/callback)", `${cb}.Pool`);
    ma(`mariadb@${v}`, "callback Connection (mariadb/callback)", `${cb}.Connection`);
    ma(`mariadb@${v}`, "callback PoolConnection (mariadb/callback)", `${cb}.PoolConnection`);
  }
}
for (const [ns, v] of [["ps2", "2.0.0"], ["ps1", "1.20.2"]]) {
  const two = v === "2.0.0";
  for (const [shape, type] of [["Connection (connect())", `${ns}.Connection`], ["Client", `${ns}.Client`], ["Transaction", `${ns}.Transaction`]]) add(two ? null : "planetscale")(`@planetscale/database@${v}`, shape!, type!, two ? "2.0 execute() takes no parameters, so no adapter takes it" : undefined);
}
add("better-sqlite3")("better-sqlite3 (@types/better-sqlite3 9.6.0)", "Database", "BetterSqlite3.Database");
add("node-sqlite")("node:sqlite (@types/node 26.6.1)", "DatabaseSync", "DatabaseSync");
add(null)("node:sqlite (@types/node 26.6.1)", "SQLTagStore (createTagStore())", "SQLTagStore", "it has no prepare(), so no adapter takes it");
add("bun-sqlite")("bun:sqlite (bun-types 1.3.14)", "Database", "BunDatabase");
// Drizzle: each database by its $client, each transaction by what only its dialect's has.
add(over["node-postgres"]!)("drizzle-orm@0.45.4 (node-postgres)", "drizzle(pool)", "NodePgDatabase & { $client: pg8.Pool }");
add(over["postgres-js"]!)("drizzle-orm@0.45.4 (postgres-js)", "drizzle(sql)", "PostgresJsDatabase & { $client: postgres.Sql }");
add("pg")("drizzle-orm@0.45.4", "PgTransaction (db.transaction, tx.transaction)", "PgTransaction<NodePgQueryResultHKT, Record<string, never>, Record<string, never>>");
add(over["mysql2"]!)("drizzle-orm@0.45.4 (mysql2)", "drizzle(pool)", "MySql2Database & { $client: my3p.Pool }");
add("mysql2")("drizzle-orm@0.45.4", "MySqlTransaction (db.transaction, tx.transaction)", "MySqlTransaction<any, any, any, any>");
add(over["better-sqlite3"]!)("drizzle-orm@0.45.4 (better-sqlite3)", "drizzle(database)", "BetterSQLite3Database & { $client: BetterSqlite3.Database }");
add("better-sqlite3")("drizzle-orm@0.45.4", "SQLiteTransaction (db.transaction, over better-sqlite3)", "SQLiteTransaction<'sync', any, any, any>");
add(over["libsql"]!)("drizzle-orm@0.45.4 (libsql)", "drizzle(client)", "LibSQLDatabase & { $client: ls018.Client }");
add("libsql")("drizzle-orm@0.45.4", "SQLiteTransaction (db.transaction, over libSQL)", "SQLiteTransaction<'async', any, any, any>");
add(over["neon-serverless"]!)("drizzle-orm@0.45.4 (neon-serverless)", "drizzle(pool)", "NeonDatabase & { $client: neon1.Pool }");
add(over["neon-http"]!)("drizzle-orm@0.45.4 (neon-http)", "drizzle(neon())", "NeonHttpDatabase & { $client: neon1.NeonQueryFunction<false, false> }");
add(over["pglite"]!)("drizzle-orm@0.45.4 (pglite)", "drizzle(pglite)", "PgliteDatabase & { $client: PGlite05 }");
add("bun-sql")("drizzle-orm@0.45.4 (bun-sql)", "drizzle(sql)", "BunSQLDatabase & { $client: SQL }", "its client is Bun.sql's one class for the three databases");
add(over["planetscale-serverless"]!)("drizzle-orm@0.45.4 (planetscale-serverless)", "drizzle(client)", "PlanetScaleDatabase & { $client: ps1.Client }");
add(over["d1"]!)("drizzle-orm@0.45.4 (d1)", "drizzle(d1)", "DrizzleD1Database & { $client: D1Database }");
add(over["bun-sqlite"]!)("drizzle-orm@0.45.4 (bun-sqlite)", "drizzle(database)", "BunSQLiteDatabase & { $client: BunDatabase }");
add(over["durable-sqlite"]!)("drizzle-orm@0.45.4 (durable-sqlite)", "drizzle(ctx.storage)", "DrizzleSqliteDODatabase & { $client: DurableObjectStorage }");
// Drizzle's own Postgres driver, which drizzle-orm 1.0 carries.
add("drizzle")("drizzle-orm@1.0.0-rc.6 (postgres/client)", "Pool", "DrizzlePool");
add("drizzle")("drizzle-orm@1.0.0-rc.6 (postgres/client)", "Connection (connect(), pool.acquire(), a transaction)", "DrizzleConnection");
add("drizzle")("drizzle-orm@1.0.0-rc.6 (postgres)", "drizzle({ client: pool })", "DrizzlePostgresDatabase<any> & { $client: DrizzlePool }");
add("drizzle")("drizzle-orm@1.0.0-rc.6 (postgres)", "PostgresTransaction (db.transaction, tx.transaction)", "DrizzlePostgresTransaction<any>");
add("drizzle")("drizzle-orm@1.0.0-rc.6 (postgres/aurora)", "PostgresAuroraTransaction (db.transaction)", "PostgresAuroraTransaction<any>", "has the type of every Drizzle transaction; run() refuses it, as it does the Aurora client");
for (const [ns, v] of [["ls017", "0.17.4"], ["ls018", "0.18.0"], ["ls015", "0.15.15"], ["ls014", "0.14.0"]]) {
  add("libsql")(`@libsql/client@${v}`, "Client", `${ns}.Client`);
  add("libsql")(`@libsql/client@${v}`, "Transaction", `${ns}.Transaction`);
}
for (const [ns, v] of [["tu08", "0.8.3"], ["tu07", "0.7.2"], ["tu06", "0.6.1"]]) {
  add("turso")(`@tursodatabase/database@${v}`, "Database (connect())", `${ns}.Database`);
  if (ns === "tu08" || ns === "tu07") add("turso")(`@tursodatabase/database@${v}`, "Transaction (transactionAsync())", `${ns}.Transaction`);
  add("better-sqlite3")(`@tursodatabase/database@${v}`, "compat Database", `${ns}c.Database`);
}
add("sqlite3")("sqlite3@5.1.7", "Database", "s3v5.Database");
add("sqlite3")("sqlite3@6.0.1", "Database", "s3v6.Database");
add("sqlite")("sqlite@5.1.1", "Database (open())", "SqliteDatabase");
add("d1")("D1 (@cloudflare/workers-types 5.20260929.1)", "D1Database", "D1Database");
add("d1")("D1 (@cloudflare/workers-types 5.20260929.1)", "D1DatabaseSession (withSession())", "D1DatabaseSession");
add("sqlite-wasm")("@sqlite.org/sqlite-wasm@3.54.1-build1", "oo1.DB", "SqliteWasmDb");
add("sqlite-wasm")("@sqlite.org/sqlite-wasm@3.54.1-build1", "oo1.OpfsDb", "OpfsDatabase");
add("sqlite-wasm")("@sqlite.org/sqlite-wasm@3.54.1-build1", "OpfsSAHPoolDb (installOpfsSAHPoolVfs())", "OpfsSAHPoolDatabase");
add("sql.js")("sql.js (@types/sql.js 1.4.11)", "Database", "SqlJs.Database");

// ---------------------------------------------------------------------------------------------
// Generate cases.ts

type Case = { id: number; line: number; entry: Entry; check: string; expect: string; /** The other adapter the client is passed to. */ other?: string };
const cases: Case[] = [];
const lines: string[] = [
  "// Generated by typecheck/check.ts; do not edit. Each /*@N*/ line is one case in typecheck/RESULTS.md.",
  ...imports.split("\n"),
  'import { defineQuery } from "../../../src/index.ts";',
  ...Object.keys(ADAPTERS).map((name) => `import { reylo as ${fnFor(name)} } from "../../../src/adapters/${name}.ts";`),
  "",
  "type Params = { id: number };",
  "type Row = { id: number; name: string };",
  'const pgQ = defineQuery<Params, Row, "one", "postgres">({ dialect: "postgres", sql: "select id, name from t where id = :id", params: ["id"] });',
  'const myQ = defineQuery<Params, Row, "one", "mysql">({ dialect: "mysql", sql: "select id, name from t where id = :id", params: ["id"] });',
  'const sqQ = defineQuery<Params, Row, "one", "sqlite">({ dialect: "sqlite", sql: "select id, name from t where id = :id", params: ["id"] });',
  'const pgMany = defineQuery<Params, Row, "many", "postgres">({ dialect: "postgres", sql: "select id, name from t where id > $1", params: ["id"], cardinality: "many", readOnly: true });',
  "/** The kind of what a method is typed to return: a promise, the row itself, or try()'s result. */",
  'declare function kind<T>(v: T): [T] extends [PromiseLike<unknown>] ? "promise" : [T] extends [Row] ? "value" : [T] extends [{ value: Row; error?: undefined } | { error: Error; value?: undefined }] ? "result" : "other";',
  "",
];
const qFor: Record<Dialect, string> = { postgres: "pgQ", mysql: "myQ", sqlite: "sqQ" };
entries.forEach((e, i) => {
  const v = `c${i}`;
  lines.push(`declare const ${v}: ${e.type}; // ${e.pkg} ${e.shape}`);
  const check = (text: string, code: string, ok: boolean, other?: string) => {
    lines.push(`/*@${cases.length}*/ ${code}`);
    cases.push({ id: cases.length, line: lines.length, entry: e, check: text, expect: ok ? "accepted" : "rejected", ...(other && { other }) });
  };
  const own = e.adapter === null ? undefined : ADAPTERS[e.adapter]!;
  if (own) {
    const on = `${fnFor(e.adapter!)}(${v})`;
    for (const d of ALL) check(`run() of a ${d} query`, `${on}.run(${qFor[d]}, { id: 1 });`, own.dialects.includes(d));
    const q = qFor[own.dialects[0]!];
    const [is, isTry] = own.sync ? ["value", "result"] : ["promise", "promise"];
    check(`run() is typed as ${own.sync ? "the row" : "a promise"}`, `{ const k: "${is}" = kind(${on}.run(${q}, { id: 1 })); void k; }`, true);
    check(`try() is typed as ${own.sync ? "its result" : "a promise"}`, `{ const k: "${isTry}" = kind(${on}.try(${q}, { id: 1 })); void k; }`, true);
    check("batch() of its own queries", `void ${on}.batch([${q}.bindParams({ id: 1 })]);`, !!own.batch);
    check("transaction() whose callback answers as its client does", own.sync ? `{ const k: "value" = kind(${on}.transaction((tx) => tx.run(${q}, { id: 1 }))); void k; }` : `{ const k: "promise" = kind(${on}.transaction(async (tx) => (await tx.run(${q}, { id: 1 })).name)); void k; }`, !own.noTransaction);
    if (own.sync) check("transaction() whose callback is async", `${on}.transaction(async (tx) => tx.run(${q}, { id: 1 }));`, false);
    check("stream() of a Postgres query", `for await (const row of ${on}.stream(pgMany, { id: 1 })) row.name;`, !!own.stream);
  }
  for (const [name, a] of Object.entries(ADAPTERS)) {
    if (name === e.adapter) continue;
    check("passed to another adapter", `${fnFor(name)}(${v});`, !!own?.family && a.family === own.family, name);
  }
});
lines.push("");
writeFileSync(join(here, "cases.ts"), lines.join("\n"));

// ---------------------------------------------------------------------------------------------
// Run tsc and map its diagnostics to cases

const tscBin = join(repo, "node_modules/.bin/tsc");
const version = spawnSync(tscBin, ["--version"], { encoding: "utf8" }).stdout.trim();
const run = spawnSync(tscBin, ["-p", join(here, "tsconfig.json"), "--pretty", "false"], { encoding: "utf8", cwd: here });
const output = (run.stdout ?? "") + (run.stderr ?? "");
mkdirSync(join(here, "../.out"), { recursive: true });
writeFileSync(join(here, "../.out/tsc.log"), output);
const diags: { file: string; line: number; message: string }[] = [];
for (const raw of output.split("\n")) {
  const m = /^(.*?)\((\d+),(\d+)\): error (TS\d+: .*)$/.exec(raw);
  if (m) diags.push({ file: m[1]!, line: Number(m[2]), message: m[4]! });
  else if (raw.startsWith("  ") && diags.length) diags[diags.length - 1]!.message += " " + raw.trim();
}
const byLine = new Map<number, string[]>();
const stray: string[] = [];
for (const d of diags) {
  if (d.file.endsWith("cases.ts") && cases.some((c) => c.line === d.line)) byLine.set(d.line, [...(byLine.get(d.line) ?? []), d.message]);
  else stray.push(`${d.file}:${d.line}: ${d.message}`);
}

type Outcome = { pkg: string; shape: string; adapter: string | null; other?: string; check: string; expect: string; actual: string; verdict: "ok" | "wrongly accepted" | "wrongly rejected"; message?: string; note?: string };
const outcomes: Outcome[] = cases.map((c) => {
  const errs = byLine.get(c.line);
  const actual = errs ? "rejected" : "accepted";
  const verdict = actual === c.expect ? "ok" : actual === "accepted" ? "wrongly accepted" : "wrongly rejected";
  return { pkg: c.entry.pkg, shape: c.entry.shape, adapter: c.entry.adapter, ...(c.other && { other: c.other }), check: c.other ? `passed to reylo/adapters/${c.other}` : c.check, expect: c.expect, actual, verdict, ...(errs ? { message: errs.join(" / ").slice(0, 400) } : {}), ...(c.entry.note ? { note: c.entry.note } : {}) };
});
const wrong = outcomes.filter((o) => o.verdict !== "ok");
const summary = `${outcomes.length} cases over ${entries.length} client types: ${outcomes.filter((o) => o.verdict === "ok").length} as expected, ${outcomes.filter((o) => o.verdict === "wrongly accepted").length} wrongly accepted, ${outcomes.filter((o) => o.verdict === "wrongly rejected").length} wrongly rejected${stray.length ? `; ${stray.length} diagnostics outside the case lines (the harness itself is broken, see .out/tsc.log)` : ""}.`;
writeFileSync(join(here, "results.json"), JSON.stringify({ tsc: version, summary, stray, outcomes }, null, 2) + "\n");

const cell = (s: unknown) => String(s ?? "").replace(/\|/g, "\\|").replace(/\s+/g, " ").trim();
const md: string[] = ["# Type check results", "", `Generated by \`node typecheck/check.ts\` with the repository's tsc (${version}) over [cases.ts](cases.ts). ${summary}`, ""];
if (stray.length) md.push("## Diagnostics outside the cases", "", ...stray.map((s) => `- ${cell(s)}`), "");
md.push("## Wrong verdicts", "");
if (wrong.length) {
  md.push("| Package | Client | Check | Expected | Actual | Note | tsc |", "| --- | --- | --- | --- | --- | --- | --- |");
  for (const o of wrong) md.push(`| ${cell(o.pkg)} | ${cell(o.shape)} | ${cell(o.check)} | ${o.expect} | ${o.actual} (${o.verdict}) | ${cell(o.note)} | ${cell(o.message)} |`);
} else md.push("None.");
md.push("", "## Every case", "", `Each client is also passed to each of the ${Object.keys(ADAPTERS).length} adapters that is not its own, in one row here that names the ones that take it: adapters over drivers of one API take each other's clients, as their run time does.`, "", "| Package | Client | Adapter | Check | Expected | Actual | Verdict |", "| --- | --- | --- | --- | --- | --- | --- |");
const verdictCell = (ok: boolean, verdict: string) => (ok ? "ok" : verdict.toUpperCase());
for (const e of entries) {
  const mine = outcomes.filter((o) => o.pkg === e.pkg && o.shape === e.shape);
  const adapterCell = e.adapter === null ? "none" : `reylo/adapters/${e.adapter}`;
  for (const o of mine) if (!o.other) md.push(`| ${cell(o.pkg)} | ${cell(o.shape)} | ${adapterCell} | ${cell(o.check)} | ${o.expect} | ${o.actual} | ${verdictCell(o.verdict === "ok", o.verdict)} |`);
  const others = mine.filter((o) => o.other);
  const takes = (which: "expect" | "actual") => others.filter((o) => o[which] === "accepted").map((o) => o.other).join(", ") || "none";
  md.push(`| ${cell(e.pkg)} | ${cell(e.shape)} | ${adapterCell} | passed to the ${others.length} other adapters | taken by ${takes("expect")} | taken by ${takes("actual")} | ${verdictCell(others.every((o) => o.verdict === "ok"), "wrong")} |`);
}
md.push("");
writeFileSync(join(here, "RESULTS.md"), md.join("\n"));
console.log(summary);
for (const o of wrong) console.log(`${o.verdict.toUpperCase()}: ${o.pkg} ${o.shape} -- ${o.check}${o.message ? ` (${o.message.slice(0, 160)})` : ""}`);
for (const s of stray.slice(0, 20)) console.log(`STRAY: ${s.slice(0, 300)}`);
process.exit(stray.length ? 1 : 0);
