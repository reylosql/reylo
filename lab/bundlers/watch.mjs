import assert from "node:assert/strict";
import fs, { mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, unlinkSync, writeFileSync } from "node:fs";
import { syncBuiltinESMExports } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { after, before, test } from "node:test";
import { fileURLToPath } from "node:url";
import { setTimeout as delay } from "node:timers/promises";
import { sqlModule } from "../../src/loader.ts";
import { releaseConnections, Session } from "../../src/analyze.ts";

const env = Object.fromEntries(["DATABASE_URL", "REYLO_ANALYSIS_URL", "REYLO_CONFIG"].map(name => [name, process.env[name]]));
before(() => { for (const name of Object.keys(env)) delete process.env[name]; });
after(() => { for (const [name, value] of Object.entries(env)) { if (value === undefined) delete process.env[name]; else process.env[name] = value; } });

async function watch(host, root, built, { include, exclude, disabled, cache, startup, noTemp, warnings }) {
  const input = join(root, "q.sql");
  const file = join(root, "out.js");
  const external = /^reylo(\/|$)/;
  const output = () => built(readFileSync(file, "utf8"));
  if (host === "webpack" || host === "rspack") {
    const compile = host === "webpack" ? (await import("webpack")).default : (await import("@rspack/core")).rspack;
    const compiler = compile({
      mode: "development", devtool: false, context: root, entry: input, externals: [external],
      output: { path: root, filename: "out.js" },
      module: { rules: [{ test: /\.sql$/, use: fileURLToPath(import.meta.resolve("reylo/webpack")) }] },
      ...(startup && { plugins: [{ apply(compiler) {
        if (startup.late) compiler.hooks.shouldEmit.tap("allow", () => true);
        compiler.hooks.compilation.tap("create-during-build", compilation => {
          const hook = startup.late ? compilation.hooks.processAssets : compilation.hooks.finishModules;
          hook.tapPromise("create-during-build", startup.buildEnd);
        });
      } }] }),
    });
    const watcher = compiler.watch({ aggregateTimeout: 30 }, (err, stats) => {
      if (err || stats.hasErrors()) built(String(err ?? stats.toString()));
      else output();
    });
    return () => new Promise(resolve => watcher.close(resolve));
  }
  const { default: reylo } = await import("reylo/" + host);
  if (host === "vite") {
    const { createServer } = await import("vite");
    const server = await createServer({ root, configFile: false, envFile: false, server: { middlewareMode: true, hmr: false, ...(disabled && { watch: null }) }, plugins: [reylo()] });
    const load = async () => built((await server.transformRequest("/q.sql", { ssr: true })).code);
    server.watcher.on("change", path => {
      if (path === input) setImmediate(load);
    });
    await load();
    return () => server.close();
  }
  const { watch } = await import(host);
  const plugin = reylo();
  if (noTemp) plugin.configResolved({ root });
  const plugins = [cache?.plugin, plugin, startup].filter(Boolean);
  const watcher = await watch({ input: cache?.entry ?? input, external: [external], plugins, output: { file, format: "es" }, watch: { include, exclude }, ...(warnings && { onwarn: warning => warnings.push(warning.message) }) });
  watcher.on("event", event => {
    if (event.code === "ERROR") built(String(event.error));
    if (event.code === "BUNDLE_END") {
      output();
      event.result?.close();
    }
  });
  return () => watcher.close();
}

