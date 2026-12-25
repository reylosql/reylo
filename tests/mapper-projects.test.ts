import { after, test } from "node:test";
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { tmpdir } from "node:os";
import { join } from "node:path";
import fs from "node:fs";
import module from "node:module";
import { syncBuiltinESMExports } from "node:module";
import path from "node:path";
import url from "node:url";
import { pathToFileURL } from "node:url";
import { build } from "esbuild";
import reylo from "../src/esbuild.ts";
import { mapperHandlers } from "../src/mapper-server.ts";
import { Session } from "../src/analyze.ts";
import { reportedDiagnostics, type Reported } from "../src/mapper-diagnostics.ts";
import { createHash } from "node:crypto";
import { languageServer, ROOT, pgLive, postgresDatabase, removeFixture } from "./helpers.ts";

test("a workspace checks every query with a five-connection Postgres role", { skip: pgLive }, async () => {
  const db = await postgresDatabase("mapper_shared", "create table items (id integer primary key, title text not null)");
  const role = `mapper_shared_${process.pid}`;
  const root = realpathSync(mkdtempSync(join(tmpdir(), "reylo-mapper-pg-")));
  try {
    await db.sql.unsafe(`create role ${role} login connection limit 5`);
    await db.sql.unsafe(`grant select on items to ${role}`);
    const url = new URL(db.url);
    url.username = role;
    writeFileSync(join(root, "package.json"), '{"type":"module","workspaces":["packages/*"]}');
    writeFileSync(join(root, ".reylo.yaml"), `direct_url: ${url.href}\n`);
    writeFileSync(join(root, "tsconfig.json"), JSON.stringify({ compilerOptions: { target: "esnext", module: "nodenext", lib: ["esnext"], types: [], strict: true, noEmit: true, skipLibCheck: true, incremental: true, allowImportingTsExtensions: true }, contentMappers: [{ package: "reylo" }], include: ["main.ts"] }));
    mkdirSync(join(root, "node_modules"));
    symlinkSync(ROOT, join(root, "node_modules", "reylo"));
    const lines: string[] = [];
    for (let i = 0; i < 12; i++) {
      const dir = join(root, "packages", `p${i}`);
      mkdirSync(dir, { recursive: true });
      writeFileSync(join(dir, "package.json"), '{}');
      writeFileSync(join(dir, "query.sql"), `select *, ${i} as n from items`);
      lines.push(`import type { Row as R${i} } from "./packages/p${i}/query.sql"; declare const r${i}: R${i}; export const x${i}: string = r${i}.title;`);
    }
    writeFileSync(join(root, "main.ts"), lines.join("\n"));
    // A package discovered after an offline open gets one retry of the shared session.
    await db.sql.unsafe(`alter role ${role} connection limit 0`);
    const mapper = mapperHandlers();
    try {
      await mapper.openProject!({ projectHandle: "recovery", configFileName: join(root, "tsconfig.json") });
      for (let i = 0; i < 2; i++) {
        const offline = await mapper.transform!({ projectHandle: "recovery", fileName: join(root, "packages/p0/query.sql"), content: "select *, 0 as n from items" });
        assert.equal(reportedDiagnostics(offline as Parameters<typeof reportedDiagnostics>[0]).length, 1);
      }
      await db.sql.unsafe(`alter role ${role} connection limit 5`);
      const result = await mapper.transform!({ projectHandle: "recovery", fileName: join(root, "packages/p1/query.sql"), content: "select *, 1 as n from items" });
      assert.deepEqual(reportedDiagnostics(result as Parameters<typeof reportedDiagnostics>[0]), []);
      assert.match((result as { text: string }).text, /title: string/);
    } finally {
      await mapper.closeProject!({ projectHandle: "recovery" });
    }
    assert.deepEqual(tsc(root), []);
    assert.deepEqual(tsc(root), []);
    await db.sql.unsafe("alter table items rename column title to display_name");
    const errors = tsc(root);
    assert.equal(errors.length, 12, errors.join("\n"));
    assert.ok(errors.every((e) => e.includes("Property 'title' does not exist")), errors.join("\n"));
    await db.sql.unsafe("alter table items rename column display_name to title");
    rmSync(join(root, "reylo", ".cache"), { recursive: true, force: true });
    rmSync(join(root, "tsconfig.tsbuildinfo"), { force: true });
    assert.deepEqual(tsc(root), []);
  } finally {
    rmSync(root, { recursive: true, force: true });
    await db.sql.unsafe(`drop owned by ${role}`).catch(() => {});
    await db.sql.unsafe(`drop role if exists ${role}`);
    await db.drop();
  }
});

test("one tsconfig shares a session and identity across packages of an explicit project", async () => {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "reylo-shared-session-")));
  const configFileName = join(root, "tsconfig.json");
  writeFileSync(join(root, "package.json"), '{}');
  writeFileSync(join(root, ".reylo.yaml"), "direct_url: postgres://localhost/example\n");
  const dirs = Array.from({ length: 12 }, (_, i) => join(root, `packages/p${i}`));
  for (const dir of dirs) {
    mkdirSync(dir, { recursive: true });
    writeFileSync(join(dir, "package.json"), '{}');
  }
  const cache = join(root, "reylo", ".cache", "type-check");
  mkdirSync(cache, { recursive: true });
  writeFileSync(join(cache, `${createHash("sha1").update(configFileName).digest("hex").slice(0, 16)}.json`), JSON.stringify(dirs));
  let opens = 0, reads = 0, closes = 0;
  const original = Session.openResolved;
  Session.openResolved = async () => {
    opens++;
    return { identity: async () => { reads++; await Promise.resolve(); return "identity"; }, close: async () => { closes++; } } as Session;
  };
  try {
    const mapper = mapperHandlers();
    await mapper.openProject!({ projectHandle: "shared", configFileName });
    assert.equal(opens, 1);
    assert.equal(reads, 1);
    // Another tsconfig opening owns its own session even when its project is the same.
    await mapper.openProject!({ projectHandle: "other", configFileName });
    assert.equal(opens, 2);
    assert.equal(reads, 2);
    await mapper.closeProject!({ projectHandle: "shared" });
    assert.equal(closes, 1);
    await mapper.closeProject!({ projectHandle: "other" });
    assert.equal(closes, 2);
  } finally {
    Session.openResolved = original;
    rmSync(root, { recursive: true, force: true });
  }
});

