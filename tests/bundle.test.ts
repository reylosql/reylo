// What an app's bundle holds of the run time: the half of the dialect its queries are written for,
// and no other dialect's drivers or error codes (src/execute.ts, `Runtime`); on Postgres, the
// drivers and the readers its modules pass and no other (src/installed-drivers.ts, src/values.ts,
// `allReaders`); and what only some statements need, `js.codecs` (src/codecs.ts) and Postgres's
// rarer types (src/postgres-types.ts), only where a module passes it.
import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { spawnSync } from "node:child_process";
import { pathToFileURL } from "node:url";
import { build } from "esbuild";
import type { Dialect } from "../src/execute.ts";
import { DRIVERS, MYSQL, mysqlLive, PG, pgLive, ROOT } from "./helpers.ts";

/** Each dialect's drivers, and SQLite's result codes, which reading its drivers' errors takes: the other databases' error names are an app's own import (src/errors.ts). */
const OWN: Record<Dialect, string[]> = {
  postgres: ["src/decode.ts"],
  mysql: ["src/decode-mysql.ts"],
  sqlite: ["src/decode-sqlite.ts", "src/error-codes-sqlite.ts"],
  sqlserver: ["src/decode-sqlserver.ts"],
  clickhouse: ["src/decode-clickhouse.ts"],
};

/** Text only another dialect's half of the run time, or a part a module passes, holds: a bundle without them holds none of it. */
const ELSEWHERE: Record<string, RegExp> = {
  "Postgres's money check": /lc_monetary/,
  "Postgres's hstore": /is an hstore/,
  "Postgres's row values": /whose field/,
  "Postgres's ranges": /is a bound, never null/,
  "Postgres's money": /not the C locale's form/,
  "pgvector": /pgvector/,
  "SQLite's synchronous clients": /This sql\.js binds|SQLite Wasm binds/,
  // Each driver by the label its refusal of another client names it with.
  "Knex": /a Knex instance over/,
  "Slonik": /a Slonik pool/,
  "PGlite": /PGlite or its transaction/,
  "postgres.js": /as on postgres\.js/,
  "Bun.sql": /as on Bun\.sql/,
  "pg-promise": /a pg-promise database/,
  "Postgres cursor": /client_connection_check_interval/,
  "mariadb": /as on mariadb's pool/,
  "libSQL": /as on @libsql\/client/,
  "Postgres's catalog reading": /pg_catalog\.pg_attribute/,
  "Postgres's date and time readers": /DateStyle/,
};

/** What each dialect's bundle of `.run()` on a query of plain columns, on its usual driver alone, may hold of `ELSEWHERE`: nothing but pgvector's parameters on Postgres. */
const HELD: Record<Dialect, string[]> = {
  postgres: ["pgvector"],
  mysql: [],
  sqlite: [],
  clickhouse: [],
  sqlserver: [],
};

/** "reylo/module", "reylo/clauses" and "reylo", from the sources. */
const ALIAS = { "reylo/module": join(ROOT, "src", "module.ts"), "reylo/clauses": join(ROOT, "src", "clauses.ts"), reylo: join(ROOT, "src", "index.ts") };

/** The module a build step writes for a statement of one int column, on each dialect's usual driver alone: pg, mysql2, better-sqlite3. */
const MODULE: Record<Dialect, string> = {
  postgres: `import { definePostgresQuery, readNumber, pgDriver } from "reylo/module";\nconst q = definePostgresQuery({ sql: "select 1 as n", params: [], cardinality: "one", columns: [["n", "int"]], readers: { int: readNumber }, drivers: [pgDriver] });`,
  mysql: `import { defineMysqlQuery, mysql2Driver } from "reylo/module";\nconst q = defineMysqlQuery({ sql: "select 1 as n", params: [], cardinality: "one", columns: [["n", "int"]], drivers: [mysql2Driver] });`,
  sqlite: `import { defineSqliteQuery, syncSqliteDriver } from "reylo/module";\nconst q = defineSqliteQuery({ sql: "select 1 as n", params: [], cardinality: "one", columns: [["n", "int"]], drivers: [syncSqliteDriver] });`,
  clickhouse: `import { defineClickhouseQuery } from "reylo/module";\nconst q = defineClickhouseQuery({ sql: "select 1 as n", params: [], cardinality: "one", columns: [["n", "int"]] });`,  sqlserver: `import { defineSqlserverQuery } from "reylo/module";\nconst q = defineSqlserverQuery({ sql: "select 1 as n", params: [], cardinality: "one", columns: [["n", "int"]] });`,
};

