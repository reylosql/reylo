import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, unlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { setTimeout as delay } from "node:timers/promises";
import { sqlModule } from "../../src/loader.ts";
import { releaseConnections } from "../../src/analyze.ts";

async function watch(host, root, built, { include, exclude, disabled, cache, startup }) {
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
  const plugins = [cache?.plugin, reylo(), startup].filter(Boolean);
  const watcher = await watch({ input: cache?.entry ?? input, external: [external], plugins, output: { file, format: "es" }, watch: { include, exclude } });
  watcher.on("event", event => {
    if (event.code === "ERROR") built(String(event.error));
    if (event.code === "BUNDLE_END") {
      output();
      event.result?.close();
    }
  });
  return () => watcher.close();
}

for (const name of ["rollup", "rollup filtered", "rollup recovery", "rollup startup", "rolldown", "rolldown startup", "rolldown filtered startup", "webpack", "rspack", "vite", "vite disabled"]) {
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
    const recovery = name === "rollup recovery" || name === "rollup startup";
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
    const close = await watch(host, app, code => {
      builds++;
      next.resolve(code);
    }, {
      include: name === "rollup filtered" ? [query, join(repo, ".env"), ...selectors.map(([path]) => path)] : undefined,
      exclude: name === "rolldown filtered startup" ? "**/unrelated.txt" : undefined,
      disabled: name === "vite disabled",
      cache: name === "rollup" ? { entry, plugin } : undefined,
      startup: startup && {
        name: "create-during-build",
        async buildEnd() {
          if (builds) return;
          writeFileSync(...selectors[0]);
          await delay(800);
        },
      },
    });
    t.after(async () => {
      await close();
      rmSync(repo, { recursive: true, force: true });
    });
    const expect = async (column, settle = true) => {
      const code = await Promise.race([next.promise, delay(5000, "", { ref: false })]);
      assert.ok(code.includes(column) && !code.includes(column === "email" ? "phone" : "email"), host + " build " + builds + " expected " + column + ": " + code.slice(0, 700));
      if (settle) await delay(450);
      next = Promise.withResolvers();
    };
    if (startup) {
      await expect(host === "rollup" ? "DATABASE_URL" : "email", false);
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