test("incremental identity associates each package with its own session identity", async () => {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "reylo-session-identity-")));
  const configFileName = join(root, "tsconfig.json");
  const dirs = [join(root, "a"), join(root, "b")];
  writeFileSync(join(root, "package.json"), "{}");
  writeFileSync(join(root, ".reylo.yaml"), "direct_url: file:./db.sqlite\n");
  for (const dir of dirs) { mkdirSync(dir); writeFileSync(join(dir, "package.json"), "{}"); }
  const cache = join(root, "reylo", ".cache", "type-check");
  mkdirSync(cache, { recursive: true });
  writeFileSync(join(cache, `${createHash("sha1").update(configFileName).digest("hex").slice(0, 16)}.json`), JSON.stringify(dirs));
  let swap = false;
  const original = Session.openResolved;
  Session.openResolved = async (_project, from) => ({ identity: async () => from === dirs[0] ? (swap ? "second" : "first") : from === dirs[1] ? (swap ? "first" : "second") : "root", close: async () => {} }) as unknown as Session;
  try {
    const mapper = mapperHandlers();
    const open = async () => {
      const result = await mapper.openProject!({ projectHandle: "identity", configFileName }) as { configIdentity: string };
      await mapper.closeProject!({ projectHandle: "identity" });
      return result.configIdentity;
    };
    const before = await open();
    assert.equal(await open(), before);
    swap = true;
    assert.notEqual(await open(), before);
  } finally {
    Session.openResolved = original;
    rmSync(root, { recursive: true, force: true });
  }
});

test("a warm mapper open resolves shared watch paths once", async (t) => {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "reylo-watch-paths-")));
  const configFileName = join(root, "tsconfig.json");
  writeFileSync(join(root, "package.json"), "{}");
  writeFileSync(join(root, ".reylo.yaml"), "direct_url: postgres://test:test@127.0.0.1:1/example\n");
  const dirs = Array.from({ length: 128 }, (_, i) => join(root, "queries", String(i)));
  for (const dir of dirs) mkdirSync(dir, { recursive: true });
  const cache = join(root, "reylo", ".cache", "type-check");
  mkdirSync(cache, { recursive: true });
  writeFileSync(join(cache, `${createHash("sha1").update(configFileName).digest("hex").slice(0, 16)}.json`), JSON.stringify(dirs));
  const original = Session.openResolved;
  Session.openResolved = async () => ({ identity: async () => "identity", close: async () => {} }) as unknown as Session;
  const calls = t.mock.method(fs, "realpathSync").mock;
  module.syncBuiltinESMExports();
  const mapper = mapperHandlers();
  try {
    await mapper.openProject!({ projectHandle: "paths", configFileName });
    assert.ok(calls.callCount() < 2000, String(calls.callCount()));
  } finally {
    await mapper.closeProject!({ projectHandle: "paths" });
    calls.restore();
    module.syncBuiltinESMExports();
    Session.openResolved = original;
    rmSync(root, { recursive: true, force: true });
  }
});

test("closing a mapper project waits for its active transform before closing the session", async () => {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "reylo-close-mapper-")));
  writeFileSync(join(root, "package.json"), '{}');
  writeFileSync(join(root, ".reylo.yaml"), "direct_url: postgres://localhost/example\n");
  let started!: () => void, release!: () => void;
  const entered = new Promise<void>((resolve) => { started = resolve; });
  const gate = new Promise<void>((resolve) => { release = resolve; });
  let closes = 0;
  const original = Session.openResolved;
  Session.openResolved = async () => ({ identity: async () => "identity", analyze: async () => { started(); await gate; throw new Error("finished"); }, close: async () => { closes++; } }) as unknown as Session;
  try {
    const mapper = mapperHandlers();
    await mapper.openProject!({ projectHandle: "closing", configFileName: join(root, "tsconfig.json") });
    const transform = Promise.resolve(mapper.transform!({ projectHandle: "closing", fileName: join(root, "q.sql"), content: "select 1" }));
    const rejected = assert.rejects(transform, /finished/);
    await entered;
    const closing = Promise.resolve(mapper.closeProject!({ projectHandle: "closing" }));
    await new Promise<void>((resolve) => setImmediate(resolve));
    assert.equal(closes, 0);
    release();
    await rejected;
    await closing;
    assert.equal(closes, 1);
  } finally {
    Session.openResolved = original;
    rmSync(root, { recursive: true, force: true });
  }
});

test("closing while a mapper project opens closes its session", async () => {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "reylo-open-close-")));
  writeFileSync(join(root, "package.json"), '{}');
  writeFileSync(join(root, ".reylo.yaml"), "direct_url: postgres://localhost/example\n");
  let closes = 0;
  const original = Session.openResolved;
  Session.openResolved = async () => ({ identity: async () => "identity", close: async () => { closes++; } }) as unknown as Session;
  try {
    const mapper = mapperHandlers();
    const opening = Promise.resolve(mapper.openProject!({ projectHandle: "opening", configFileName: join(root, "tsconfig.json") }));
    const closing = Promise.resolve(mapper.closeProject!({ projectHandle: "opening" }));
    await Promise.all([opening, closing]);
    assert.equal(closes, 1);
  } finally {
    Session.openResolved = original;
    rmSync(root, { recursive: true, force: true });
  }
});

test("reopening a handle waits for its previous session to close", async () => {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "reylo-reopen-")));
  writeFileSync(join(root, "package.json"), '{}');
  writeFileSync(join(root, ".reylo.yaml"), "direct_url: postgres://localhost/example\n");
  let opens = 0, release!: () => void, started!: () => void;
  const gate = new Promise<void>((resolve) => { release = resolve; });
  const entered = new Promise<void>((resolve) => { started = resolve; });
  const original = Session.openResolved;
  Session.openResolved = async () => {
    const number = ++opens;
    return { identity: async () => "identity", close: async () => { if (number === 1) { started(); await gate; } } } as unknown as Session;
  };
  try {
    const mapper = mapperHandlers();
    const params = { projectHandle: "app", configFileName: join(root, "tsconfig.json") };
    await mapper.openProject!(params);
    const closing = Promise.resolve(mapper.closeProject!(params));
    await entered;
    const reopening = Promise.resolve(mapper.openProject!(params));
    await new Promise<void>((resolve) => setImmediate(resolve));
    assert.equal(opens, 1);
    release();
    await Promise.all([closing, reopening]);
    assert.equal(opens, 2);
    await mapper.closeProject!(params);
  } finally {
    Session.openResolved = original;
    rmSync(root, { recursive: true, force: true });
  }
});

