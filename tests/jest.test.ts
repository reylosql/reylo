import { test } from "node:test";
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { Session } from "../src/analyze.ts";
import { commonJs } from "../src/jest.ts";

// Jest and Vitest are lab/jest's dependencies, never the package's own.
const lab = fileURLToPath(new URL("../lab/jest", import.meta.url));
const root = fileURLToPath(new URL("..", import.meta.url));
const skip = !existsSync(`${lab}/node_modules/jest`) && "lab/jest is not installed";

// NO_COLOR: Vitest colours its summary even into a pipe in some environments (one with no
// variables but HOME and PATH, for one), and the assertions read the plain text.
const env = (nodeOptions = "") => ({ ...process.env, NO_COLOR: "1", NODE_OPTIONS: `--no-warnings ${nodeOptions}` });

function run(bin: string, args: string[], nodeOptions = "", cwd = lab) {
  const r = spawnSync(process.execPath, [`${lab}/node_modules/${bin}`, ...args], { cwd, encoding: "utf8", env: env(nodeOptions) });
  return { status: r.status, output: r.stdout + r.stderr };
}

const cache = mkdtempSync(join(tmpdir(), "reylo-jest-"));
const jest = (args: string[], nodeOptions?: string) => run("jest/bin/jest.js", ["--ci", `--cacheDirectory=${cache}`, ...args], nodeOptions);

test("reylo/jest makes CommonJS of every import a module writes: its define function, with checks, codecRuntime, postgresTypes, its readers, its drivers, and library default or namespace imports", () => {
  const code = `import { definePostgresQuery, checks, codecRuntime, postgresTypes, readInt8, pgDriver } from "reylo/module";\nimport ReyloDecimal from "decimal.js";\nimport * as ReyloIpAddress from "ip-address";\nimport ReyloMssql from "mssql";\nexport const sql = "select 1";\nexport default definePostgresQuery({ sql, checks, codecRuntime, postgresTypes, readers: { int8: readInt8 }, drivers: [pgDriver], libraries: { decimal: ReyloDecimal, inet: ReyloIpAddress, mssql: ReyloMssql.TYPES } });\n`;
  assert.equal(
    commonJs("q.sql", code),
    `Object.defineProperty(exports, "__esModule", { value: true });\nconst { definePostgresQuery, checks, codecRuntime, postgresTypes, readInt8, pgDriver } = require("reylo/module");\nconst ReyloDecimal = ((m) => (m && m.__esModule ? m.default : m))(require("decimal.js"));\nconst ReyloIpAddress = require("ip-address");\nconst ReyloMssql = ((m) => (m && m.__esModule ? m.default : m))(require("mssql"));\nconst sql = exports.sql = "select 1";\nexports.default = definePostgresQuery({ sql, checks, codecRuntime, postgresTypes, readers: { int8: readInt8 }, drivers: [pgDriver], libraries: { decimal: ReyloDecimal, inet: ReyloIpAddress, mssql: ReyloMssql.TYPES } });\n`,
  );
});

test("setup", { skip }, () => {
  assert.equal(spawnSync(process.execPath, ["setup.mjs"], { cwd: lab }).status, 0);
});

test("Jest's runtime never asks Node's loader: the reylo/register preload leaves a .sql file to Jest, which reads it as JavaScript", { skip }, () => {
  const r = jest(["--config", JSON.stringify({ watchman: false, testPathIgnorePatterns: ["/node_modules/", "/probe/"], extensionsToTreatAsEsm: [".sql"] })], "--experimental-vm-modules --import reylo/register");
  assert.equal(r.status, 1, r.output);
  assert.match(r.output, /SyntaxError: Unexpected identifier 'id'/);
});

test("reylo/jest: a CommonJS run, with reylo's runtime compiled to CommonJS by babel-jest", { skip }, () => {
  const r = jest(["-c", "jest.cjs.config.cjs", "query.test.cjs"]);
  assert.equal(r.status, 0, r.output);
  assert.match(r.output, /Tests:\s+1 passed, 1 total/);
});

test("reylo/jest: an ESM run (--experimental-vm-modules), a CommonJS and an ESM test", { skip }, () => {
  const r = jest(["-c", "jest.esm.config.cjs"], "--experimental-vm-modules");
  assert.equal(r.status, 0, r.output);
  assert.match(r.output, /Tests:\s+2 passed, 2 total/);
});

