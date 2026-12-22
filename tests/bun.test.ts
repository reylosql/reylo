import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { fileURLToPath } from "node:url";
import reylo from "../src/bun.ts";
import { releaseConnections } from "../src/analyze.ts";

type Load = (path: string) => Promise<{ contents: string; loader: string } | undefined>;

/** The plugin set up on Bun.build's builder, whose `onDispose` throws before Bun 1.5, on its dev server's, or on Bun.plugin's. */
function builder(plugin: ReturnType<typeof reylo>, host: "build" | "serve" | "runtime" = "build"): { load: Load; end(): Promise<void> } {
  const loads: { filter: RegExp; callback: (args: { path: string }) => ReturnType<Load> }[] = [];
  let end = async () => {};
  const build = {
    onLoad({ filter }: { filter: RegExp }, callback: (args: { path: string }) => ReturnType<Load>) { loads.push({ filter, callback }); },
    ...(host !== "runtime" && {
      initialOptions: { entryPoints: host === "build" ? ["main.ts"] : [] },
      onEnd(callback: () => Promise<void>) { end = callback; },
      onDispose() { throw new TypeError("On-dispose callbacks is not implemented yet."); },
    }),
  };
  plugin.setup(build);
  return {
    load: async (path) => await loads.find(({ filter }) => filter.test(path))!.callback({ path }),
    end: () => end(),
  };
}

function project(): string {
  const root = mkdtempSync(join(tmpdir(), "reylo-bun-"));
  writeFileSync(join(root, "package.json"), "{}\n");
  writeFileSync(join(root, ".reylo.yaml"), "direct_url: file:./app.db\n");
  writeFileSync(join(root, "q.sql"), "select * from users");
  const db = new DatabaseSync(join(root, "app.db"));
  db.exec("create table users (id integer primary key)");
  db.close();
  return root;
}

test("reylo/bun gives Bun a query's module, and throws a query's error", async () => {
  const root = project();
  writeFileSync(join(root, "broken.sql"), "select * from no_such_table");
  try {
    const build = builder(reylo());
    const loaded = await build.load(join(root, "q.sql"));
    assert.equal(loaded?.loader, "js");
    assert.match(loaded.contents, /select \* from users/);
    await assert.rejects(build.load(join(root, "broken.sql")), /no such table: no_such_table/);
    await build.end();
  } finally {
    await releaseConnections();
    rmSync(root, { recursive: true, force: true });
  }
});

test("reylo/bun fails a build whose project changed while it ran, and never a dev server's", async () => {
  const root = project();
  try {
    const build = builder(reylo());
    const serve = builder(reylo(), "serve");
    await build.load(join(root, "q.sql"));
    await serve.load(join(root, "q.sql"));
    writeFileSync(join(root, "package.json"), "{ \"private\": true }\n");
    await assert.rejects(build.end(), /inputs changed during the build/);
    assert.match((await serve.load(join(root, "q.sql")))!.contents, /select \* from users/);
    await serve.end();
  } finally {
    await releaseConnections();
    rmSync(root, { recursive: true, force: true });
  }
});

test("reylo/bun embeds the migrations of the project its option names, and leaves other files to Bun", async () => {
  const root = project();
  const placeholder = fileURLToPath(new URL("../src/embedded-migrations.ts", import.meta.url));
  mkdirSync(join(root, "reylo", "migrations"), { recursive: true });
  writeFileSync(join(root, "reylo", "migrations", "20260101000000_init.sql"), "create table users (id integer primary key);\n");
  try {
    const loaded = await builder(reylo({ project: root })).load(placeholder);
    assert.match(loaded!.contents, /^export const embedded = \[\{"name":"20260101000000_init\.sql"/);
    mkdirSync(join(root, "src"));
    const other = join(root, "src", "embedded-migrations.ts");
    writeFileSync(other, "export const answer: number = 42;\n");
    assert.equal(await builder(reylo()).load(other), undefined);
    // Bun.plugin refuses an undefined result before Bun 1.5.
    assert.deepEqual(await builder(reylo(), "runtime").load(other), { contents: "export const answer: number = 42;\n", loader: "ts" });
    await assert.rejects(builder(reylo({ project: join(root, "nope") })).load(placeholder), /reylo: The project option names .*nope, which is not a directory/);
  } finally {
    await releaseConnections();
    rmSync(root, { recursive: true, force: true });
  }
});
