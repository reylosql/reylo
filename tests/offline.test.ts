// `REYLO_OFFLINE`: every step that types a `.sql` file reads `reylo/.cache/` alone, whatever database
// the URL names. `reylo generate:typescript` has its own test in generate.test.ts.
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, symlinkSync, writeFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { build } from "esbuild";
import reylo from "../src/esbuild.ts";
import { analyze as descriptorOf } from "../src/index.ts";
import { Session } from "../src/analyze.ts";
import { sqlModule } from "../src/loader.ts";
import { closeSessions, pgLive, postgresDatabase, ROOT } from "./helpers.ts";

const SELECT = "select id, name from users where id = :id\n";
const MISSING = "Offline (REYLO_OFFLINE in the environment), and reylo/.cache has no analysis of this statement: build once where the database can be reached, with offline builds off";
const ENV = { PATH: process.env.PATH, ...(process.env.REYLO_ENGINE_PATH ? { REYLO_ENGINE_PATH: process.env.REYLO_ENGINE_PATH } : {}) };
const EMPTY = { DATABASE_URL: "file:./empty.db" };
const OFFLINE = { ...EMPTY, REYLO_OFFLINE: "1" };

/** A project with the database that types its query, and an empty one, as a test job's is. */
function project(): string {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "reylo-offline-")));
  const compilerOptions = { target: "esnext", module: "nodenext", lib: ["esnext"], types: [], strict: true, noEmit: true, incremental: true, tsBuildInfoFile: "main.tsbuildinfo", skipLibCheck: true, allowImportingTsExtensions: true };
  for (const [name, text] of Object.entries({
    "package.json": `{ "type": "module" }`,
    "tsconfig.json": JSON.stringify({ compilerOptions, contentMappers: [{ package: "reylo" }], include: ["main.ts"] }),
    "main.ts": `import getUser, { type Row } from "./get_user.sql";\nexport const name = (row: Row): string => row.name;\nexport default getUser;\n`,
    "get_user.sql": SELECT,
  })) writeFileSync(join(root, name), text);
  mkdirSync(join(root, "node_modules"));
  symlinkSync(ROOT, join(root, "node_modules", "reylo"));
  for (const [file, sql] of [["app.db", "create table users (id integer primary key, name text not null)"], ["empty.db", "create table other (id integer)"]] as const) {
    const db = new DatabaseSync(join(root, file));
    db.exec(sql);
    db.close();
  }
  return root;
}

async function analyze(root: string, env: Record<string, string>, sql = SELECT) {
  const session = await Session.open(root, env);
  try {
    return await session.analyze(sql);
  } finally {
    await session.close();
  }
}

test("REYLO_OFFLINE, 1 or true in any case, reads the saved analysis and never the database", async () => {
  const root = project();
  const none = await analyze(root, OFFLINE);
  assert.deepEqual(none, { ok: false, message: MISSING, code: 4 });
  const typed = await analyze(root, { DATABASE_URL: "file:./app.db" });
  assert.ok(typed.ok && typed.source === "database");
  const refused = async (env: Record<string, string>) => {
    const outcome = await analyze(root, env);
    assert.ok(outcome.ok && !outcome.unverified);
    assert.match(outcome.analysis.diagnostics[0]!.message, /no such table: users/);
  };
  await refused(EMPTY);
  const saved = async (env: Record<string, string>, why: string) => {
    const outcome = await analyze(root, env);
    assert.ok(outcome.ok);
    assert.deepEqual([outcome.entry, outcome.analysis], [typed.entry, typed.analysis]);
    assert.equal(outcome.unverified?.replace(/\d{4}-\d\d-\d\d$/, "<day>"), `${why}; building from reylo/.cache/, analyzed <day>`);
  };
  const why = "offline (REYLO_OFFLINE in the environment)";
  for (const value of ["1", "true", "TRUE"]) await saved({ ...EMPTY, REYLO_OFFLINE: value }, why);
  for (const value of ["", "0", "false", "yes"]) await refused({ ...EMPTY, REYLO_OFFLINE: value });
  await refused({ ...EMPTY, SQLX_OFFLINE: "true" });
  // An empty URL is none.
  await saved({ DATABASE_URL: "" }, "no database URL is set");
  // A dry run's shadow database is read whatever the switch says.
  await refused({ REYLO_OFFLINE: "1", REYLO_ANALYSIS_URL: "file:./empty.db" });
  const both = await analyze(root, { ...OFFLINE, REYLO_REQUIRE_LIVE: "1" });
  assert.ok(!both.ok);
  assert.match(both.message, /^REYLO_REQUIRE_LIVE=1 conflicts with REYLO_OFFLINE/);
  // No .env file sets it, and a direct_url left unread neither fails nor runs its command.
  writeFileSync(join(root, ".env"), "REYLO_OFFLINE=1\n");
  await refused(EMPTY);
  writeFileSync(join(root, ".reylo.yaml"), "direct_url: file:${UNSET}$(echo ran > ran).db\n");
  await saved({ REYLO_OFFLINE: "1" }, why);
  assert.equal(existsSync(join(root, "ran")), false);
});