for (const name of ["rollup", "rollup filtered", "rollup recovery", "rollup startup", "rollup recovery startup", "rollup no temp", "rollup lost temp", "rolldown", "rolldown startup", "rolldown filtered startup", "rolldown excluded existing startup", "rolldown no temp", "rolldown lost temp", "rolldown partial signal", "webpack", "webpack startup", "webpack late startup", "rspack", "rspack startup", "rspack late startup", "vite", "vite disabled"]) {
  test(name, async t => {
    const host = name.split(" ")[0];
    const repo = realpathSync(mkdtempSync(join(tmpdir(), "reylo-watch-")));
    const app = join(repo, "app");
    mkdirSync(app);
    writeFileSync(join(repo, "package.json"), JSON.stringify({ workspaces: ["app"] }));
    writeFileSync(join(repo, ".reylo.yaml"), "{}\n");
    writeFileSync(join(app, "package.json"), "{}");
    for (const column of ["email", "phone"]) {
      const db = new DatabaseSync(join(repo, column + ".db"));
      db.exec("create table users (" + column + " text not null) strict");
      db.close();
    }
    writeFileSync(join(repo, ".env"), "DATABASE_URL=file:./email.db\n");
    const query = join(app, "q.sql");
    const sql = "select * from users";
    writeFileSync(query, sql);
    const selectors = [[join(repo, ".env.local"), "DATABASE_URL=file:./phone.db\n"], [join(app, ".reylo.yaml"), "direct_url: file:../phone.db\n"]];
    // A new cache entry can itself trigger a rebuild. Prepare even the entry that a
    // failed build will recover to before measuring selector changes alone.
    const recovery = name === "rollup recovery" || name === "rollup recovery startup";
    if (recovery) unlinkSync(join(repo, ".env"));
    else await sqlModule(query, sql, app);
    for (const [path, text] of recovery ? [] : selectors) {
      writeFileSync(path, text);
      await sqlModule(query, sql, app);
      unlinkSync(path);
    }
    await releaseConnections();
    let builds = 0;
    let next = Promise.withResolvers();
    const entry = join(app, "index.js");
    const source = 'export { default } from "./q.sql";';
    let transforms = 0;
    let cacheDecision = null;
    const plugin = {
      name: "cache",
      shouldTransformCachedModule() { return cacheDecision; },
      transform(_code, id) { if (id === query) transforms++; },
    };
    if (name === "rollup") writeFileSync(entry, source);
    const startup = name.endsWith(" startup");
    const temp = Object.fromEntries(["TMPDIR", "TMP", "TEMP"].map(key => [key, process.env[key]]));
    const warnings = [];
    const restoreTemp = () => { for (const [key, value] of Object.entries(temp)) if (value === undefined) delete process.env[key]; else process.env[key] = value; };
    if (name.endsWith(" no temp")) for (const key of Object.keys(temp)) process.env[key] = join(repo, "missing-temp");
    const signalTemp = join(repo, "signal-temp");
    if (name.endsWith(" lost temp") || name.endsWith(" partial signal")) {
      mkdirSync(signalTemp);
      for (const key of Object.keys(temp)) process.env[key] = signalTemp;
    }
    let close;
    t.after(async () => {
      try { await close?.(); await releaseConnections(); }
      finally { restoreTemp(); rmSync(repo, { recursive: true, force: true }); }
    });
    close = await watch(host, app, code => {
      builds++;
      next.resolve(code);
    }, {
      include: name === "rollup filtered" ? [query, join(repo, ".env"), ...selectors.map(([path]) => path)] : undefined,
      exclude: name === "rolldown filtered startup" || name === "rolldown excluded existing startup" ? "**/unrelated.txt" : undefined,
      disabled: name === "vite disabled",
      noTemp: name.endsWith(" no temp"),
      warnings,
      cache: name === "rollup" ? { entry, plugin } : undefined,
      startup: startup && {
        name: "create-during-build",
        late: name.includes("late"),
        async buildEnd() {
          if (builds) return;
          if (name === "rolldown excluded existing startup") writeFileSync(join(repo, ".env"), "DATABASE_URL=file:./phone.db\n");
          else writeFileSync(...selectors[0]);
          await delay(800);
        },
      },
    });
    const expect = async (column, settle = true) => {
      const code = await Promise.race([next.promise, delay(5000, "", { ref: false })]);
      assert.ok(code.includes(column) && !code.includes(column === "email" ? "phone" : "email"), host + " build " + builds + " expected " + column + ": " + code.slice(0, 700));
      if (settle) await delay(450);
      next = Promise.withResolvers();
    };
    if (startup) {
      const failure = await Promise.race([next.promise, delay(5000, "", { ref: false })]);
      assert.match(failure, recovery ? /DATABASE_URL/ : /project or package inputs changed during the build/);
      next = Promise.withResolvers();
      await expect("phone");
      assert.equal(builds, 2);
      return;
    }
    if (name === "rollup recovery") {
      await expect("DATABASE_URL");
      writeFileSync(...selectors[0]);
      await expect("phone");
      return;
    }
    await expect("email");
    if (name.endsWith(" lost temp") || name.endsWith(" partial signal")) {
      const dir = join(signalTemp, readdirSync(signalTemp).find(file => file.startsWith("reylo-watch-")));
      if (name.endsWith(" lost temp")) {
        rmSync(dir, { recursive: true });
        writeFileSync(join(repo, ".env"), "DATABASE_URL=file:./phone.db\n");
        await expect("phone");
        assert.ok(readdirSync(signalTemp).some(file => file.startsWith("reylo-watch-")));
        writeFileSync(join(repo, ".env.local"), "DATABASE_URL=file:./email.db\n");
        await expect("email");
      } else {
        const files = readdirSync(dir).filter(file => /^\d+$/.test(file));
        assert.ok(files.length > 0);
        const shared = join(dir, readdirSync(dir).find(file => file.startsWith("build-")));
        const before = readFileSync(shared, "utf8");
        const original = fs.writeFileSync;
        let refused = 0;
        const mock = t.mock.method(fs, "writeFileSync", (file, ...args) => {
          if (files.some(name => file === join(dir, name))) { refused++; throw new Error("signal write refused"); }
          return original(file, ...args);
        });
        try {
          syncBuiltinESMExports();
          writeFileSync(...selectors[0]);
          await expect("phone");
          assert.ok(refused > 0);
          assert.notEqual(readFileSync(shared, "utf8"), before);
        } finally {
          mock.mock.restore();
          syncBuiltinESMExports();
        }
      }
      return;
    }
    if (name.endsWith(" no temp")) {
      assert.ok(warnings.some(message => message.includes("cannot create watch signals")));
      const before = builds;
      mkdirSync(join(app, "dist"));
      writeFileSync(join(app, "dist", "output.js"), "unrelated");
      await delay(800);
      assert.equal(builds, before, "output directory changes do not rebuild");
      writeFileSync(join(repo, ".env"), "DATABASE_URL=file:./phone.db\n");
      await expect("phone");
      writeFileSync(query, sql + "\n");
      await expect("phone");
      restoreTemp();
      writeFileSync(join(repo, ".env"), "DATABASE_URL=file:./email.db\n");
      writeFileSync(query, sql + "\n\n");
      await expect("email");
      writeFileSync(...selectors[0]);
      await expect("phone");
      return;
    }
    if (name === "rollup") {
      assert.equal(transforms, 1);
      writeFileSync(entry, source + "\n");
      await expect("email");
      assert.equal(transforms, 1, "an unrelated JavaScript edit reuses the SQL transform");
      // An earlier plugin that accepts cached transforms must not hide a dependency change.
      cacheDecision = false;
    }
    if (host === "rollup") {
      // Removing an override with the same URL leaves Rollup's generated JavaScript identical.
      writeFileSync(join(repo, ".env.local"), "DATABASE_URL=file:./email.db\n");
      await expect("email");
      const before = transforms;
      unlinkSync(join(repo, ".env.local"));
      await expect("email");
      if (name === "rollup") assert.ok(transforms > before, "deleting an override refreshes the SQL transform");
    }
    if (name === "vite disabled") {
      writeFileSync(...selectors[0]);
      await delay(800);
      assert.equal(builds, 1);
      return;
    }
    for (const [path, text] of selectors) {
      const before = builds;
      writeFileSync(join(app, "other.txt"), "unrelated");
      await delay(400);
      assert.equal(builds, before);
      for (let i = 0; i < 2; i++) {
        writeFileSync(path, text);
        await expect("phone");
        unlinkSync(path);
        await expect("email");
      }
    }
  });
}

