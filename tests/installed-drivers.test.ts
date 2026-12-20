// The drivers a module passes, by what the app being built declares (src/installed-drivers.ts).
import { test, type TestContext } from "node:test";
import { EventEmitter } from "node:events";
import assert from "node:assert/strict";
import fs, { existsSync, mkdirSync, mkdtempSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { createRequire, syncBuiltinESMExports } from "node:module";
import { setTimeout as sleep } from "node:timers/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Session } from "../src/analyze.ts";
import { CARRIERS, DRIVERS, driverNames, installedDrivers } from "../src/installed-drivers.ts";
import { bundledModule } from "../src/loader.ts";
import { accept, finishBuild, type BuildInputs } from "../src/build-inputs.ts";
import vite from "../src/vite.ts";
import * as reyloModule from "../src/module.ts";
import { postgresDrivers } from "../src/decode.ts";
import { mysqlDrivers } from "../src/decode-mysql.ts";
import { sqliteDrivers } from "../src/decode-sqlite.ts";

// Match the native paths Vite watches, including the long name of a Windows 8.3 temp directory.
const temp = fs.realpathSync.native(tmpdir());

/** A package at `dir` (a new directory where none is given) declaring `manifest`, with `files` beside it. */
function pkg(manifest: object, files: Record<string, string> = {}, dir = mkdtempSync(join(temp, "reylo-drivers-"))): string {
  mkdirSync(dir, { recursive: true });
  writeFileSync(join(dir, "package.json"), JSON.stringify(manifest));
  for (const [name, text] of Object.entries(files)) writeFileSync(join(dir, name), text);
  return dir;
}

/** A watch can see more than one change in a single filesystem clock tick. */
function freezeDirectoryStamp(t: TestContext, ...dirs: string[]) {
  const stat = fs.statSync;
  const unchanged = new Map(dirs.map((dir) => [dir, stat(dir, { bigint: true })]));
  const mock = t.mock.method(fs, "statSync", (path: string, options: fs.StatSyncOptions) => unchanged.get(path) ?? stat(path, options)).mock;
  syncBuiltinESMExports();
  t.after(() => {
    mock.restore();
    syncBuiltinESMExports();
  });
}

/** The drivers of an app that declares `dependencies` (and `devDependencies`). */
const of = (dialect: "postgres" | "mysql" | "sqlite", dependencies: string[], devDependencies: string[] = [], files?: Record<string, string>) =>
  installedDrivers(dialect, pkg({ dependencies: Object.fromEntries(dependencies.map((d) => [d, "*"])), devDependencies: Object.fromEntries(devDependencies.map((d) => [d, "*"])) }, files))!.drivers;

let lookup = 0;
/** Compare both the drivers and the inputs a bundler watches against a fresh module's empty caches. */
async function check(app: string, expected: string[], options: { dir?: string; workspace?: boolean } = {}) {
  const warm = installedDrivers("postgres", app, options)!;
  const cold: typeof import("../src/installed-drivers.ts") = await import(`../src/installed-drivers.ts?cold=${lookup++}`);
  assert.deepEqual(warm, cold.installedDrivers("postgres", app, options));
  assert.deepEqual(warm.drivers, expected);
  return warm;
}

test("workspace membership follows new directories, manifests, names and patterns", async () => {
  const root = pkg({ workspaces: ["packages/*"] });
  const app = pkg({ dependencies: { pg: "*", db: "workspace:*" } }, {}, join(root, "packages", "app"));
  const db = join(root, "packages", "db");
  const pg = ["pgDriver"], both = [...pg, "postgresJsDriver"];
  assert.deepEqual((await check(app, pg)).directories, [join(root, "packages")]);
  mkdirSync(db);
  assert.ok((await check(app, pg)).missing.includes(join(db, "package.json")));
  const member = { name: "db", dependencies: { postgres: "*" } };
  pkg(member, {}, db);
  await check(app, both);
  pkg({ ...member, name: "other" }, {}, db);
  await check(app, pg);
  await check(app, both, { workspace: true });
  pkg(member, {}, db);
  await check(app, both);
  renameSync(db, join(root, "outside"));
  await check(app, pg);
  writeFileSync(join(root, "pnpm-workspace.yaml"), "packages: [outside]");
  await check(app, both);
  rmSync(join(root, "outside", "package.json"));
  await check(app, pg);
});

test("a build checks the workspace membership its modules read", async (t) => {
  for (const change of ["new directory", "new manifest", "missing literal prefix", "ordinary file"]) await t.test(change, () => {
    const root = pkg({ workspaces: [change === "missing literal prefix" ? "libs/db" : "packages/*"] });
    const app = pkg({ dependencies: { pg: "*", db: "workspace:*" } }, {}, join(root, "packages", "app"));
    const member = join(root, change === "missing literal prefix" ? "libs/db" : "packages/db");
    if (change === "new manifest") mkdirSync(member, { recursive: true });
    const build = {};
    const inputs: BuildInputs = new Map();
    try {
      installedDrivers("postgres", app, { build, inputs, membership: true });
      assert.ok(accept(build, inputs));
      if (change === "ordinary file") writeFileSync(join(root, "packages", "notes.txt"), "ignored");
      else pkg({ name: "db", dependencies: { postgres: "*" } }, {}, member);
      assert.equal(finishBuild(build), change === "ordinary file");
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
});

test("workspace snapshots ignore directories excluded from discovery", async (t) => {
  for (const name of ["node_modules", "dist", "build", "out", "target", "coverage", ".hidden"]) await t.test(name, () => {
    const root = pkg({ workspaces: ["packages/**"] });
    const app = pkg({ dependencies: { pg: "*" } }, {}, join(root, "packages", "app"));
    const excluded = join(app, name);
    try {
      const build = {}, inputs: BuildInputs = new Map();
      installedDrivers("postgres", app, { build, inputs, membership: true });
      assert.ok(accept(build, inputs));
      pkg({ name: "ignored", dependencies: { postgres: "*" } }, {}, excluded);
      assert.ok(finishBuild(build));
      rmSync(excluded, { recursive: true, force: true });
      assert.ok(finishBuild(build));
      pkg({ name: "included", dependencies: { postgres: "*" } }, {}, join(app, "included"));
      assert.equal(finishBuild(build), false);
    } finally { rmSync(root, { recursive: true, force: true }); }
  });
});

test("a literal workspace prefix inside build output is ignored", () => {
  const root = pkg({ workspaces: ["packages/app", "packages/app/dist/nested"] });
  const app = pkg({ dependencies: { pg: "*" } }, {}, join(root, "packages", "app"));
  const build = {}, inputs: BuildInputs = new Map();
  try {
    installedDrivers("postgres", app, { build, inputs, membership: true });
    assert.ok(accept(build, inputs));
    pkg({ name: "ignored", dependencies: { postgres: "*" } }, {}, join(app, "dist", "nested"));
    assert.ok(finishBuild(build));
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test("workspace membership rechecks changed listings against actual members", async (t) => {
  for (const glob of ["packages/app-*", "packages/**"]) await t.test(glob, () => {
    const root = pkg({ workspaces: [glob] });
    const app = pkg({ dependencies: { pg: "*" } }, {}, join(root, "packages", "app-web"));
    const output = glob.endsWith("**") ? join(app, "artifacts") : join(root, "packages", "artifacts");
    const build = {}, inputs: BuildInputs = new Map();
    try {
      installedDrivers("postgres", app, { build, inputs, membership: true });
      assert.ok(accept(build, inputs));
      mkdirSync(output);
      assert.ok(finishBuild(build));
      const member = glob.endsWith("**") ? join(output, "nested") : join(root, "packages", "app-new");
      pkg({ name: "new", dependencies: { postgres: "*" } }, {}, member);
      assert.equal(finishBuild(build), false);
    } finally { rmSync(root, { recursive: true, force: true }); }
  });
});

test("workspace rechecking notices a selector changed during its listing", (t) => {
  const root = pkg({ workspaces: ["packages/**"] });
  const app = pkg({ dependencies: { pg: "*" } }, {}, join(root, "packages", "app"));
  const build = {}, inputs: BuildInputs = new Map();
  try {
    installedDrivers("postgres", app, { build, inputs, membership: true });
    assert.ok(accept(build, inputs));
    mkdirSync(join(app, "artifacts"));
    const read = fs.readdirSync;
    let changed = false;
    const mock = t.mock.method(fs, "readdirSync", ((...args: Parameters<typeof fs.readdirSync>) => {
      if (!changed && String(args[0]) === app) {
        changed = true;
        writeFileSync(join(root, "package.json"), JSON.stringify({ workspaces: ["packages/**"], dependencies: { postgres: "*" } }));
      }
      return read(...args);
    }) as typeof fs.readdirSync).mock;
    syncBuiltinESMExports();
    try {
      assert.equal(finishBuild(build), false);
      assert.ok(changed);
    } finally { mock.restore(); syncBuiltinESMExports(); }
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test("a manifest changed between workspace discovery and dependency traversal is reread", async (t) => {
  const root = pkg({ workspaces: ["packages/*"] });
  const app = pkg({ dependencies: { pg: "*", db: "workspace:*" } }, {}, join(root, "packages", "app"));
  const member = pkg({ name: "db" }, {}, join(root, "packages", "db"));
  const manifest = join(member, "package.json");
  const read = fs.readFileSync;
  let changed = false;
  mockAnalysis(t);
  const mock = t.mock.method(fs, "readFileSync", ((...args: Parameters<typeof fs.readFileSync>) => {
    const result = read(...args);
    if (!changed && String(args[0]) === manifest) {
      changed = true;
      writeFileSync(manifest, JSON.stringify({ name: "other", dependencies: { postgres: "*" } }));
    }
    return result;
  }) as typeof fs.readFileSync).mock;
  syncBuiltinESMExports();
  try {
    const result = await bundledModule(join(app, "q.sql"), "select 1", app, {});
    assert.ok(changed);
    if ("error" in result) throw result.error;
    assert.equal(result.code, "pgDriver");
  } finally {
    mock.restore();
    syncBuiltinESMExports();
    rmSync(root, { recursive: true, force: true });
  }
});

test("a new workspace selector and a missing literal prefix can each change membership", async () => {
  const root = pkg({});
  const app = pkg({ dependencies: { pg: "*", db: "*" } }, {}, join(root, "apps", "web"));
  const yaml = join(root, "pnpm-workspace.yaml");
  const pg = ["pgDriver"];
  assert.ok((await check(app, pg)).missing.includes(yaml));
  writeFileSync(yaml, "packages: [apps/*, libs/**]");
  assert.ok((await check(app, pg)).missing.includes(join(root, "libs")));
  pkg({ name: "db", dependencies: { postgres: "*" } }, {}, join(root, "libs", "sql", "db"));
  await check(app, [...pg, "postgresJsDriver"]);
  rmSync(yaml);
  await check(app, pg);
});

test("fallbacks, nearer owners, path dependencies and Bun markers are not permanent", async () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-drivers-"));
  const all = installedDrivers("postgres", null)!.drivers;
  assert.ok((await check(root, all)).missing.includes(join(root, "package.json")));
  const app = { dependencies: { pg: "*", lib: "file:lib" } };
  pkg({ ...app, workspaces: ["packages/*"] }, {}, root);
  assert.ok((await check(root, all)).watched.includes(join(root, "package.json")));
  pkg(app, {}, root);
  const pg = ["pgDriver"];
  await check(root, pg);
  const dir = join(root, "queries");
  assert.ok((await check(root, pg, { dir })).missing.includes(join(dir, "package.json")));
  pkg({ dependencies: { postgres: "*" } }, {}, dir);
  await check(root, [...pg, "postgresJsDriver"], { dir });
  rmSync(join(dir, "package.json"));
  await check(root, pg, { dir });
  pkg({ dependencies: { postgres: "*" } }, {}, join(root, "lib"));
  await check(root, [...pg, "postgresJsDriver"]);
  writeFileSync(join(root, "lib", "package.json"), "{");
  await check(root, pg);
  writeFileSync(join(root, "bun.lock"), "");
  await check(root, [...pg, "bunPostgresDriver"]);
  rmSync(join(root, "bun.lock"));
  await check(root, pg);
});

test("forty query directories share one package decision and two apps share one workspace walk", (t) => {
  const root = pkg({ workspaces: ["packages/*"] });
  const web = pkg({ dependencies: { pg: "*" } }, {}, join(root, "packages", "web"));
  const worker = pkg({ dependencies: { postgres: "*" } }, {}, join(root, "packages", "worker"));
  const queries = Array.from({ length: 40 }, (_, i) => join(web, "src", String(i), "queries"));
  for (const dir of queries) mkdirSync(dir, { recursive: true });
  const files = t.mock.method(fs, "readFileSync").mock;
  const dirs = t.mock.method(fs, "readdirSync").mock;
  syncBuiltinESMExports();
  try {
    const run = () => {
      for (const dir of queries) assert.deepEqual(installedDrivers("postgres", web, { dir })!.drivers, ["pgDriver"]);
    };
    run();
    assert.ok(dirs.callCount() > 0 && dirs.callCount() <= 2, String(dirs.callCount()));
    assert.ok(files.callCount() > 0 && files.callCount() < 20, String(files.callCount()));
    dirs.resetCalls();
    files.resetCalls();
    run();
    assert.equal(files.callCount(), 0);
    assert.deepEqual(installedDrivers("postgres", worker)!.drivers, ["postgresJsDriver"]);
    assert.equal(dirs.callCount(), 0);
  } finally {
    t.mock.restoreAll();
    syncBuiltinESMExports();
  }
});

function recursiveWorkspace() {
  const root = pkg({ workspaces: ["packages/**"] });
  const app = { dependencies: { pg: "*", db: "*" } };
  const web = pkg(app, {}, join(root, "packages", "web"));
  const worker = pkg(app, {}, join(root, "packages", "worker"));
  const queries = Array.from({ length: 40 }, (_, i) => join(web, "src", String(i), "queries"));
  for (const dir of queries) mkdirSync(dir, { recursive: true });
  for (let i = 0; i < 500; i++) mkdirSync(join(worker, String(i)));
  return { web, worker, queries };
}

test("a build validates a recursive workspace once across apps and queries, and the next build checks again", (t) => {
  const { web, worker, queries } = recursiveWorkspace();
  const run = (expected: string[]) => {
    const build = {};
    for (const [i, dir] of queries.entries()) {
      const options = { dir, build };
      assert.deepEqual(installedDrivers("postgres", i % 2 ? worker : web, options)!.drivers, expected);
    }
  };
  run(["pgDriver"]);
  const stats = t.mock.method(fs, "statSync").mock;
  syncBuiltinESMExports();
  try {
    run(["pgDriver"]);
    // Check the shared directory listings once, without probing a missing manifest per listing.
    assert.ok(stats.callCount() < 1000, String(stats.callCount()));
    stats.resetCalls();
    const result = installedDrivers("postgres", web)!;
    assert.ok(stats.callCount() < 700, String(stats.callCount()));
    assert.ok(result.missing.includes(join(worker, "0", "package.json")));
  } finally {
    t.mock.restoreAll();
    syncBuiltinESMExports();
  }
  pkg({ name: "db", dependencies: { postgres: "*" } }, {}, join(worker, "0"));
  run(["pgDriver", "postgresJsDriver"]);
});

function mockAnalysis(t: TestContext, entry?: string, duringEmit?: () => unknown, duringAnalysis?: () => unknown) {
  const project = { watched: [] as string[], dialect: "postgres" };
  const mocked = t.mock.method(Session, "for", async () => ({
    project,
    analyze: async () => {
      const run = duringAnalysis;
      duringAnalysis = undefined;
      await run?.();
      return { ok: true, entry, analysis: { diagnostics: [], params: [], columns: [] } };
    },
    lex: () => ({ params: [] }),
    emit: async ({ drivers }: { drivers?: string[] }) => {
      const run = duringEmit;
      duringEmit = undefined;
      await run?.();
      return { libraries: [], code: entry ? `export default ${JSON.stringify(drivers)}` : drivers?.join(",") ?? project.dialect };
    },
  }));
  return Object.assign(project, { mock: mocked.mock });
}

test("an unbounded SQL load rechecks workspace membership after emission", async (t) => {
  const root = pkg({ workspaces: ["packages/*"] });
  const app = pkg({ dependencies: { pg: "*", db: "workspace:*" } }, {}, join(root, "packages", "app"));
  const member = join(root, "packages", "db");
  mockAnalysis(t, undefined, () => pkg({ name: "db", dependencies: { postgres: "*" } }, {}, member));
  try {
    const result = await bundledModule(join(app, "query.sql"), "select 1", app);
    if ("error" in result) throw result.error;
    assert.equal(result.code, "pgDriver,postgresJsDriver");
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test("a directory created during a SQL load gains a missing manifest watch", async (t) => {
  const root = pkg({ workspaces: ["packages/*"] });
  const app = pkg({ dependencies: { pg: "*", db: "workspace:*" } }, {}, join(root, "packages", "app"));
  const member = join(root, "packages", "db");
  mockAnalysis(t, undefined, () => mkdirSync(member));
  try {
    const result = await bundledModule(join(app, "query.sql"), "select 1", app);
    if ("error" in result) throw result.error;
    assert.ok(result.missing.includes(join(member, "package.json")));
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test("a manifest created or removed during emission refreshes drivers and watches", async (t) => {
  for (const present of [false, true]) for (const fails of [false, true]) await t.test(`${present ? "removed" : "created"}, emission ${fails ? "fails" : "succeeds"}`, async (t) => {
    const root = mkdtempSync(join(tmpdir(), "reylo-driver-race-"));
    const app = pkg({ dependencies: { pg: "*" } }, {}, join(root, "app"));
    const shared = join(root, "shared");
    mkdirSync(shared);
    const manifest = join(shared, "package.json");
    if (present) pkg({ dependencies: { postgres: "*" } }, {}, shared);
    mockAnalysis(t, undefined, () => {
      if (present) rmSync(manifest);
      else pkg({ dependencies: { postgres: "*" } }, {}, shared);
      if (fails) throw new Error("emission failed");
    });
    try {
      const result = await bundledModule(join(shared, "query.sql"), "select 1", app);
      if ("error" in result) throw result.error;
      assert.equal(result.code, present ? "pgDriver" : "pgDriver,postgresJsDriver");
      assert.equal(result.missing.includes(manifest), present);
      assert.equal(result.watched.includes(manifest), !present);
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
});

test("a selector retry invalidates a workspace listing with an unchanged directory stamp", async (t) => {
  const root = pkg({ workspaces: ["packages/**"] });
  const app = pkg({ dependencies: { pg: "*" } }, {}, join(root, "packages", "web"));
  const dir = join(app, "src");
  mkdirSync(dir);
  freezeDirectoryStamp(t, dir);
  mockAnalysis(t, undefined, () => pkg({ dependencies: { postgres: "*" } }, {}, dir));
  try {
    const result = await bundledModule(join(dir, "query.sql"), "select 1", app);
    if ("error" in result) throw result.error;
    assert.equal(result.code, "pgDriver,postgresJsDriver");
    assert.ok(result.watched.includes(join(dir, "package.json")));
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("a selector retry after analysis failure refreshes a prewarmed workspace", async (t) => {
  const root = pkg({ workspaces: ["packages/**"] });
  const app = pkg({ dependencies: { pg: "*" } }, {}, join(root, "packages", "web"));
  const dir = join(app, "src");
  mkdirSync(dir);
  installedDrivers("postgres", app, { dir: app });
  freezeDirectoryStamp(t, dir);
  mockAnalysis(t, undefined, undefined, () => {
    pkg({ dependencies: { postgres: "*" } }, {}, dir);
    throw new Error("analysis failed");
  });
  try {
    const result = await bundledModule(join(dir, "query.sql"), "select 1", app);
    if ("error" in result) throw result.error;
    assert.equal(result.code, "pgDriver,postgresJsDriver");
    assert.ok(result.watched.includes(join(dir, "package.json")));
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("overlapping selector retries cannot publish a workspace member changed while read", async (t) => {
  const root = pkg({ workspaces: ["packages/*"] }, { ".reylo.yaml": "{}\n" });
  const app = pkg({ dependencies: { pg: "*", db: "*" } }, {}, join(root, "packages", "web"));
  const member = pkg({ name: "other", dependencies: { postgres: "*" } }, {}, join(root, "packages", "lib"));
  const dirs = [join(app, "q0"), join(app, "q1")];
  for (const dir of dirs) mkdirSync(dir);
  const gate = Promise.withResolvers<void>();
  let emitted = 0, armed = false, changed = false;
  t.mock.method(Session, "for", async () => ({
    project: { watched: [], dialect: "postgres" },
    analyze: async () => ({ ok: true, entry: "entry", analysis: { diagnostics: [], params: [], columns: [] } }),
    lex: () => ({ params: [] }),
    emit: async ({ drivers }: { drivers: string[] }) => {
      if (++emitted <= 2) {
        if (emitted === 2) { writeFileSync(join(root, ".reylo.yaml"), "# changed\n"); armed = true; gate.resolve(); }
        await gate.promise;
      }
      return { libraries: [], code: drivers.join(",") };
    },
  }));
  const read = fs.readFileSync;
  const mock = t.mock.method(fs, "readFileSync", ((...args: Parameters<typeof fs.readFileSync>) => {
    const contents = read(...args);
    if (armed && !changed && String(args[0]) === join(member, "package.json")) {
      changed = true;
      pkg({ name: "db", dependencies: { postgres: "*" } }, {}, member);
    }
    return contents;
  }) as typeof fs.readFileSync).mock;
  syncBuiltinESMExports();
  try {
    const results = await Promise.all(dirs.map((dir) => bundledModule(join(dir, "query.sql"), "select 1", app)));
    assert.ok(changed);
    for (const result of results) {
      if ("error" in result) assert.match(result.error.message, /changed repeatedly during the build/);
      else assert.equal(result.code, "pgDriver,postgresJsDriver");
    }
  } finally {
    gate.resolve();
    mock.restore();
    syncBuiltinESMExports();
    rmSync(root, { recursive: true, force: true });
  }
});

test("a project manifest created during analysis or emission refreshes the session", async (t) => {
  for (const name of ["package.json", "go.mod", "Cargo.toml"]) for (const during of ["analysis", "emission"]) await t.test(`${name} during ${during}`, async (t) => {
    const root = pkg({}, { ".reylo.yaml": "{}\n" });
    const app = pkg({ dependencies: { pg: "*" } }, {}, join(root, "app"));
    const shared = join(root, "shared");
    mkdirSync(join(shared, "reylo/migrations"), { recursive: true });
    writeFileSync(join(shared, ".env"), "DATABASE_URL=postgres://h/other\n");
    const add = () => writeFileSync(join(shared, name), name === "package.json" ? "{}" : "");
    const mocked = mockAnalysis(t, undefined, during === "emission" ? add : undefined, during === "analysis" ? add : undefined);
    try {
      const result = await bundledModule(join(shared, "query.sql"), "select 1", app);
      if ("error" in result) throw result.error;
      assert.equal(mocked.mock.callCount(), 2);
      assert.ok(result.watched.includes(join(shared, name)));
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
});

test("a package manifest beside another manifest is checked during and after analysis", async (t) => {
  for (const transient of [false, true]) await t.test(transient ? "removed during emission" : "retained", async (t) => {
    const root = pkg({}, { ".reylo.yaml": "{}\n" });
    const app = pkg({ dependencies: { pg: "*" } }, {}, join(root, "app"));
    const shared = join(root, "shared");
    mkdirSync(shared);
    writeFileSync(join(shared, "go.mod"), "module example.com/shared\n");
    const manifest = join(shared, "package.json");
    const mocked = mockAnalysis(t, undefined, transient ? () => rmSync(manifest) : undefined, () => pkg({ dependencies: { postgres: "*" } }, {}, shared));
    try {
      const result = await bundledModule(join(shared, "query.sql"), "select 1", app);
      if ("error" in result) throw result.error;
      assert.equal(mocked.mock.callCount(), 2);
      assert.equal(result.code, transient ? "pgDriver" : "pgDriver,postgresJsDriver");
      assert.ok((transient ? result.missing : result.watched).includes(manifest));
    } finally { rmSync(root, { recursive: true, force: true }); }
  });
});

test("an ownership marker created during analysis or emission refreshes the session", async (t) => {
  for (const name of [".reylo.yaml", "reylo/migrations"]) for (const during of ["analysis", "emission"]) await t.test(`${name} during ${during}`, async (t) => {
    const root = pkg({}, { ".reylo.yaml": "{}\n" });
    const app = pkg({ dependencies: { pg: "*" } }, {}, join(root, "app"));
    const shared = join(root, "shared");
    mkdirSync(shared);
    writeFileSync(join(shared, "go.mod"), "module example.com/shared\n");
    const add = () => name.endsWith("migrations") ? mkdirSync(join(shared, name), { recursive: true }) : writeFileSync(join(shared, name), "{}\n");
    const mocked = mockAnalysis(t, undefined, during === "emission" ? add : undefined, during === "analysis" ? add : undefined);
    try {
      const result = await bundledModule(join(shared, "query.sql"), "select 1", app);
      if ("error" in result) throw result.error;
      assert.equal(mocked.mock.callCount(), 2);
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
});

test("a manifest replaced during emission refreshes drivers", async (t) => {
  const root = mkdtempSync(join(tmpdir(), "reylo-driver-replace-"));
  const app = pkg({ dependencies: { pg: "*" } }, {}, join(root, "app"));
  const shared = pkg({ dependencies: { postgres: "*" } }, {}, join(root, "shared"));
  mockAnalysis(t, undefined, () => {
    writeFileSync(join(shared, "new.json"), JSON.stringify({ dependencies: {} }));
    renameSync(join(shared, "new.json"), join(shared, "package.json"));
  });
  try {
    const result = await bundledModule(join(shared, "query.sql"), "select 1", app);
    if ("error" in result) throw result.error;
    assert.equal(result.code, "pgDriver");
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("a selector changing on both attempts is refused instead of emitting stale code", async (t) => {
  const root = pkg({}, { ".reylo.yaml": "{}\n" });
  const shared = join(root, "shared");
  mkdirSync(shared);
  const manifest = join(shared, "go.mod");
  const rootEnv = join(root, ".env");
  writeFileSync(rootEnv, "DATABASE_URL=postgres://h/root\n");
  let attempt = 0;
  t.mock.method(Session, "for", async () => ({
    project: { watched: [existsSync(manifest) ? join(shared, ".env") : rootEnv], dialect: "postgres" },
    analyze: () => {
      if (attempt++ === 0) writeFileSync(manifest, "module example.com/shared\n");
      else rmSync(manifest);
      return { ok: true, entry: "entry", analysis: { diagnostics: [], params: [], columns: [] } };
    },
    lex: () => ({ params: [] }),
    emit: async () => ({ libraries: [], code: "stale" }),
  }));
  try {
    const result = await bundledModule(join(shared, "query.sql"), "select 1", root);
    assert.ok("error" in result);
    assert.match(result.error.message, /changed repeatedly during the build/);
    assert.ok(result.watched.includes(rootEnv));
    assert.equal(attempt, 2);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("without a build, concurrent SQL loads share validation but the very next load checks again", async (t) => {
  const { web, worker, queries } = recursiveWorkspace();
  mockAnalysis(t);
  const load = async (dir: string, i: number) => {
    const result = await bundledModule(join(dir, "query.sql"), "select 1", i % 2 ? worker : web);
    if ("error" in result) throw result.error;
    return result;
  };
  const run = () => Promise.all(queries.map(load));
  const [first] = await run();
  assert.ok(first);
  const stats = t.mock.method(fs, "statSync").mock;
  syncBuiltinESMExports();
  try {
    for (const result of await run()) {
      assert.equal(result.code, "pgDriver");
      assert.equal(result.directories, first.directories);
    }
    assert.ok(stats.callCount() < 1000, String(stats.callCount()));
  } finally {
    stats.restore();
    syncBuiltinESMExports();
  }
  const db = pkg({ name: "db", dependencies: { postgres: "*" } }, {}, join(worker, "0"));
  const added = await load(queries[0]!, 0);
  assert.equal(added.code, "pgDriver,postgresJsDriver");
  assert.notEqual(added.directories, first.directories);
  rmSync(join(db, "package.json"));
  assert.equal((await load(queries[0]!, 0)).code, "pgDriver");
});

test("stability sampling rechecks only directories still awaiting their own watch", async (t) => {
  const { web, worker } = recursiveWorkspace();
  mockAnalysis(t);
  const { workspace } = await bundledModule(join(web, "q.sql"), "select 1", web);
  assert.ok(workspace);
  const dir = join(worker, "new");
  mkdirSync(dir);
  freezeDirectoryStamp(t, dir);
  workspace.invalidate();
  const before = workspace.listings();
  const reads = t.mock.method(fs, "readdirSync").mock;
  syncBuiltinESMExports();
  try {
    assert.equal(workspace.listings(), before);
    assert.deepEqual(reads.calls.map(({ arguments: [path] }) => path), [dir]);
  } finally {
    reads.restore();
    syncBuiltinESMExports();
  }
  const db = pkg({ name: "db", dependencies: { postgres: "*" } }, {}, join(dir, "db"));
  assert.ok(workspace.listings().get(dir)?.members?.has(db));
  await check(web, ["pgDriver", "postgresJsDriver"]);
});

test("Vite dev resolves shared workspace directories once and watches new members and each query's own inputs", async (t) => {
  const { web, queries } = recursiveWorkspace();
  mockAnalysis(t);
  const plugin = vite();
  const watcher = new EventEmitter();
  const changed = new Set<string>();
  watcher.on("change", (path) => changed.add(path));
  plugin.configResolved({ root: web });
  plugin.configureServer({ watcher });
  const load = (id: string) => plugin.load.handler.call({ addWatchFile() {}, warn: assert.fail }, id);
  const ids = queries.map((dir) => join(dir, "query.sql"));
  for (const id of ids) writeFileSync(id, "select 1");
  try {
    await Promise.all(ids.map(load));
    const paths = t.mock.method(fs.realpathSync, "native").mock;
    await Promise.all(ids.map(load));
    assert.ok(paths.callCount() < 1000, String(paths.callCount()));
    const dir = join(queries[0]!, "db");
    mkdirSync(dir);
    watcher.emit("addDir", dir);
    assert.deepEqual(changed, new Set(ids));
    changed.clear();
    const id = ids[1]!;
    await load(id);
    pkg({ name: "db", dependencies: { postgres: "*" } }, {}, dir);
    watcher.emit("add", join(dir, "package.json"));
    assert.deepEqual(changed, new Set([id]));
    assert.equal((await load(id))?.code, "pgDriver,postgresJsDriver");
    changed.clear();
    rmSync(dir, { recursive: true });
    watcher.emit("unlinkDir", dir);
    assert.deepEqual(changed, new Set(ids));
    assert.equal((await load(id))?.code, "pgDriver");
    // A query under a directory outside the workspace glob still watches its own package.
    changed.clear();
    const local = join(web, "dist");
    mkdirSync(local);
    const query = join(local, "own.sql");
    writeFileSync(query, "select 1");
    await load(query);
    pkg({ dependencies: { postgres: "*" } }, {}, local);
    watcher.emit("add", join(local, "package.json"));
    assert.deepEqual(changed, new Set([query]));
    assert.equal((await load(query))?.code, "pgDriver,postgresJsDriver");
  } finally {
    plugin.closeBundle();
  }
});

test("an in-root workspace event during SQL emission reaches the first Vite load", async (t) => {
  const root = pkg({ workspaces: ["packages/**"] });
  const web = pkg({ dependencies: { pg: "*", db: "*" } }, { "q.sql": "select 1" }, join(root, "packages", "web"));
  freezeDirectoryStamp(t, web);
  const plugin = vite();
  const watcher = new EventEmitter();
  plugin.configResolved({ root: web });
  plugin.configureServer({ watcher });
  mockAnalysis(t, undefined, () => {
    const db = pkg({ name: "db", dependencies: { postgres: "*" } }, {}, join(web, "db"));
    watcher.emit("addDir", db);
    watcher.emit("add", join(db, "package.json"));
  });
  try {
    const result = await plugin.load.handler.call({ addWatchFile() {}, warn: assert.fail }, join(web, "q.sql"));
    assert.equal(result?.code, "pgDriver,postgresJsDriver");
  } finally {
    plugin.closeBundle();
  }
});

test("a workspace watch invalidates all apps even when a directory stamp repeats", async (t) => {
  const root = pkg({ workspaces: ["packages/**"] });
  const app = { dependencies: { pg: "*", db: "*" } };
  const web = pkg(app, { "q.sql": "select 1", "analytics.sql": "select 2" }, join(root, "packages", "web"));
  const worker = pkg(app, {}, join(root, "packages", "worker"));
  const db = join(web, "db");
  mkdirSync(db);
  freezeDirectoryStamp(t, db);
  const project = mockAnalysis(t);
  const plugin = vite();
  const watcher = new EventEmitter();
  plugin.configResolved({ root: web });
  plugin.configureServer({ watcher });
  const load = (name = "q.sql") => plugin.load.handler.call({ addWatchFile() {}, warn: assert.fail }, join(web, name));
  try {
    assert.equal((await load())?.code, "pgDriver");
    await check(worker, ["pgDriver"]);
    // Loading a dialect without a driver list must not retire another query's watch.
    project.dialect = "clickhouse";
    assert.equal((await load("analytics.sql"))?.code, "clickhouse");
    project.dialect = "postgres";
    pkg({ name: "db", dependencies: { postgres: "*" } }, {}, db);
    watcher.emit("add", join(db, "package.json"));
    assert.equal((await load())?.code, "pgDriver,postgresJsDriver");
    await check(worker, ["pgDriver", "postgresJsDriver"]);
  } finally {
    plugin.closeBundle();
  }
});

test("Vite dev watches recursive workspace listings and absent manifests without polling each one", async (t) => {
  const { web, worker } = recursiveWorkspace();
  const id = join(web, "q.sql");
  writeFileSync(id, "select 1");
  mockAnalysis(t);
  const plugin = vite();
  const watcher = new EventEmitter();
  const changed = new Set<string>();
  watcher.on("change", (path) => changed.add(path));
  plugin.configResolved({ root: web });
  plugin.configureServer({ watcher });
  const polls = t.mock.method(fs, "stat").mock;
  syncBuiltinESMExports();
  try {
    const load = () => plugin.load.handler.call({ addWatchFile() {}, warn: assert.fail }, id);
    assert.equal((await load())?.code, "pgDriver");
    // Wait for the first polling round. Only the literal prefix and individual
    // selectors should need it, never each of the 500 nested directories.
    await sleep(500);
    const paths = new Set(polls.calls.map(({ arguments: [path] }) => path));
    assert.ok(paths.size > 0 && paths.size < 30, String(paths.size));
    pkg({ name: "db", dependencies: { postgres: "*" } }, {}, join(worker, "0"));
    for (const deadline = Date.now() + 5000; !changed.has(id); await sleep(50)) {
      if (Date.now() > deadline) assert.fail("no rebuild for new manifest");
    }
    assert.equal((await load())?.code, "pgDriver,postgresJsDriver");
  } finally {
    plugin.closeBundle();
    polls.restore();
    syncBuiltinESMExports();
  }
});

test("a manifest save and a same-name child keep the native directory subscriptions", async (t) => {
  const root = pkg({ workspaces: ["packages/**"] });
  const web = pkg({ dependencies: { pg: "*", db: "*" } }, { "q.sql": "select 1" }, join(root, "packages", "web"));
  const db = pkg({ name: "db" }, {}, join(root, "packages", "db"));
  for (let i = 0; i < 50; i++) pkg({ name: String(i) }, {}, join(root, "packages", String(i)));
  const close = t.mock.fn();
  let rename!: fs.WatchListener<string>;
  const opens = t.mock.method(fs, "watch", (path: string, _options: unknown, listener: fs.WatchListener<string>) => {
    if (path === db) rename = listener;
    return Object.assign(new EventEmitter(), { close });
  }).mock;
  syncBuiltinESMExports();
  const plugin = vite();
  const watcher = new EventEmitter();
  plugin.configResolved({ root: web });
  plugin.configureServer({ watcher });
  mockAnalysis(t);
  const load = () => plugin.load.handler.call({ addWatchFile() {}, warn: assert.fail }, join(web, "q.sql"));
  try {
    assert.equal((await load())?.code, "pgDriver");
    assert.ok(opens.callCount() >= 51);
    opens.resetCalls();
    pkg({ name: "db", dependencies: { postgres: "*" } }, {}, db);
    watcher.emit("change", join(db, "package.json"));
    assert.equal((await load())?.code, "pgDriver,postgresJsDriver");
    assert.equal(close.mock.callCount(), 0);
    assert.equal(opens.callCount(), 0);
    mkdirSync(join(db, "db"));
    rename("rename", "db");
    assert.equal(close.mock.callCount(), 0);
    renameSync(db, join(root, "old"));
    rename("rename", "db");
    assert.equal(close.mock.callCount(), 1);
  } finally {
    plugin.closeBundle();
    t.mock.restoreAll();
    syncBuiltinESMExports();
  }
});

test("Vite's polling mode also applies to external workspace listings", async (t) => {
  const root = pkg({ workspaces: ["packages/**"] });
  const web = pkg({ dependencies: { pg: "*", db: "*" } }, { "a.sql": "select 1" }, join(root, "packages", "web"));
  const db = join(root, "packages", "db");
  mkdirSync(db);
  const plugin = vite();
  const watcher = new EventEmitter();
  const id = join(web, "a.sql");
  const changed = new Set<string>();
  watcher.on("change", (path) => changed.add(path));
  plugin.configResolved({ root: web, server: { watch: { usePolling: true } } });
  plugin.configureServer({ watcher });
  mockAnalysis(t);
  const native = t.mock.method(fs, "watch").mock;
  syncBuiltinESMExports();
  try {
    const load = () => plugin.load.handler.call({ addWatchFile() {}, warn: assert.fail }, id);
    assert.equal((await load())?.code, "pgDriver");
    assert.equal(native.callCount(), 0);
    pkg({ name: "db", dependencies: { postgres: "*" } }, {}, db);
    for (const deadline = Date.now() + 5000; !changed.has(id); await sleep(50)) {
      if (Date.now() > deadline) assert.fail("no rebuild for a polled manifest");
    }
    assert.equal((await load())?.code, "pgDriver,postgresJsDriver");
  } finally {
    plugin.closeBundle();
    native.restore();
    syncBuiltinESMExports();
  }
});

test("a second Vite query joins an external watch even if the manifest appeared during emission", async (t) => {
  const root = pkg({ workspaces: ["packages/**"] });
  const web = pkg({ dependencies: { pg: "*", db: "*" } }, { "a.sql": "select 1", "b.sql": "select 2" }, join(root, "packages", "web"));
  const db = join(root, "packages", "db");
  mkdirSync(db);
  const plugin = vite();
  const watcher = new EventEmitter();
  plugin.configResolved({ root: web });
  plugin.configureServer({ watcher });
  const load = (name: string) => plugin.load.handler.call({ addWatchFile() {}, warn: assert.fail }, join(web, name));
  try {
    mockAnalysis(t);
    assert.equal((await load("a.sql"))?.code, "pgDriver");
    mockAnalysis(t, undefined, async () => {
      let changed = false;
      watcher.on("change", (path) => { if (path === join(web, "a.sql")) changed = true; });
      pkg({ name: "db", dependencies: { postgres: "*" } }, {}, db);
      for (const deadline = Date.now() + 5000; !changed; await sleep(50)) {
        if (Date.now() > deadline) assert.fail("no rebuild for first query");
      }
    });
    assert.equal((await load("b.sql"))?.code, "pgDriver,postgresJsDriver");
  } finally {
    plugin.closeBundle();
  }
});

test("a shared Vite listing preserves the nearer manifest of a query excluded from the workspace", async (t) => {
  const root = pkg({ workspaces: ["packages/**", "!packages/other/**"] });
  const web = pkg({ dependencies: { pg: "*" } }, { "a.sql": "select 1" }, join(root, "packages", "web"));
  const other = join(root, "packages", "other");
  mkdirSync(other);
  const id = join(other, "b.sql");
  writeFileSync(id, "select 2");
  const plugin = vite();
  const watcher = new EventEmitter();
  const changed = new Set<string>();
  watcher.on("change", (path) => changed.add(path));
  plugin.configResolved({ root: web });
  plugin.configureServer({ watcher });
  mockAnalysis(t);
  const load = (path: string) => plugin.load.handler.call({ addWatchFile() {}, warn: assert.fail }, path);
  try {
    assert.equal((await load(id))?.code, "pgDriver");
    await load(join(web, "a.sql"));
    pkg({ dependencies: { postgres: "*" } }, {}, other);
    for (const deadline = Date.now() + 5000; !changed.has(id); await sleep(50)) {
      if (Date.now() > deadline) assert.fail("no rebuild for nearer manifest");
    }
    assert.deepEqual(changed, new Set([id]));
    assert.equal((await load(id))?.code, "pgDriver,postgresJsDriver");
  } finally {
    plugin.closeBundle();
  }
});

test("Vite rebinds workspace watches when a literal prefix is replaced with the same directory names", async (t) => {
  const root = pkg({ workspaces: ["apps/*", "shared/**"] });
  const web = pkg({ dependencies: { pg: "*", db: "*" } }, { "a.sql": "select 1" }, join(root, "apps", "web"));
  const db = join(root, "shared", "libs", "data");
  mkdirSync(db, { recursive: true });
  // A Linux native watch stays attached to the old inode, without an event.
  const native = fs.watch;
  const stale = Object.assign(new EventEmitter(), { close: t.mock.fn() });
  const libs = join(root, "shared", "libs");
  const old = join(root, "old");
  t.mock.method(fs, "watch", (dir: string, options: { persistent: boolean }, listener: fs.WatchListener<string>) => {
    if (dir === libs) return stale;
    // An open descendant watch can prevent the rename on Windows.
    if (dir === db && !fs.existsSync(old)) return Object.assign(new EventEmitter(), { close() {} });
    return native(dir, options, listener);
  });
  syncBuiltinESMExports();
  const plugin = vite();
  const watcher = new EventEmitter();
  const id = join(web, "a.sql");
  const changed = new Set<string>();
  watcher.on("change", (path) => changed.add(path));
  plugin.configResolved({ root: web });
  plugin.configureServer({ watcher });
  mockAnalysis(t);
  const load = () => plugin.load.handler.call({ addWatchFile() {}, warn: assert.fail }, id);
  const refresh = async () => {
    for (const deadline = Date.now() + 5000; !changed.has(id); await sleep(50)) {
      if (Date.now() > deadline) assert.fail("no rebuild for replacement workspace");
    }
    changed.clear();
    return (await load())?.code;
  };
  try {
    assert.equal((await load())?.code, "pgDriver");
    // The same directory is now the first listing, without a watched parent.
    pkg({ workspaces: ["apps/*", "shared/libs/**"] }, {}, root);
    assert.equal((await load())?.code, "pgDriver");
    assert.equal(stale.close.mock.callCount(), 1);
    changed.clear();
    renameSync(join(root, "shared"), old);
    mkdirSync(db, { recursive: true });
    assert.equal(await refresh(), "pgDriver");
    pkg({ name: "db", dependencies: { postgres: "*" } }, {}, db);
    assert.equal(await refresh(), "pgDriver,postgresJsDriver");
  } finally {
    plugin.closeBundle();
    t.mock.restoreAll();
    syncBuiltinESMExports();
  }
});

test("Vite dev refreshes real paths when the workspace moves behind a symlink", async (t) => {
  mockAnalysis(t);
  const root = mkdtempSync(join(tmpdir(), "reylo-move-"));
  const old = join(root, "old"), moved = join(root, "moved"), link = join(root, "link");
  const workspace = pkg({ workspaces: ["packages/**"] }, {}, join(old, "workspace"));
  // The app's real path stays fixed even when its enclosing workspace moves.
  const web = pkg({ dependencies: { pg: "*" } }, {}, join(root, "web"));
  mkdirSync(join(workspace, "packages"));
  fs.symlinkSync(web, join(workspace, "packages", "web"), "junction");
  writeFileSync(join(web, "query.sql"), "select 1");
  fs.symlinkSync(old, link, "junction");
  const app = join(link, "workspace", "packages", "web");
  const id = join(app, "query.sql");
  const plugin = vite();
  const watcher = new EventEmitter();
  const changed: string[] = [];
  watcher.on("change", (path) => changed.push(path));
  plugin.configResolved({ root: app });
  plugin.configureServer({ watcher });
  const load = () => plugin.load.handler.call({ addWatchFile() {}, warn: assert.fail }, id);
  try {
    await load();
    fs.unlinkSync(link);
    renameSync(old, moved);
    fs.symlinkSync(moved, link, "junction");
    await load();
    const dir = join(moved, "workspace", "packages", "db");
    mkdirSync(dir);
    for (const deadline = Date.now() + 5000; !changed.length; await sleep(50)) {
      if (Date.now() > deadline) assert.fail("no rebuild for moved workspace");
    }
    assert.deepEqual(changed, [id]);
  } finally {
    plugin.closeBundle();
    rmSync(root, { recursive: true, force: true });
  }
});

test("Vite dev shares flat workspace manifest paths without watching their directories recursively", async (t) => {
  mockAnalysis(t);
  const root = pkg({ workspaces: ["packages/*"] });
  const app = pkg({ dependencies: { pg: "*", db: "*" } }, {}, join(root, "packages", "app"));
  const siblings = Array.from({ length: 50 }, (_, i) => join(root, "packages", String(i)));
  for (const [i, dir] of siblings.entries()) {
    if (i % 2) pkg({ name: String(i) }, {}, dir);
    else mkdirSync(dir);
  }
  const plugin = vite();
  plugin.configResolved({ root: app });
  const rebound: string[] = [];
  const watcher = Object.assign(new EventEmitter(), {
    unwatch(path: string) { rebound.push(path); },
    add(path: string) { assert.equal(path, rebound.at(-1)); },
  });
  const changed = new Set<string>();
  watcher.on("change", (path) => changed.add(path));
  plugin.configureServer({ watcher });
  const watched = new Set<string>();
  const load = (id: string) => plugin.load.handler.call({ addWatchFile: (path) => watched.add(path), warn: assert.fail }, id);
  const ids = Array.from({ length: 40 }, (_, i) => join(app, `${i}.sql`));
  for (const id of ids) writeFileSync(id, "select 1");
  try {
    for (const result of await Promise.all(ids.map(load))) assert.equal(result?.code, "pgDriver");
    const paths = t.mock.method(fs.realpathSync, "native").mock;
    await Promise.all(ids.map(load));
    assert.ok(paths.callCount() < 1000, String(paths.callCount()));
    assert.ok(!watched.has(join(root, "packages")));
    assert.ok(!siblings.some((dir) => watched.has(dir)));
    // An exact watch can stay on the old manifest when its directory is swapped out.
    const replacement = pkg({ name: "db", dependencies: { postgres: "*" } }, {}, join(root, "replacement"));
    renameSync(siblings[1]!, join(root, "previous"));
    renameSync(replacement, siblings[1]!);
    for (const deadline = Date.now() + 5000; changed.size !== ids.length; await sleep(50)) {
      if (Date.now() > deadline) assert.fail("no rebuild for same-name replacement");
    }
    const manifest = join(siblings[1]!, "package.json");
    // The replacement can itself change while Vite still watches the old inode.
    mockAnalysis(t, undefined, () => writeFileSync(manifest, JSON.stringify({ name: "other" })));
    assert.equal((await load(ids[0]!))?.code, "pgDriver");
    assert.deepEqual(rebound, [manifest]);
    changed.clear();
    writeFileSync(manifest, JSON.stringify({ name: "db", dependencies: { postgres: "*" } }));
    watcher.emit("change", manifest);
    assert.ok(changed.has(ids[0]!));
    assert.equal((await load(ids[0]!))?.code, "pgDriver,postgresJsDriver");
    assert.deepEqual(rebound, [manifest]);
  } finally {
    plugin.closeBundle();
  }
});

// These client transforms run in process. Vite 8 starts a separate WebSocket
// listener even in middleware mode with HMR disabled unless ws is off too.
function viteClient(root: string, watch?: object) {
  const { createServer } = createRequire(new URL("../lab/jest/package.json", import.meta.url))("vite");
  return createServer({ root, configFile: false, envDir: false, server: { middlewareMode: true, hmr: false, ws: false, watch }, plugins: [vite()] });
}

for (const pattern of ["packages/*", "packages/**"]) test(`Vite applies ignore and write stability settings to external manifests in ${pattern}`, {
  skip: !fs.existsSync(new URL("../lab/jest/node_modules/vite", import.meta.url)) && "lab/jest is not installed",
}, async (t) => {
  const root = pkg({ workspaces: [pattern] });
  const app = pkg({ dependencies: { pg: "*", db: "*", extra: "*" } }, { "q.sql": "select 1" }, join(root, "packages", "app"));
  const db = pkg({ name: "db", dependencies: { postgres: "*" } }, {}, join(root, "packages", "db"));
  const extra = pkg({ name: "extra", dependencies: { "@neondatabase/serverless": "*" } }, {}, join(root, "packages", "extra"));
  for (const dir of [db, extra]) mkdirSync(join(dir, "src"));
  const ignored = join(extra, "package.json");
  const watch = { ignored: [ignored.replaceAll("\\", "/")], usePolling: pattern === "packages/**", awaitWriteFinish: { stabilityThreshold: 800, pollInterval: 20 } };
  mockAnalysis(t, join(app, "package.json"));
  const server = await viteClient(app, watch);
  try {
    const load = async () => (await server.transformRequest("/q.sql")).code;
    const initial = await load();
    assert.match(initial, /postgresJsDriver/);
    assert.match(initial, /neonDriver/);
    writeFileSync(ignored, JSON.stringify({ name: "extra" }));
    await sleep(1000);
    assert.equal(await load(), initial);
    const swap = (dir: string, text?: string) => {
      const next = join(root, "next");
      mkdirSync(join(next, dir === db ? "lib" : "src"), { recursive: true });
      if (text) writeFileSync(join(next, "package.json"), text);
      renameSync(dir, join(root, "old-" + (dir === extra ? "extra" : "db")));
      renameSync(next, dir);
    };
    swap(extra, pattern === "packages/*" ? "{}" : undefined);
    await sleep(1000);
    assert.equal(await load(), initial);
    writeFileSync(join(db, "package.json"), "{");
    await sleep(350);
    assert.equal(await load(), initial);
    // Vite's watch can still follow the directory swapped out, and its window then restarts
    // only on a change of size, so the swap brings a longer partial write of the manifest.
    swap(db, '{"name"');
    await sleep(350);
    assert.equal(await load(), initial);
    writeFileSync(join(db, "package.json"), JSON.stringify({ name: "db" }));
    for (const deadline = Date.now() + 5000; (await load()).includes("postgresJsDriver"); await sleep(50)) {
      if (Date.now() > deadline) assert.fail("no rebuild after the write settled");
    }
  } finally {
    await server.close();
    rmSync(root, { recursive: true, force: true });
  }
});

for (const known of [false, true]) test(`a workspace joins Vite's pending env change (already loaded: ${known})`, async (t) => {
  const root = pkg({ workspaces: ["packages/*"] });
  const app = pkg({ dependencies: { pg: "*", db: "*" } }, { "q.sql": "select 1", "analytics.sql": "select 2" }, join(root, "packages", "app"));
  const env = join(root, ".env.local"), db = join(root, "packages", "db");
  const analytics = join(app, "analytics.sql"), query = join(app, "q.sql");
  const project = mockAnalysis(t);
  const plugin = vite();
  const watcher = Object.assign(new EventEmitter(), { options: { usePolling: true, awaitWriteFinish: { stabilityThreshold: 700 } } });
  const changed: string[] = [];
  watcher.on("change", (path) => changed.push(path));
  plugin.configResolved({ root: app });
  plugin.configureServer({ watcher });
  t.mock.timers.enable({ apis: ["setTimeout"] });
  t.mock.method(fs, "stat", (path: string, _options: unknown, done: (error: null, info?: fs.BigIntStats) => void) =>
    done(null, fs.statSync(path, { bigint: true, throwIfNoEntry: false })));
  syncBuiltinESMExports();
  const load = (id: string) => plugin.load.handler.call({ addWatchFile() {}, warn: assert.fail }, id);
  try {
    project.dialect = "clickhouse";
    project.watched.push(env);
    await load(analytics);
    project.dialect = "postgres";
    project.watched.length = 0;
    writeFileSync(env, "X=1");
    if (!known) t.mock.timers.tick(250); // The env watch starts the window before the first workspace load.
    assert.equal((await load(query))?.code, "pgDriver");
    mkdirSync(db);
    if (!known) writeFileSync(join(db, "package.json"), "{");
    t.mock.timers.tick(250);
    t.mock.timers.tick(known ? 700 : 450);
    if (!known) {
      assert.deepEqual(changed, []);
      pkg({ name: "db", dependencies: { postgres: "*" } }, {}, db);
      t.mock.timers.tick(700);
      assert.deepEqual(changed, []);
      t.mock.timers.tick(700);
    }
    assert.deepEqual(changed, [analytics, query]);
    assert.equal((await load(query))?.code, known ? "pgDriver" : "pgDriver,postgresJsDriver");
  } finally {
    plugin.closeBundle();
    t.mock.restoreAll();
    syncBuiltinESMExports();
  }
});

test("only manifest writes extend Vite's stability window across a directory swap", async (t) => {
  const root = pkg({ workspaces: ["packages/**"] });
  const app = pkg({ dependencies: { pg: "*", db: "*" } }, { "q.sql": "select 1", "analytics.sql": "select 2" }, join(root, "packages", "app"));
  const db = pkg({ name: "db" }, {}, join(root, "packages", "db"));
  const other = pkg({ name: "other" }, {}, join(root, "packages", "other"));
  const manifest = join(db, "package.json");
  mkdirSync(join(db, "src"));
  mkdirSync(join(root, "next", "lib"), { recursive: true });
  fs.linkSync(manifest, join(root, "next", "package.json"));
  const listeners = new Map<string, () => void>();
  t.mock.timers.enable({ apis: ["setTimeout"] });
  t.mock.method(fs, "watch", (file: string, _options: unknown, notify: fs.WatchListener<string>) => {
    listeners.set(file, () => notify("rename", "child"));
    return Object.assign(new EventEmitter(), { close() {} });
  });
  syncBuiltinESMExports();
  const plugin = vite();
  const watcher = Object.assign(new EventEmitter(), { options: { awaitWriteFinish: { stabilityThreshold: 700 } } });
  const changed: string[] = [];
  watcher.on("change", (path) => changed.push(path));
  plugin.configResolved({ root: app });
  plugin.configureServer({ watcher });
  const project = mockAnalysis(t);
  const id = join(app, "q.sql");
  try {
    await plugin.load.handler.call({ addWatchFile() {}, warn: assert.fail }, id);
    // The window belongs to the workspace watch, not the most recent SQL load.
    project.dialect = "clickhouse";
    await plugin.load.handler.call({ addWatchFile() {}, warn: assert.fail }, join(app, "analytics.sql"));
    t.mock.timers.tick(250);
    renameSync(db, join(root, "previous"));
    renameSync(join(root, "next"), db);
    writeFileSync(manifest, "{");
    listeners.get(db)!();
    t.mock.timers.tick(500);
    // The timer only needs membership, even if driver metadata is malformed.
    writeFileSync(manifest, '{"name":"db","packageManager":42}');
    t.mock.timers.tick(200);
    assert.deepEqual(changed, []);
    pkg({ name: "db", dependencies: { postgres: "*" } }, {}, db);
    t.mock.timers.tick(700);
    assert.deepEqual(changed, []);
    mkdirSync(join(other, "cache"));
    listeners.get(other)!();
    t.mock.timers.tick(350);
    rmSync(join(other, "cache"), { recursive: true });
    listeners.get(other)!();
    t.mock.timers.tick(350);
    assert.deepEqual(changed, [id]);
    // The parent reports a new directory before it has a manifest or a watch of its own.
    const early = join(other, "early");
    mkdirSync(early);
    freezeDirectoryStamp(t, other, early);
    listeners.get(other)!();
    t.mock.timers.tick(550);
    writeFileSync(join(early, "package.json"), "{");
    t.mock.timers.tick(150);
    assert.deepEqual(changed, [id]);
    pkg({ name: "early" }, {}, early);
    t.mock.timers.tick(700);
    assert.deepEqual(changed, [id]);
    t.mock.timers.tick(700);
    assert.deepEqual(changed, [id, id]);
    // This time the manifest already exists when the parent reports the directory.
    mkdirSync(join(other, "cache"));
    listeners.get(other)!();
    t.mock.timers.tick(550);
    const added = join(other, "added");
    mkdirSync(added);
    writeFileSync(join(added, "package.json"), "{");
    listeners.get(other)!();
    t.mock.timers.tick(150);
    assert.deepEqual(changed, [id, id]);
    pkg({ name: "added" }, {}, added);
    t.mock.timers.tick(700);
    assert.deepEqual(changed, [id, id]);
    t.mock.timers.tick(700);
    assert.deepEqual(changed, [id, id, id]);
  } finally {
    plugin.closeBundle();
    t.mock.timers.reset();
    t.mock.restoreAll();
    syncBuiltinESMExports();
  }
});

for (const delay of [0, 700]) test(`Vite and the registration sample report each manifest edit once (stability ${delay}ms)`, async (t) => {
  const root = pkg({ workspaces: ["packages/*"] });
  const app = pkg({ dependencies: { pg: "*", db: "*" } }, { "q.sql": "select 1" }, join(root, "packages", "app"));
  const db = pkg({ name: "db" }, {}, join(root, "packages", "db"));
  const plugin = vite();
  const watcher = Object.assign(new EventEmitter(), { options: { awaitWriteFinish: { stabilityThreshold: delay } } });
  const id = join(app, "q.sql");
  const changed: string[] = [];
  watcher.on("change", (path) => { if (path === id) changed.push(path); });
  plugin.configResolved({ root: app });
  plugin.configureServer({ watcher });
  mockAnalysis(t);
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const load = () => plugin.load.handler.call({ addWatchFile() {}, warn: assert.fail }, id);
  try {
    assert.equal((await load())?.code, "pgDriver");
    pkg({ name: "db", dependencies: { postgres: "*" } }, {}, db);
    t.mock.timers.tick(250);
    watcher.emit("change", join(db, "package.json"));
    t.mock.timers.tick(1000);
    assert.deepEqual(changed, [id]);
    assert.equal((await load())?.code, "pgDriver,postgresJsDriver");
    // This time Vite delivers the edit before the registration sample.
    pkg({ name: "db" }, {}, db);
    watcher.emit("change", join(db, "package.json"));
    assert.equal((await load())?.code, "pgDriver");
    t.mock.timers.tick(1000);
    assert.deepEqual(changed, [id, id]);
  } finally {
    plugin.closeBundle();
  }
});

test("an ignored member swap rebinds native watches below it without reloading SQL", async (t) => {
  const root = pkg({ workspaces: ["packages/**"] });
  const app = pkg({ dependencies: { pg: "*", db: "*", later: "*" } }, { "q.sql": "select 1" }, join(root, "packages", "app"));
  const db = pkg({ name: "db" }, {}, join(root, "packages", "db"));
  const next = join(root, "next");
  const src = join(db, "src");
  mkdirSync(src);
  mkdirSync(join(next, "src"), { recursive: true });
  // The directory moves even when the manifest itself keeps its identity.
  fs.linkSync(join(db, "package.json"), join(next, "package.json"));
  // Linux keeps the old subtree's watch without delivering an event on src.
  const native = fs.watch;
  const stale = Object.assign(new EventEmitter(), { close: t.mock.fn() });
  t.mock.method(fs, "watch", (dir: string, options: { persistent: boolean }, listener: fs.WatchListener<string>) =>
    dir === src && !stale.close.mock.callCount() ? stale : native(dir, options, listener));
  syncBuiltinESMExports();
  const plugin = vite();
  const watcher = Object.assign(new EventEmitter(), { getWatched: () => ({ [app]: ["package.json"] }) });
  const id = join(app, "q.sql");
  const changed = new Set<string>();
  watcher.on("change", (path) => changed.add(path));
  plugin.configResolved({ root: app });
  plugin.configureServer({ watcher });
  mockAnalysis(t);
  const load = () => plugin.load.handler.call({ addWatchFile() {}, warn: assert.fail }, id);
  try {
    assert.equal((await load())?.code, "pgDriver");
    renameSync(db, join(root, "previous"));
    renameSync(next, db);
    for (const deadline = Date.now() + 5000; !stale.close.mock.callCount(); await sleep(50)) {
      if (Date.now() > deadline) assert.fail("watch is still attached to the old src");
    }
    assert.equal(changed.size, 0);
    pkg({ name: "later", dependencies: { "@neondatabase/serverless": "*" } }, {}, join(src, "later"));
    for (const deadline = Date.now() + 5000; !changed.has(id); await sleep(50)) {
      if (Date.now() > deadline) assert.fail("new member under the replacement was missed");
    }
    assert.match((await load())!.code, /neonDriver/);
  } finally {
    plugin.closeBundle();
    t.mock.restoreAll();
    syncBuiltinESMExports();
  }
});

test("a literal member swap and later edit invalidate Vite SQL", async (t) => {
  const root = pkg({ workspaces: ["apps/web", "shared/db"] });
  const web = pkg({ dependencies: { pg: "*", db: "*" } }, { "a.sql": "select 1" }, join(root, "apps", "web"));
  const db = pkg({ name: "other" }, {}, join(root, "shared", "db"));
  const id = join(web, "a.sql");
  const changed = new Set<string>();
  const watcher = new EventEmitter();
  watcher.on("change", (path) => changed.add(path));
  const plugin = vite();
  plugin.configResolved({ root: web });
  plugin.configureServer({ watcher });
  mockAnalysis(t);
  const load = () => plugin.load.handler.call({ addWatchFile() {}, warn: assert.fail }, id);
  try {
    assert.equal((await load())?.code, "pgDriver");
    renameSync(db, join(root, "old"));
    pkg({ name: "db", dependencies: { postgres: "*" } }, {}, db);
    for (const deadline = Date.now() + 5000; !changed.has(id); await sleep(50)) {
      if (Date.now() > deadline) assert.fail("no rebuild after literal member replacement");
    }
    assert.equal((await load())?.code, "pgDriver,postgresJsDriver");
    changed.clear();
    // The edit can precede Vite's asynchronous subscription to the new inode.
    pkg({ name: "other" }, {}, db);
    for (const deadline = Date.now() + 5000; !changed.has(id); await sleep(50)) {
      if (Date.now() > deadline) assert.fail("edit before subscription was missed");
    }
    assert.equal((await load())?.code, "pgDriver");
  } finally {
    plugin.closeBundle();
  }
});

// The client imports every path passed to addWatchFile. An SSR transform skips that resolution.
test("Vite client transforms watch external workspace listings without importing them", {
  skip: !fs.existsSync(new URL("../lab/jest/node_modules/vite", import.meta.url)) && "lab/jest is not installed",
}, async (t) => {
  const root = pkg({ workspaces: ["packages/*"] });
  const app = pkg({ dependencies: { pg: "*", db: "*" } }, {}, join(root, "packages", "app"));
  const db = join(root, "packages", "db");
  writeFileSync(join(app, "q.sql"), "select 1");
  // A member can appear after the loader chose drivers but before the watcher subscribes.
  const add = () => pkg({ name: "db", dependencies: { postgres: "*" } }, {}, db);
  mockAnalysis(t, join(app, "package.json"), add);
  const server = await viteClient(app);
  try {
    const load = async () => (await server.transformRequest("/q.sql")).code;
    assert.match(await load(), /\["pgDriver","postgresJsDriver"\]/);
    const expect = async (pattern: RegExp) => {
      for (const deadline = Date.now() + 5000; ; await sleep(50)) {
        const code = await load();
        if (pattern.test(code)) return;
        if (Date.now() > deadline) assert.fail(`expected ${pattern}, got ${code}`);
      }
    };
    rmSync(db, { recursive: true });
    await expect(/\["pgDriver"\]/);
    add();
    await expect(/\["pgDriver","postgresJsDriver"\]/);
    const replacement = pkg({ name: "other" }, {}, join(root, "replacement"));
    renameSync(db, join(root, "previous"));
    renameSync(replacement, db);
    await expect(/\["pgDriver"\]/);
    add(); // Edit the new manifest in place, without another directory change.
    await expect(/\["pgDriver","postgresJsDriver"\]/);
  } finally {
    await server.close();
    rmSync(root, { recursive: true, force: true });
  }
});

test("a filesystem can resolve package.json under a different spelling in the listing", (t) => {
  const root = pkg({ workspaces: ["packages/**"] });
  const app = pkg({ dependencies: { pg: "*", db: "*" } }, {}, join(root, "packages", "web"));
  const db = pkg({ name: "db", dependencies: { postgres: "*" } }, {}, join(root, "packages", "db"));
  const read = fs.readdirSync;
  t.mock.method(fs, "readdirSync", (dir: string, options: { withFileTypes: true }) => {
    const entries = read(dir, options);
    if (dir === db) entries.find((e) => e.name === "package.json")!.name = "package.jſon";
    return entries;
  });
  syncBuiltinESMExports();
  try {
    assert.deepEqual(installedDrivers("postgres", app)!.drivers, ["pgDriver", "postgresJsDriver"]);
  } finally {
    t.mock.restoreAll();
    syncBuiltinESMExports();
  }
});

test("a listed manifest symlink can gain a target without changing its directory", () => {
  if (process.platform === "win32") return; // File symlinks require a privilege on Windows.
  const root = pkg({ workspaces: ["packages/**"] });
  const app = pkg({ dependencies: { pg: "*", db: "*" } }, {}, join(root, "packages", "web"));
  const db = join(root, "packages", "db");
  mkdirSync(db);
  const target = join(root, "db.json");
  fs.symlinkSync(target, join(db, "package.json"));
  assert.deepEqual(installedDrivers("postgres", app)!.drivers, ["pgDriver"]);
  writeFileSync(target, JSON.stringify({ name: "db", dependencies: { postgres: "*" } }));
  assert.deepEqual(installedDrivers("postgres", app)!.drivers, ["pgDriver", "postgresJsDriver"]);
});

test("a wildcard within a segment only watches its parent listing", () => {
  const root = pkg({ workspaces: ["packages/plugin-*"] });
  const app = pkg({ dependencies: { pg: "*", db: "*" } }, {}, join(root, "packages", "plugin-app"));
  pkg({ name: "db", dependencies: { postgres: "*" } }, {}, join(root, "packages", "plugin-db"));
  pkg({ name: "other" }, {}, join(root, "fixtures", "other"));
  const result = installedDrivers("postgres", app)!;
  assert.deepEqual(result.drivers, ["pgDriver", "postgresJsDriver"]);
  assert.deepEqual(result.directories, [join(root, "packages")]);
});

test("a parent segment in a workspace glob can select a sibling of its literal prefix", () => {
  for (const pattern of ["apps/../packages/*", "apps/{../packages,web}/*"]) {
    const root = pkg({ workspaces: ["apps/*", pattern] });
    const app = pkg({ dependencies: { pg: "*", db: "*" } }, {}, join(root, "apps", "web"));
    pkg({ name: "db", dependencies: { postgres: "*" } }, {}, join(root, "packages", "db"));
    assert.deepEqual(installedDrivers("postgres", app)!.drivers, ["pgDriver", "postgresJsDriver"], pattern);
  }
});

test("a module passes the drivers its app depends on, in the order they are tried", () => {
  assert.deepEqual(of("postgres", ["pg"]), ["pgDriver"]);
  assert.deepEqual(of("postgres", ["drizzle-orm", "postgres"], ["@electric-sql/pglite"]), ["drizzlePostgresDriver", "pgliteDriver", "postgresJsDriver"]);
  // Neon's Pool and Client are pg's shape, and its neon() function its own; pg-promise hands out pg's Pool.
  assert.deepEqual(of("postgres", ["@neondatabase/serverless"]), ["pgDriver", "neonDriver"]);
  assert.deepEqual(of("postgres", ["pg-promise"]), ["pgPromiseDriver", "pgDriver"]);
  assert.deepEqual(of("mysql", ["mysql2"]), ["mysql2Driver"]);
  assert.deepEqual(of("mysql", ["mariadb", "@planetscale/database", "knex"]), ["knexDriver", "mariadbDriver", "planetscaleDriver"]);
  // Effect's MySQL client runs on mysql2's connection.
  assert.deepEqual(of("mysql", ["effect", "@effect/sql-mysql2"]), ["mysql2Driver"]);
  // node:sqlite's way, a Durable Object's storage and D1 have no package, and every SQLite module passes them.
  assert.deepEqual(of("sqlite", ["better-sqlite3"]), ["durableObjectDriver", "syncSqliteDriver", "d1Driver"]);
  assert.deepEqual(of("sqlite", ["@libsql/client", "sqlite3"]), ["durableObjectDriver", "syncSqliteDriver", "libsqlDriver", "sqlite3Driver", "d1Driver"]);
  // An alias is the package it names, and its key the name the code imports.
  assert.deepEqual(installedDrivers("postgres", pkg({ dependencies: { pg8: "npm:pg@^8" } }))!.drivers, ["pgDriver"]);
  assert.deepEqual(installedDrivers("sqlite", pkg({ dependencies: { sqlite3: "npm:@vscode/sqlite3@^5" } }))!.drivers, ["durableObjectDriver", "syncSqliteDriver", "sqlite3Driver", "d1Driver"]);
  // A package that hands out a driver's client brings that driver.
  assert.deepEqual(of("sqlite", ["@astrojs/db"]), ["durableObjectDriver", "syncSqliteDriver", "libsqlDriver", "d1Driver"]);
  assert.deepEqual(of("sqlite", ["@effect/sql-sqlite-node"]), ["durableObjectDriver", "syncSqliteDriver", "d1Driver"]);
  assert.deepEqual(of("sqlite", ["@libsql/kysely-libsql"]), ["durableObjectDriver", "syncSqliteDriver", "libsqlDriver", "d1Driver"]);
  // Turso Cloud's HTTP client: its compat client runs as libSQL's, and Turso's driver refuses the client itself by name.
  assert.deepEqual(of("sqlite", ["@tursodatabase/serverless"]), ["durableObjectDriver", "syncSqliteDriver", "libsqlDriver", "tursoDriver", "d1Driver"]);
  assert.deepEqual(of("postgres", ["@prisma/adapter-pg"]), ["pgDriver"]);
});

test("the lists are each run time's own, in its order, each name an export of reylo/module", () => {
  const named = (list: readonly unknown[]) => list.map((d) => Object.entries(reyloModule).find(([, v]) => v === d)?.[0]);
  assert.deepEqual(installedDrivers("postgres", null)!.drivers, named(postgresDrivers));
  assert.deepEqual(installedDrivers("mysql", null)!.drivers, named(mysqlDrivers));
  assert.deepEqual(installedDrivers("sqlite", null)!.drivers, named(sqliteDrivers));
});

test("Bun's drivers by its lockfile, its types or a packageManager naming it", () => {
  assert.deepEqual(of("postgres", ["pg"], [], { "bun.lock": "" }), ["pgDriver", "bunPostgresDriver"]);
  assert.deepEqual(of("postgres", ["pg"], ["@types/bun"]), ["pgDriver", "bunPostgresDriver"]);
  assert.deepEqual(installedDrivers("mysql", pkg({ packageManager: "bun@1.3.0", dependencies: { mysql2: "*" } }))!.drivers, ["bunMysqlDriver", "mysql2Driver"]);
});

test("an app that declares no driver's own package as a runtime dependency says nothing of its driver, and its modules pass every one; so does a module no bundler builds, and a build rooted at a workspace's root", () => {
  assert.equal(of("postgres", ["left-pad"]).length, 10);
  // A driver only its tests use.
  assert.equal(of("postgres", [], ["@electric-sql/pglite"]).length, 10);
  assert.equal(installedDrivers("postgres", pkg({ dependencies: { pg: "*" }, workspaces: ["apps/*"] }))!.drivers.length, 10);
  // A wrapper and a runtime name no driver.
  assert.equal(of("postgres", ["drizzle-orm", "knex", "effect"], [], { "bun.lock": "" }).length, 10);
  assert.equal(installedDrivers("postgres", mkdtempSync(join(tmpdir(), "reylo-drivers-")))!.drivers.length, 10);
  assert.equal(installedDrivers("postgres", null)!.drivers.length, 10);
});

test("a workspace package the app depends on brings its dependencies, its devDependencies too, as does the workspace's root", () => {
  const top = pkg({ name: "top", dependencies: { "@neondatabase/serverless": "*" } }, { "pnpm-workspace.yaml": "packages:\n- apps/*\n# the shared code\n- 'packages/**'\n" });
  // The queries' package runs its tests on PGlite, and depends on postgres for its seed script.
  pkg({ name: "@acme/db", dependencies: { postgres: "*" }, devDependencies: { "@electric-sql/pglite": "*" } }, {}, join(top, "packages", "data", "db"));
  const web = pkg({ name: "web", dependencies: { "@acme/db": "workspace:*", pg: "*" } }, {}, join(top, "apps", "web"));
  const found = installedDrivers("postgres", web)!;
  assert.deepEqual(found.drivers, ["pgliteDriver", "pgDriver", "neonDriver", "postgresJsDriver"]);
  assert.ok(found.watched.includes(join(top, "packages", "data", "db", "package.json")));
  assert.ok(found.watched.includes(join(top, "pnpm-workspace.yaml")));
  // A flow list, and package.json's workspaces with braces.
  const flow = pkg({ name: "top" }, { "pnpm-workspace.yaml": "packages: [apps/*, libs/*]\n" });
  pkg({ name: "lib", dependencies: { mysql2: "*" } }, {}, join(flow, "libs", "lib"));
  assert.deepEqual(installedDrivers("mysql", pkg({ name: "app", dependencies: { lib: "workspace:^" } }, {}, join(flow, "apps", "app")))!.drivers, ["mysql2Driver"]);
  const npm = pkg({ workspaces: ["{apps,libs}/*"] });
  pkg({ name: "lib", dependencies: { mariadb: "*" } }, {}, join(npm, "libs", "lib"));
  assert.deepEqual(installedDrivers("mysql", pkg({ name: "app", dependencies: { lib: "*" } }, {}, join(npm, "apps", "app")))!.drivers, ["mariadbDriver"]);
});

test("a package reached through file:, workspace: with a path, and the .sql file's own package, bring their dependencies", () => {
  // pnpm links a relative workspace: spec to the package at that path, under the alias.
  const top = pkg({ name: "top" }, { "pnpm-workspace.yaml": "packages:\n  - apps/*\n  - libs/*\n" });
  pkg({ name: "@acme/db", dependencies: { "@libsql/client": "*" } }, {}, join(top, "libs", "db"));
  const app = pkg({ name: "app", dependencies: { database: "workspace:../../libs/db", sqlite3: "*" } }, {}, join(top, "apps", "app"));
  assert.deepEqual(installedDrivers("sqlite", app)!.drivers, ["durableObjectDriver", "syncSqliteDriver", "libsqlDriver", "sqlite3Driver", "d1Driver"]);
  const shared = pkg({ name: "shared", dependencies: { postgres: "*" } });
  assert.deepEqual(installedDrivers("postgres", pkg({ dependencies: { shared: `file:${shared}` } }))!.drivers, ["postgresJsDriver"]);
  // An app that reaches the queries' package by a path, with no dependency on it.
  const queries = pkg({ name: "queries", dependencies: { pg: "*" } });
  assert.deepEqual(installedDrivers("postgres", pkg({ dependencies: { postgres: "*" } }), { dir: join(queries, "sql") })!.drivers, ["pgDriver", "postgresJsDriver"]);
});

test("a Cloudflare tool declares D1 and Durable Objects, and the app's other drivers are the ones it declares", () => {
  assert.deepEqual(of("sqlite", [], ["wrangler"]), ["durableObjectDriver", "syncSqliteDriver", "d1Driver"]);
  assert.deepEqual(of("sqlite", ["@libsql/client"], ["wrangler"]), ["durableObjectDriver", "syncSqliteDriver", "libsqlDriver", "d1Driver"]);
  // NuxtHub writes the bindings itself, and Miniflare runs them in tests.
  assert.deepEqual(of("sqlite", ["@nuxthub/core", "drizzle-orm"]), ["durableObjectDriver", "syncSqliteDriver", "d1Driver"]);
  assert.deepEqual(of("sqlite", [], ["miniflare"]), ["durableObjectDriver", "syncSqliteDriver", "d1Driver"]);
});

test("a package of the name of a driver that has none declares nothing", () => {
  // npm's `bun` installs Bun, and `d1` is some package's name.
  assert.deepEqual(of("sqlite", ["d1", "durable-object", "bun", "better-sqlite3"]), ["durableObjectDriver", "syncSqliteDriver", "d1Driver"]);
  assert.deepEqual(of("postgres", ["bun", "pg"]), ["pgDriver"]);
});

test("bun:sqlite's Database runs as node:sqlite's does, and bun names Bun.sql", () => {
  const app = pkg({ dependencies: { "@libsql/client": "*" } }, { "bun.lock": "" });
  assert.deepEqual(installedDrivers("sqlite", app)!.drivers, ["durableObjectDriver", "syncSqliteDriver", "bunSqliteDriver", "libsqlDriver", "d1Driver"]);
  assert.deepEqual(installedDrivers("sqlite", app, { declared: ["bun:sqlite"] })!.drivers, ["syncSqliteDriver"]);
  assert.deepEqual(installedDrivers("sqlite", app, { declared: ["bun"] })!.drivers, ["bunSqliteDriver"]);
});

test("js.drivers names the drivers outright, and a wrapper is still kept where a package brings it, or where nothing says", () => {
  const app = pkg({ dependencies: { knex: "*", "@libsql/client": "*" } });
  assert.deepEqual(installedDrivers("sqlite", app, { declared: ["d1"] })!.drivers, ["knexDriver", "d1Driver"]);
  assert.deepEqual(installedDrivers("sqlite", app, { declared: ["node:sqlite", "@astrojs/db"] })!.drivers, ["knexDriver", "syncSqliteDriver", "libsqlDriver"]);
  assert.deepEqual(installedDrivers("postgres", pkg({}), { declared: ["bun", "@prisma/adapter-neon"] })!.drivers, ["pgDriver", "neonDriver", "bunPostgresDriver"]);
  // At a workspace's root, which says nothing of the app, the wrappers stay.
  const top = pkg({ name: "top", workspaces: ["apps/*"] });
  assert.deepEqual(installedDrivers("postgres", top, { declared: ["pg"] })!.drivers, ["effectDriver", "drizzlePostgresDriver", "knexDriver", "pgDriver"]);
  // A module no bundler builds still passes every driver.
  assert.equal(installedDrivers("sqlite", null, { declared: ["d1"] })!.drivers.length, 12);
});

test("js.drivers takes each driver's name and the names of the packages that bring one, wrappers aside", () => {
  assert.ok(driverNames("sqlite")!.includes("d1") && driverNames("sqlite")!.includes("@astrojs/db") && driverNames("sqlite")!.includes("node:sqlite"));
  assert.ok(!driverNames("sqlite")!.includes("knex") && !driverNames("postgres")!.includes("drizzle-orm"));
  assert.equal(driverNames("clickhouse"), undefined);
  // Every package that brings a driver brings one of its dialect's.
  for (const dialect of ["postgres", "mysql", "sqlite"] as const) {
    for (const [carrier, brings] of Object.entries(CARRIERS[dialect])) for (const name of [brings].flat()) assert.ok(DRIVERS[dialect].some(([, names]) => (names as readonly string[]).includes(name)), carrier);
  }
});

test("a file every package of the workspace may import passes the drivers any of them declares", () => {
  const top = pkg({ name: "top" }, { "pnpm-workspace.yaml": "packages:\n  - apps/*\n  - packages/*\n" });
  const db = pkg({ name: "@acme/db", dependencies: { pg: "*" } }, {}, join(top, "packages", "db"));
  pkg({ name: "worker", dependencies: { postgres: "*" } }, {}, join(top, "apps", "worker"));
  assert.deepEqual(installedDrivers("postgres", db)!.drivers, ["pgDriver"]);
  assert.deepEqual(installedDrivers("postgres", db, { workspace: true })!.drivers, ["pgDriver", "postgresJsDriver"]);
  // At the workspace's root too, which a bundle rooted there can't narrow.
  assert.deepEqual(installedDrivers("postgres", top, { workspace: true })!.drivers, ["pgDriver", "postgresJsDriver"]);
  assert.equal(installedDrivers("postgres", top)!.drivers.length, 10);
  // A member with no name is the workspace's too.
  const named = pkg({ name: "top", workspaces: ["apps/*", "packages/*"] });
  const queries = pkg({ name: "@acme/db", dependencies: { pg: "*" } }, {}, join(named, "packages", "db"));
  pkg({ dependencies: { "@neondatabase/serverless": "*" } }, {}, join(named, "apps", "edge"));
  assert.deepEqual(installedDrivers("postgres", queries, { workspace: true })!.drivers, ["pgDriver", "neonDriver"]);
});

test("a workspace whose packages don't include the app, as one in a directory above its repository, isn't the app's", () => {
  const above = pkg({ name: "home", workspaces: ["tools/*"], dependencies: { pg: "*" } });
  const app = pkg({ name: "app", dependencies: { postgres: "*" } }, {}, join(above, "code", "app"));
  assert.deepEqual(installedDrivers("postgres", app)!.drivers, ["postgresJsDriver"]);
  assert.deepEqual(installedDrivers("postgres", app, { workspace: true })!.drivers, ["postgresJsDriver"]);
});

test("a lone package whose pnpm-workspace.yaml holds only pnpm's settings is an app, not a workspace's root", () => {
  assert.deepEqual(of("mysql", ["mysql2"], [], { "pnpm-workspace.yaml": "onlyBuiltDependencies:\n  - better-sqlite3\n" }), ["mysql2Driver"]);
});

test("a workspace's packages are those its patterns include and don't exclude, at any depth", () => {
  const top = pkg({ name: "top", dependencies: { pg: "*" } }, { "pnpm-workspace.yaml": "packages:\n  - apps/**\n  - '!apps/archive/**'\n  - '!apps/**/old'\n" });
  pkg({ name: "notold", dependencies: { mysql2: "*" } }, {}, join(top, "apps", "notold"));
  pkg({ name: "older", dependencies: { "@vercel/postgres": "*" } }, {}, join(top, "apps", "x", "old"));
  const deep = pkg({ name: "deep", dependencies: { postgres: "*" } }, {}, join(top, "apps", "a", "b", "c", "d", "e", "deep"));
  pkg({ name: "archive", dependencies: { "@neondatabase/serverless": "*" } }, {}, join(top, "apps", "archive"));
  // The root's dependencies reach a member six levels down.
  assert.deepEqual(installedDrivers("postgres", deep)!.drivers, ["pgDriver", "postgresJsDriver"]);
  // An excluded directory is no member, its subtree's root included, and an exclusion takes whole names.
  assert.deepEqual(installedDrivers("postgres", top, { workspace: true })!.drivers, ["pgDriver", "postgresJsDriver"]);
  assert.deepEqual(installedDrivers("mysql", top, { workspace: true })!.drivers, ["mysql2Driver"]);
});