test("Vitest needs nothing beyond reylo/vite", { skip }, () => {
  const r = run("vitest/vitest.mjs", ["run"]);
  assert.equal(r.status, 0, r.output);
  assert.match(r.output, /Tests\s+1 passed/);
});

// Vitest's watch mode in a project whose test adds a line to `seen.txt` each run. `until` waits for a
// run that carries `want`, and `carried` is what the runs carried, in order, a run that carries what
// the one before it did left out. Neither counts runs: Vitest may run the test again with nothing
// changed, since its watcher reports a file for any event the file system raises on it.
function watching(dir: string, seen: () => string[]) {
  const child = spawn(process.execPath, [`${lab}/node_modules/vitest/vitest.mjs`, "--watch"], { cwd: dir, env: env(), stdio: ["ignore", "pipe", "pipe"] });
  let output = "";
  child.stdout.on("data", (chunk) => (output += chunk));
  child.stderr.on("data", (chunk) => (output += chunk));
  const until = async (want: string) => {
    for (const deadline = Date.now() + 30_000; seen().at(-1) !== want; await sleep(100)) if (Date.now() > deadline) assert.fail(`the runs carried ${JSON.stringify(seen())}, the last not ${want}:\n${output}`);
  };
  const carried = () => seen().filter((line, i, lines) => line !== lines[i - 1]);
  return { until, carried, kill: () => child.kill() };
}

// A project outside the repository on lab/jest's Vitest, with Vitest's module cache on (its default
// from 5.0.5; lab/jest's 5.0.3 has it off) and a statement a unique index changes from `many` to
// `maybeOne`. Each run of its test adds the cardinality its module carries to `seen.txt`.
function cachedProject() {
  const dir = mkdtempSync(join(tmpdir(), "reylo-vitest-"));
  mkdirSync(`${dir}/node_modules`, { recursive: true });
  symlinkSync(`${lab}/node_modules/vitest`, `${dir}/node_modules/vitest`);
  symlinkSync(root, `${dir}/node_modules/reylo`);
  writeFileSync(`${dir}/package.json`, `{ "private": true }\n`);
  writeFileSync(`${dir}/.reylo.yaml`, "direct_url: file:./app.db\n");
  writeFileSync(`${dir}/vitest.config.mjs`, `import reylo from "reylo/vite";\nexport default { plugins: [reylo()], test: { globals: true, fsModuleCache: true } };\n`);
  writeFileSync(`${dir}/by-email.sql`, "select id, name from users where email = :email\n");
  writeFileSync(`${dir}/by-email.test.mjs`, `import { appendFileSync } from "node:fs";\nimport query from "./by-email.sql";\ntest("by-email", () => appendFileSync(new URL("./seen.txt", import.meta.url), query.cardinality + "\\n"));\n`);
  const exec = (sql: string) => {
    const db = new DatabaseSync(`${dir}/app.db`);
    db.exec(sql);
    db.close();
  };
  exec("create table users (id integer primary key, name text not null, email text)");
  // The type check, here its session, as the content mapper opens one, which writes the statement's
  // entry to `reylo/.cache/`, the entry its module is built from.
  const typeCheck = async (at = dir) => {
    const session = await Session.open(at, {});
    try {
      const outcome = await session.analyze(readFileSync(`${dir}/by-email.sql`, "utf8"));
      assert.ok(outcome.ok, outcome.ok ? "" : outcome.message);
    } finally {
      await session.close();
    }
  };
  const seen = () => (existsSync(`${dir}/seen.txt`) ? readFileSync(`${dir}/seen.txt`, "utf8").trim().split("\n") : []);
  return { dir, exec, typeCheck, seen };
}

test("Vitest's module cache makes a .sql module again after a migration", { skip }, () => {
  const { dir, exec, seen } = cachedProject();
  const vitest = () => {
    const r = run("vitest/vitest.mjs", ["run"], "", dir);
    assert.equal(r.status, 0, r.output);
  };
  vitest();
  exec("create unique index users_email on users(email)");
  vitest();
  vitest();
  assert.deepEqual(seen(), ["many", "maybeOne", "maybeOne"]);
});

test("Vitest's watch mode makes a .sql module again when the type check analyzes it anew", { skip }, async () => {
  const { dir, exec, typeCheck, seen } = cachedProject();
  // The entry is there before Vitest starts, so that its first run writes none. The type check
  // reaches the project through a link, as an editor may, where Vite spells the directory its own way.
  const link = `${dir}-link`;
  symlinkSync(dir, link, "dir");
  await typeCheck(link);
  const watch = watching(dir, seen);
  try {
    await watch.until("many");
    exec("create unique index users_email on users(email)");
    await typeCheck(link);
    await watch.until("maybeOne");
    assert.deepEqual(watch.carried(), ["many", "maybeOne"]);
  } finally {
    watch.kill();
  }
});

