import { after, before, test } from "node:test";
import assert from "node:assert/strict";
import fs, { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { syncBuiltinESMExports } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { setTimeout as sleep } from "node:timers/promises";
import { build, context, type Plugin } from "esbuild";
import reylo from "../src/esbuild.ts";
import { releaseConnections, Session } from "../src/analyze.ts";
import { bundledModule } from "../src/loader.ts";
import { workspace } from "./helpers.ts";

const env = Object.fromEntries(["DATABASE_URL", "REYLO_ANALYSIS_URL", "REYLO_CONFIG"].map((name) => [name, process.env[name]]));
before(() => { for (const name of Object.keys(env)) delete process.env[name]; });
after(() => { for (const [name, value] of Object.entries(env)) { if (value === undefined) delete process.env[name]; else process.env[name] = value; } });

test("a build rejects SQL modules resolved from different input versions", async () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-build-inputs-"));
  writeFileSync(join(root, "package.json"), "{}");
  writeFileSync(join(root, ".reylo.yaml"), "{}\n");
  for (const name of ["email", "phone"]) {
    const db = new DatabaseSync(join(root, name + ".db"));
    db.exec(`create table users (${name} text not null) strict`);
    db.close();
  }
  const env = join(root, ".env");
  const build = {};
  try {
    writeFileSync(env, "DATABASE_URL=file:./email.db\n");
    const first = await bundledModule(join(root, "a.sql"), "select * from users", root, build);
    if ("error" in first) throw first.error;
    writeFileSync(env, "DATABASE_URL=file:./phone.db\n");
    const second = await bundledModule(join(root, "b.sql"), "select * from users", root, build);
    assert.ok("error" in second);
    assert.match(second.error.message, /inputs changed during the build/);
    const next = await bundledModule(join(root, "b.sql"), "select * from users", root, {});
    if ("error" in next) throw next.error;
    assert.match(next.code, /phone/);
  } finally {
    await releaseConnections();
    rmSync(root, { recursive: true, force: true });
  }
});

test("SQL modules in a build share its process environment", async () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-build-env-"));
  writeFileSync(join(root, "package.json"), "{}");
  writeFileSync(join(root, ".reylo.yaml"), "{}\n");
  for (const name of ["email", "phone"]) {
    const db = new DatabaseSync(join(root, name + ".db"));
    db.exec(`create table users (${name} text not null) strict`);
    db.close();
  }
  const previous = process.env.DATABASE_URL;
  try {
    process.env.DATABASE_URL = "file:./email.db";
    const compilation = {};
    const first = await bundledModule(join(root, "a.sql"), "select * from users", root, compilation);
    process.env.DATABASE_URL = "file:./phone.db";
    const second = await bundledModule(join(root, "b.sql"), "select * from users", root, compilation);
    const next = await bundledModule(join(root, "b.sql"), "select * from users", root, {});
    for (const result of [first, second, next]) if ("error" in result) throw result.error;
    if ("code" in first && "code" in second && "code" in next) {
      assert.match(first.code, /email/);
      assert.match(second.code, /email/);
      assert.match(next.code, /phone/);
    }
  } finally {
    if (previous === undefined) delete process.env.DATABASE_URL; else process.env.DATABASE_URL = previous;
    await releaseConnections();
    rmSync(root, { recursive: true, force: true });
  }
});

test("esbuild reports inputs changed after its last SQL load", async () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-esbuild-final-"));
  writeFileSync(join(root, "package.json"), "{}");
  writeFileSync(join(root, ".reylo.yaml"), "direct_url: file:./app.db\n");
  writeFileSync(join(root, "q.sql"), "select * from users");
  const db = new DatabaseSync(join(root, "app.db"));
  db.exec("create table users (id integer primary key)");
  db.close();
  const wrapped: Plugin = { name: "controlled-reylo", setup(host) {
    reylo().setup({ ...host, onLoad(options, callback) {
      host.onLoad(options, async (args) => {
        const result = await callback(args);
        if (args.path.endsWith(".sql")) writeFileSync(join(root, ".reylo.yaml"), "{}\n");
        return result;
      });
    } });
  } };
  try {
    await assert.rejects(build({ absWorkingDir: root, entryPoints: ["q.sql"], bundle: true, external: ["reylo"], write: false, logLevel: "silent", plugins: [wrapped] }), /inputs changed during the build/);
  } finally {
    await releaseConnections();
    rmSync(root, { recursive: true, force: true });
  }
});

