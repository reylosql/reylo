import { test, type TestContext } from "node:test";
import { EventEmitter } from "node:events";
import assert from "node:assert/strict";
import fs, { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, statSync, symlinkSync, unwatchFile, watchFile, writeFileSync } from "node:fs";
import { createRequire, syncBuiltinESMExports } from "node:module";
import { setTimeout as sleep } from "node:timers/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import reylo from "../src/vite.ts";
import { Session } from "../src/analyze.ts";
import { tooling } from "../src/tooling-loader.ts";
import { DatabaseSync } from "node:sqlite";
import { closeSessions, workspace } from "./helpers.ts";

test("a plugin instance refuses concurrent bounded builds", async () => {
  const plugin = reylo();
  const first = { getModuleIds: () => [] };
  const second = { getModuleIds: () => [] };
  plugin.buildStart.call(first);
  let refused: Error | undefined;
  try { plugin.buildStart.call(second); } catch (error) { refused = error as Error; }
  assert.match(refused?.message ?? "", /cannot run concurrent builds/);
  await plugin.buildEnd.handler.call(second, refused);
  plugin.closeBundle.call(second, refused);
  assert.throws(() => plugin.buildStart.call(second), /already ended/);
  const third = { getModuleIds: () => [] };
  assert.throws(() => plugin.buildStart.call(third), /cannot run concurrent builds/);
  await plugin.buildEnd.handler.call(first);
  plugin.buildStart.call(third);
  await plugin.buildEnd.handler.call(third);
});

test("a Rolldown watcher starts a fresh build after interrupted hooks", async t => {
  const root = mkdtempSync(join(tmpdir(), "reylo-watch-restart-"));
  const id = join(root, "q.sql");
  writeFileSync(id, "select 1");
  const builds: unknown[] = [];
  t.mock.method(await tooling(), "bundledModule", async (...args: Parameters<typeof import("../src/loader.ts").bundledModule>) => {
    builds.push(args[2]);
    return { code: "", entry: id, watched: [], missing: [] };
  });
  const plugin = reylo();
  const context = { data: {}, meta: { watchMode: true, rolldownVersion: "1" }, addWatchFile() {}, warn: assert.fail, getModuleIds: () => [id] };
  try {
    plugin.buildStart.call(context);
    await plugin.load.handler.call(context, id);
    // A preceding hook failed, so neither buildEnd nor watchChange reached this plugin.
    plugin.closeBundle.call(context);
    plugin.buildStart.call(context);
    await plugin.load.handler.call(context, id);
    assert.notEqual(builds[0], builds[1]);
    plugin.closeWatcher.call(context);
    const next = { ...context, data: {} };
    plugin.buildStart.call(next);
    await plugin.buildEnd.handler.call(next);
  } finally {
    plugin.closeWatcher.call(context);
    rmSync(root, { recursive: true, force: true });
  }
});

test("a closed Rollup watcher cannot start a late graph", () => {
  const plugin = reylo();
  const context = { getModuleIds: () => [] };
  plugin.closeWatcher.call(context);
  assert.throws(() => plugin.buildStart.call(context), /already ended/);
});

test("Rolldown's missing input watches stay local to the package that reads them", async () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-rolldown-"));
  const plugin = reylo();
  plugin.configResolved({ root });
  let files = new Set<string>();
  let live = [join(root, "a", "q.sql"), join(root, "b", "q.sql")];
  const context = { meta: { watchMode: true, rolldownVersion: "1" }, addWatchFile: (file: string) => files.add(file), warn: assert.fail, getModuleIds: () => live };
  plugin.buildStart.call(context);
  const load = async (name: string) => {
    const dir = join(root, name);
    mkdirSync(dir);
    writeFileSync(join(dir, "package.json"), "{}");
    writeFileSync(join(dir, ".env"), "DATABASE_URL=file:./db.sqlite\n");
    new DatabaseSync(join(dir, "db.sqlite")).close();
    const id = join(dir, "q.sql");
    writeFileSync(id, "select 1 as one");
    files = new Set<string>();
    await plugin.load.handler.call(context, id);
    return files;
  };
  try {
    const a = await load("a");
    const b = await load("b");
    const size = (file: string) => statSync(file, { throwIfNoEntry: false })?.size;
    const before = new Map([...a, ...b].map((file) => [file, size(file)]));
    await plugin.buildEnd.handler.call(context);
    writeFileSync(join(root, "a", ".env.local"), "DATABASE_URL=file:./other.db\n");
    const changed = (file: string) => size(file) !== before.get(file);
    for (const deadline = Date.now() + 5000; ![...a].some(changed); await sleep(50)) {
      if (Date.now() > deadline) assert.fail("no rebuild in a");
    }
    assert.deepEqual([...b].filter(changed), []);
    plugin.buildStart.call(context);
    live = [join(root, "b", "q.sql")];
    await plugin.buildEnd.handler.call(context);
    plugin.buildStart.call(context);
    assert.ok([...a].some((file) => size(file) === undefined));
    assert.deepEqual([...b].filter(changed), []);
  } finally {
    plugin.closeWatcher();
    await closeSessions();
    rmSync(root, { recursive: true, force: true });
  }
});