test("a shared offline session reports each package's own project path", async () => {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "reylo-mapper-path-")));
  writeFileSync(join(root, "package.json"), '{"workspaces":["packages/*"]}');
  writeFileSync(join(root, ".reylo.yaml"), "direct_url: postgres://test:test@127.0.0.1:1/no_database\n");
  const dir = join(root, "packages", "a");
  mkdirSync(dir, { recursive: true });
  writeFileSync(join(dir, "package.json"), '{}');
  const previous = Object.fromEntries(Object.entries(process.env).filter(([name]) => /^pg/i.test(name)));
  for (const name of Object.keys(previous)) delete process.env[name];
  process.env.PGUSER = "ambient";
  process.env.PGPASSWORD = "ambient";
  const mapper = mapperHandlers();
  try {
    await mapper.openProject!({ projectHandle: "offline", configFileName: join(root, "tsconfig.json") });
    const result = await mapper.transform!({ projectHandle: "offline", fileName: join(dir, "q.sql"), content: "select 42" });
    assert.match(reportedDiagnostics(result as Parameters<typeof reportedDiagnostics>[0])[0]!.messageText, /\.\.\/\.\.\/\.reylo\.yaml/);
  } finally {
    await mapper.closeProject!({ projectHandle: "offline" });
    for (const name of Object.keys(process.env)) if (/^pg/i.test(name)) delete process.env[name];
    Object.assign(process.env, previous);
    rmSync(root, { recursive: true, force: true });
  }
});

// The type check types each .sql file with the project of its own directory, as every build step
// does (src/mapper-server.ts), whatever tsconfig imports it: here a SQLite package at the root, whose
// database types `users.id` as an integer, holds a Go module whose project names a database that
// types it as text.

const MAIN = [
  `import getUser, { type Row } from "./q/get_user.sql";`,
  `import getSvcUser, { type Row as SvcRow } from "./svc/q/get_user.sql";`,
  `declare const own: Row;`,
  `declare const svc: SvcRow;`,
  `export const a: number = own.id;`,
  `export const b: string = svc.id;`,
  `export const queries = [getUser, getSvcUser];`,
  ``,
].join("\n");

const projectsTemp = realpathSync(mkdtempSync(join(tmpdir(), "reylo-project-fixtures-")));
after(() => removeFixture(projectsTemp));

function tree(include = ["main.ts"]): string {
  const root = realpathSync(mkdtempSync(join(projectsTemp, "project-")));
  const files: Record<string, string> = {
    "package.json": `{ "type": "module" }`,
    ".env": "DATABASE_URL=file:./app.db\n",
    ".reylo.yaml": "{}\n",
    "q/get_user.sql": "select id from users where id = :id\n",
    "svc/go.mod": "module example.com/svc\n",
    "svc/.env": "DATABASE_URL=file:./svc.db\n",
    "svc/.reylo.yaml": "{}\n",
    "svc/q/get_user.sql": "select id from users where id = :id\n",
    "main.ts": MAIN,
  };
  for (const [name, text] of Object.entries(files)) {
    mkdirSync(join(root, name, ".."), { recursive: true });
    writeFileSync(join(root, name), text);
  }
  mkdirSync(join(root, "node_modules"));
  symlinkSync(ROOT, join(root, "node_modules", "reylo"));
  const compilerOptions = { target: "esnext", module: "nodenext", lib: ["esnext"], types: [], strict: true, noEmit: true, skipLibCheck: true, allowImportingTsExtensions: true };
  writeFileSync(join(root, "tsconfig.json"), JSON.stringify({ compilerOptions, contentMappers: [{ package: "reylo" }], include }));
  for (const [db, type] of [["app.db", "integer"], ["svc/svc.db", "text"], ["svc/other.db", "integer"]]) {
    const handle = new DatabaseSync(join(root, db!));
    handle.exec(`create table users (id ${type} primary key)`);
    handle.close();
  }
  return root;
}

function tsc(root: string, ...flags: string[]): string[] {
  const r = spawnSync(process.execPath, [join(ROOT, "node_modules", "typescript", "bin", "tsc"), "-p", "tsconfig.json", "--runExternalCode", "--pretty", "false", ...flags], { cwd: root, encoding: "utf8" });
  return (r.stdout + r.stderr).trim().split("\n").filter(Boolean).sort();
}

test("incremental tsc follows a new project boundary without changing SQL or TypeScript", () => {
  const root = tree();
  rmSync(join(root, "svc/go.mod"));
  rmSync(join(root, "svc/.reylo.yaml"));
  writeFileSync(join(root, "main.ts"), MAIN.replace("export const b: string", "export const b: number"));
  const incremental = () => tsc(root, "--incremental", "--tsBuildInfoFile", "app.tsbuildinfo");
  const clean = () => tsc(root, "--incremental", "false");
  assert.deepEqual(incremental(), []);
  assert.deepEqual(incremental(), []);
  writeFileSync(join(root, "svc/.reylo.yaml"), "{}\n");
  const changed = incremental();
  assert.equal(changed.length, 1, changed.join("\n"));
  assert.match(changed[0]!, /Type 'Id<string, "main\.users\.id">' is not assignable to type 'number'/);
  assert.deepEqual(clean(), changed);
  rmSync(join(root, "svc/.reylo.yaml"));
  assert.deepEqual(incremental(), []);
  assert.deepEqual(clean(), []);
});

