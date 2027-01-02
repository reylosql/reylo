// What an app's bundle holds of Reylo: its adapter with that driver alone, and the reader of each
// column and the writer of each parameter its queries have, and nothing else. Each adapter's bundle
// of one query has a budget, which a change that adds to every app must raise here to pass.
import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { isBuiltin } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { spawnSync } from "node:child_process";
import { pathToFileURL } from "node:url";
import { gzipSync } from "node:zlib";
import { build, type BuildOptions } from "esbuild";
import type { Dialect } from "../src/definition.ts";
import type { EngineType, JsonSchema } from "../src/engine-type.ts";
import { array, checked, enumOf, field, lite, my, pg, record } from "./descriptors.ts";
import { codeOf, columnsOf, type Case } from "./emitted.ts";
import { DRIVERS, MYSQL, mysqlLive, PG, pgLive, ROOT } from "./helpers.ts";

const ADAPTERS = readdirSync(join(ROOT, "src", "adapters")).map((file) => file.replace(/\.ts$/, ""));
/** The package's own subpaths, from the sources: the root last, since an alias takes the paths under it too. */
const ALIAS: Record<string, string> = Object.fromEntries([
  ...["module", "clauses"].map((name) => [`reylo/${name}`, join(ROOT, "src", `${name}.ts`)]),
  ...ADAPTERS.map((name) => [`reylo/adapters/${name}`, join(ROOT, "src", "adapters", `${name}.ts`)]),
  ...["postgres", "mysql", "sqlite"].map((name) => [`reylo/${name}`, join(ROOT, "src", `${name}.ts`)]),
  ["reylo", join(ROOT, "src", "index.ts")],
]);

/** A bundle of an app's file, minified: its text, and the source files that have bytes in it. */
async function bundle(contents: string, options: BuildOptions = {}): Promise<{ text: string; files: string[] }> {
  const { metafile, outputFiles } = await build({
    stdin: { contents, resolveDir: ROOT }, bundle: true, minify: true, platform: "node", format: "esm", target: "es2022", write: false, metafile: true, alias: ALIAS, external: ["mssql"], logLevel: "silent", ...options,
  });
  const files = Object.entries(Object.values(metafile!.outputs)[0]!.inputs).flatMap(([path, { bytesInOutput }]) => (bytesInOutput > 0 && path.startsWith("src/") ? [path] : []));
  return { text: outputFiles![0]!.text, files: files.sort() };
}
/** An app's imports of `.sql` files, each as the module a build step writes for it. */
const queries = (modules: Record<string, string>): BuildOptions => ({
  plugins: [{
    name: "sql",
    setup(b) {
      b.onResolve({ filter: /\.sql$/ }, ({ path }) => ({ path, namespace: "sql" }));
      b.onLoad({ filter: /.*/, namespace: "sql" }, ({ path }) => ({ contents: modules[path]!, resolveDir: ROOT }));
    },
  }],
});

const MYSQL_ADAPTERS = ["mysql2", "mysql2-hyperdrive", "mariadb", "mariadb-hyperdrive", "planetscale"];
const SQLITE_ADAPTERS = ["better-sqlite3", "node-sqlite", "bun-sqlite", "libsql", "turso", "d1", "durable-objects", "sqlite-wasm", "sql.js", "sqlite3", "sqlite"];
const dialectOf = (adapter: string): Dialect => (MYSQL_ADAPTERS.includes(adapter) ? "mysql" : SQLITE_ADAPTERS.includes(adapter) ? "sqlite" : adapter === "mssql" ? "sqlserver" : adapter === "clickhouse" ? "clickhouse" : "postgres");

/** An id's type and a name's on each database. */
const TYPES = {
  postgres: [pg("int4"), pg("text")],
  mysql: [my("int"), my("varchar")],
  sqlite: [lite("integer"), lite("text")],
  sqlserver: [{ kind: "integer", bits: 32, label: "int" }, { kind: "string", label: "nvarchar" }],
  clickhouse: [{ kind: "integer", bits: 32, label: "Int32" }, { kind: "string", label: "String" }],
} as Record<Dialect, readonly [id: EngineType, name: EngineType]>;
/** The module of a query of one row's id and name by its id. */
async function getUser(dialect: Dialect): Promise<string> {
  const [type, name] = TYPES[dialect];
  return codeOf({ dialect, source: "src/get_user.sql", params: [{ name: "id", type }], columns: [{ name: "id", type }, { name: "name", type: name }], analysis: { cardinality: "at_most_one" } });
}
/** An app that runs that one query on `adapter`. */
const app = async (adapter: string) =>
  bundle(`import { reylo } from "reylo/adapters/${adapter}";\nimport getUser from "get_user.sql";\nexport const go = (client) => reylo(client).${adapter === "watch" ? "watch" : "run"}(getUser, { id: 1 });`, queries({ "get_user.sql": await getUser(dialectOf(adapter)) }));

