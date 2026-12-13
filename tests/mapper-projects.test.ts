import { test } from "node:test";
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { tmpdir } from "node:os";
import { join } from "node:path";
import fs from "node:fs";
import module from "node:module";
import path from "node:path";
import url from "node:url";
import { pathToFileURL } from "node:url";
import { build } from "esbuild";
import reylo from "../src/esbuild.ts";
import { mapperHandlers } from "../src/mapper-server.ts";
import { reportedDiagnostics, type Reported } from "../src/mapper-diagnostics.ts";
import { languageServer, ROOT } from "./helpers.ts";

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

function tree(): string {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "reylo-projects-")));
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
  writeFileSync(join(root, "tsconfig.json"), JSON.stringify({ compilerOptions, contentMappers: [{ package: "reylo" }], include: ["main.ts"] }));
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
  writeFileSync(join(root, "svc/package.json"), "{}\n");
  writeFileSync(join(root, "svc/.reylo.yaml"), "{}\n");
  const changed = incremental();
  assert.equal(changed.length, 1, changed.join("\n"));
  assert.match(changed[0]!, /Type 'string' is not assignable to type 'number'/);
  assert.deepEqual(clean(), changed);
  rmSync(join(root, "svc/.reylo.yaml"));
  rmSync(join(root, "svc/package.json"));
  assert.deepEqual(incremental(), []);
  assert.deepEqual(clean(), []);
});

test("a cold tsc watch follows a new project boundary and its removal", async () => {
  const root = tree();
  rmSync(join(root, "svc/go.mod"));
  rmSync(join(root, "svc/.reylo.yaml"));
  writeFileSync(join(root, "main.ts"), MAIN.replace("export const b: string", "export const b: number"));
  const { default: getExePath } = await import(pathToFileURL(join(ROOT, "node_modules/typescript/lib/getExePath.js")).href);
  const compiler = getExePath({ fs, module, path, url });
  const child = spawn(compiler, ["-p", "tsconfig.json", "--runExternalCode", "--watch", "--preserveWatchOutput", "--pretty", "false"], { cwd: root, stdio: ["ignore", "pipe", "pipe"] });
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
    writeFileSync(join(root, "svc/package.json"), "{}\n");
    writeFileSync(join(root, "svc/.reylo.yaml"), "{}\n");
    await until(/Type 'string' is not assignable to type 'number'/);
    rmSync(join(root, "svc/.reylo.yaml"));
    rmSync(join(root, "svc/package.json"));
    await until(/Found 0 errors/);
    writeFileSync(join(root, "svc/package.json"), "{}\n");
    await until(/Found 0 errors/);
    mkdirSync(join(root, "svc/reylo/migrations"), { recursive: true });
    await until(/Type 'string' is not assignable to type 'number'/);
    rmSync(join(root, "svc/reylo"), { recursive: true });
    await until(/Found 0 errors/);
  } finally {
    child.kill();
    await closed;
    rmSync(root, { recursive: true, force: true });
  }
});

test("the mapper watches ownership candidates in a shared directory and refuses a misplaced project file", async () => {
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
  writeFileSync(join(root, "svc/q/.reylo.yaml"), "{}\n");
  const misplaced = await open("misplaced");
  assert.notEqual(misplaced.configIdentity, shared.configIdentity);
  const transformed = await mapper.transform!({ projectHandle: "misplaced", fileName: join(root, "svc/q/get_user.sql"), content: "select id from users" }) as Reported;
  assert.ok(reportedDiagnostics(transformed).some((diagnostic) => diagnostic.messageText.includes("is not read")));
  await mapper.closeProject!({ projectHandle: "misplaced" });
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
  rmSync(signal);
  mkdirSync(signal);
  const fallback = await open();
  assert.ok(!fallback.watchedFiles.includes(signal));
  await mapper.closeProject!({ projectHandle: "app" });
  const again = await open();
  assert.notEqual(again.configIdentity, fallback.configIdentity);
  await mapper.closeProject!({ projectHandle: "app" });
  rmSync(signal, { recursive: true });
});

test("tsc types a .sql file another package holds with that package's project, and refuses a project file below its manifest there", () => {
  const root = tree();
  assert.deepEqual(tsc(root), []);
  writeFileSync(join(root, "svc/q/.reylo.yaml"), "direct_url: file:./elsewhere.db\n");
  const refused = tsc(root);
  assert.equal(refused.length, 1, refused.join("\n"));
  assert.match(refused[0]!, /^svc\/q\/get_user\.sql\(1,1\): error reylo\d+: q\/\.reylo\.yaml is not read: Reylo reads the project file beside go\.mod; move it there, or name it in REYLO_CONFIG\.$/);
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
  assert.match(typed.text, /type Row = \{\s*id: string;?\s*\}/);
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
    assert.deepEqual(await diagnostics((m) => m.length > 0), ["Type 'number' is not assignable to type 'string'."]);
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
    const signal = files().find((name) => name.endsWith(".signal"));
    assert.ok(signal);
    const before = readFileSync(signal, "utf8");
    writeFileSync(join(root, "svc/package.json"), "{}\n");
    writeFileSync(join(root, "svc/.reylo.yaml"), "{}\n");
    for (let i = 0; readFileSync(signal, "utf8") === before; i++) {
      assert.ok(i < 100, "the mapper did not signal the selector change");
      await new Promise((resolve) => setTimeout(resolve, 100));
    }
    changed(signal);
    assert.deepEqual(await diagnostics((m) => m.length > 0), ["Type 'string' is not assignable to type 'number'."]);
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
  const generated = spawnSync(process.execPath, [join(ROOT, "src", "cli.ts"), "generate", "q/get_user.sql", "-g", "typescript", "--out", "queries.ts"], { cwd: db, encoding: "utf8", env: { PATH: process.env.PATH, ...(process.env.REYLO_ENGINE_PATH ? { REYLO_ENGINE_PATH: process.env.REYLO_ENGINE_PATH } : {}) } });
  assert.equal(generated.status, 0, generated.stderr);
  assert.match(readFileSync(join(db, "queries.ts"), "utf8"), /id: number/);
  // An env file alone does not move the project.
  writeFileSync(join(db, ".env"), "DATABASE_URL=file:./own.db\n");
  assert.deepEqual(tsc(db), []);
  writeFileSync(join(db, ".reylo.yaml"), "{}\n");
  const own = tsc(db);
  assert.equal(own.length, 1, own.join("\n"));
  assert.match(own[0]!, /^main\.ts\(3,14\): error TS2322: Type 'string' is not assignable to type 'number'\.$/);
});