test("a cold tsc watch follows a new project boundary and its removal", async () => {
  // Closing a watch on svc/reylo can hang tsc on Windows (microsoft/TypeScript#65872).
  // Keep a recursive watch on svc across both removals. The glob adds no source files.
  const root = process.platform === "win32" ? tree(["main.ts", "svc/**/*.ts"]) : tree();
  rmSync(join(root, "svc/go.mod"));
  rmSync(join(root, "svc/.reylo.yaml"));
  writeFileSync(join(root, "main.ts"), MAIN.replace("export const b: string", "export const b: number"));
  const { default: getExePath } = await import(pathToFileURL(join(ROOT, "node_modules/typescript/lib/getExePath.js")).href);
  const compiler = getExePath({ fs, module, path, url });
  const child = spawn(compiler, ["-p", "tsconfig.json", "--runExternalCode", "--watch", "--preserveWatchOutput", "--pretty", "false"], { cwd: root, env: { ...process.env, TS_WATCH_DEBUG: "1" }, stdio: ["ignore", "pipe", "pipe"] });
  const closed = new Promise<void>((resolve) => child.once("close", () => resolve()));
  let output = "";
  child.stdout.on("data", (data) => { output += data; });
  child.stderr.on("data", (data) => { output += data; });
  const until = async (pattern: RegExp) => {
    const deadline = Date.now() + 30_000;
    while (!pattern.test(output)) {
      if (child.exitCode !== null || Date.now() >= deadline) assert.fail(`watch did not report ${pattern}: ${output}`);
      await new Promise((resolve) => setTimeout(resolve, 100));
    }
    output = "";
  };
  try {
    await until(/Found 0 errors/);
    writeFileSync(join(root, "svc/.reylo.yaml"), "{}\n");
    await until(/Type 'Id<string, "main\.users\.id">' is not assignable to type 'number'/);
    rmSync(join(root, "svc/.reylo.yaml"));
    await until(/Found 0 errors/);
    writeFileSync(join(root, "svc/package.json"), "{}\n");
    await until(/Found 0 errors/);
    mkdirSync(join(root, "svc/reylo/migrations"), { recursive: true });
    await until(/Type 'Id<string, "main\.users\.id">' is not assignable to type 'number'/);
    rmSync(join(root, "svc/reylo"), { recursive: true });
    await until(/Found 0 errors/);
  } finally {
    // The compiler starts the mapper, which starts the engine. On Windows a
    // direct kill leaves those descendants holding the test database open.
    if (child.exitCode === null && child.signalCode === null && process.platform === "win32" && child.pid) {
      const stopped = spawnSync("taskkill", ["/pid", String(child.pid), "/t", "/f"], { encoding: "utf8" });
      if (stopped.status !== 0) child.kill();
    } else if (child.exitCode === null && child.signalCode === null) child.kill();
    await closed;
    removeFixture(root);
  }
});