test("esbuild validates builds when its retry signal cannot be created", async (t) => {
  const root = mkdtempSync(join(tmpdir(), "reylo-esbuild-no-signal-"));
  writeFileSync(join(root, "package.json"), "{}\n");
  writeFileSync(join(root, ".reylo.yaml"), "direct_url: file:./app.db\n");
  writeFileSync(join(root, "q.sql"), "select * from users");
  const db = new DatabaseSync(join(root, "app.db"));
  db.exec("create table users (id integer primary key)");
  db.close();
  const make = fs.mkdtempSync;
  const mock = t.mock.method(fs, "mkdtempSync", ((...args: Parameters<typeof fs.mkdtempSync>) => {
    if (String(args[0]) === join(tmpdir(), "reylo-esbuild-")) throw new Error("no temporary directory");
    return make(...args);
  }) as typeof fs.mkdtempSync).mock;
  syncBuiltinESMExports();
  const options = { absWorkingDir: root, entryPoints: ["q.sql"], bundle: true, external: ["reylo"], write: false as const, logLevel: "silent" as const };
  try {
    const output = await build({ ...options, plugins: [reylo()] });
    assert.match(output.outputFiles[0]!.text, /users/);
    assert.ok(output.warnings.some((warning) => warning.text.includes("cannot create a watch retry signal")));
    const wrapped: Plugin = { name: "change-project", setup(host) {
      reylo().setup({ ...host, onLoad(options, callback) {
        host.onLoad(options, async (args) => {
          const result = await callback(args);
          if (args.path.endsWith(".sql")) writeFileSync(join(root, ".reylo.yaml"), "{}\n");
          return result;
        });
      } });
    } };
    await assert.rejects(build({ ...options, plugins: [wrapped] }), /inputs changed during the build/);
  } finally {
    mock.restore();
    syncBuiltinESMExports();
    await releaseConnections();
    rmSync(root, { recursive: true, force: true });
  }
});

test("a build whose onDispose throws, as Bun.build's before Bun 1.5 does, makes no retry signal", async (t) => {
  const root = mkdtempSync(join(tmpdir(), "reylo-esbuild-no-dispose-"));
  writeFileSync(join(root, "package.json"), "{}\n");
  writeFileSync(join(root, ".reylo.yaml"), "direct_url: file:./app.db\n");
  writeFileSync(join(root, "q.sql"), "select * from users");
  const db = new DatabaseSync(join(root, "app.db"));
  db.exec("create table users (id integer primary key)");
  db.close();
  const make = fs.mkdtempSync;
  let signals = 0;
  const mock = t.mock.method(fs, "mkdtempSync", ((...args: Parameters<typeof fs.mkdtempSync>) => {
    if (String(args[0]) === join(tmpdir(), "reylo-esbuild-")) signals++;
    return make(...args);
  }) as typeof fs.mkdtempSync).mock;
  syncBuiltinESMExports();
  const wrapped: Plugin = { name: "throwing-dispose", setup(host) {
    reylo().setup({ ...host, onDispose() { throw new TypeError("On-dispose callbacks is not implemented yet"); } });
  } };
  try {
    const output = await build({ absWorkingDir: root, entryPoints: ["q.sql"], bundle: true, external: ["reylo"], write: false, logLevel: "silent", plugins: [wrapped] });
    assert.match(output.outputFiles[0]!.text, /users/);
    assert.equal(signals, 0);
  } finally {
    mock.restore();
    syncBuiltinESMExports();
    await releaseConnections();
    rmSync(root, { recursive: true, force: true });
  }
});