test("Vite reports selector events by real path only to the queries that still read them", async () => {
  const root = realpathSync.native(mkdtempSync(join(tmpdir(), "reylo-vite-project-")));
  const app = join(root, "app");
  mkdirSync(app);
  for (const dir of [root, app]) writeFileSync(join(dir, "package.json"), "{}");
  writeFileSync(join(root, ".reylo.yaml"), "{}\n");
  writeFileSync(join(root, ".env"), "DATABASE_URL=file:./db.sqlite\n");
  new DatabaseSync(join(root, "db.sqlite")).close();
  const id = join(app, "q.sql");
  writeFileSync(id, "select 1 as one");
  const alias = join(root, "alias");
  symlinkSync(app, alias, "junction");
  const plugin = reylo();
  plugin.configResolved({ root: app });
  const listeners: Record<string, (file: string) => void> = {};
  const changed: string[] = [];
  plugin.configureServer({ watcher: { on: (event, listener) => (listeners[event] = listener), emit: (_, file) => changed.push(file) > 0 } });
  const load = () => plugin.load.handler.call({ addWatchFile() {}, warn: assert.fail }, id);
  // Node shares a path's first watchFile interval across callers. As when the first stat
  // sees an already-created file, there will be no change callback during this test.
  const local = join(root, ".env.local");
  const slow = () => {};
  watchFile(local, { persistent: false, interval: 60_000 }, slow);
  try {
    await load();
    listeners.add!(join(alias, "unrelated"));
    writeFileSync(local, "DATABASE_URL=file:./db.sqlite\n");
    listeners.add!(local);
    assert.deepEqual(changed, []);
    for (const deadline = Date.now() + 5000; !changed.length; await sleep(50)) {
      if (Date.now() > deadline) assert.fail("no rebuild for parent .env.local");
    }
    const target = join(app, "config");
    writeFileSync(target, "direct_url: file:../db.sqlite\n");
    if (process.platform === "win32") writeFileSync(join(app, ".reylo.yaml"), "direct_url: file:../db.sqlite\n");
    else symlinkSync(target, join(app, ".reylo.yaml"));
    listeners.add!(join(alias, ".reylo.yaml"));
    assert.deepEqual(changed, [id, id]);
    await load();
    listeners.unlink!(join(root, ".env"));
    listeners.addDir!(join(alias, "reylo", "migrations"));
    listeners.unlink!(join(alias, ".reylo.yaml"));
    listeners.unlink!(join(alias, "q.sql"));
    listeners.add!(join(alias, ".reylo.yaml"));
    assert.deepEqual(changed, [id, id, id, id]);
  } finally {
    unwatchFile(local, slow);
    plugin.closeBundle();
    await closeSessions();
    rmSync(root, { recursive: true, force: true });
  }
});