test("Vitest's watch mode makes a .sql module again when the database's directory is a link pointed at another database", { skip }, async () => {
  const { dir, exec, typeCheck, seen } = cachedProject();
  mkdirSync(`${dir}/v1`);
  mkdirSync(`${dir}/v2`);
  copyFileSync(`${dir}/app.db`, `${dir}/v1/app.db`);
  exec("create unique index users_email on users(email)");
  copyFileSync(`${dir}/app.db`, `${dir}/v2/app.db`);
  symlinkSync(`${dir}/v1`, `${dir}/current`, "dir");
  writeFileSync(`${dir}/.reylo.yaml`, "direct_url: file:./current/app.db\n");
  await typeCheck();
  const watch = watching(dir, seen);
  try {
    await watch.until("many");
    rmSync(`${dir}/current`);
    symlinkSync(`${dir}/v2`, `${dir}/current`, "dir");
    await typeCheck();
    await watch.until("maybeOne");
    assert.deepEqual(watch.carried(), ["many", "maybeOne"]);
  } finally {
    watch.kill();
  }
});

// A project outside the repository on lab/jest's Vitest, with Vitest's module cache on, whose test
// imports reylo's placeholder, which reylo/vite fills with the project's migrations (the module a
// bundled `migrate` runs from). Each run of its test adds the migrations the module carries to
// `seen.txt`, one line a run.
function migrationsProject() {
  const dir = mkdtempSync(join(tmpdir(), "reylo-vitest-migrations-"));
  mkdirSync(`${dir}/node_modules`, { recursive: true });
  symlinkSync(`${lab}/node_modules/vitest`, `${dir}/node_modules/vitest`);
  symlinkSync(root, `${dir}/node_modules/reylo`);
  writeFileSync(`${dir}/package.json`, `{ "private": true }\n`);
  writeFileSync(`${dir}/.reylo.yaml`, "direct_url: file:./app.db\n");
  writeFileSync(`${dir}/vitest.config.mjs`, `import reylo from "reylo/vite";\nexport default { plugins: [reylo()], test: { globals: true, fsModuleCache: true } };\n`);
  const placeholder = JSON.stringify(join(root, "src", "embedded-migrations.ts"));
  writeFileSync(`${dir}/migrations.test.mjs`, `import { appendFileSync } from "node:fs";\nimport { files } from ${placeholder};\ntest("migrations", () => appendFileSync(new URL("./seen.txt", import.meta.url), files.files.map(([name]) => name).join(" ") + "\\n"));\n`);
  const migrations = `${dir}/reylo/migrations`;
  mkdirSync(migrations, { recursive: true });
  writeFileSync(`${migrations}/20260101000000_users.sql`, "create table users (id integer primary key);\n");
  const seen = () => (existsSync(`${dir}/seen.txt`) ? readFileSync(`${dir}/seen.txt`, "utf8").trim().split("\n") : []);
  return { dir, migrations, seen };
}

test("Vitest's module cache makes reylo's migrations placeholder again after a migration is added", { skip }, () => {
  const { dir, migrations, seen } = migrationsProject();
  const vitest = () => {
    const r = run("vitest/vitest.mjs", ["run"], "", dir);
    assert.equal(r.status, 0, r.output);
  };
  vitest();
  writeFileSync(`${migrations}/20260102000000_name.sql`, "alter table users add column name text;\n");
  vitest();
  vitest();
  const both = "20260101000000_users.sql 20260102000000_name.sql";
  assert.deepEqual(seen(), ["20260101000000_users.sql", both, both]);
});

test("Vitest's watch mode makes reylo's migrations placeholder again when a migration is added or removed", { skip }, async () => {
  const { dir, migrations, seen } = migrationsProject();
  const watch = watching(dir, seen);
  const one = "20260101000000_users.sql";
  const both = `${one} 20260102000000_name.sql`;
  try {
    await watch.until(one);
    writeFileSync(`${migrations}/20260102000000_name.sql`, "alter table users add column name text;\n");
    await watch.until(both);
    rmSync(`${migrations}/20260102000000_name.sql`);
    await watch.until(one);
    assert.deepEqual(watch.carried(), [one, both, one]);
  } finally {
    watch.kill();
  }
});