for (const host of ["esbuild", "rollup", "rolldown"]) test(`${host} rejects a project change while connections close`, async t => {
  const root = mkdtempSync(join(tmpdir(), "reylo-build-close-"));
  const config = join(root, ".reylo.yaml");
  writeFileSync(join(root, "package.json"), "{}\n");
  writeFileSync(config, "direct_url: file:./email.db\n");
  writeFileSync(join(root, "q.sql"), "select * from users\n");
  for (const column of ["email", "phone"]) {
    const db = new DatabaseSync(join(root, column + ".db"));
    db.exec("create table users (" + column + " text not null) strict");
    db.close();
  }
  const release = Session.prototype.release;
  let changed = false;
  const mock = t.mock.method(Session.prototype, "release", async function() {
    await release.call(this);
    await new Promise(resolve => setImmediate(resolve));
    if (!changed) { changed = true; writeFileSync(config, "direct_url: file:./phone.db\n"); }
  });
  try {
    const { default: reylo } = await import("reylo/" + host);
    const plugin = reylo();
    if (host === "esbuild") {
      const { build } = await import("esbuild");
      await assert.rejects(build({ absWorkingDir: root, entryPoints: ["q.sql"], bundle: true, external: ["reylo"], write: false, logLevel: "silent", plugins: [plugin] }), /inputs changed during the build/);
    } else {
      plugin.configResolved({ root });
      const bundler = await import(host);
      const options = { input: join(root, "q.sql"), external: [/^reylo(\/|$)/], plugins: [plugin] };
      if (host === "rolldown") {
        const bundle = await bundler.rolldown(options);
        try { await assert.rejects(bundle.generate({ format: "es" }), /inputs changed during the build/); }
        finally { await bundle.close(); }
      } else await assert.rejects(bundler.rollup(options), /inputs changed during the build/);
    }
    assert.ok(changed, "a connection was closed during the build");
  } finally {
    mock.mock.restore();
    await releaseConnections();
    rmSync(root, { recursive: true, force: true });
  }
});

