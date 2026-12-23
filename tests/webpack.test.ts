import { after, before, test } from "node:test";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { tmpdir } from "node:os";
import { join, sep } from "node:path";
import turbo from "reylo/turbopack";
import loader, { rule } from "../src/webpack.ts";
import { closeSessions, workspace } from "./helpers.ts";

const SQL = "select id, email from users where id = :id";
const env = Object.fromEntries(["DATABASE_URL", "REYLO_ANALYSIS_URL", "REYLO_CONFIG"].map((name) => [name, process.env[name]]));
before(() => { for (const name of Object.keys(env)) delete process.env[name]; });
after(() => { for (const [name, value] of Object.entries(env)) { if (value === undefined) delete process.env[name]; else process.env[name] = value; } });

test("webpack registers exact missing inputs, with a file fallback for loader hosts without addMissingDependency", async () => {
  const { root } = project("id integer primary key, email text");
  try {
    for (const host of [loader, turbo]) for (const native of [true, false]) {
      const files: string[] = [];
      const missing: string[] = [];
      await new Promise<void>((resolve, reject) => host.call({
        resourcePath: join(root, "q.sql"), rootContext: root,
        addDependency(file) { files.push(file); },
        ...(native && { addMissingDependency(file: string) { missing.push(file); } }),
        async: () => (error) => error ? reject(error) : resolve(),
      }, SQL));
      for (const name of [".env", ".env.local", ".reylo.yml", "reylo/schema.sql", "reylo/migrations", "reylo/reylo.lock"]) {
        assert.equal(missing.includes(join(root, name)), native);
        assert.equal(files.includes(join(root, name)), !native);
      }
      assert.ok(files.includes(join(root, ".reylo.yaml")));
      assert.ok(!files.includes(root));
      if (host === turbo) for (const path of [...files, ...missing]) assert.ok(path.startsWith(root + sep), path);
    }
  } finally {
    await closeSessions();
    rmSync(root, { recursive: true, force: true });
  }
});

test("webpack checks the build's project inputs after its SQL modules finish", async () => {
  const { root } = project("id integer primary key, email text");
  const checks: (() => void)[] = [];
  const compilation = { errors: [] as Error[], hooks: { finishModules: { tap(_options: { name: string; stage: number }, check: () => void) { checks.push(check); } } } };
  try {
    await new Promise<void>((resolve, reject) => loader.call({
      resourcePath: join(root, "q.sql"), rootContext: root, _compilation: compilation,
      addDependency() {}, async: () => (error) => error ? reject(error) : resolve(),
    }, SQL));
    assert.equal(checks.length, 1);
    writeFileSync(join(root, ".reylo.yaml"), "{}\n");
    checks[0]!();
    assert.match(compilation.errors[0]!.message, /project or package inputs changed during the build/);
  } finally {
    await closeSessions();
    rmSync(root, { recursive: true, force: true });
  }
});

test("webpack rechecks project inputs immediately before emitting assets", async () => {
  const { root } = project("id integer primary key, email text");
  const checks: (() => void)[] = [];
  let shouldEmit: ((item: typeof compilation) => false | undefined) | undefined;
  const compilation = { errors: [] as Error[], hooks: { finishModules: { tap(_options: { name: string; stage: number }, check: () => void) { checks.push(check); } } } };
  const compiler = { hooks: { shouldEmit: { tap(options: { name: string; stage: number }, check: (item: typeof compilation) => false | undefined) { assert.equal(options.stage, Number.MIN_SAFE_INTEGER); shouldEmit = check; } } } };
  try {
    await new Promise<void>((resolve, reject) => loader.call({
      resourcePath: join(root, "q.sql"), rootContext: root, _compilation: compilation, _compiler: compiler,
      addDependency() {}, async: () => (error) => error ? reject(error) : resolve(),
    }, SQL));
    checks[0]!();
    assert.equal(compilation.errors.length, 0);
    writeFileSync(join(root, ".reylo.yaml"), "{}\n");
    assert.equal(shouldEmit!(compilation), false);
    assert.match(compilation.errors[0]!.message, /inputs changed during the build/);
    assert.equal(shouldEmit!(compilation), false);
    assert.equal(compilation.errors.length, 1);
  } finally {
    await closeSessions();
    rmSync(root, { recursive: true, force: true });
  }
});