/** An app below a project whose `env` is not there yet, and sessions that read it for the module's code, running `duringEmit` once. */
function besideEnv(t: TestContext, place: "app" | "root") {
  const root = realpathSync.native(mkdtempSync(join(tmpdir(), "reylo-vite-env-")));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const app = join(root, "app");
  mkdirSync(app);
  writeFileSync(join(app, "package.json"), "{}");
  for (const name of ["a.sql", "b.sql"]) writeFileSync(join(app, name), "select 1");
  const env = join(place === "app" ? app : root, ".env.local");
  const project = { app, env, duringEmit: undefined as (() => unknown) | undefined };
  t.mock.method(Session, "for", async () => ({
    project: { root: app, watched: [env], dialect: "postgres" },
    analyze: async () => ({ ok: true, entry: join(app, "package.json"), analysis: { diagnostics: [], params: [], columns: [] } }),
    lex: () => ({ params: [] }),
    keptModule: () => ({ keep() {} }),
    emit: async () => {
      const code = `export default ${JSON.stringify(existsSync(env) ? readFileSync(env, "utf8") : "absent")}`;
      const run = project.duringEmit;
      project.duringEmit = undefined;
      await run?.();
      return { libraries: [], code };
    },
  }));
  return project;
}

/** The plugin in a dev server of `app`, on `watcher`. */
function devServer(app: string, watcher: EventEmitter) {
  const plugin = reylo();
  plugin.configResolved({ root: app });
  plugin.configureServer({ watcher });
  return { plugin, load: async (name: string) => (await plugin.load.handler.call({ addWatchFile() {}, warn: assert.fail }, join(app, name)))?.code };
}

test("a watcher event during SQL emission reaches the first Vite load", async (t) => {
  const project = besideEnv(t, "app");
  const watcher = new EventEmitter();
  const { plugin, load } = devServer(project.app, watcher);
  project.duringEmit = () => {
    writeFileSync(project.env, "first");
    watcher.emit("add", project.env);
  };
  try {
    assert.equal(await load("a.sql"), 'export default "first"');
  } finally { plugin.closeBundle(); }
});

test("a second Vite query joins the watch of a missing file that appears during its emission", async (t) => {
  const project = besideEnv(t, "root");
  const watcher = new EventEmitter();
  const { plugin, load } = devServer(project.app, watcher);
  try {
    assert.equal(await load("a.sql"), 'export default "absent"');
    project.duringEmit = async () => {
      let changed = false;
      watcher.on("change", (path) => { if (path === join(project.app, "a.sql")) changed = true; });
      writeFileSync(project.env, "first");
      for (const deadline = Date.now() + 5000; !changed; await sleep(50)) if (Date.now() > deadline) assert.fail("no rebuild for the first query");
    };
    assert.equal(await load("b.sql"), 'export default "first"');
  } finally { plugin.closeBundle(); }
});

test("a missing file outside Vite's root waits out awaitWriteFinish, and each query that reads it is reported once", async (t) => {
  const project = besideEnv(t, "root");
  const watcher = Object.assign(new EventEmitter(), { options: { awaitWriteFinish: { stabilityThreshold: 700 } } });
  const changed: string[] = [];
  watcher.on("change", (path) => changed.push(path));
  t.mock.timers.enable({ apis: ["setTimeout"] });
  t.mock.method(fs, "stat", (path: string, done: (error: Error | null) => void) => done(existsSync(path) ? null : new Error("absent")));
  syncBuiltinESMExports();
  const { plugin, load } = devServer(project.app, watcher);
  try {
    for (const name of ["a.sql", "b.sql"]) await load(name);
    t.mock.timers.tick(250);
    writeFileSync(project.env, "first");
    t.mock.timers.tick(250);
    t.mock.timers.tick(699);
    assert.deepEqual(changed, []);
    t.mock.timers.tick(1);
    assert.deepEqual(changed, [join(project.app, "a.sql"), join(project.app, "b.sql")]);
    // The loads that follow find the file, which Vite's own watcher has from there.
    for (const name of ["a.sql", "b.sql"]) assert.equal(await load(name), 'export default "first"');
    rmSync(project.env);
    t.mock.timers.tick(5000);
    assert.equal(changed.length, 2);
  } finally {
    plugin.closeBundle();
    t.mock.timers.reset();
    t.mock.restoreAll();
    syncBuiltinESMExports();
  }
});