test("a failed load is thrown to a Bun builder, which before Bun 1.5 hides an errors-only result's message", async () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-esbuild-bun-failure-"));
  writeFileSync(join(root, "package.json"), "{}\n");
  writeFileSync(join(root, ".reylo.yaml"), "direct_url: file:./app.db\n");
  writeFileSync(join(root, "q.sql"), "select * from no_such_table");
  new DatabaseSync(join(root, "app.db")).close();
  const results: unknown[] = [];
  // Bun.build's builder: esbuild's initialOptions, and Bun's own config.
  const wrapped: Plugin = { name: "bun-builder", setup(host) {
    reylo().setup({ ...host, config: {}, onLoad(options, callback) {
      host.onLoad(options, async (args) => { const result = await callback(args); results.push(result); return result; });
    } });
  } };
  try {
    await assert.rejects(build({ absWorkingDir: root, entryPoints: ["q.sql"], bundle: true, external: ["reylo"], write: false, logLevel: "silent", plugins: [wrapped] }), /no such table: no_such_table/);
    assert.deepEqual(results, []);
  } finally {
    await releaseConnections();
    rmSync(root, { recursive: true, force: true });
  }
});

test("esbuild retries signal creation on a later build", async (t) => {
  const root = mkdtempSync(join(tmpdir(), "reylo-esbuild-retry-signal-"));
  writeFileSync(join(root, "package.json"), "{}\n");
  writeFileSync(join(root, ".reylo.yaml"), "direct_url: file:./app.db\n");
  writeFileSync(join(root, "q.sql"), "select * from users");
  const db = new DatabaseSync(join(root, "app.db"));
  db.exec("create table users (id integer primary key)");
  db.close();
  const make = fs.mkdtempSync;
  let attempts = 0, signalDir: string | undefined;
  const mock = t.mock.method(fs, "mkdtempSync", ((...args: Parameters<typeof fs.mkdtempSync>) => {
    if (String(args[0]) === join(tmpdir(), "reylo-esbuild-")) {
      if (++attempts === 1) throw new Error("temporary failure");
      return signalDir = make(...args);
    }
    return make(...args);
  }) as typeof fs.mkdtempSync).mock;
  syncBuiltinESMExports();
  let ctx: Awaited<ReturnType<typeof context>> | undefined;
  let changeDuringLoad: "remove" | "keep" | undefined;
  let changes = 0;
  const disposed = Promise.withResolvers<void>();
  const wrapped: Plugin = { name: "observe-dispose", setup(host) {
    reylo().setup({ ...host,
      onLoad(options, callback) {
        host.onLoad(options, async (args) => {
          const result = await callback(args);
          if (changeDuringLoad && args.path.endsWith(".sql")) {
            if (changeDuringLoad === "remove") rmSync(signalDir!, { recursive: true, force: true });
            changeDuringLoad = undefined;
            writeFileSync(join(root, ".reylo.yaml"), `direct_url: file:./app.db\n# changed ${++changes}\n`);
          }
          return result;
        });
      },
      onDispose(callback) {
        host.onDispose(() => { try { callback(); } finally { disposed.resolve(); } });
      },
    });
  } };
  try {
    ctx = await context({ absWorkingDir: root, entryPoints: ["q.sql"], bundle: true, external: ["reylo"], write: false, logLevel: "silent", plugins: [wrapped] });
    const first = await ctx.rebuild();
    assert.ok(first.warnings.some((warning) => warning.text.includes("cannot create a watch retry signal")));
    const second = await ctx.rebuild();
    assert.equal(second.warnings.length, 0);
    assert.equal(attempts, 2);
    assert.ok(signalDir && existsSync(signalDir));
    const deleted = signalDir;
    rmSync(deleted, { recursive: true, force: true });
    const third = await ctx.rebuild();
    assert.equal(third.warnings.length, 0);
    assert.equal(attempts, 3);
    assert.ok(signalDir && signalDir !== deleted && existsSync(signalDir));
    const missing = join(signalDir, "build.signal");
    const write = fs.writeFileSync;
    let retries = 0;
    const writeMock = t.mock.method(fs, "writeFileSync", ((...args: Parameters<typeof fs.writeFileSync>) => {
      if (args[0] === missing) retries++;
      return write(...args);
    }) as typeof fs.writeFileSync).mock;
    try {
      syncBuiltinESMExports();
      changeDuringLoad = "remove";
      await assert.rejects(ctx.rebuild(), /inputs changed during the build/);
      await sleep(1100);
      assert.equal(retries, 1);
    } finally {
      writeMock.restore();
      syncBuiltinESMExports();
    }
    await ctx.rebuild();
    assert.equal(attempts, 4);
    assert.ok(signalDir && existsSync(signalDir));
    const existing = join(signalDir, "build.signal");
    const old = readFileSync(existing, "utf8");
    let transientWrites = 0;
    const transientMock = t.mock.method(fs, "writeFileSync", ((...args: Parameters<typeof fs.writeFileSync>) => {
      if (args[0] === existing && ++transientWrites === 1) throw new Error("temporary failure");
      return write(...args);
    }) as typeof fs.writeFileSync).mock;
    try {
      syncBuiltinESMExports();
      changeDuringLoad = "keep";
      await assert.rejects(ctx.rebuild(), /inputs changed during the build/);
      for (const deadline = Date.now() + 5000; transientWrites < 2; await sleep(50)) if (Date.now() > deadline) assert.fail("the retry did not recover");
      assert.notEqual(readFileSync(existing, "utf8"), old);
      await ctx.rebuild();
    } finally {
      transientMock.restore();
      syncBuiltinESMExports();
    }
  } finally {
    await ctx?.dispose();
    if (ctx) await disposed.promise;
    const removed = !signalDir || !existsSync(signalDir);
    mock.restore();
    syncBuiltinESMExports();
    await releaseConnections();
    rmSync(root, { recursive: true, force: true });
    assert.ok(removed);
  }
});