test("concurrent Rollup builds cannot share a plugin instance", async () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-rollup-concurrent-"));
  const input = join(root, "index.js");
  writeFileSync(input, "export const value = 1;\n");
  const { rollup } = await import("rollup");
  const { default: reylo } = await import("reylo/rollup");
  const plugin = reylo();
  const entered = Promise.withResolvers();
  const release = Promise.withResolvers();
  const first = rollup({ input, plugins: [plugin, { name: "hold", async buildStart() { entered.resolve(); await release.promise; } }] });
  try {
    await entered.promise;
    await assert.rejects(rollup({ input, plugins: [plugin] }), /cannot run concurrent builds/);
  } finally {
    release.resolve();
    const bundle = await first;
    await bundle.close();
    rmSync(root, { recursive: true, force: true });
  }
});

test("a nested Rollup build does not prevent later reuse", async () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-rollup-nested-"));
  const input = join(root, "index.js");
  writeFileSync(input, "export const value = 1;\n");
  const { rollup } = await import("rollup");
  const { default: reylo } = await import("reylo/rollup");
  const plugin = reylo();
  try {
    await assert.rejects(rollup({ input, plugins: [plugin, { name: "nested", async buildStart() { await rollup({ input, plugins: [plugin] }); } }] }), /cannot run concurrent builds/);
    const bundle = await rollup({ input, plugins: [plugin] });
    await bundle.close();
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test("Rollup tracks SQL loaded by an earlier buildStart hook", async () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-rollup-preload-"));
  const input = join(root, "index.js");
  const query = join(root, "q.sql");
  writeFileSync(join(root, "package.json"), "{}");
  writeFileSync(join(root, ".reylo.yaml"), "{}\n");
  for (const name of ["email", "phone"]) {
    const db = new DatabaseSync(join(root, name + ".db"));
    db.exec(`create table users (${name} text not null) strict`);
    db.close();
  }
  writeFileSync(join(root, ".env"), "DATABASE_URL=file:./email.db\n");
  writeFileSync(query, "select * from users");
  writeFileSync(input, 'export { default } from "./q.sql";\n');
  const { rollup } = await import("rollup");
  const { default: reylo } = await import("reylo/rollup");
  try {
    await assert.rejects(rollup({ input, external: [/^reylo(\/|$)/], plugins: [{ name: "preload", buildStart: { order: "pre", sequential: true, async handler() {
      await this.load({ id: query });
      writeFileSync(join(root, ".env"), "DATABASE_URL=file:./phone.db\n");
    } } }, reylo()] }), /project or package inputs changed during the build/);
  } finally {
    await releaseConnections();
    rmSync(root, { recursive: true, force: true });
  }
});

test("a late SQL load cannot reopen a failed Rollup graph", async () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-rollup-late-"));
  const input = join(root, "index.js");
  const query = join(root, "q.sql");
  writeFileSync(input, 'import "./q.sql"; import "./bad.js";\n');
  writeFileSync(query, "select 1");
  writeFileSync(join(root, "bad.js"), "");
  const { rollup } = await import("rollup");
  const { default: reylo } = await import("reylo/rollup");
  const plugin = reylo();
  const entered = Promise.withResolvers();
  const release = Promise.withResolvers();
  const settled = Promise.withResolvers();
  const load = plugin.load.handler;
  plugin.load.handler = async function(id) {
    try { return await load.call(this, id); } finally { if (id === query) settled.resolve(); }
  };
  try {
    const failing = rollup({ input, plugins: [{ name: "delay-and-fail", load: { order: "pre", async handler(id) {
      if (id === query) { entered.resolve(); await release.promise; return null; }
      if (id === join(root, "bad.js")) { await entered.promise; throw new Error("fixture load failure"); }
      return null;
    } } }, plugin] });
    await assert.rejects(failing, /fixture load failure/);
    release.resolve();
    await settled.promise;
    const clean = join(root, "clean.js");
    writeFileSync(clean, "export const value = 1;\n");
    const bundle = await rollup({ input: clean, plugins: [plugin] });
    await bundle.close();
  } finally { release.resolve(); rmSync(root, { recursive: true, force: true }); }
});