/** A project on a SQLite file holding `users` as `columns` declares it, and its one query. */
function project(columns: string): { root: string; migrate(columns: string): void } {
  const root = mkdtempSync(join(tmpdir(), "reylo-webpack-"));
  writeFileSync(join(root, "package.json"), "{}");
  writeFileSync(join(root, ".reylo.yaml"), 'direct_url: "file:./app.db"\n');
  writeFileSync(join(root, "q.sql"), SQL);
  const migrate = (to: string) => {
    const db = new DatabaseSync(join(root, "app.db"));
    db.exec(`drop table if exists users; create table users (${to})`);
    db.close();
  };
  migrate(columns);
  return { root, migrate };
}

/** The loader run as webpack runs it: the module's code, and what it told the host about caching. */
function run(root: string, host: { cacheable?: true; compilation?: object } = { cacheable: true }): Promise<{ code: string; cacheable: boolean[] }> {
  const cacheable: boolean[] = [];
  return new Promise((done, fail) =>
    loader.call(
      {
        resourcePath: join(root, "q.sql"),
        ...(host.compilation && { _compilation: host.compilation }),
        addDependency() {},
        ...(host.cacheable ? { cacheable: (flag: boolean) => void cacheable.push(flag) } : {}),
        async: () => (error, code) => (error ? fail(error) : done({ code: code!, cacheable })),
      },
      SQL,
    ),
  );
}

test("REYLO_REQUIRE_LIVE reads the schema in each webpack compilation without waiting for the session to close", async () => {
  const { root, migrate } = project("id integer primary key, email text");
  const previous = process.env.REYLO_REQUIRE_LIVE;
  try {
    process.env.REYLO_REQUIRE_LIVE = "1";
    await run(root, { compilation: {} });
    migrate("id integer primary key, name text");
    await assert.rejects(run(root, { compilation: {} }), /no such column: email/);
  } finally {
    if (previous === undefined) delete process.env.REYLO_REQUIRE_LIVE; else process.env.REYLO_REQUIRE_LIVE = previous;
    await closeSessions();
    rmSync(root, { recursive: true, force: true });
  }
});

// webpack keeps a loader's result while the files it depends on are unchanged, on disk across
// builds where its cache is. A migration changes no such file, so a kept module would decode the
// new schema's rows by the old one's columns.
test("reylo/webpack lets no host keep its module, so a build after a migration has the new schema's columns", async () => {
  const { root, migrate } = project("id text primary key, email integer");
  try {
    const before = await run(root);
    assert.deepEqual(before.cacheable, [false]);
    assert.match(before.code, /read: \[sqliteReadText, sqliteReadInteger\]/);
    // A session trusts the schema it read for a few seconds: the next build is another process.
    await closeSessions();
    migrate("id integer primary key, email text not null");
    assert.match((await run(root)).code, /read: \[sqliteReadInteger, sqliteReadText\]/);
    // A host with no cache to turn off, as a loader runner may be, still gets its module.
    assert.match((await run(root, {})).code, /read: \[sqliteReadInteger, sqliteReadText\]/);
  } finally {
    await closeSessions();
  }
});

