// Every bundler plugin under a host that treats a `.sql` file as text, as an app's config or its
// framework's may (tsdown's `loader`, a webpack config's `asset/source` rule, Alchemy for every bundle).
// The host's rule applies to the module Reylo made, so a plugin that leaves the module's type to the host
// gives the app its generated code as a string, and no build fails on it. A new bundler plugin joins with
// each way its host has to do that: its import is a query, or its build fails and says why.
//
// Not here: Bun, which CI does not install and whose plugin states its loader (tests/bun.test.ts);
// Turbopack, where a rule of the project's own for `*.sql` replaces Reylo's (src/next.ts); and a second
// loader or plugin the app has rewrite Reylo's module (raw-loader, rollup-plugin-string), which no
// plugin can tell from a transform the app wants.
import { after, test } from "node:test";
import assert from "node:assert/strict";
import { existsSync, mkdirSync, mkdtempSync, symlinkSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { pathToFileURL } from "node:url";
import { build as esbuild } from "esbuild";
import { reylo } from "../src/adapters/node-sqlite.ts";
import { releaseConnections } from "../src/analyze.ts";
import esbuildPlugin from "../src/esbuild.ts";
import vitePlugin from "../src/vite.ts";
import { rule } from "../src/webpack.ts";
import { removeFixture, ROOT } from "./helpers.ts";

const root = mkdtempSync(join(tmpdir(), "reylo-bundlers-"));
writeFileSync(join(root, "package.json"), `{ "type": "module" }`);
writeFileSync(join(root, ".reylo.yaml"), "direct_url: file:./app.db\n");
writeFileSync(join(root, "q.sql"), "select name from users where id = :id");
writeFileSync(join(root, "main.js"), `export { default } from "./q.sql";\n`);
writeFileSync(join(root, "raw.js"), `export { default } from "./q.sql?raw";\n`);
mkdirSync(join(root, "node_modules"));
symlinkSync(ROOT, join(root, "node_modules", "reylo"), "junction");
const client = new DatabaseSync(join(root, "app.db"));
client.exec("create table users (id integer primary key, name text not null) strict; insert into users values (1, 'ada')");

after(async () => {
  client.close();
  await releaseConnections();
  removeFixture(root);
});

const lab = (name: string) => createRequire(join(ROOT, "lab", name, "package.json"));
const load = async (from: string, name: string) => await import(pathToFileURL(lab(from).resolve(name)).href);
const external = [/^reylo\//];

const rolldown = async (dir: string) => {
  const bundle = await (await load("bundlers", "rolldown")).rolldown({ cwd: root, input: "main.js", external, moduleTypes: { ".sql": "text" }, plugins: [vitePlugin()] });
  await bundle.write({ dir, entryFileNames: "main.js" });
  await bundle.close();
};

const vite = (from: string, config: object, options: object = {}) => async (dir: string) => {
  await (await load(from, "vite")).build({ root, configFile: false, logLevel: "silent", plugins: [vitePlugin()], ...config, build: { ssr: "main.js", outDir: dir, rollupOptions: { external, output: { entryFileNames: "main.js" }, ...options } } });
};

type Rule = ReturnType<typeof rule> | { test?: RegExp; resourceQuery?: RegExp; type: string };
const webpack = (name: "webpack" | "@rspack/core", rules: Rule[], entry = "./main.js") => async (dir: string) => {
  const { default: compile } = await load("bundlers", name);
  const compiler = compile({
    mode: "development", target: "node", devtool: false, context: root, entry, module: { rules },
    experiments: { outputModule: true }, output: { path: dir, filename: "main.js", module: true, library: { type: "module" } },
    externalsType: "module", externals: external,
  });
  try {
    await new Promise<void>((done, fail) => compiler.run((error: Error | null, stats: any) => (error ? fail(error) : stats.hasErrors() ? fail(new Error(stats.toString({ all: false, errors: true }))) : done())));
  } finally {
    await new Promise((done) => compiler.close(done));
  }
};

const hosts: Record<string, (dir: string) => Promise<unknown>> = {
  "Rolldown's moduleTypes": rolldown,
  "Vite 8's moduleTypes": vite("jest", {}, { moduleTypes: { ".sql": "text" } }),
  "Vite 7's assetsInclude": vite("bundlers", { assetsInclude: ["**/*.sql"] }),
  "Vite 8's assetsInclude": vite("jest", { assetsInclude: ["**/*.sql"] }),
  "esbuild's loader": (dir) => esbuild({ absWorkingDir: root, entryPoints: ["main.js"], outdir: dir, bundle: true, format: "esm", platform: "node", external: ["reylo/*"], loader: { ".sql": "text" }, plugins: [esbuildPlugin()], logLevel: "silent" }),
};

const missing = ["bundlers", "jest"].find((name) => !existsSync(join(ROOT, "lab", name, "node_modules")));
const skip = missing && `lab/${missing} is not installed`;

/** What the bundle `build` writes exports. */
async function built(build: (dir: string) => Promise<unknown>): Promise<any> {
  const dir = mkdtempSync(join(root, "dist-"));
  await build(dir);
  return (await import(pathToFileURL(join(dir, "main.js")).href)).default;
}

function runs(query: any): void {
  assert.notEqual(typeof query, "string", String(query).slice(0, 80));
  assert.equal((reylo(client).run(query, { id: 1 }) as { name: string }).name, "ada");
}

for (const [name, build] of Object.entries(hosts)) test(`a .sql import is a query under ${name}`, { skip }, async () => runs(await built(build)));

// Rules that match one file all apply to it in webpack and Rspack, so neither order of the two makes sense
// of an `asset/source` rule beside Reylo's, except for `?raw`, which asks for the file's text.
for (const name of ["webpack", "@rspack/core"] as const) {
  const either = (host: Rule) => [[host, rule()], [rule(), host]];

  test(`${name} refuses a rule that makes a .sql import a string`, { skip }, async () => {
    runs(await built(webpack(name, [rule()])));
    for (const rules of either({ test: /\.sql$/, type: "asset/source" })) {
      await assert.rejects(built(webpack(name, rules)), /this file's module type is "asset\/source", so its import would not be a query/);
    }
  });

  test(`${name} gives the text of a .sql file imported with ?raw`, { skip }, async () => {
    for (const rules of either({ resourceQuery: /raw/, type: "asset/source" })) {
      assert.equal(await built(webpack(name, rules, "./raw.js")), "select name from users where id = :id");
    }
  });
}