test("a late preload cannot claim a graph that failed before Reylo started", async () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-rollup-late-preload-"));
  const input = join(root, "index.js");
  const query = join(root, "q.sql");
  const bad = join(root, "bad.js");
  writeFileSync(input, "export const value = 1;\n");
  writeFileSync(query, "select 1");
  writeFileSync(bad, "");
  const { rollup } = await import("rollup");
  const { default: reylo } = await import("reylo/rollup");
  const plugin = reylo();
  const entered = Promise.withResolvers(), release = Promise.withResolvers(), settled = Promise.withResolvers();
  const load = plugin.load.handler;
  plugin.load.handler = async function(id) {
    try { return await load.call(this, id); } finally { if (id === query) settled.resolve(); }
  };
  try {
    const failing = rollup({ input, plugins: [{ name: "preload", buildStart: { order: "pre", sequential: true, async handler() {
      await Promise.all([this.load({ id: query }), this.load({ id: bad })]);
    } }, load: { order: "pre", async handler(id) {
      if (id === query) { entered.resolve(); await release.promise; return null; }
      if (id === bad) { await entered.promise; throw new Error("fixture preload failure"); }
      return null;
    } } }, plugin] });
    await assert.rejects(failing, /fixture preload failure/);
    release.resolve();
    await settled.promise;
    const bundle = await rollup({ input, plugins: [plugin] });
    await bundle.close();
  } finally { release.resolve(); rmSync(root, { recursive: true, force: true }); }
});

for (const host of ["rollup", "rolldown"]) test(`${host} can reuse a plugin after another buildEnd fails`, async () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-build-end-"));
  const input = join(root, "index.js");
  writeFileSync(input, "export const value = 1;\n");
  const { [host]: compile } = await import(host);
  const { default: reylo } = await import(`reylo/${host}`);
  const plugin = reylo();
  const run = async plugins => {
    const bundle = await compile({ input, plugins });
    try { await bundle.generate({ format: "es" }); } finally { await bundle.close(); }
  };
  try {
    await assert.rejects(run([plugin, { name: "fail-once", buildEnd() { throw new Error("fixture buildEnd failure"); } }]), /fixture buildEnd failure/);
    await run([plugin]);
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test("a delayed Rolldown result close cannot disrupt the next watched build", { timeout: 30000 }, async () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-late-close-"));
  const input = join(root, "index.js");
  const query = join(root, "q.sql");
  writeFileSync(join(root, "package.json"), "{}\n");
  writeFileSync(join(root, ".reylo.yaml"), "direct_url: file:./app.db\n");
  const db = new DatabaseSync(join(root, "app.db"));
  db.exec("create table users (id integer primary key)");
  db.close();
  writeFileSync(query, "select id from users");
  writeFileSync(input, 'export { default } from "./q.sql";\n');
  const { watch } = await import("rolldown");
  const { default: reylo } = await import("reylo/rolldown");
  const first = Promise.withResolvers();
  const paused = Promise.withResolvers();
  const release = Promise.withResolvers();
  const second = Promise.withResolvers();
  let builds = 0;
  const watcher = await watch({
    input, external: /^reylo(\/|$)/,
    output: { file: join(root, "out.js"), format: "es" },
    plugins: [reylo(), { name: "pause-second", async buildEnd(error) {
      if (!error && ++builds === 2) { paused.resolve(); await release.promise; }
    } }],
  });
  watcher.on("event", event => {
    if (event.code === "ERROR") { first.reject(event.error); second.reject(event.error); }
    if (event.code === "BUNDLE_END") {
      if (builds === 1) first.resolve(event.result);
      else { event.result?.close(); second.resolve(); }
    }
  });
  try {
    const previous = await first.promise;
    writeFileSync(input, 'export { default } from "./q.sql";\n// rebuild\n');
    await paused.promise;
    await previous.close();
    release.resolve();
    await second.promise;
  } finally {
    release.resolve();
    await watcher.close();
    rmSync(root, { recursive: true, force: true });
  }
});