/** A bundle of `module`, the text a build step writes, which runs its query with `.run()`: the files it holds and its text. */
async function bundle(module: string): Promise<{ files: string[]; text: string }> {
  const contents = `${module}\nexport const go = (client) => q.run(client, {});\n`;
  const { metafile, outputFiles } = await build({ stdin: { contents, resolveDir: ROOT }, bundle: true, minify: true, platform: "node", format: "esm", write: false, metafile: true, alias: ALIAS, logLevel: "silent" });
  const files = Object.entries(Object.values(metafile.outputs)[0]!.inputs).flatMap(([path, input]) => (input.bytesInOutput > 0 ? [path] : []));
  return { files, text: outputFiles[0]!.text };
}

test("a bundle of a query holds its dialect's drivers, and no other dialect's nor any error names its app doesn't import", async () => {
  for (const dialect of Object.keys(OWN) as Dialect[]) {
    // The module a build step writes, as src/loader.ts writes it.
    const { files, text } = await bundle(MODULE[dialect]);
    assert.deepEqual(files.filter((path) => /^src\/(decode|error-codes)/.test(path)).sort(), OWN[dialect].sort(), dialect);
    // Neither js.codecs nor Postgres's rarer types, which no module passed.
    for (const path of ["src/codecs.ts", "src/geojson.ts", "src/postgres-types.ts"]) assert.ok(!files.includes(path), `${dialect} holds ${path}`);
    for (const [part, marker] of Object.entries(ELSEWHERE)) assert.equal(marker.test(text), HELD[dialect].includes(part), `${dialect}: ${part}`);
  }
});

test("only a bundle that imports stream holds the Postgres cursor", async () => {
  const read = MODULE.postgres.replace('cardinality: "one"', 'cardinality: "many", readOnly: true');
  const ordinary = await bundle(`import { batch } from "reylo"; export { batch };\n${read}`);
  assert.ok(!ordinary.files.includes("src/stream.ts"));
  assert.doesNotMatch(ordinary.text, /pg-cursor|client_connection_check_interval/);
  const cursor = await bundle(`import { stream } from "reylo";\n${read}\nexport const rows = pool => stream(pool, q);`);
  assert.ok(cursor.files.includes("src/stream.ts"));
  assert.match(cursor.text, /client_connection_check_interval/);
});

test("a bundle holds js.codecs and Postgres's rarer types where a module passes them", async () => {
  const coded = await bundle(`import { definePostgresQuery, codecRuntime, readTimestamptz, pgDriver } from "reylo/module";\nconst q = definePostgresQuery({ sql: "select now() as at", params: [], columns: [["at", "timestamptz"]], codecs: { at: "instant" }, codecRuntime, readers: { timestamptz: readTimestamptz }, drivers: [pgDriver] });`);
  assert.ok(coded.files.includes("src/codecs.ts"));
  const typed = await bundle(`import { definePostgresQuery, postgresTypes, pgDriver } from "reylo/module";\nconst q = definePostgresQuery({ sql: "select point(1, 2) as p", params: [], columns: [["p", "point"]], postgresTypes, drivers: [pgDriver] });`);
  assert.ok(typed.files.includes("src/postgres-types.ts"));
  assert.match(typed.text, /lc_monetary/);
});