test("esbuild can create its output directory in a recursive workspace", async () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-esbuild-workspace-"));
  const app = join(root, "packages", "app");
  mkdirSync(app, { recursive: true });
  writeFileSync(join(root, "package.json"), JSON.stringify({ workspaces: ["packages/**"] }));
  writeFileSync(join(app, "package.json"), "{}\n");
  writeFileSync(join(app, ".reylo.yaml"), "direct_url: file:./app.db\n");
  writeFileSync(join(app, "q.sql"), "select * from users");
  const db = new DatabaseSync(join(app, "app.db"));
  db.exec("create table users (id integer primary key)");
  db.close();
  try {
    await build({ absWorkingDir: app, entryPoints: ["q.sql"], bundle: true, packages: "external", platform: "node", outfile: "dist/out.js", logLevel: "silent", plugins: [reylo()] });
    assert.match(readFileSync(join(app, "dist", "out.js"), "utf8"), /users/);
  } finally {
    await releaseConnections();
    rmSync(root, { recursive: true, force: true });
  }
});

test("esbuild can create a custom output directory without changing workspace membership", async (t) => {
  for (const recursive of [false, true]) await t.test(recursive ? "recursive" : "pattern", async () => {
    const root = mkdtempSync(join(tmpdir(), "reylo-esbuild-output-"));
    const app = join(root, "packages", "app-web");
    mkdirSync(app, { recursive: true });
    writeFileSync(join(root, "package.json"), JSON.stringify({ workspaces: [recursive ? "packages/**" : "packages/app-*"] }));
    writeFileSync(join(app, "package.json"), "{}\n");
    writeFileSync(join(app, ".reylo.yaml"), "direct_url: file:./app.db\n");
    writeFileSync(join(app, "q.sql"), "select * from users");
    const db = new DatabaseSync(join(app, "app.db"));
    db.exec("create table users (id integer primary key)");
    db.close();
    const out = recursive ? join(app, "artifacts") : join(root, "packages", "artifacts");
    try {
      await build({ absWorkingDir: app, entryPoints: ["q.sql"], bundle: true, packages: "external", platform: "node", outdir: out, logLevel: "silent", plugins: [reylo()] });
      assert.match(readFileSync(join(out, "q.js"), "utf8"), /users/);
    } finally {
      await releaseConnections();
      rmSync(root, { recursive: true, force: true });
    }
  });
});

