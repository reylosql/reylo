// `definePlugin`: a program `reylo run` starts, handed the project's analysis typed.
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { definePlugin } from "../src/index.ts";
import { REYLO_VERSION } from "../src/version.ts";

const CLI = join(import.meta.dirname, "..", "src", "cli.ts");
const REYLO = JSON.stringify(pathToFileURL(join(import.meta.dirname, "..", "src", "index.ts")).href);
const ENV = { PATH: process.env.PATH, ...(process.env.REYLO_ENGINE_PATH ? { REYLO_ENGINE_PATH: process.env.REYLO_ENGINE_PATH } : {}) };
const ALONE = "✗ A plugin gets its input from reylo run\n  Run it with:\n    reylo run -- node <file>\n";

/** Runs Node on `args` in `cwd`, with `input` on standard input. */
function node(cwd: string, args: string[], input = "") {
  const r = spawnSync(process.execPath, args, { cwd, input, encoding: "utf8", env: ENV });
  return { status: r.status, out: r.stdout, err: r.stderr };
}

/** A project of one table and one query, with a plugin of this text. */
function project(t: { after(fn: () => void): void }, plugin: string): string {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "reylo-plugin-")));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const db = new DatabaseSync(join(root, "app.db"));
  db.exec("create table users (id integer primary key, email text not null) strict");
  db.close();
  const files = { "package.json": '{"type":"module"}', ".reylo.yaml": `direct_url: file:./app.db\ngenerators:\n  old: [${JSON.stringify(process.execPath)}, plugin.ts]\n`, "get_user.sql": "select id, email from users where id = :id", "plugin.ts": `import { definePlugin } from ${REYLO};\n${plugin}` };
  for (const [name, text] of Object.entries(files)) writeFileSync(join(root, name), text);
  return root;
}

const run = (root: string) => node(root, [CLI, "run", "--", process.execPath, "plugin.ts"]);

test("a plugin is handed the schema and the queries, and its output and exit code are its own", (t) => {
  const root = project(t, `import { writeFileSync } from "node:fs";
definePlugin(async ({ schema, queries }) => {
  await null;
  writeFileSync("out.txt", [schema.tables[0].name, queries[0].file, queries[0].descriptor.result.cardinality].join(" "));
  console.log("to stdout");
  console.error("to stderr");
  process.exitCode = 3;
});`);
  assert.deepEqual(run(root), { status: 3, out: "to stdout\n", err: "to stderr\n" });
  assert.equal(readFileSync(join(root, "out.txt"), "utf8"), "users get_user.sql at_most_one");
});

test("two plugins in one program are each handed the analysis", (t) => {
  const root = project(t, `definePlugin(({ schema }) => console.log(schema.tables.length));\ndefinePlugin(({ queries }) => console.log(queries.length));`);
  assert.deepEqual(run(root), { status: 0, out: "1\n1\n", err: "" });
});

test("an error a plugin throws is printed with its place, and exits with 1", (t) => {
  for (const body of [`({ schema }) => { throw new Error("no type for " + schema.tables[0].name); }`, `async ({ schema }) => { await null; throw new Error("no type for " + schema.tables[0].name); }`]) {
    const failed = run(project(t, `definePlugin(${body});`));
    assert.deepEqual([failed.status, failed.out], [1, ""]);
    assert.match(failed.err, /^Error: no type for users\n    at .*plugin\.ts:2:/);
  }
});

test("a plugin handed no analysis says what hands it one, and runs nothing", (t) => {
  const root = project(t, `definePlugin(() => console.log("ran"));\ndefinePlugin(() => console.log("ran"));`);
  for (const input of ["", "null", "{", "[]", '{"schema":{}}']) assert.deepEqual(node(root, ["plugin.ts"], input), { status: 1, out: "", err: ALONE }, input);
  // `reylo generate` speaks another protocol, which `defineGenerator` reads.
  const old = node(root, [CLI, "generate"]);
  assert.equal(old.status, 1);
  assert.ok(old.err.includes(ALONE), old.err);
});

test("a plugin refuses an analysis another version's fields may differ in", (t) => {
  const root = project(t, `definePlugin(() => console.log("ran"));`);
  const handed = (version: string) => node(root, ["plugin.ts"], JSON.stringify({ version, schema: { tables: [] }, queries: [] }));
  assert.deepEqual(handed(REYLO_VERSION), { status: 0, out: "ran\n", err: "" });
  assert.deepEqual(handed("0.1.0"), { status: 1, out: "", err: `✗ This plugin uses reylo ${REYLO_VERSION}, and reylo 0.1.0 ran it\n  Install one version for both\n` });
});

/** Read by the type check alone: what a plugin is handed is typed with nothing imported but the function, and it may return anything. */
export const typed = [
  () =>
    definePlugin(({ schema, queries }) => {
      schema.tables[0]?.columns[0]?.name satisfies string | undefined;
      queries[0]?.descriptor.result.cardinality satisfies "one" | "at_most_one" | "many" | "none" | undefined;
      // @ts-expect-error A key the schema doesn't have.
      void schema.tabels;
    }),
  () => definePlugin(({ queries }) => Promise.all(queries.map(async (query) => query.file))),
  () => definePlugin(({ schema }) => process.stdout.write(String(schema.tables.length))),
];