test("a query of Postgres's rarer types reads them with the postgresTypes its module passes, in a process of its own, and refuses them without", async () => {
  const decode = `export const go = () => JSON.stringify(q["~standard"].query.decode([["(1.5,-2)"]]));`;
  const run = async (module: string) => {
    const { outputFiles } = await build({ stdin: { contents: `${module}\n${decode}\n`, resolveDir: ROOT }, bundle: true, platform: "node", format: "esm", write: false, alias: ALIAS, logLevel: "silent" });
    return fresh(`${outputFiles[0]!.text}\ntry { console.log(go()); } catch (e) { console.log(e.message); }`);
  };
  assert.equal(await run(`import { definePostgresQuery, postgresTypes } from "reylo/module";\nconst q = definePostgresQuery({ sql: "select p from t", params: [], cardinality: "one", columns: [["p", "point"]], postgresTypes });`), '{"p":{"x":1.5,"y":-2}}');
  assert.match(await run(`import { definePostgresQuery } from "reylo/module";\nconst q = definePostgresQuery({ sql: "select p from t", params: [], cardinality: "one", columns: [["p", "point"]] });`), /^This query needs postgresTypes, which reads and writes a Postgres point, which its module doesn't pass/);
});

/** What `script` prints, run in a process of its own, where nothing has installed Postgres's rarer types. */
function fresh(script: string): string {
  // On standard input, since a bundle is past the length a command line takes on Windows.
  const out = spawnSync(process.execPath, ["--input-type=module"], { input: script, encoding: "utf8" });
  // A process that fails to start or crashes is the test's failure, never a value it prints.
  if (out.error) throw out.error;
  if (out.status !== 0) throw new Error(`The script exited with ${out.status}: ${out.stderr}`);
  return out.stdout.trim();
}

test("a kind needs Postgres's rarer types exactly where the module a build step writes imports them for it", () => {
  // Each kind with a value of it as Postgres writes it: a module imports postgresTypes for a kind
  // holdsRareKind names, and the run time reads a value of every other kind without them.
  const values: [kind: string, text: string][] = [
    ["int", "1"], ["int8", "1"], ["text", "x"], ["bool", "t"], ["decimal", "1.5"], ["float", "NaN"], ["json", "{}"], ["bytes", "\\x00"], ["vector", "[1]"],
    ["date", "2026-01-02"], ["timestamp", "2026-01-02 03:04:05"], ["timestamptz", "2026-01-02 03:04:05+00"], ["interval", "1 day"], ["int[]", "{1,2}"], ["text[][]", "{{a}}"],
    ["point", "(1,2)"], ["line", "{1,-1,0}"], ["lseg", "[(0,0),(1,1)]"], ["box", "(3,4),(1,2)"], ["path", "((0,0),(1,1))"], ["polygon", "((0,0),(1,1))"], ["circle", "<(1,2),3>"],
    ["box[]", "{(3,4),(1,2)}"], ["hstore", '"a"=>"1"'], ["money", "$1.00"], ["money[]", '{"$1.00"}'], ["range:int", "[1,5)"], ["multirange:int8", "{[1,3)}"], ["range:timestamptz[]", '{"[2026-01-01 00:00:00+00,)"}'],
    ["{int[]}[]", '{"{1,2}",NULL}'],
    ['(["a","int"])', "(1)"], ['(["a","int"])[]', '{"(1)"}'], ['(["p","text"],["q","int[]"])', '(x,"{1}")'],
  ];
  const values_ts = JSON.stringify(pathToFileURL(join(ROOT, "src", "values.ts")).href);
  const out = fresh(`const { holdsRareKind, textDecoder } = await import(${values_ts});
for (const [kind, text] of ${JSON.stringify(values)}) {
  let needs = false;
  const decode = textDecoder(kind);
  try { decode(text); } catch (e) { needs = /postgresTypes/.test(e.message); }
  console.log(kind, holdsRareKind(kind) === needs ? "ok" : "holds " + holdsRareKind(kind) + ", needs " + needs);
}`);
  assert.deepEqual(out.split("\n").filter((line) => !line.endsWith(" ok")), [], out);
});

test("PGlite reads a statement of plain columns in a process where nothing installed Postgres's rarer types, and refuses one of them before it runs", async () => {
  const run = async (module: string) => {
    const { outputFiles } = await build({ stdin: { contents: `${module}\nexport { q };\n`, resolveDir: ROOT }, bundle: true, platform: "node", format: "esm", write: false, alias: ALIAS, logLevel: "silent" });
    const pglite = JSON.stringify(pathToFileURL(join(DRIVERS, "@electric-sql", "pglite", "dist", "index.js")).href);
    return fresh(`${outputFiles[0]!.text}\nconst { PGlite } = await import(${pglite});\nconst db = new PGlite();\ntry { console.log(JSON.stringify(await q.run(db))); } catch (e) { console.log(e.message); }`);
  };
  assert.equal(await run(`import { definePostgresQuery, readNumber, pgliteDriver } from "reylo/module";\nconst q = definePostgresQuery({ sql: "select 1::int as n, 'x' as t", params: [], cardinality: "one", columns: [["n", "int"], ["t", "text"]], readers: { int: readNumber }, drivers: [pgliteDriver] });`), '{"n":1,"t":"x"}');
  // A JSON mask that holds no work asks for no rarer type.
  assert.equal(await run(`import { definePostgresQuery, readNumber, pgliteDriver } from "reylo/module";\nconst q = definePostgresQuery({ sql: "select 1::int as n", params: [], cardinality: "one", columns: [["n", "int"]], nonFinite: [null], readers: { int: readNumber }, drivers: [pgliteDriver] });`), '{"n":1}');
  assert.match(await run(`import { definePostgresQuery, pgliteDriver } from "reylo/module";\nconst q = definePostgresQuery({ sql: "insert into nowhere default values returning point(1, 2) as p", params: [], cardinality: "one", columns: [["p", "point"]], source: "p.sql", drivers: [pgliteDriver] });`), /^p\.sql: This query needs postgresTypes, which reads and writes a Postgres point, which its module doesn't pass/);
});

test("a reader a later module installs reads the values of a decoder built before it, as a driver's table keeps one by type", () => {
  const values_ts = JSON.stringify(pathToFileURL(join(ROOT, "src", "values.ts")).href);
  const out = fresh(`const { installReaders, readJson, textDecoder } = await import(${values_ts});
const json = textDecoder("json");
const before = json('{"a":1}');
installReaders({ json: readJson });
console.log(JSON.stringify([before, json('{"a":1}'), textDecoder("text")("x")]));`);
  assert.equal(out, '["{\\"a\\":1}",{"a":1},"x"]');
});

test("an app that imports a database's error names from reylo bundles that list alone, and the rest of reylo's root none", async () => {
  for (const [name, list] of [["postgresErrors", "src/error-codes-postgres.ts"], ["mysqlErrors", "src/error-codes-mysql.ts"], ["clickhouseErrors", "src/error-codes-clickhouse.ts"]] as const) {
    const { metafile } = await build({ stdin: { contents: `import { ${name} } from "reylo";\nexport const names = ${name};\n`, resolveDir: ROOT }, bundle: true, minify: true, platform: "node", format: "esm", write: false, metafile: true, alias: ALIAS, logLevel: "silent" });
    const files = Object.entries(Object.values(metafile.outputs)[0]!.inputs).flatMap(([path, input]) => (input.bytesInOutput > 0 && path.startsWith("src/") ? [path] : []));
    assert.deepEqual(files.sort(), [list, "src/errors.ts"].sort(), name);
  }
});

/** What `count(q)` returns, as `[typeof, value]`, for `module`'s query `q` on the client `connect` makes as `db`, in a process of its own, where its readers are only the ones its modules install: first over a filter whose assembler, as an older copy of reylo's would, writes the query and passes no reader, then over every row, then over none. */
async function counted(module: string, connect: string, run = "run", end = "db.end?.()"): Promise<string> {
  const { outputFiles } = await build({ stdin: { contents: `${module}\nexport { q };\nexport { count, where } from "reylo";\n`, resolveDir: ROOT }, bundle: true, platform: "node", format: "esm", write: false, alias: ALIAS, logLevel: "silent" });
  return fresh(`${outputFiles[0]!.text}\n{\n${connect}\ntry {\n  const CLAUSE = Symbol.for("reylo.clause");\n  const older = (c) => ({ [CLAUSE]: { ...c[CLAUSE], assemble: (m, cs) => ({ ...c[CLAUSE].assemble(m, cs), readers: undefined }) } });\n  const totals = [await count(q.extend(older(where(["true"])))).${run}(db), await count(q).${run}(db), await count(q.extend(where(["false"]))).${run}(db)];\n  console.log(JSON.stringify(totals.map((n) => [typeof n, n])));\n} finally { await ${end}; }\n}`);
}

const COUNTS = '[["number",1],["number",1],["number",0]]';

test("count() reads its number on Postgres in a process none of whose modules reads a float column", async () => {
  const pglite = JSON.stringify(pathToFileURL(join(DRIVERS, "@electric-sql", "pglite", "dist", "index.js")).href);
  const connect = `const { PGlite } = await import(${pglite});\nconst db = new PGlite();`;
  // A module of a text column alone, which passes no reader, and one of an int and a text, which passes the int's.
  for (const module of [
    `import { definePostgresQuery, pgliteDriver } from "reylo/module";\nconst q = definePostgresQuery({ sql: "select 'x' as t", params: [], columns: [["t", "text"]], outer: {}, drivers: [pgliteDriver] });`,
    `import { definePostgresQuery, readNumber, pgliteDriver } from "reylo/module";\nconst q = definePostgresQuery({ sql: "select 1::int as n, 'x' as t", params: [], columns: [["n", "int"], ["t", "text"]], readers: { int: readNumber }, outer: {}, drivers: [pgliteDriver] });`,
  ]) {
    assert.equal(await counted(module, connect, "run", "db.close()"), COUNTS, module);
  }
});

test("an app's bundle holds the SQL writer of clauses and counts only where it imports one", async () => {
  const text = async (contents: string) => (await build({ stdin: { contents, resolveDir: ROOT }, bundle: true, platform: "node", format: "esm", write: false, alias: ALIAS, logLevel: "silent" })).outputFiles[0]!.text;
  // The writer names the query it writes around a statement reylo_query.
  assert.ok(!(await text(`${MODULE.postgres}\nexport { q };`)).includes("reylo_query"));
  assert.ok((await text(`${MODULE.postgres}\nexport { q };\nexport { count } from "reylo";`)).includes("reylo_query"));
  assert.ok((await text(`${MODULE.postgres}\nexport { q };\nexport { limit } from "reylo";`)).includes("reylo_query"));
});

test("count() reads its number on Postgres over a query another copy of reylo built, with that copy's own readers", async () => {
  // Two bundles are two copies of reylo, each with its own readers: the query's reads no float column of its own.
  const dir = mkdtempSync(join(tmpdir(), "reylo-copies-"));
  try {
    const bundle = async (contents: string, file: string) => {
      const { outputFiles } = await build({ stdin: { contents, resolveDir: ROOT }, bundle: true, platform: "node", format: "esm", write: false, alias: ALIAS, logLevel: "silent" });
      writeFileSync(join(dir, file), outputFiles[0]!.text);
      return JSON.stringify(pathToFileURL(join(dir, file)).href);
    };
    const query = await bundle(`import { definePostgresQuery, pgliteDriver } from "reylo/module";\nexport const q = definePostgresQuery({ sql: "select 'x' as t", params: [], columns: [["t", "text"]], outer: {}, drivers: [pgliteDriver] });`, "query.mjs");
    const counter = await bundle(`export { count } from "reylo";`, "count.mjs");
    const pglite = JSON.stringify(pathToFileURL(join(DRIVERS, "@electric-sql", "pglite", "dist", "index.js")).href);
    const out = fresh(`const { q } = await import(${query});\nconst { count } = await import(${counter});\nconst { PGlite } = await import(${pglite});\nconst db = new PGlite();\ntry {\n  const n = await count(q).run(db);\n  console.log(JSON.stringify([typeof n, n]));\n} finally { await db.close(); }`);
    assert.equal(out, '["number",1]');
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test("count() reads its number on pg and postgres.js in a process none of whose modules reads a float column", { skip: pgLive }, async () => {
  const module = `import { definePostgresQuery, pgDriver, postgresJsDriver } from "reylo/module";\nconst q = definePostgresQuery({ sql: "select 'x' as t", params: [], columns: [["t", "text"]], outer: {}, drivers: [pgDriver, postgresJsDriver] });`;
  const url = JSON.stringify(PG);
  const pg = JSON.stringify(pathToFileURL(join(DRIVERS, "pg", "lib", "index.js")).href);
  const postgres = JSON.stringify(pathToFileURL(join(DRIVERS, "postgres", "src", "index.js")).href);
  assert.equal(await counted(module, `const { default: pg } = await import(${pg});\nconst db = new pg.Pool({ connectionString: ${url} });`), COUNTS);
  assert.equal(await counted(module, `const { default: postgresJs } = await import(${postgres});\nconst db = postgresJs(${url}, { onnotice: () => {} });`), COUNTS);
});

test("count() reads its number on MySQL in a process of its own", { skip: mysqlLive }, async () => {
  const mysql2 = JSON.stringify(pathToFileURL(join(DRIVERS, "mysql2", "promise.js")).href);
  const mysql = `import { defineMysqlQuery, mysql2Driver } from "reylo/module";\nconst q = defineMysqlQuery({ sql: "select 'x' as t", params: [], columns: [["t", "text"]], outer: {}, drivers: [mysql2Driver] });`;
  assert.equal(await counted(mysql, `const { default: mysqlPromise } = await import(${mysql2});\nconst db = mysqlPromise.createPool(${JSON.stringify(MYSQL)});`), COUNTS);
});

test("count() reads its number on SQLite in a process of its own", async () => {
  const sqlite = `import { defineSqliteQuery, syncSqliteDriver } from "reylo/module";\nconst q = defineSqliteQuery({ sql: "select 'x' as t", params: [], columns: [["t", "text"]], outer: {}, drivers: [syncSqliteDriver] });`;
  assert.equal(await counted(sqlite, `const { DatabaseSync } = await import("node:sqlite");\nconst db = new DatabaseSync(":memory:");`, "runSync", "db.close()"), COUNTS);
});

test("importing clauses and count from reylo or reylo/clauses bundles only the clause writer, never migrate or dialect drivers", async () => {
  for (const specifier of ["reylo", "reylo/clauses"]) {
    const { metafile } = await build({
      stdin: { contents: `import { count, limit, offset, orderBy, sql, where } from ${JSON.stringify(specifier)};\nexport { count, limit, offset, orderBy, sql, where };\n`, resolveDir: ROOT },
      bundle: true,
      minify: true,
      platform: "node",
      format: "esm",
      write: false,
      metafile: true,
      alias: ALIAS,
      logLevel: "silent",
    });
    const files = Object.entries(Object.values(metafile.outputs)[0]!.inputs).flatMap(([path, input]) => (input.bytesInOutput > 0 && path.startsWith("src/") ? [path] : []));
    for (const forbidden of [/^src\/migrate/, /^src\/decode/, /^src\/error-codes/, /^src\/errors\.ts$/, /^src\/build-time\.ts$/, /^src\/codecs\.ts$/, /^src\/postgres-types\.ts$/]) {
      assert.deepEqual(files.filter((f) => forbidden.test(f)), [], `${specifier} pulled ${forbidden}`);
    }
    assert.ok(files.includes("src/clauses-core.ts"), specifier);
  }
});

test("unbundled ESM imports of reylo/clauses and reylo/module never load the migrate WebAssembly module or error tables", () => {
  const loaded = (entry: string): string[] => {
    const out = fresh(`import { registerHooks } from "node:module";
const files = new Set();
registerHooks({
  resolve(specifier, context, next) {
    const r = next(specifier, context);
    const i = r.url.indexOf("/src/");
    if (i !== -1) files.add(r.url.slice(i + 5));
    return r;
  },
});
await import(${JSON.stringify(pathToFileURL(join(ROOT, "src", entry)).href)});
console.log(JSON.stringify([...files].sort()));`);
    return JSON.parse(out) as string[];
  };
  const clauses = loaded("clauses.ts");
  assert.ok(!clauses.some((f) => f.startsWith("migrate") || f.startsWith("decode") || f.startsWith("error-codes") || f === "errors.ts" || f === "build-time.ts" || f === "codecs.ts" || f === "postgres-types.ts" || f === "stream.ts"), clauses.join(", "));
  const mod = loaded("module.ts");
  assert.ok(!mod.some((f) => f.startsWith("migrate") || f === "errors.ts" || f === "error-codes-mysql.ts" || f === "error-codes-postgres.ts" || f === "error-codes-clickhouse.ts" || f === "build-time.ts" || f === "stream.ts"), mod.join(", "));
});

test("importing only sql from a bundler .sql module drops definePostgresQuery and the run time", async () => {
  const dir = mkdtempSync(join(tmpdir(), "reylo-pure-module-"));
  try {
    writeFileSync(
      join(dir, "q.mjs"),
      `import { definePostgresQuery, readNumber, pgDriver } from "reylo/module";\nexport const sql = "select 1 as n";\nexport const raw = "select 1 as n\\n";\nexport const params = [];\nexport default /* @__PURE__ */ definePostgresQuery({ sql: raw, params, cardinality: "one", text: sql, columns: [["n", "int"]], readers: { int: readNumber }, drivers: [pgDriver] });\n`,
    );
    writeFileSync(
      join(dir, "mssql_q.mjs"),
      `import { defineSqlserverQuery } from "reylo/module";\nimport ReyloMssql from "mssql";\nexport const sql = "select @p1 as n";\nexport const raw = "select :id as n\\n";\nexport const params = ["id"];\nexport default /* @__PURE__ */ defineSqlserverQuery({ sql: raw, params, cardinality: "one", text: sql, order: ["id"], columns: [["n", "int"]], libraries: { get mssql() { return ReyloMssql.TYPES; } } });\n`,
    );
    for (const [file, pattern] of [["./q.mjs", /select 1 as n/], ["./mssql_q.mjs", /select @p1 as n/]] as const) {
      const { metafile, outputFiles } = await build({
        stdin: { contents: `import { sql } from ${JSON.stringify(file)};\nexport { sql };\n`, resolveDir: dir },
        bundle: true,
        minify: true,
        platform: "node",
        format: "esm",
        external: ["mssql"],
        write: false,
        metafile: true,
        alias: ALIAS,
        logLevel: "silent",
      });
      const files = Object.entries(Object.values(metafile.outputs)[0]!.inputs).flatMap(([path, input]) => (input.bytesInOutput > 0 && path.startsWith("src/") ? [path] : []));
      assert.deepEqual(files, [], file);
      assert.match(outputFiles[0]!.text, pattern, file);
    }
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