for (const mode of ["cold config", "cold missing cache", "warm selector"] as const) test(`a ${mode} tsc watch settles after a single project change`, async () => {
  const warm = mode === "warm selector";
  const root = tree();
  rmSync(join(root, "svc/.reylo.yaml"));
  if (warm) {
    mkdirSync(join(root, "svc/reylo/migrations"), { recursive: true });
    assert.deepEqual(tsc(root), []);
    rmSync(join(root, "svc/go.mod"));
  } else if (mode === "cold config") mkdirSync(join(root, "svc/reylo/.cache"), { recursive: true });
  writeFileSync(join(root, "main.ts"), MAIN.replace("export const b: string", "export const b: number"));
  const { default: getExePath } = await import(pathToFileURL(join(ROOT, "node_modules/typescript/lib/getExePath.js")).href);
  const compiler = getExePath({ fs, module, path, url });
  const child = spawn(compiler, ["-p", "tsconfig.json", "--runExternalCode", "--watch", "--preserveWatchOutput", "--pretty", "false"], { cwd: root, env: { ...process.env, TS_WATCH_DEBUG: "1" }, stdio: ["ignore", "pipe", "pipe"] });
  const closed = new Promise<void>((resolve) => child.once("close", () => resolve()));
  let output = "";
  let history = "";
  child.stdout.on("data", (data) => { output += data; history += data; });
  child.stderr.on("data", (data) => { output += data; history += data; });
  const until = async (pattern: RegExp) => {
    const deadline = Date.now() + 30_000;
    while (!pattern.test(output)) {
      if (child.exitCode !== null || Date.now() >= deadline) assert.fail(`watch did not report ${pattern}: ${history}`);
      await new Promise((resolve) => setTimeout(resolve, 100));
    }
    const match = pattern.exec(output)!;
    output = output.slice(match.index + match[0].length);
  };
  try {
    await until(/Found 0 errors/);
    if (warm) writeFileSync(join(root, "svc/go.mod"), "module example.com/svc\n");
    else writeFileSync(join(root, "svc/.reylo.yaml"), "{}\n");
    await until(/Found 1 error/);
    const signals = () => {
      const dir = join(root, "reylo/.cache/type-check");
      return Object.fromEntries(readdirSync(dir).filter((file) => file.endsWith(".signal")).sort().map((file) => [file, readFileSync(join(dir, file), "utf8")]));
    };
    const before = signals();
    if (warm) assert.ok(Object.keys(before).length > 0, history);
    const unrelated = mkdtempSync(join(tmpdir(), "reylo-unrelated-"));
    rmSync(unrelated, { recursive: true, force: true });
    await new Promise((resolve) => setTimeout(resolve, 2500));
    if (mode === "cold missing cache" && /File change detected|Starting incremental compilation/.test(output)) {
      // Creating this project's cache also creates the watched migrations parent. The watcher logs
      // an event's path apart from the words before it, and another of its lines may fall between
      // them, so the path is looked for alone: one it names as watched is followed by how.
      assert.match(history, /[\\/]svc[\\/]reylo(?! \(recursive|[\\/\w.-])/, history);
      assert.equal((output.match(/Starting incremental compilation/g) ?? []).length, 1, history);
      assert.match(output, /Found 1 error/);
      output = "";
      await new Promise((resolve) => setTimeout(resolve, 2500));
    }
    assert.doesNotMatch(output, /File change detected|Starting incremental compilation/, history);
    if (warm) assert.deepEqual(signals(), before, history);
  } finally {
    if (child.exitCode === null && child.signalCode === null && process.platform === "win32" && child.pid) {
      const stopped = spawnSync("taskkill", ["/pid", String(child.pid), "/t", "/f"], { encoding: "utf8" });
      if (stopped.status !== 0) child.kill();
    } else if (child.exitCode === null && child.signalCode === null) child.kill();
    await closed;
    removeFixture(root);
  }
});

test("the mapper watches ownership candidates in a shared directory, and follows a folder's own project file", async () => {
  const root = tree();
  rmSync(join(root, "svc/go.mod"));
  rmSync(join(root, "svc/.reylo.yaml"));
  const mapper = mapperHandlers();
  const open = async (projectHandle: string) => await mapper.openProject!({ projectHandle, configFileName: join(root, "tsconfig.json") }) as { configIdentity: string; watchedFiles: string[] };
  await open("first");
  await mapper.transform!({ projectHandle: "first", fileName: join(root, "svc/q/get_user.sql"), content: "select id from users" });
  await mapper.closeProject!({ projectHandle: "first" });
  const shared = await open("shared");
  assert.ok(shared.watchedFiles.some((file) => file.endsWith(".signal")));
  await mapper.closeProject!({ projectHandle: "shared" });
  writeFileSync(join(root, "svc/q/.reylo.yaml"), "direct_url: file:../svc.db\n");
  const own = await open("own");
  assert.notEqual(own.configIdentity, shared.configIdentity);
  assert.ok(own.watchedFiles.includes(join(root, "svc/q/.reylo.yaml")));
  const transformed = await mapper.transform!({ projectHandle: "own", fileName: join(root, "svc/q/get_user.sql"), content: "select id from users" }) as { text: string };
  assert.match(transformed.text, /id: Id<string, "main\.users\.id">/);
  await mapper.closeProject!({ projectHandle: "own" });
  rmSync(join(root, "svc/q"), { recursive: true });
  const deleted = await open("deleted");
  assert.ok(!deleted.watchedFiles.includes(join(root, "svc/q/.reylo.yaml")));
  await mapper.closeProject!({ projectHandle: "deleted" });
});

test("an unwritable mapper signal cannot reuse an old incremental identity", async () => {
  const root = tree();
  const mapper = mapperHandlers();
  const open = async () => await mapper.openProject!({ projectHandle: "app", configFileName: join(root, "tsconfig.json") }) as { configIdentity: string; watchedFiles: string[] };
  const first = await open();
  const signal = first.watchedFiles.find((file) => file.endsWith(".signal"));
  assert.ok(signal);
  await mapper.closeProject!({ projectHandle: "app" });
  const slots = Array.from({ length: 16 }, (_, i) => signal.replace(/\.\d+\.signal$/, `.${i}.signal`));
  for (const slot of slots) { rmSync(slot, { force: true }); mkdirSync(slot); }
  const fallback = await open();
  assert.ok(!fallback.watchedFiles.includes(signal));
  await mapper.closeProject!({ projectHandle: "app" });
  const again = await open();
  assert.notEqual(again.configIdentity, fallback.configIdentity);
  await mapper.closeProject!({ projectHandle: "app" });
  for (const slot of slots) rmSync(slot, { recursive: true });
});

test("an absent signal behind a link into an ignored directory uses the fallback", async () => {
  const root = tree();
  const target = join(root, "node_modules", ".hidden", "project");
  mkdirSync(target, { recursive: true });
  symlinkSync(target, join(root, "reylo"), "junction");
  const mapper = mapperHandlers();
  try {
    const opened = await mapper.openProject!({ projectHandle: "app", configFileName: join(root, "tsconfig.json") }) as { watchedFiles: string[] };
    const signal = opened.watchedFiles.find((file) => file.endsWith(".signal"));
    assert.ok(signal);
    assert.ok(!signal.startsWith(join(root, "reylo")));
    assert.ok(!signal.startsWith(target));
    await mapper.closeProject!({ projectHandle: "app" });
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test("a signal behind a cache link uses the resolved path", async () => {
  const root = tree();
  const parent = realpathSync(mkdtempSync(join(tmpdir(), "reylo-cache-link-")));
  const target = join(parent, "project");
  mkdirSync(target);
  symlinkSync(target, join(root, "reylo"), "junction");
  const mapper = mapperHandlers();
  try {
    const opened = await mapper.openProject!({ projectHandle: "app", configFileName: join(root, "tsconfig.json") }) as { watchedFiles: string[] };
    const signal = opened.watchedFiles.find((file) => file.endsWith(".signal"));
    assert.ok(signal);
    // By the target's real path, as TypeScript's watcher names it (an 8.3 short name resolved too).
    assert.ok(signal.startsWith(fs.realpathSync.native(target)), signal);
    await mapper.closeProject!({ projectHandle: "app" });
  } finally {
    rmSync(root, { recursive: true, force: true });
    rmSync(parent, { recursive: true, force: true });
  }
});

test("mapper signal paths stay bounded across openings and do not reset live watches", async () => {
  const root = tree();
  const mapper = mapperHandlers();
  const configFileName = join(root, "tsconfig.json");
  const files = new Set<string>();
  try {
    for (let i = 0; i < 40; i++) {
      const projectHandle = `project-${i}`;
      const opened = await mapper.openProject!({ projectHandle, configFileName }) as { watchedFiles: string[] };
      const signal = opened.watchedFiles.find((file) => file.endsWith(".signal"));
      assert.ok(signal);
      files.add(signal);
      const existed = existsSync(signal);
      await mapper.closeProject!({ projectHandle });
      assert.equal(existsSync(signal), existed);
    }
    assert.ok(files.size <= 16, String(files.size));
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test("a writable signal does not hide a directory that cannot update its record", async (t) => {
  const root = tree();
  const mapper = mapperHandlers();
  const open = async () => await mapper.openProject!({ projectHandle: "app", configFileName: join(root, "tsconfig.json") }) as { configIdentity: string };
  try {
    await open();
    await mapper.closeProject!({ projectHandle: "app" });
    const original = fs.openSync;
    const mock = t.mock.method(fs, "openSync", ((...args: Parameters<typeof fs.openSync>) => {
      if (String(args[0]).startsWith(root) && String(args[0]).endsWith(".probe")) throw Object.assign(new Error("permission denied"), { code: "EACCES" });
      return original(...args);
    }) as typeof fs.openSync).mock;
    syncBuiltinESMExports();
    try {
      const first = await open();
      await mapper.closeProject!({ projectHandle: "app" });
      const second = await open();
      assert.notEqual(first.configIdentity, second.configIdentity);
      await mapper.closeProject!({ projectHandle: "app" });
    } finally { mock.restore(); syncBuiltinESMExports(); }
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test("a signal recreates the cache ignore file if it was removed", async () => {
  const root = tree();
  const mapper = mapperHandlers();
  const ignore = join(root, "reylo", ".cache", ".gitignore");
  try {
    await mapper.openProject!({ projectHandle: "app", configFileName: join(root, "tsconfig.json") });
    assert.ok(existsSync(ignore));
    rmSync(ignore);
    writeFileSync(join(root, ".env.local"), "PORT=3000\n");
    for (const deadline = Date.now() + 5000; !existsSync(ignore); await new Promise((resolve) => setTimeout(resolve, 50))) {
      if (Date.now() > deadline) assert.fail("the cache ignore file was not restored");
    }
    await mapper.closeProject!({ projectHandle: "app" });
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test("an unwritable cache ignore file prevents reuse of its record identity", async (t) => {
  const root = tree();
  const mapper = mapperHandlers();
  const ignore = join(root, "reylo", ".cache", ".gitignore");
  const open = async () => await mapper.openProject!({ projectHandle: "app", configFileName: join(root, "tsconfig.json") }) as { configIdentity: string; watchedFiles: string[] };
  try {
    await open();
    await mapper.closeProject!({ projectHandle: "app" });
    rmSync(ignore);
    const original = fs.writeFileSync;
    const mock = t.mock.method(fs, "writeFileSync", ((...args: Parameters<typeof fs.writeFileSync>) => {
      if (String(args[0]) === ignore) throw Object.assign(new Error("permission denied"), { code: "EACCES" });
      return original(...args);
    }) as typeof fs.writeFileSync).mock;
    syncBuiltinESMExports();
    try {
      const first = await open();
      // The cache by its real path, which a signal there would be named by.
      assert.ok(!first.watchedFiles.some((file) => file.startsWith(fs.realpathSync.native(join(root, "reylo"))) && file.endsWith(".signal")));
      await mapper.closeProject!({ projectHandle: "app" });
      const second = await open();
      assert.notEqual(first.configIdentity, second.configIdentity);
      await mapper.closeProject!({ projectHandle: "app" });
    } finally { mock.restore(); syncBuiltinESMExports(); }
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test("tsc types a .sql file another package holds with that package's project, and one in a folder with a project file with the folder's", () => {
  const root = tree();
  assert.deepEqual(tsc(root), []);
  writeFileSync(join(root, "svc/q/.reylo.yaml"), "direct_url: file:../other.db\n");
  const typed = tsc(root);
  assert.equal(typed.length, 1, typed.join("\n"));
  assert.match(typed[0]!, /Type 'Id<number, "main\.users\.id">' is not assignable to type 'string'/);
});

test("one app reads two databases, each folder's .reylo.yaml naming its own, in tsc, a bundle and the preload", async () => {
  const root = realpathSync(mkdtempSync(join(projectsTemp, "folders-")));
  const main = (id: string) => `import { DatabaseSync } from "node:sqlite";
import { reylo } from "reylo/adapters/node-sqlite";
import source, { type Row as Source } from "./src/source/orders.sql";
import target, { type Row as Target } from "./src/target/orders.sql";
const db = (name: string) => reylo(new DatabaseSync(new URL(name, ${JSON.stringify(pathToFileURL(root + "/").href)})));
const from: Source[] = db("source.db").run(source);
const to: Target[] = db("target.db").run(target);
const ids: [string, ${id}] = [from[0]!.id, to[0]!.id];
console.log(JSON.stringify(ids));
`;
  const files: Record<string, string> = {
    "package.json": `{ "type": "module" }`,
    ".env": "SOURCE_DB=source.db\nTARGET_DB=target.db\n",
    "main.ts": main("number"),
    "tsconfig.json": JSON.stringify({ compilerOptions: { target: "esnext", module: "nodenext", lib: ["esnext"], types: ["node"], typeRoots: [join(ROOT, "node_modules/@types")], strict: true, noEmit: true, skipLibCheck: true, allowImportingTsExtensions: true }, contentMappers: [{ package: "reylo" }], include: ["main.ts"] }),
  };
  for (const name of ["source", "target"]) {
    files[`src/${name}/.reylo.yaml`] = `direct_url: file:../../\${${name.toUpperCase()}_DB}\nenv: [../../.env]\n`;
    files[`src/${name}/orders.sql`] = "select id from orders\n";
  }
  for (const [name, text] of Object.entries(files)) {
    mkdirSync(join(root, name, ".."), { recursive: true });
    writeFileSync(join(root, name), text);
  }
  mkdirSync(join(root, "node_modules"));
  symlinkSync(ROOT, join(root, "node_modules", "reylo"));
  for (const [name, type, id] of [["source", "text not null", "'a1'"], ["target", "integer not null", "7"]]) {
    const db = new DatabaseSync(join(root, `${name}.db`));
    db.exec(`create table orders (id ${type}); insert into orders values (${id})`);
    db.close();
  }
  assert.deepEqual(tsc(root), []);
  writeFileSync(join(root, "main.ts"), main("string"));
  assert.match(tsc(root).join("\n"), /^main\.ts\(8,\d+\): error TS2322: Type 'number' is not assignable to type 'string'\.$/);
  writeFileSync(join(root, "main.ts"), main("number"));
  // A table only the other database has is refused with where this one was named.
  writeFileSync(join(root, "src/source/orders.sql"), "select id from invoices\n");
  assert.match(tsc(root)[0]!, /^src\/source\/orders\.sql\(1,1\): error reylo6: no such table: invoices \(database from "direct_url" in src\/source\/\.reylo\.yaml, SOURCE_DB in \.env\)$/);
  writeFileSync(join(root, "src/source/orders.sql"), "select id from orders\n");
  // Each folder keeps its own cache, as a package with a project file does.
  assert.deepEqual(["", "src/source", "src/target"].map((dir) => existsSync(join(root, dir, "reylo/.cache/queries"))), [false, true, true]);
  const outfile = join(root, "out.mjs");
  await build({ absWorkingDir: root, entryPoints: ["main.ts"], bundle: true, format: "esm", platform: "node", outfile, plugins: [reylo()], logLevel: "silent" });
  const env = { PATH: process.env.PATH, ...(process.env.REYLO_ENGINE_PATH ? { REYLO_ENGINE_PATH: process.env.REYLO_ENGINE_PATH } : {}) };
  for (const args of [[outfile], ["--import", pathToFileURL(join(ROOT, "src/register.ts")).href, "main.ts"]]) {
    const ran = spawnSync(process.execPath, args, { cwd: root, encoding: "utf8", env });
    assert.deepEqual([ran.stdout, ran.status], [`["a1",7]\n`, 0], ran.stderr);
  }
  // Every directory of one folder shares its session, and so its connection.
  const session = (dir: string) => Session.for(join(root, dir), env);
  assert.equal(await session("src/source"), await session("src/source/reports/daily"));
  assert.notEqual(await session("src/source"), await session("src/target"));
});

test("a file found to belong to another project is recorded, and the tsconfig opened again watches that project's files", async () => {
  const root = tree();
  // The tsconfig is reached through a link, as TypeScript may name it, and the files by their real paths.
  const link = join(mkdtempSync(join(tmpdir(), "reylo-link-")), "app");
  symlinkSync(root, link);
  const configFileName = join(link, "tsconfig.json");
  const mapper = mapperHandlers();
  type Opened = { configIdentity: string; watchedFiles: string[] };
  const open = async (projectHandle: string) => (await mapper.openProject!({ projectHandle, configFileName })) as Opened;
  const first = await open("first");
  // Watched as TypeScript names the tsconfig, so that an editor's events for them match.
  const [record] = first.watchedFiles.filter((file) => file.startsWith(join(link, "reylo", ".cache", "type-check")));
  assert.ok(record, first.watchedFiles.join("\n"));
  assert.ok(first.watchedFiles.includes(join(link, ".env")));
  assert.ok(!first.watchedFiles.includes(join(root, "svc", ".env")));
  // A directory sharing the tsconfig's project is recorded too.
  await mapper.transform!({ projectHandle: "first", fileName: join(root, "q/get_user.sql"), content: "select id from users where id = :id\n" });
  await new Promise<void>((resolve) => setTimeout(resolve, 100));
  assert.deepEqual(JSON.parse(readFileSync(record, "utf8")), [join(root, "q")]);
  const typed = (await mapper.transform!({ projectHandle: "first", fileName: join(root, "svc/q/get_user.sql"), content: "select id from users where id = :id\n" })) as { text: string };
  assert.match(typed.text, /type Row = \{\s*id: Id<string, "main\.users\.id">;?\s*\}/);
  await new Promise<void>((resolve) => setTimeout(resolve, 100));
  assert.deepEqual(JSON.parse(readFileSync(record, "utf8")), [join(root, "q"), join(root, "svc", "q")]);
  await mapper.closeProject!({ projectHandle: "first" });
  const again = await open("again");
  assert.ok(again.watchedFiles.includes(record));
  for (const file of [join(root, "svc", ".env"), join(root, "svc", ".reylo.yaml")]) assert.ok(again.watchedFiles.includes(file), file);
  assert.notEqual(again.configIdentity, first.configIdentity);
  // The record is in the cache, which git never sees.
  assert.deepEqual(readdirSync(join(root, "reylo", ".cache")).sort(), [".gitignore", "queries", "type-check"]);
  // Opened again with nothing new, the identity holds.
  await mapper.closeProject!({ projectHandle: "again" });
  assert.equal((await open("third")).configIdentity, again.configIdentity);
  await mapper.closeProject!({ projectHandle: "third" });
  // Opened with no record, as after the cache is cleared, it cannot know which projects its files belong to, and its identity matches none an incremental build kept.
  rmSync(record);
  const lost = await open("lost");
  assert.notEqual(lost.configIdentity, again.configIdentity);
  await mapper.closeProject!({ projectHandle: "lost" });
  assert.notEqual((await open("found")).configIdentity, lost.configIdentity);
  await mapper.closeProject!({ projectHandle: "found" });
  // A directory the record names that no longer exists is no project's.
  writeFileSync(record, JSON.stringify([join(root, "svc", "q"), join(root, "gone")]) + "\n");
  const pruned = await open("pruned");
  assert.ok(!pruned.watchedFiles.some((file) => file.startsWith(join(root, "gone"))), pruned.watchedFiles.join("\n"));
  await mapper.closeProject!({ projectHandle: "pruned" });
});

test("the language server types another package's .sql file with its project, and follows an edit to that project's .env once the file is recorded", async () => {
  const root = tree();
  const main = join(root, "main.ts");
  const uri = pathToFileURL(main).href;
  const lsp = languageServer(root);
  const changed = (...files: string[]) => lsp.notify("workspace/didChangeWatchedFiles", { changes: files.map((file) => ({ uri: pathToFileURL(file).href, type: 2 })) });
  // The diagnostics of main.ts, once they settle on what `done` accepts.
  const diagnostics = async (done: (messages: string[]) => boolean): Promise<string[]> => {
    let messages: string[] = [];
    for (let i = 0; i < 100; i++) {
      if (i) await new Promise((resolve) => setTimeout(resolve, 200));
      const report = await lsp.request("textDocument/diagnostic", { textDocument: { uri } });
      messages = (report?.items ?? []).map((d: { message: string }) => d.message);
      if (done(messages)) break;
    }
    return messages;
  };
  try {
    await lsp.request("initialize", { processId: process.pid, rootUri: pathToFileURL(root).href, capabilities: { textDocument: { diagnostic: {} } }, initializationOptions: { runExternalCode: true } });
    lsp.notify("initialized", {});
    lsp.notify("textDocument/didOpen", { textDocument: { uri, languageId: "typescript", version: 1, text: MAIN } });
    assert.deepEqual(await diagnostics((m) => m.length === 0), []);
    const files = () => readdirSync(join(root, "reylo", ".cache", "type-check")).map((name) => join(root, "reylo", ".cache", "type-check", name));
    const record = files().find((name) => name.endsWith(".json"));
    // The editor's watcher reports the record the type check wrote, as it reports any watched file.
    changed(record!);
    assert.deepEqual(await diagnostics(() => true), []);
    writeFileSync(join(root, "svc/.env"), "DATABASE_URL=file:./other.db\n");
    changed(join(root, "svc/.env"));
    assert.deepEqual(await diagnostics((m) => m.length > 0), [`Type 'Id<number, "main.users.id">' is not assignable to type 'string'.`]);
  } finally {
    await lsp.close();
  }
});

test("the language server watches a new project boundary in a previously shared directory", async () => {
  const root = tree();
  rmSync(join(root, "svc/go.mod"));
  rmSync(join(root, "svc/.reylo.yaml"));
  const main = join(root, "main.ts");
  const uri = pathToFileURL(main).href;
  const text = MAIN.replace("export const b: string", "export const b: number");
  writeFileSync(main, text);
  const lsp = languageServer(root);
  const changed = (...files: string[]) => lsp.notify("workspace/didChangeWatchedFiles", { changes: files.map((file) => ({ uri: pathToFileURL(file).href, type: 1 })) });
  const diagnostics = async (done: (messages: string[]) => boolean): Promise<string[]> => {
    let messages: string[] = [];
    for (let i = 0; i < 100; i++) {
      if (i) await new Promise((resolve) => setTimeout(resolve, 200));
      const report = await lsp.request("textDocument/diagnostic", { textDocument: { uri } });
      messages = (report?.items ?? []).map((d: { message: string }) => d.message);
      if (done(messages)) break;
    }
    return messages;
  };
  try {
    await lsp.request("initialize", { processId: process.pid, rootUri: pathToFileURL(root).href, capabilities: { textDocument: { diagnostic: {} } }, initializationOptions: { runExternalCode: true } });
    lsp.notify("initialized", {});
    lsp.notify("textDocument/didOpen", { textDocument: { uri, languageId: "typescript", version: 1, text } });
    assert.deepEqual(await diagnostics((m) => m.length === 0), []);
    const files = () => readdirSync(join(root, "reylo", ".cache", "type-check")).map((name) => join(root, "reylo", ".cache", "type-check", name));
    const record = files().find((name) => name.endsWith(".json"));
    await new Promise((resolve) => setTimeout(resolve, 100));
    changed(record!);
    assert.deepEqual(await diagnostics(() => true), []);
    const before = new Map(files().filter((name) => name.endsWith(".signal")).map((name) => [name, readFileSync(name, "utf8")]));
    writeFileSync(join(root, "svc/.reylo.yaml"), "{}\n");
    let signals: string[] = [];
    for (let i = 0; !signals.length; i++) {
      signals = files().filter((name) => name.endsWith(".signal") && readFileSync(name, "utf8") !== before.get(name));
      assert.ok(i < 100, "the mapper did not signal the selector change");
      if (!signals.length) await new Promise((resolve) => setTimeout(resolve, 100));
    }
    // An editor reports each signal by the name the server asked it to watch: its real path.
    changed(...signals.map((file) => path.join(fs.realpathSync.native(path.dirname(file)), path.basename(file))));
    assert.deepEqual(await diagnostics((m) => m.length > 0), [`Type 'Id<string, "main.users.id">' is not assignable to type 'number'.`]);
  } finally {
    await lsp.close();
  }
});

// A workspace package with no project file or env file of its own takes its repository's: here the
// root's .env names a SQLite database that types `users.id` as an integer, and packages/db, which
// holds the queries, its own tsconfig and its own package.json, has neither.
function workspace(): string {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "reylo-workspace-")));
  const files: Record<string, string> = {
    "package.json": `{ "type": "module", "workspaces": ["packages/*"] }`,
    ".env": "DATABASE_URL=file:./app.db\n",
    ".reylo.yaml": "{}\n",
    "packages/db/package.json": `{ "name": "db", "type": "module" }`,
    "packages/db/q/get_user.sql": "select id from users where id = :id\n",
    "packages/db/main.ts": [`import getUser, { type Row } from "./q/get_user.sql";`, `declare const row: Row;`, `export const id: number = row.id;`, `export { getUser };`, ``].join("\n"),
  };
  for (const [name, text] of Object.entries(files)) {
    mkdirSync(join(root, name, ".."), { recursive: true });
    writeFileSync(join(root, name), text);
  }
  mkdirSync(join(root, "packages/db/node_modules"));
  symlinkSync(ROOT, join(root, "packages/db/node_modules/reylo"));
  const compilerOptions = { target: "esnext", module: "nodenext", lib: ["esnext"], types: [], strict: true, noEmit: true, skipLibCheck: true, allowImportingTsExtensions: true };
  writeFileSync(join(root, "packages/db/tsconfig.json"), JSON.stringify({ compilerOptions, contentMappers: [{ package: "reylo" }], include: ["main.ts"] }));
  for (const [db, type] of [["app.db", "integer"], ["packages/db/own.db", "text"]]) {
    const handle = new DatabaseSync(join(root, db!));
    handle.exec(`create table users (id ${type} primary key)`);
    handle.close();
  }
  return root;
}

test("a workspace package takes its repository's project until it has a project file of its own", async () => {
  const root = workspace();
  const db = join(root, "packages/db");
  assert.deepEqual(tsc(db), []);
  // The project is the repository's, so its cache is too.
  assert.deepEqual(readdirSync(root).filter((name) => name === "reylo"), ["reylo"]);
  assert.deepEqual(readdirSync(db).filter((name) => name === "reylo"), []);
  // A bundler run from the package builds it with the same project.
  const built = await build({ absWorkingDir: db, entryPoints: ["main.ts"], bundle: true, format: "esm", platform: "node", write: false, external: ["reylo", "reylo/*"], plugins: [reylo()], logLevel: "silent" });
  // Its queries are named from the repository's root, the project's.
  assert.match(built.outputFiles[0]!.text, /packages\/db\/q\/get_user\.sql/);
  // `reylo generate` from the package reads it too.
  const generated = spawnSync(process.execPath, [join(ROOT, "src", "cli.ts"), "generate:typescript", "q/get_user.sql", "--out", "queries.ts"], { cwd: db, encoding: "utf8", env: { PATH: process.env.PATH, ...(process.env.REYLO_ENGINE_PATH ? { REYLO_ENGINE_PATH: process.env.REYLO_ENGINE_PATH } : {}) } });
  assert.equal(generated.status, 0, generated.stderr);
  assert.match(readFileSync(join(db, "queries.ts"), "utf8"), /id: Id<number, "main\.users\.id">/);
  // An env file alone does not move the project.
  writeFileSync(join(db, ".env"), "DATABASE_URL=file:./own.db\n");
  assert.deepEqual(tsc(db), []);
  writeFileSync(join(db, ".reylo.yaml"), "{}\n");
  const own = tsc(db);
  assert.equal(own.length, 1, own.join("\n"));
  assert.match(own[0]!, /^main\.ts\(3,14\): error TS2322: Type 'Id<string, "main\.users\.id">' is not assignable to type 'number'\.$/);
});