test("esbuild rejects an environment change during the final workspace scan", async (t) => {
  const root = mkdtempSync(join(tmpdir(), "reylo-esbuild-recheck-"));
  const app = join(root, "packages", "app"), out = join(app, "artifacts");
  mkdirSync(app, { recursive: true });
  writeFileSync(join(root, "package.json"), JSON.stringify({ workspaces: ["packages/**"] }));
  writeFileSync(join(app, "package.json"), "{}\n");
  writeFileSync(join(app, ".reylo.yaml"), "{}\n");
  writeFileSync(join(app, ".env"), "DATABASE_URL=file:./email.db\n");
  writeFileSync(join(app, "q.sql"), "select * from users");
  for (const column of ["email", "phone"]) {
    const db = new DatabaseSync(join(app, column + ".db"));
    db.exec(`create table users (${column} text not null)`);
    db.close();
  }
  const read = fs.readdirSync;
  let changed = false;
  const mock = t.mock.method(fs, "readdirSync", ((...args: Parameters<typeof fs.readdirSync>) => {
    if (!changed && String(args[0]) === app && existsSync(out)) {
      changed = true;
      writeFileSync(join(app, ".env"), "DATABASE_URL=file:./phone.db\n\n");
    }
    return read(...args);
  }) as typeof fs.readdirSync).mock;
  syncBuiltinESMExports();
  try {
    await assert.rejects(build({ absWorkingDir: app, entryPoints: ["q.sql"], bundle: true, packages: "external", platform: "node", outdir: out, logLevel: "silent", plugins: [reylo()] }), /inputs changed during the build/);
    assert.ok(changed);
  } finally {
    mock.restore();
    syncBuiltinESMExports();
    await releaseConnections();
    rmSync(root, { recursive: true, force: true });
  }
});

test("an unbounded SQL load retries an environment change during workspace validation", async (t) => {
  const root = mkdtempSync(join(tmpdir(), "reylo-load-recheck-"));
  const app = join(root, "packages", "app");
  mkdirSync(app, { recursive: true });
  writeFileSync(join(root, "package.json"), JSON.stringify({ workspaces: ["packages/**"] }));
  writeFileSync(join(app, "package.json"), "{}\n");
  writeFileSync(join(app, ".reylo.yaml"), "{}\n");
  writeFileSync(join(app, ".env"), "DATABASE_URL=file:./email.db\n");
  for (const column of ["email", "phone"]) {
    const db = new DatabaseSync(join(app, column + ".db"));
    db.exec(`create table users (${column} text not null)`);
    db.close();
  }
  const read = fs.readdirSync, emit = Session.prototype.emit;
  let emitted = false, changed = false;
  const emitMock = t.mock.method(Session.prototype, "emit", async function (this: Session, input: object, computeMarks = false) {
    const result = await emit.call(this, input, computeMarks);
    emitted = true;
    return result;
  }).mock;
  const readMock = t.mock.method(fs, "readdirSync", ((...args: Parameters<typeof fs.readdirSync>) => {
    if (emitted && !changed && String(args[0]) === app) {
      changed = true;
      writeFileSync(join(app, ".env"), "DATABASE_URL=file:./phone.db\n\n");
    }
    return read(...args);
  }) as typeof fs.readdirSync).mock;
  syncBuiltinESMExports();
  try {
    const result = await bundledModule(join(app, "q.sql"), "select * from users", app);
    if ("error" in result) throw result.error;
    assert.ok(changed);
    assert.match(result.code, /phone/);
    assert.doesNotMatch(result.code, /email/);
  } finally {
    emitMock.restore();
    readMock.restore();
    syncBuiltinESMExports();
    await releaseConnections();
    rmSync(root, { recursive: true, force: true });
  }
});