// The client imports every path passed to addWatchFile. An SSR transform skips that resolution.
test("Vite client transforms watch a missing file outside the root without importing it", {
  skip: !existsSync(new URL("../lab/jest/node_modules/vite", import.meta.url)) && "lab/jest is not installed",
}, async (t) => {
  const { app, env } = besideEnv(t, "root");
  const { createServer } = createRequire(new URL("../lab/jest/package.json", import.meta.url))("vite");
  // Vite 8 starts a separate WebSocket listener even in middleware mode with HMR disabled unless ws is off too.
  const server = await createServer({ root: app, configFile: false, envDir: false, server: { middlewareMode: true, hmr: false, ws: false }, plugins: [reylo()] });
  try {
    const expect = async (text: string) => {
      for (const deadline = Date.now() + 5000; ; await sleep(50)) {
        const { code } = await server.transformRequest("/a.sql");
        if (code.includes(`"${text}"`)) return;
        if (Date.now() > deadline) assert.fail(`expected ${text}, got ${code}`);
      }
    };
    await expect("absent");
    for (const text of ["first", "second"]) {
      writeFileSync(env, text);
      await expect(text);
      await sleep(300); // Vite subscribes to a file a load names after the load, and misses an edit made before.
      writeFileSync(env, `${text}, edited`);
      await expect(`${text}, edited`);
      rmSync(env);
      await expect("absent");
    }
  } finally { await server.close(); }
});

// The Cloudflare Vite plugin makes every `.sql` import in a Worker an external text module in its
// own resolveId (`@cloudflare/vite-plugin` 1.64), so the import never reached Reylo's load hook and
// `.run` was undefined. Reylo's plugin now resolves a relative `.sql` import itself, in a resolveId
// ordered "pre", which runs before every other plugin's wherever each is listed.
test("reylo/vite resolves a relative .sql import to its file before any other plugin can claim it", () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-vite-"));
  mkdirSync(join(root, "src"));
  mkdirSync(join(root, "queries"));
  writeFileSync(join(root, "queries", "get_user.sql"), "select 1 as one");
  const importer = join(root, "src", "worker.ts");
  const plugin = reylo();
  // A host that reads hook filters calls a handler only for the ids its filter admits, so every import resolved here must pass resolveId's filter, and the file it resolves to load's.
  const resolveId = (source: string, from: string | undefined) => {
    const path = plugin.resolveId.handler(source, from);
    if (path !== null) assert.ok(plugin.resolveId.filter.id.test(source) && plugin.load.filter.id.test(path), source);
    return path;
  };
  assert.equal(resolveId("../queries/get_user.sql", importer), join(root, "queries", "get_user.sql"));
  assert.equal(resolveId("./get_user.sql", join(root, "queries", "index.ts")), join(root, "queries", "get_user.sql"));
  // Vite's importer may carry a query.
  assert.equal(resolveId("../queries/get_user.sql", `${importer}?v=1a2b`), join(root, "queries", "get_user.sql"));
  // Everything else is left to Vite: a missing file (Vite's own error), a bare or aliased
  // specifier, another extension, an entry with no importer and a virtual importer.
  assert.equal(resolveId("../queries/missing.sql", importer), null);
  assert.equal(resolveId("queries/get_user.sql", importer), null);
  assert.equal(resolveId("~/queries/get_user.sql", importer), null);
  assert.equal(resolveId("../queries/get_user.txt", importer), null);
  assert.equal(resolveId("../queries/get_user.sql", undefined), null);
  assert.equal(resolveId("../queries/get_user.sql", "\0virtual:entry"), null);
});

test("reylo/vite's resolveId runs before the other plugins' hooks", () => {
  assert.equal(reylo().resolveId.order, "pre");
});