/** The most bytes each adapter's bundle of one query has, minified, and then gzipped, where a hundred or so are the difference between one zlib and another. */
const BUDGET: Record<string, readonly [minified: number, gzipped: number]> = {
  "better-sqlite3": [19700, 8700],
  "bun-sql": [34300, 14400],
  "bun-sqlite": [19700, 8700],
  "clickhouse": [42000, 16700],
  "d1": [22100, 9600],
  "drizzle": [16900, 7700],
  "durable-objects": [19500, 8600],
  "knex": [36200, 14900],
  "kybersql": [22600, 9700],
  "libsql": [22900, 9900],
  "mariadb": [21400, 9400],
  "mariadb-hyperdrive": [23400, 10300],
  // With what reads the type beside a clause's value.
  "mssql": [35300, 14600],
  "mysql2": [21400, 9500],
  "mysql2-hyperdrive": [23700, 10400],
  "neon": [16700, 7400],
  "node-sqlite": [19700, 8700],
  "pg": [22100, 9500],
  "pg-promise": [17000, 7700],
  "pglite": [16900, 7700],
  "planetscale": [20900, 9200],
  "postgres": [21900, 9500],
  "slonik": [18600, 8300],
  "sql.js": [18300, 8100],
  "sqlite": [22000, 9500],
  "sqlite-wasm": [18500, 8100],
  "sqlite3": [22100, 9500],
  "turso": [24200, 10300],
  "watch": [6900, 3400],
};

test("each adapter's bundle of one query is within its budget", async () => {
  const sizes = await Promise.all(ADAPTERS.map(async (adapter) => {
    const { text } = await app(adapter);
    return { adapter, size: [Buffer.byteLength(text), gzipSync(text, { level: 9 }).length] as const };
  }));
  const shown = (of: typeof sizes) => of.map(({ adapter, size }) => `  ${JSON.stringify(adapter)}: [${size.join(", ")}],`).join("\n");
  const over = sizes.filter(({ adapter, size }) => size.some((bytes, i) => bytes > (BUDGET[adapter]?.[i] ?? 0)));
  assert.equal(over.length, 0, `Over budget. Every app sends what this change adds, so raise a budget only where it is worth that:\n${shown(over)}`);
  // A budget far above its bundle holds nothing.
  const under = sizes.filter(({ adapter, size }) => BUDGET[adapter]![0] - size[0] > 600);
  assert.equal(under.length, 0, `Well under budget, so lower it:\n${shown(under)}`);
});