test("esbuild watch rejects a mixed build and rebuilds without another edit", async () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-esbuild-mixed-"));
  writeFileSync(join(root, "package.json"), "{}");
  writeFileSync(join(root, ".reylo.yaml"), "{}\n");
  for (const name of ["email", "phone"]) {
    const db = new DatabaseSync(join(root, name + ".db"));
    db.exec(`create table users (${name} text not null) strict`);
    db.close();
  }
  const env = join(root, ".env");
  writeFileSync(env, "DATABASE_URL=file:./email.db\n");
  for (const name of ["a", "b"]) writeFileSync(join(root, name + ".sql"), "select * from users");
  writeFileSync(join(root, "entry.js"), 'export { default as a } from "./a.sql"; export { default as b } from "./b.sql";\n');
  let changed = false;
  let tail = Promise.resolve();
  const wrapped: Plugin = {
    name: "controlled-reylo",
    setup(build) {
      reylo().setup({ ...build, onLoad(options, callback) {
        build.onLoad(options, async (args) => {
          if (!args.path.endsWith(".sql")) return callback(args);
          const prior = tail;
          let release!: () => void;
          tail = new Promise<void>((resolve) => { release = resolve; });
          await prior;
          try {
            const result = await callback(args);
            if (!changed) { changed = true; writeFileSync(env, "DATABASE_URL=file:./phone.db\n"); }
            return result;
          } finally { release(); }
        });
      } });
    },
  };
  const builds: { errors: string[]; output?: string }[] = [];
  const results: Plugin = { name: "results", setup(build) { build.onEnd(({ errors }) => {
    let output: string | undefined;
    try { output = readFileSync(join(root, "out.js"), "utf8"); } catch {}
    builds.push({ errors: errors.map((e) => e.text), ...(output === undefined ? {} : { output }) });
  }); } };
  const ctx = await context({ absWorkingDir: root, entryPoints: ["entry.js"], outfile: "out.js", bundle: true, external: ["reylo"], format: "esm", logLevel: "silent", plugins: [wrapped, results] });
  try {
    await ctx.watch();
    for (const deadline = Date.now() + 20_000; builds.length < 2; await sleep(50)) if (Date.now() > deadline) assert.fail(`watch did not recover: ${JSON.stringify(builds)}`);
    assert.ok(builds[0]!.errors.some((error) => error.includes("inputs changed during the build")));
    assert.equal(builds[0]!.output, undefined);
    assert.deepEqual(builds.at(-1)!.errors, []);
    assert.match(builds.at(-1)!.output!, /phone/);
    assert.doesNotMatch(builds.at(-1)!.output!, /email/);
  } finally {
    await ctx.dispose();
    rmSync(root, { recursive: true, force: true });
  }
});