test("reylo/webpack fills reylo's placeholder with the project's migrations, which rebuild it as they change, and passes any other file of its name", async () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-webpack-migrations-"));
  writeFileSync(join(root, "package.json"), "{}");
  writeFileSync(join(root, ".reylo.yaml"), 'direct_url: "file:./app.db"\n');
  mkdirSync(join(root, "reylo", "migrations"), { recursive: true });
  writeFileSync(join(root, "reylo", "migrations", "20261105120000_users.sql"), "create table users (id integer primary key);\n");
  const load = (resourcePath: string, source: string) => {
    const files: string[] = [];
    const dirs: string[] = [];
    const warnings: string[] = [];
    return new Promise<{ code: string; files: string[]; dirs: string[]; warnings: string[] }>((done, fail) =>
      loader.call(
        {
          resourcePath,
          rootContext: root,
          addDependency: (file: string) => void files.push(file),
          addContextDependency: (dir: string) => void dirs.push(dir),
          emitWarning: (warning: Error) => void warnings.push(warning.message),
          async: () => (error, code) => (error ? fail(error) : done({ code: code!, files, dirs, warnings })),
        },
        source,
      ),
    );
  };
  const placeholder = join(import.meta.dirname, "..", "src", "embedded-migrations.ts");
  // Another copy of reylo, as pnpm makes one for each set of its optional peers, is filled too.
  const copy = join(root, "node_modules", "reylo");
  mkdirSync(join(copy, "src"), { recursive: true });
  const version = (JSON.parse(readFileSync(join(import.meta.dirname, "..", "package.json"), "utf8")) as { version: string }).version;
  writeFileSync(join(copy, "package.json"), JSON.stringify({ name: "reylo", version }));
  writeFileSync(join(copy, "src", "embedded-migrations.js"), "export const embedded = undefined;\n");
  assert.match((await load(join(copy, "src", "embedded-migrations.js"), "export const embedded = undefined;\n")).code, /20261105120000_users\.sql/);
  // A copy at another version reads its migrations at run time, as its module's shape may differ.
  const other = join(root, "node_modules", "other", "node_modules", "reylo");
  mkdirSync(join(other, "src"), { recursive: true });
  writeFileSync(join(other, "package.json"), JSON.stringify({ name: "reylo", version: "0.0.1" }));
  writeFileSync(join(other, "src", "embedded-migrations.js"), "export const embedded = undefined;\n");
  assert.equal((await load(join(other, "src", "embedded-migrations.js"), "export const embedded = undefined;\n")).code, "export const embedded = undefined;\n");
  const filled = await load(placeholder, readFileSync(placeholder, "utf8"));
  assert.match(filled.code, /20261105120000_users\.sql/);
  assert.match(filled.code, /create table users \(id integer primary key\);/);
  assert.deepEqual(filled.dirs, [join(root, "reylo", "migrations")]);
  assert.ok(filled.files.includes(join(root, "reylo", "reylo.lock")));
  // A project's own file of that name is no placeholder.
  const own = join(root, "embedded-migrations.js");
  writeFileSync(own, "export const mine = 1;\n");
  assert.equal((await load(own, "export const mine = 1;\n")).code, "export const mine = 1;\n");
  // A project whose migrations can't be read builds, and gives migrate the error to throw.
  rmSync(join(root, "reylo", "migrations"), { recursive: true });
  writeFileSync(join(root, "reylo", "migrations"), "");
  const unreadable = await load(placeholder, readFileSync(placeholder, "utf8"));
  assert.match(unreadable.code, /^export const embedded = \{"error":"Reylo can't read the project's migrations: /);
  // The build says so, and rebuilds once the project changes.
  assert.match(unreadable.warnings.join("\n"), /^Reylo can't read the project's migrations: /);
  assert.ok(unreadable.dirs.includes(join(root, "reylo")) || unreadable.files.includes(join(root, "reylo")));
});

test("rule() sends .sql files and reylo's placeholder, in the package and in a checkout, through the loader, and nothing else", () => {
  const { test: matches, use } = rule();
  assert.equal(use, "reylo/webpack");
  for (const path of ["/app/q.sql", "/app/node_modules/reylo/src/embedded-migrations.js", "/repo/src/embedded-migrations.ts"]) assert.ok(matches.test(path), path);
  for (const path of ["/app/q.sql.ts", "/app/main.ts", "/app/embedded-migrations.mjs", "/app/old-embedded-migrations.js"]) assert.ok(!matches.test(path), path);
});

// The `project` option reaches the loader through the rule's options, as webpack, Rspack and
// Turbopack hand a loader its options, and names the project relative to the build's context.
test("rule(options) hands the loader its project option, which names the project whose migrations the bundle carries", async () => {
  const { app } = workspace();
  assert.deepEqual(rule({ project: "../../packages/db" }).use, { loader: "reylo/webpack", options: { project: "../../packages/db" } });
  assert.throws(() => rule({ dir: "x" } as never), /takes no "dir" option/);
  const placeholder = join(import.meta.dirname, "..", "src", "embedded-migrations.ts");
  const load = (options: unknown) => new Promise<string>((done, fail) =>
    loader.call({ resourcePath: placeholder, rootContext: app, getOptions: () => options, addDependency: () => {}, addContextDependency: () => {}, emitWarning: () => {}, async: () => (error, code) => (error ? fail(error) : done(code!)) }, readFileSync(placeholder, "utf8")),
  );
  assert.match(await load({ project: "../../packages/db" }), /init\.sql/);
  assert.equal(await load({}), "export const embedded = undefined;\nexport const files = undefined;\n");
  await assert.rejects(load({ project: "." }), /reylo: The project option names .*migrator, and its project has no migrations directory/);
});

test("Turbopack alone confines SQL and migration watches to its root, without changing what the loader reads", async () => {
  const { root } = project("id integer primary key, email text");
  const app = join(root, "packages", "app");
  const sql = join(app, "q.sql");
  const placeholder = join(import.meta.dirname, "..", "src", "embedded-migrations.ts");
  const migrations = join(root, "reylo", "migrations");
  const migration = join(migrations, "20261105120000_users.sql");
  const load = (host: typeof loader, resourcePath: string, rootContext: string) => {
    const paths: string[] = [];
    const add = (path: string) => void paths.push(path);
    return new Promise<{ code: string; paths: string[] }>((resolve, reject) => host.call({
      resourcePath, rootContext, addDependency: add, addMissingDependency: add, addContextDependency: add,
      async: () => (error, code) => error ? reject(error) : resolve({ code: code!, paths }),
    }, readFileSync(resourcePath, "utf8")));
  };
  try {
    mkdirSync(app, { recursive: true });
    writeFileSync(sql, SQL);
    mkdirSync(migrations, { recursive: true });
    writeFileSync(migration, "create table users (id integer primary key, email text);");
    for (const resource of [sql, placeholder]) {
      const webpack = await load(loader, resource, app);
      assert.ok(webpack.paths.includes(join(root, ".reylo.yaml")));
      if (resource === placeholder) {
        assert.ok(webpack.paths.includes(migrations));
        assert.ok(webpack.paths.includes(migration));
      }
      const scoped = await load(turbo, resource, app);
      assert.equal(scoped.code, webpack.code);
      for (const path of scoped.paths) assert.ok(path.startsWith(app + sep), path);
    }
    // A symlinked root and the real resource can name the same directory differently.
    const alias = join(root, "linked");
    symlinkSync(app, alias, "junction");
    const linked = await load(turbo, sql, alias);
    assert.ok(linked.paths.includes(join(alias, ".reylo.yaml")));
    for (const path of linked.paths) assert.ok(path.startsWith(alias + sep), path);
    symlinkSync(join(root, "reylo"), join(app, "reylo"), "junction");
    writeFileSync(join(app, "package.json"), "{}");
    const config = join(app, ".reylo.yaml");
    const target = process.platform === "win32" ? config : join(app, "settings.yaml");
    writeFileSync(target, 'direct_url: "file:../../app.db"\n');
    if (target !== config) symlinkSync(target, config);
    const embedded = await load(turbo, placeholder, app);
    assert.match(embedded.code, /20261105120000_users\.sql/);
    assert.ok(embedded.paths.includes(config));
    assert.ok(embedded.paths.includes(target));
    assert.ok(!embedded.paths.some((file) => file.startsWith(join(app, "reylo") + sep)));
  } finally {
    await closeSessions();
    rmSync(root, { recursive: true, force: true });
  }
});

test("Turbopack watches a migrations directory only as a context, and the lock and migrations as files", async () => {
  const { root } = project("id integer primary key, email text");
  const dir = join(root, "reylo", "migrations");
  const real = join(root, "history");
  const migration = join(dir, "init.sql");
  const placeholder = join(import.meta.dirname, "..", "src", "embedded-migrations.ts");
  try {
    mkdirSync(join(root, "reylo"));
    mkdirSync(real);
    symlinkSync(real, dir, "junction");
    writeFileSync(migration, "create table users (id integer primary key, email text);");
    for (const resourcePath of [join(root, "q.sql"), placeholder]) for (const context of [true, false]) {
      const files: string[] = [];
      const dirs: string[] = [];
      await new Promise<void>((resolve, reject) => turbo.call({
        rootContext: root, resourcePath,
        addDependency: (path) => void files.push(path),
        ...(context && { addContextDependency: (path: string) => void dirs.push(path) }),
        async: () => (error) => error ? reject(error) : resolve(),
      }, readFileSync(resourcePath, "utf8")));
      assert.ok(!files.includes(dir));
      assert.ok(!files.includes(real));
      assert.equal(dirs.includes(dir), context);
      assert.equal(dirs.includes(real), context);
      if (resourcePath === placeholder) {
        assert.ok(files.includes(migration));
        assert.ok(files.includes(join(real, "init.sql")));
        assert.ok(files.includes(join(root, "reylo", "reylo.lock")));
      }
    }
  } finally {
    await closeSessions();
    rmSync(root, { recursive: true, force: true });
  }
});