// reylo's placeholder for the migrations `migrate(ctx.storage)` runs takes the project's, by its real
// path alone (src/embedded-module.ts), and the dev server leaves reylo to the plugin.
test("reylo/vite fills reylo's migrations placeholder with the project's, and keeps reylo out of the dev server's bundling", async () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-vite-migrations-"));
  writeFileSync(join(root, "package.json"), `{ "type": "module" }`);
  writeFileSync(join(root, ".reylo.yaml"), "direct_url: file:./dev.sqlite\n");
  mkdirSync(join(root, "reylo", "migrations"), { recursive: true });
  writeFileSync(join(root, "reylo", "migrations", "init.sql"), "create table users (id integer primary key);\n");
  const plugin = reylo();
  plugin.configResolved({ root });
  assert.deepEqual(plugin.config().optimizeDeps.exclude, ["reylo"]);
  assert.deepEqual(plugin.configEnvironment().optimizeDeps.exclude, ["reylo"]);
  const placeholder = join(import.meta.dirname, "..", "src", "embedded-migrations.ts");
  const watched: string[] = [];
  const load = (id: string) => plugin.load.handler.call({ addWatchFile: (f: string) => watched.push(f), warn: (message: string) => assert.fail(message) }, id) as Promise<{ code: string } | null>;
  for (const id of [placeholder, `${placeholder}?v=1a2b3c`]) {
    assert.ok(plugin.load.filter.id.test(id), id);
    // The locked migrations, for a Durable Object, and the files as they are, which `migrate(client)` hands the deploy.
    assert.equal((await load(id))?.code, `export const embedded = [{"name":"init.sql","sql":"create table users (id integer primary key);\\n"}];\nexport const files = {"files":[["init.sql","create table users (id integer primary key);\\n"]]};\n`);
  }
  assert.ok(watched.includes(join(root, "reylo", "migrations", "init.sql")));
  // A project's own file by that name is the project's.
  writeFileSync(join(root, "embedded-migrations.ts"), "export const mine = 1;\n");
  assert.equal(await load(join(root, "embedded-migrations.ts")), null);
});