test("esbuild's first watch build rereads inputs changed during SQL analysis", async (t) => {
  for (const input of [".env", ".env.local", "custom.env", "explicit config"]) await t.test(input, async (t) => {
    const root = mkdtempSync(join(tmpdir(), "reylo-esbuild-first-"));
    writeFileSync(join(root, "package.json"), "{}");
    for (const name of ["email", "phone"]) {
      const db = new DatabaseSync(join(root, name + ".db"));
      db.exec(`create table users (${name} text not null) strict`);
      db.close();
    }
    const explicit = input === "explicit config";
    const file = join(root, explicit ? "settings.yaml" : input);
    const value = (name: string) => explicit ? `direct_url: file:./${name}.db\n` : `DATABASE_URL=file:./${name}.db\n`;
    writeFileSync(file, value("email"));
    if (!explicit) writeFileSync(join(root, ".reylo.yaml"), input === "custom.env" ? "env: [custom.env]\n" : "{}\n");
    writeFileSync(join(root, "q.sql"), "select * from users");
    const old = process.env.REYLO_CONFIG;
    if (explicit) process.env.REYLO_CONFIG = file; else delete process.env.REYLO_CONFIG;
    let changed = false;
    const analyze = Session.prototype.analyze;
    t.mock.method(Session.prototype, "analyze", async function (this: Session, ...args: Parameters<Session["analyze"]>) {
      const result = await analyze.apply(this, args);
      if (!changed) { changed = true; writeFileSync(file, value("phone")); }
      return result;
    });
    const builds: string[] = [];
    const results: Plugin = { name: "results", setup(build) { build.onEnd(({ outputFiles, errors }) => { builds.push(outputFiles?.[0]?.text ?? errors.map((e) => e.text).join("\n")); }); } };
    const ctx = await context({ absWorkingDir: root, entryPoints: ["q.sql"], bundle: true, external: ["reylo"], format: "esm", write: false, logLevel: "silent", plugins: [reylo(), results] });
    try {
      await ctx.watch();
      for (const deadline = Date.now() + 15_000; !builds.length; await sleep(50)) if (Date.now() > deadline) assert.fail("first watch build did not finish");
      assert.match(builds[0]!, /phone/);
      assert.doesNotMatch(builds[0]!, /email/);
    } finally {
      await ctx.dispose();
      if (old === undefined) delete process.env.REYLO_CONFIG; else process.env.REYLO_CONFIG = old;
      rmSync(root, { recursive: true, force: true });
    }
  });
});

test("esbuild follows a workspace query between databases as project files appear and disappear", async () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-esbuild-project-"));
  const app = join(root, "app");
  mkdirSync(app);
  for (const dir of [root, app]) writeFileSync(join(dir, "package.json"), "{}");
  writeFileSync(join(root, ".reylo.yaml"), "{}\n");
  for (const name of ["email", "phone"]) {
    const db = new DatabaseSync(join(root, name + ".db"));
    db.exec(`create table users (${name} text not null) strict`);
    db.close();
  }
  writeFileSync(join(root, ".env"), "DATABASE_URL=file:./email.db\n");
  writeFileSync(join(app, "q.sql"), "select * from users");
  const builds: string[] = [];
  const results: Plugin = {
    name: "results",
    setup(build) {
      build.onEnd(({ outputFiles, errors }) => {
        builds.push(outputFiles?.[0]?.text ?? errors.map((e) => e.text).join("\n"));
      });
    },
  };
  const ctx = await context({ absWorkingDir: app, entryPoints: ["q.sql"], bundle: true, external: ["reylo"], format: "esm", write: false, logLevel: "silent", plugins: [reylo(), results] });
  const expect = async (pattern: RegExp) => {
    for (const deadline = Date.now() + 15_000; !pattern.test(builds.at(-1) ?? ""); await sleep(50)) {
      if (Date.now() > deadline) assert.match(builds.at(-1) ?? "", pattern);
    }
  };
  try {
    await ctx.watch();
    await expect(/email/);
    const count = builds.length;
    writeFileSync(join(app, "notes.txt"), "unrelated");
    await sleep(500);
    assert.equal(builds.length, count);
    for (const [file, text] of [
      [join(root, ".env.local"), "DATABASE_URL=file:./phone.db\n"],
      [join(app, ".reylo.yaml"), "direct_url: file:../phone.db\n"],
    ] as const) {
      for (let i = 0; i < 2; i++) {
        writeFileSync(file, text);
        await expect(/phone/);
        rmSync(file);
        await expect(/email/);
      }
    }
    const config = join(app, ".reylo.yml");
    writeFileSync(join(app, "base.env"), "DATABASE_URL=file:../phone.db\n");
    writeFileSync(config, "env: [override.env, base.env]\n");
    await expect(/phone/);
    writeFileSync(join(app, "override.env"), "DATABASE_URL=file:../email.db\n");
    await expect(/email/);
    writeFileSync(config, "unknown_key: true\n");
    await expect(/unknown_key/);
    rmSync(config);
    await expect(/email/);
    const beforeManifest = builds.length;
    rmSync(join(app, "package.json"));
    for (const deadline = Date.now() + 15_000; builds.length === beforeManifest; await sleep(50)) {
      if (Date.now() > deadline) assert.fail("removing the manifest did not rebuild");
    }
    await expect(/email/);
    writeFileSync(join(app, "go.mod"), "module example.com/app\n");
    writeFileSync(join(app, ".reylo.yaml"), "direct_url: file:../phone.db\n");
    await expect(/phone/);
    rmSync(join(app, ".reylo.yaml"));
    rmSync(join(app, "go.mod"));
    await expect(/email/);
  } finally {
    await ctx.dispose();
    rmSync(root, { recursive: true, force: true });
  }
});