/** What each of Reylo's own drivers adds to the client it is made on, which the bundle leaves out. */
const OWN: Record<string, readonly [minified: number, gzipped: number]> = { postgres: [45400, 18600], mysql: [56900, 23200], sqlite: [33800, 14100] };
test("what each of Reylo's own drivers adds to its client is within its budget", async () => {
  for (const [name, [minified, gzipped]] of Object.entries(OWN)) {
    const code = `import { sql } from "reylo/${name}";\nimport getUser from "get_user.sql";\nexport const go = () => sql.run(getUser, { id: 1 });`;
    const { text, files } = await bundle(code, { ...queries({ "get_user.sql": await getUser(name as Dialect) }), external: ["postgres", "mysql2"] });
    const size = [Buffer.byteLength(text), gzipSync(text, { level: 9 }).length] as const;
    assert.ok(size[0] <= minified && size[1] <= gzipped && size[0] > minified - 600, `"${name}": [${size.join(", ")}] against [${minified}, ${gzipped}]`);
    assert.deepEqual(files.filter((f) => /tooling|engine|analyze|adapters\//.test(f)), []);
    // One nobody uses is dropped whole, its client with it.
    assert.equal((await bundle(`import { sql, ${name === "sqlite" ? "DatabaseSync" : "Database"} } from "reylo/${name}";\nexport const x = 1;`, { external: [] })).text.length < 40, true);
  }
});

test("another query adds to a bundle no more than its own module", async () => {
  const columns = columnsOf(["int4", "text", "timestamptz", "jsonb"].map((name) => pg(name)));
  const names = Array.from({ length: 11 }, (_, i) => `q${i}`);
  const modules = Object.fromEntries(await Promise.all(names.map(async (name) => [`${name}.sql`, await codeOf({ dialect: "postgres", source: `src/${name}.sql`, columns, params: [{ name: "id", type: pg("int4") }] })] as const)));
  const size = async (used: string[]) => (await bundle(`import { reylo } from "reylo/adapters/pg";\n${used.map((name) => `import ${name} from "${name}.sql";`).join("\n")}\nexport const all = [reylo, ${used.join(", ")}];`, queries(modules))).text.length;
  const [one, eleven] = [await size(names.slice(0, 1)), await size(names)];
  assert.ok((eleven - one) / 10 < modules["q0.sql"]!.length, `each further query adds ${(eleven - one) / 10} bytes, and its module has ${modules["q0.sql"]!.length}`);
});

/** Text only one driver's adapter holds. */
const DRIVER: Record<string, RegExp> = {
  "Knex": /a Knex instance over/, "Slonik": /a Slonik pool/, "PGlite": /PGlite or its transaction/, "postgres.js": /a postgres\.js client/, "Bun.sql": /a Bun\.sql client/, "pg-promise": /a pg-promise database/, "pg": /a pg Pool or Client/, "Neon": /Neon's neon\(\)/,
};
/** Text only a statement of some types, or a feature an app imports, brings. */
const PIECE: Record<string, RegExp> = {
  "money": /not the C locale's form/, "a range": /is a bound, never null/, "pgvector": /pgvector/, "a date": /DateStyle/, "the live database's catalog": /pg_catalog\.pg_attribute/,
  "js.codecs": /Temporal/, "JSON Schema": /multipleOf/, "clauses": /reylo_query/,
};
const held = (text: string, parts: Record<string, RegExp>) => Object.entries(parts).flatMap(([part, marker]) => (marker.test(text) ? [part] : []));

test("a bundle holds its adapter's driver and no other's, and no piece its query doesn't use", async () => {
  const drivers: Record<string, string> = { pg: "pg", postgres: "postgres.js", kybersql: "postgres.js", neon: "Neon", pglite: "PGlite", "pg-promise": "pg-promise", slonik: "Slonik" };
  for (const adapter of ADAPTERS) {
    const { text, files } = await app(adapter), dialect = dialectOf(adapter);
    if (adapter in drivers) assert.deepEqual(held(text, DRIVER), [drivers[adapter]], adapter);
    assert.deepEqual(held(text, PIECE), [], adapter);
    // Bun.sql and Knex each run on several databases.
    if (!["bun-sql", "knex"].includes(adapter)) {
      const of = files.flatMap((path) => /^src\/(?:drivers|error-codes)-(\w+)\.ts$/.exec(path)?.[1] ?? []);
      assert.deepEqual([...new Set(of)], adapter === "watch" ? [] : [dialect], adapter);
    }
    assert.equal(files.includes("src/stream.ts"), ["pg", "postgres", "kybersql"].includes(adapter), `${adapter}: stream()`);
    assert.equal(files.includes("src/watch.ts"), ["watch", "kybersql"].includes(adapter), `${adapter}: watch()`);
  }
});

test("a bundle holds the reader and the writer of a type where a query has it, and of no other", async () => {
  const holds = async (of: Omit<Case, "dialect">) => held((await bundle(`import q from "q.sql";\nexport { q };`, queries({ "q.sql": await codeOf({ dialect: "postgres", ...of }) }))).text, PIECE);
  const columns = async (...types: EngineType[]) => holds({ columns: columnsOf(types) });
  assert.deepEqual(await columns(pg("int4"), pg("text"), pg("jsonb"), array(pg("int8")), enumOf("mood", ["ok"])), []);
  assert.deepEqual(await columns(pg("timestamptz")), ["a date"]);
  assert.ok((await columns(pg("money"))).includes("money"));
  assert.ok((await columns(record([field("a", pg("int4"))], "public.pair"))).includes("the live database's catalog"));
  assert.ok((await holds({ params: [{ name: "r", type: pg("int4range") }] })).includes("a range"));
  assert.deepEqual(await holds({ params: [{ name: "doc", type: { kind: "json" }, schema: { type: "object" } }] }), ["JSON Schema"]);
  // A structured parameter brings the checks of its members' types alone, and a document's numbers no validator.
  const rows = (type: EngineType, schema?: JsonSchema) => holds({ params: [{ name: "r", type: array(record([field("v", type)])), members: [{ written: "v", ...(schema && { schema }) }] }] });
  for (const type of ["int8", "text", "timestamptz", "numeric", "jsonb"]) assert.deepEqual(await rows(pg(type)), [], type);
  assert.deepEqual(await rows({ kind: "json" }, { type: "object" }), ["JSON Schema"]);
  assert.deepEqual(await columns(checked({ type: "object", properties: { n: { type: "integer", format: "int64" } } })), []);
});

test("a file of the run time leaves nothing in a bundle that uses nothing of it", async () => {
  const { metafile } = await build({ entryPoints: [...Object.values(ALIAS), join(ROOT, "src", "effect.ts"), join(ROOT, "src", "better-auth.ts")], bundle: true, platform: "node", format: "esm", write: false, outdir: "out", metafile: true, external: ["mssql", "effect", "effect/*", "better-auth", "better-auth/*"], logLevel: "silent" });
  // An app imports an adapter's own file for its one export, and each reads its database's errors.
  const files = Object.keys(metafile.inputs).filter((path) => path.startsWith("src/") && !path.startsWith("src/adapters/") && path !== "src/query-error.ts");
  assert.ok(files.length > 30);
  await Promise.all(files.map(async (file) => {
    // The file alone, imported for its effects, with every import of its own left outside.
    const alone: BuildOptions = { alias: {}, plugins: [{ name: "alone", setup: (b) => void b.onResolve({ filter: /./ }, ({ importer, path }) => (importer === "<stdin>" ? { path: join(ROOT, file), sideEffects: true } : { path, external: true, sideEffects: false })) }] };
    const { text } = await bundle(`import "./${file}";`, alone);
    assert.equal(text.replace(/import(?:[^;"]*from)?"[^"]*";/g, "").trim(), "", `${file}: a constant a bundler can't tell has no effect needs /* @__PURE__ */`);
  }));
});

test("an app that imports a query's text, a database's error names or a clause from reylo bundles that alone", async () => {
  const only = async (contents: string, modules: Record<string, string> = {}) => (await bundle(contents, queries(modules))).files;
  for (const dialect of ["postgres", "sqlserver"] as const) assert.deepEqual(await only(`import { sql } from "get_user.sql";\nexport { sql };`, { "get_user.sql": await getUser(dialect) }), [], dialect);
  for (const [name, list] of [["postgresErrors", "src/error-codes-postgres.ts"], ["mysqlErrors", "src/error-codes-mysql.ts"], ["clickhouseErrors", "src/error-codes-clickhouse.ts"]] as const) {
    assert.deepEqual(await only(`import { ${name} } from "reylo";\nexport const names = ${name};`), [list, "src/errors.ts"], name);
  }
  assert.deepEqual(await only(`export { definePlugin } from "reylo";`), ["src/plugin.ts", "src/version-range.ts", "src/version.ts"]);
  for (const specifier of ["reylo", "reylo/clauses"]) {
    const files = await only(`export { count, limit, offset, orderBy, sql, where } from "${specifier}";`);
    assert.ok(files.includes("src/clauses-core.ts"), specifier);
    assert.deepEqual(files.filter((path) => /^src\/(?:migrate|drivers|adapter|error-codes|errors|build-time|stream|watch|resolve|plugin)/.test(path)), [], specifier);
  }
});

/** What `script` prints, run in a process of its own. */
function fresh(script: string): string {
  // On standard input, since a bundle is past the length a command line takes on Windows.
  const out = spawnSync(process.execPath, ["--input-type=module"], { input: script, encoding: "utf8" });
  // A process that fails to start or crashes is the test's failure, never a value it prints.
  if (out.error) throw out.error;
  if (out.status !== 0) throw new Error(`The script exited with ${out.status}: ${out.stderr}`);
  return out.stdout.trim();
}

test("a query, its adapter and a count of it run from bundles of their own, each with its own copy of Reylo", { skip: pgLive || mysqlLive }, async () => {
  const dir = mkdtempSync(join(tmpdir(), "reylo-copies-"));
  const file = (...parts: string[]) => JSON.stringify(pathToFileURL(join(DRIVERS, ...parts)).href);
  const connect: Record<string, string> = {
    pg: `const { default: { Pool } } = await import(${file("pg", "lib", "index.js")}); const client = new Pool({ connectionString: ${JSON.stringify(PG)} });`,
    postgres: `const { default: postgres } = await import(${file("postgres", "src", "index.js")}); const client = postgres(${JSON.stringify(PG)}, { onnotice() {} });`,
    pglite: `const { PGlite } = await import(${file("@electric-sql", "pglite", "dist", "index.js")}); const client = new PGlite();`,
    mysql2: `const { default: mysql } = await import(${file("mysql2", "promise.js")}); const client = mysql.createPool(${JSON.stringify(MYSQL)});`,
    "node-sqlite": `const { DatabaseSync } = await import("node:sqlite"); const client = new DatabaseSync(":memory:");`,
  };
  const written = async (name: string, contents: string, modules: Record<string, string> = {}) => {
    const path = join(dir, name);
    writeFileSync(path, (await bundle(contents, queries(modules))).text);
    return JSON.stringify(pathToFileURL(path).href);
  };
  try {
    const clauses = await written("clauses.mjs", `export { count, where } from "reylo";`);
    for (const [adapter, client] of Object.entries(connect)) {
      const dialect = dialectOf(adapter);
      // A statement of one text column, whose module reads no number: the count reads its own.
      const module = (await codeOf({ dialect, columns: [{ name: "t", type: TYPES[dialect][1] }], analysis: { outer: {} } })).replace(/^export const (sql|raw) = .*$/gm, `export const $1 = "select 'x' as t";`);
      const query = await written(`${adapter}-query.mjs`, `import q from "q.sql";\nexport { q };`, { "q.sql": module });
      const own = await written(`${adapter}.mjs`, `export { reylo } from "reylo/adapters/${adapter}";`);
      const out = fresh(`const { q } = await import(${query}), { reylo } = await import(${own}), { count, where } = await import(${clauses});
${client}
const db = reylo(client);
console.log(JSON.stringify([await db.run(q), await db.run(count(q)), await db.run(count(q.extend(where(["1 = 0"]))))]));
await (client.end ?? client.close).call(client);`);
      assert.equal(out, '[[{"t":"x"}],1,0]', adapter);
    }
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test("Node loads no migration engine, error names or build step with reylo/module, reylo/clauses or an adapter", () => {
  const loaded = (entry: string): string[] =>
    JSON.parse(fresh(`import { registerHooks } from "node:module";
const files = new Set();
registerHooks({
  resolve(specifier, context, next) {
    const r = next(specifier, context);
    const i = r.url.indexOf("/src/");
    if (i !== -1) files.add(r.url.slice(i + 5));
    return r;
  },
});
await import(${JSON.stringify(pathToFileURL(join(ROOT, "src")).href)} + "/${entry}");
console.log(JSON.stringify([...files].sort()));`)) as string[];
  for (const entry of ["clauses.ts", "module.ts", "adapters/pg.ts", "adapters/node-sqlite.ts"]) {
    assert.deepEqual(loaded(entry).filter((file) => /^(?:migrate|errors\.ts|error-codes-(?!sqlite)|build-time|tooling|engine\.ts|native)/.test(file)), [], entry);
  }
});

test("each package an entry point imports is one package.json declares, so that a strict install finds it", async () => {
  const { exports, dependencies = {}, peerDependencies = {} } = JSON.parse(readFileSync(join(ROOT, "package.json"), "utf8")) as Record<string, Record<string, string>>;
  const entryPoints = Object.values(exports!).filter((file) => typeof file === "string" && file.endsWith(".ts")).map((file) => join(ROOT, file));
  const { metafile } = await build({ entryPoints, bundle: true, platform: "node", format: "esm", write: false, outdir: "out", metafile: true, packages: "external", logLevel: "silent" });
  const imported = new Set(Object.values(metafile!.outputs).flatMap((o) => o.imports).filter((i) => i.external && !isBuiltin(i.path)).map((i) => i.path.split("/").slice(0, i.path.startsWith("@") ? 2 : 1).join("/")));
  assert.deepEqual([...imported].filter((name) => !(name in dependencies || name in peerDependencies)), []);
  assert.ok(imported.has("mssql"));
});