// An app or test package of a workspace runs the migrations another package owns, which the
// plugin's `project` option names, relative to Vite's root; a project there with no migrations
// fails the build.
test("reylo/vite takes the migrations of the project its project option names, and fails the build where it names none", async (t) => {
  const { db, app } = workspace();
  const placeholder = join(import.meta.dirname, "..", "src", "embedded-migrations.ts");
  const load = (plugin: ReturnType<typeof reylo>) => plugin.load.handler.call({ addWatchFile: () => {}, warn: (message: string) => assert.fail(message) }, placeholder) as Promise<{ code: string } | null>;
  const named = reylo({ project: "../../packages/db" });
  named.configResolved({ root: app });
  assert.match((await load(named))?.code ?? "", /^export const embedded = \[\{"name":"init\.sql"/);
  const own = reylo();
  own.configResolved({ root: app });
  assert.equal((await load(own))?.code, "export const embedded = undefined;\nexport const files = undefined;\n");
  // Rolldown run outside Vite reads the path from its own working directory, which a workspace
  // build sets to the package it builds; Vite's root, where there is one, wins over it.
  const rolldown = reylo({ project: "../../packages/db" });
  rolldown.options({ cwd: app });
  assert.match((await load(rolldown))?.code ?? "", /^export const embedded = \[\{"name":"init\.sql"/);
  // The next build of the same plugin, with no working directory of its own, reads the process's,
  // here a directory of the fixture's from which the relative path names none.
  t.mock.method(process, "cwd", () => join(db, "reylo"), { times: 1 });
  rolldown.options({});
  await assert.rejects(load(rolldown), /which is not a directory/);
  const vite = reylo({ project: "../../packages/db" });
  vite.configResolved({ root: app });
  vite.options({ cwd: join(db, "reylo") });
  assert.match((await load(vite))?.code ?? "", /^export const embedded = \[\{"name":"init\.sql"/);
  const none = reylo({ project: "." });
  none.configResolved({ root: app });
  await assert.rejects(load(none), /^Error: reylo: The project option names .*migrator, and its project has no migrations directory/);
  // A key it doesn't take, or a value that isn't a path, is refused where the plugin is made.
  assert.throws(() => reylo({ migrations: db } as never), /takes no "migrations" option/);
  assert.throws(() => reylo({ project: 1 } as never), /the project option is a directory/);
});

// Vitest loads a package from node_modules with Node's own loader, which no plugin sees: the
// plugin has it run reylo through the plugins, so tests fill the placeholder as a build does.
test("reylo/vite has Vitest run reylo through the plugins, unless the config already inlines every dependency", () => {
  assert.deepEqual(reylo().config().test, { server: { deps: { inline: ["reylo"] } } });
  assert.equal(reylo().config({ test: { server: { deps: { inline: true } } } }).test, undefined);
});

// Rollup and Rolldown run Vite's plugin as it is: their entry points name the same function.
test("reylo/rollup and reylo/rolldown are reylo/vite's plugin", async () => {
  assert.equal((await import("reylo/rollup")).default, reylo);
  assert.equal((await import("reylo/rolldown")).default, reylo);
});

// Every module the plugin makes changes with more than its file, so Vitest's module cache keeps
// none; and the placeholder lists the migrations directory, so a migration added or removed, which
// the dev server's watcher reports as that file alone, is reported as a change to the placeholder.
test("reylo/vite leaves every module it makes out of Vitest's cache, and rebuilds the placeholder when an entry of the migrations directory is added or removed", async () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-vite-watch-"));
  writeFileSync(join(root, ".reylo.yaml"), "direct_url: file:./dev.sqlite\n");
  const migrations = join(root, "reylo", "migrations");
  mkdirSync(migrations, { recursive: true });
  writeFileSync(join(migrations, "init.sql"), "create table users (id integer primary key);\n");
  const plugin = reylo();
  plugin.configResolved({ root });
  const placeholder = join(import.meta.dirname, "..", "src", "embedded-migrations.ts");
  let key: ((module: { id: string }) => false | undefined) | undefined;
  plugin.configureVitest({ defineCacheKeyGenerator: (generate) => (key = generate) });
  for (const id of [placeholder, `${placeholder}?v=1a2b3c`, join(root, "get_user.sql")]) assert.equal(key?.({ id }), false, id);
  for (const id of [join(root, "main.ts"), join(root, "embedded-migrations.ts")]) assert.equal(key?.({ id }), undefined, id);
  const listeners: Record<string, (file: string) => void> = {};
  const changed: string[] = [];
  plugin.configureServer({ watcher: { on: (event, listener) => (listeners[event] = listener), emit: (_, file) => changed.push(file) > 0 } });
  const watched: string[] = [];
  await plugin.load.handler.call({ addWatchFile: (f: string) => watched.push(f), warn: (message: string) => assert.fail(message) }, placeholder);
  assert.ok(watched.includes(migrations));
  // A file or a directory, which the deploy names as a stray, added or removed.
  listeners.add!(join(migrations, "20260102000000_name.sql"));
  listeners.unlink!(join(migrations, "20260102000000_name.sql"));
  listeners.addDir!(join(migrations, "stray"));
  listeners.unlinkDir!(join(migrations, "stray"));
  // The same directory named another way, as a watcher on Windows may name it by its short 8.3 name.
  const alias = `${root}-alias`;
  symlinkSync(root, alias, "junction");
  listeners.add!(join(alias, "reylo", "migrations", "20260102000000_name.sql"));
  listeners.add!(join(root, "get_user.sql"));
  listeners.addDir!(join(root, "src"));
  assert.deepEqual(changed, [placeholder, placeholder, placeholder, placeholder, placeholder]);
  // A project with no migrations directory yet, reached through another name: its first migration,
  // which makes the directory, is still one of the placeholder's.
  const fresh = mkdtempSync(join(tmpdir(), "reylo-vite-first-"));
  writeFileSync(join(fresh, ".reylo.yaml"), "direct_url: file:./dev.sqlite\n");
  const freshAlias = `${fresh}-alias`;
  symlinkSync(fresh, freshAlias, "junction");
  const first = reylo();
  first.configResolved({ root: freshAlias });
  const firstListeners: Record<string, (file: string) => void> = {};
  const firstChanged: string[] = [];
  first.configureServer({ watcher: { on: (event, listener) => (firstListeners[event] = listener), emit: (_, file) => firstChanged.push(file) > 0 } });
  await first.load.handler.call({ addWatchFile: () => {}, warn: (message: string) => assert.fail(message) }, placeholder);
  mkdirSync(join(fresh, "reylo", "migrations"), { recursive: true });
  firstListeners.add!(join(freshAlias, "reylo", "migrations", "20260101000000_users.sql"));
  assert.deepEqual(firstChanged, [placeholder]);
});