// The placeholder lists the migrations directory, which esbuild's watch mode watches as a
// directory: a migration added or removed rebuilds the bundle, as an edit to one does.
test("reylo/esbuild's watch mode rebuilds reylo's migrations placeholder when a migration is added or removed", async () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-esbuild-watch-"));
  writeFileSync(join(root, ".reylo.yaml"), "direct_url: file:./dev.sqlite\n");
  const migrations = join(root, "reylo", "migrations");
  mkdirSync(migrations, { recursive: true });
  writeFileSync(join(migrations, "20260101000000_users.sql"), "create table users (id integer primary key);\n");
  const placeholder = join(import.meta.dirname, "..", "src", "embedded-migrations.ts");
  writeFileSync(join(root, "entry.mjs"), `export { files } from ${JSON.stringify(placeholder)};\n`);
  const out = join(root, "out.mjs");
  const ctx = await context({ absWorkingDir: root, entryPoints: ["entry.mjs"], bundle: true, format: "esm", platform: "node", outfile: out, plugins: [reylo()], logLevel: "silent" });
  const names = () => {
    try {
      return [...new Set(readFileSync(out, "utf8").match(/\d{14}_\w+\.sql/g))].join(" ");
    } catch {
      return "";
    }
  };
  const until = async (want: string) => {
    for (const deadline = Date.now() + 20_000; names() !== want; await sleep(100)) if (Date.now() > deadline) assert.fail(`the bundle holds ${names() || "nothing"}, not ${want}`);
  };
  try {
    await ctx.watch();
    await until("20260101000000_users.sql");
    writeFileSync(join(migrations, "20260102000000_name.sql"), "alter table users add column name text;\n");
    await until("20260101000000_users.sql 20260102000000_name.sql");
    rmSync(join(migrations, "20260102000000_name.sql"));
    await until("20260101000000_users.sql");
  } finally {
    await ctx.dispose();
  }
});

// The `project` option names the project whose migrations the bundle carries, relative to the
// build's working directory, where the app that runs them owns none.
test("reylo/esbuild takes the migrations of the project its project option names, and fails the build where it names none", async () => {
  const { app } = workspace();
  const placeholder = join(import.meta.dirname, "..", "src", "embedded-migrations.ts");
  writeFileSync(join(app, "entry.mjs"), `export { files } from ${JSON.stringify(placeholder)};\n`);
  const bundle = (options?: { project: string }) => build({ absWorkingDir: app, entryPoints: ["entry.mjs"], bundle: true, format: "esm", platform: "node", write: false, plugins: [reylo(options)], logLevel: "silent" });
  assert.match((await bundle({ project: "../../packages/db" })).outputFiles[0]!.text, /init\.sql/);
  await assert.rejects(bundle({ project: "." }), /reylo: The project option names .*migrator, and its project has no migrations directory/);
});