test("where the cache holds two databases' entries, the URL left unread names the one an offline build reads", async () => {
  const root = project();
  assert.ok((await analyze(root, { DATABASE_URL: "file:./app.db" })).ok);
  // More of the other's than are read for the dialect where no URL names one, and listed first.
  for (let i = 0; i < 40; i++) writeFileSync(join(root, "reylo", ".cache", "queries", `0-${i}.json`), JSON.stringify({ dialect: "postgres" }));
  const saved = async (env: Record<string, string>) => {
    const outcome = await analyze(root, env);
    assert.ok(outcome.ok && outcome.unverified);
  };
  await saved(OFFLINE);
  writeFileSync(join(root, ".env"), "DB_URL=file:./empty.db\n");
  for (const url of ["${DB_URL}", "${UNSET:-file:./empty.db}", "file:./$(echo empty).db"]) {
    writeFileSync(join(root, ".reylo.yaml"), `direct_url: ${url}\n`);
    await saved({ REYLO_OFFLINE: "1" });
  }
});

test("a query both databases typed is the unread URL's, in generated code as in a build", { skip: pgLive }, async () => {
  const root = project();
  const pg = await postgresDatabase("offline");
  try {
    writeFileSync(join(root, "answer.sql"), "select 123 as answer\n");
    const sqlite = { DATABASE_URL: "file:./app.db" }, postgres = { DATABASE_URL: pg.url };
    for (const env of [sqlite, postgres]) assert.ok((await analyze(root, env, "select 123 as answer\n")).ok);
    for (const [env, dialect] of [[sqlite, "sqlite"], [postgres, "postgres"]] as const) {
      const offline = { ...env, REYLO_OFFLINE: "1" };
      const r = spawnSync(process.execPath, [join(ROOT, "src", "cli.ts"), "generate:typescript", "answer.sql", "--out", "queries.ts"], { cwd: root, encoding: "utf8", env: { ...ENV, ...offline } });
      assert.equal(r.status, 0, r.stderr);
      assert.match(readFileSync(join(root, "queries.ts"), "utf8"), new RegExp(`, "${dialect}", answer\\.QueryError>`));
      const session = await Session.open(root, offline);
      assert.equal(session.project.dialect, dialect);
      await session.close();
    }
  } finally {
    await pg.drop();
  }
});

test("turning REYLO_OFFLINE on or off reaches the next type check and the next build, whatever the last one kept", async () => {
  const root = project();
  const tsc = (env: NodeJS.ProcessEnv) => {
    const r = spawnSync(process.execPath, [join(ROOT, "node_modules", "typescript", "bin", "tsc"), "--runExternalCode", "--pretty", "false"], { cwd: root, encoding: "utf8", env: { ...ENV, ...env } });
    return (r.stdout + r.stderr).trim();
  };
  // A bundler reads this process's environment, once for each build.
  const names = ["DATABASE_URL", "REYLO_OFFLINE"] as const;
  const before = names.map((name) => [name, process.env[name]] as const);
  const set = (env: Record<string, string | undefined>) => {
    for (const name of names) if (env[name] === undefined) delete process.env[name]; else process.env[name] = env[name];
  };
  const bundle = async (env: Record<string, string>) => {
    set(env);
    await build({ absWorkingDir: root, entryPoints: ["main.ts"], bundle: true, format: "esm", platform: "node", packages: "external", outfile: join(root, "bundle.js"), plugins: [reylo()], logLevel: "silent" });
    return readFileSync(join(root, "bundle.js"), "utf8");
  };
  const NO_TABLE = /no such table: users/;
  try {
    // With nothing saved, each names the query and none types it.
    assert.equal(tsc(OFFLINE), `get_user.sql(1,1): error reylo4: ${MISSING}`);
    await assert.rejects(bundle(OFFLINE), (e: Error) => e.message.includes(`${join(root, "get_user.sql")}: ${MISSING}`));
    assert.equal(tsc({ DATABASE_URL: "file:./app.db" }), "");
    const live = await bundle({ DATABASE_URL: "file:./app.db" });
    for (let i = 0; i < 2; i++) {
      assert.match(tsc(EMPTY), NO_TABLE);
      await assert.rejects(bundle(EMPTY), NO_TABLE);
      assert.equal(tsc(OFFLINE), "");
      assert.equal(await bundle(OFFLINE), live);
    }
    // The preload's worker keeps the environment it started with, but for the switch.
    writeFileSync(join(root, "again.sql"), SELECT);
    const run = (between: string, env: NodeJS.ProcessEnv) => {
      writeFileSync(join(root, "load.js"), `await import("./get_user.sql");\n${between}\nawait import("./again.sql");\n`);
      return spawnSync(process.execPath, ["--import", pathToFileURL(join(ROOT, "src/register.ts")).href, "load.js"], { cwd: root, encoding: "utf8", env: { ...ENV, ...env } });
    };
    const off = run("delete process.env.REYLO_OFFLINE;", OFFLINE);
    assert.equal(off.status, 1);
    assert.match(off.stderr, /again\.sql:1:\d+: no such table: users/);
    const on = run(`process.env.REYLO_OFFLINE = "1";`, { DATABASE_URL: "file:./app.db" });
    assert.equal(on.status, 0, on.stderr);
    assert.match(on.stderr, /^reylo: offline \(REYLO_OFFLINE in the environment\); building from reylo\/\.cache\/, analyzed \d{4}-\d\d-\d\d\n$/);
  } finally {
    set(Object.fromEntries(before));
    await closeSessions();
  }
});

test("a build that shares another's environment reads its own directory's cache offline", async () => {
  const [a, b] = [project(), project()];
  assert.ok((await analyze(a, { DATABASE_URL: "file:./app.db" })).ok);
  try {
    assert.match((await sqlModule(join(a, "get_user.sql"), SELECT, OFFLINE)).code, /get_user\.sql/);
    await assert.rejects(sqlModule(join(b, "get_user.sql"), SELECT, OFFLINE), /has no analysis of this statement/);
    assert.ok((await analyze(b, { DATABASE_URL: "file:./app.db" })).ok);
    assert.match((await sqlModule(join(b, "get_user.sql"), SELECT, OFFLINE)).code, /get_user\.sql/);
  } finally {
    await closeSessions();
  }
});

test("analyze, which reads a live database alone, asks it whatever REYLO_OFFLINE says", async () => {
  const root = project();
  const env = { ...process.env }, cwd = process.cwd();
  process.chdir(root);
  Object.assign(process.env, { DATABASE_URL: "file:./app.db", REYLO_OFFLINE: "1" });
  try {
    assert.equal((await descriptorOf({ sql: SELECT })).result.columns.length, 2);
  } finally {
    process.chdir(cwd);
    for (const name of ["DATABASE_URL", "REYLO_OFFLINE"]) if (env[name] === undefined) delete process.env[name]; else process.env[name] = env[name];
  }
});
