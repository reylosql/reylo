// `reylo run`: the scripts a project names under `scripts:` in `.reylo.yaml`, and any command after
// `--`, each handed the project's analysis as JSON on standard input.
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { once } from "node:events";
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { pathToFileURL } from "node:url";
import type { Analysis } from "../src/index.ts";
import { REYLO_VERSION } from "../src/generator.ts";
import { clickhouseDatabase, clickhouseLive, mysqlDatabase, mysqlLive, pgLive, postgresDatabase, sqlserverDatabase, sqlserverLive } from "./helpers.ts";

const CLI = join(import.meta.dirname, "..", "src", "cli.ts");
const GENERATOR_MOD = pathToFileURL(join(import.meta.dirname, "..", "src", "generator.ts")).href;
const ENV = { PATH: process.env.PATH, ...(process.env.REYLO_ENGINE_PATH ? { REYLO_ENGINE_PATH: process.env.REYLO_ENGINE_PATH } : {}) };
const NODE = JSON.stringify(process.execPath);

function reylo(cwd: string, args: string[], env: Record<string, string> = {}) {
  const r = spawnSync(process.execPath, [CLI, ...args], { cwd, encoding: "utf8", env: { ...ENV, ...env } });
  return { status: r.status, out: r.stdout, err: r.stderr };
}

/** Appends what it was handed to `log.jsonl`, with its name and arguments, then exits with `code`. */
const LOG = `import { appendFileSync, readFileSync } from "node:fs";
const [name, code, ...args] = process.argv.slice(2);
const analysis = JSON.parse(readFileSync(0, "utf8"));
appendFileSync(process.env.REYLO_PROJECT_ROOT + "/log.jsonl", JSON.stringify({ name, args, cwd: process.cwd(), analysis }) + "\\n");
console.log(name + " ran");
process.exit(Number(code));
`;

type Ran = { name: string; args: string[]; cwd: string; analysis: Analysis };

function project(files: Record<string, string>, schema?: string): string {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "reylo-scripts-")));
  for (const [path, text] of Object.entries({ "package.json": '{ "type": "module" }', "log.mjs": LOG, ...files })) {
    mkdirSync(dirname(join(root, path)), { recursive: true });
    writeFileSync(join(root, path), text);
  }
  if (schema !== undefined) sqlite(root, schema);
  return root;
}

function sqlite(root: string, sql: string) {
  const db = new DatabaseSync(join(root, "app.db"));
  db.exec(sql);
  db.close();
}

/** What the scripts run since the last call were handed. */
function ran(root: string): Ran[] {
  const log = join(root, "log.jsonl");
  if (!existsSync(log)) return [];
  const lines = readFileSync(log, "utf8").trim().split("\n").map((line) => JSON.parse(line) as Ran);
  rmSync(log);
  return lines;
}

const SCHEMA = "create table orgs (id integer primary key, name text not null) strict; create table notes (id integer primary key, org_id integer not null references orgs, body text) strict;";
const YAML = `direct_url: file:./app.db
scripts:
  zod: [${NODE}, log.mjs, zod, "0", --strict]
  lint: [${NODE}, log.mjs, lint, "3"]
  docs: [${NODE}, log.mjs, docs, "0"]
`;
const QUERIES = {
  "src/get_org.sql": "-- One org.\nselect id, name from orgs where id = :id\n",
  "src/notes/list.sql": "select id, body from notes where org_id = :org_id order by id\n",
};

test("reylo run runs scripts by name, in order, over one analysis, up to the first that fails", () => {
  const root = project({ ".reylo.yaml": YAML, ...QUERIES }, SCHEMA);
  const two = reylo(root, ["run", "docs", 'zod --out "my file.ts"']);
  assert.deepEqual([two.status, two.out, two.err], [0, "docs ran\nzod ran\n", ""]);
  const [docs, zod] = ran(root);
  assert.deepEqual([docs!.name, docs!.args, zod!.name, zod!.args], ["docs", [], "zod", ["--strict", "--out", "my file.ts"]]);
  assert.deepEqual(docs!.analysis, zod!.analysis);
  const { analysis } = zod!;
  assert.deepEqual([analysis.version, analysis.dialect.name, analysis.root, analysis.scoped, "jsonrpc" in analysis], [REYLO_VERSION, "sqlite", root, undefined, false]);
  assert.deepEqual(analysis.schema.tables.map((t) => t.name), ["notes", "orgs"]);
  assert.deepEqual(analysis.queries.map((q) => [q.file, q.descriptor.comment, q.descriptor.result.cardinality]), [["src/get_org.sql", "One org.", "at_most_one"], ["src/notes/list.sql", undefined, "many"]]);

  // The first that fails ends the run, with its own exit code.
  const failed = reylo(root, ["run", "docs", "lint", "zod"]);
  assert.deepEqual([failed.status, failed.out], [3, "docs ran\nlint ran\n"]);
  assert.match(failed.err, /✗ The script lint exited with code 3/);
  assert.deepEqual(ran(root).map((r) => r.name), ["docs", "lint"]);
  // Alone, its own word is enough.
  assert.deepEqual(reylo(root, ["run", "lint"]), { status: 3, out: "lint ran\n", err: "" });
  ran(root);

  // From a directory below, a script runs in the project's root, over the whole project.
  assert.equal(reylo(join(root, "src", "notes"), ["run", "docs"]).status, 0);
  const [below] = ran(root);
  assert.deepEqual([below!.cwd, below!.analysis.queries.length], [root, 2]);
});

test("reylo run -- <command> runs one command as written, over the queries the paths before it name", () => {
  const root = project(QUERIES, SCHEMA);
  const env = { DATABASE_URL: "file:./app.db" };
  const all = reylo(root, ["run", "--", process.execPath, "log.mjs", "x", "0", "--out", "a b", "--", "--url", "y"], env);
  assert.deepEqual([all.status, all.out, all.err], [0, "x ran\n", ""]);
  const [one] = ran(root);
  assert.deepEqual([one!.args, one!.analysis.scoped, one!.analysis.queries.length], [["--out", "a b", "--", "--url", "y"], undefined, 2]);

  const scoped = reylo(root, ["run", "src/notes", "--url", "file:./app.db", "--", process.execPath, "log.mjs", "x", "0"]);
  assert.equal(scoped.status, 0, scoped.err);
  const [notes] = ran(root);
  assert.deepEqual([notes!.analysis.scoped, notes!.analysis.queries.map((q) => q.file), notes!.analysis.schema.tables.length], [true, ["src/notes/list.sql"], 2]);

  // It runs where it was typed, not at the project's root.
  assert.equal(reylo(join(root, "src"), ["run", "--url", `file:${join(root, "app.db")}`, "--", process.execPath, "../log.mjs", "x", "0"]).status, 0);
  assert.equal(ran(root)[0]!.cwd, join(root, "src"));

  // A command that never reads its input is no failure, and one that isn't there is the command's.
  assert.equal(reylo(root, ["run", "--", process.execPath, "-e", "process.exit(7)"], env).status, 7);
  const absent = reylo(root, ["run", "--", "no-such-program"], env);
  assert.deepEqual([absent.status, /^reylo run: cannot run no-such-program: /.test(absent.err)], [2, true]);
});

test("reylo run starts no script while a query has an error, and says what its arguments can be", () => {
  const root = project({ ".reylo.yaml": YAML, ...QUERIES, "src/bad.sql": "select nope from orgs\n" }, SCHEMA);
  const broken = reylo(root, ["run", "docs", "zod"]);
  assert.equal(broken.status, 1);
  assert.match(broken.err, /src\/bad\.sql:1:8 - error: no such column: nope/);
  assert.deepEqual(ran(root), []);

  assert.deepEqual(reylo(root, ["run"]), { status: 0, out: "Scripts in .reylo.yaml:\n  docs\n  lint\n  zod\nTo run one:\n  reylo run docs\n", err: "" });
  assert.deepEqual(reylo(root, ["run", "zod", "--out", "x"]), { status: 2, out: "", err: 'reylo run: unknown option --out: to pass it to zod, quote the two together, as reylo run "zod --out"\n' });
  assert.deepEqual(reylo(root, ["run", "zdo"]), { status: 2, out: "", err: "reylo run: no script zdo: use docs, lint, zod. For SQL, use reylo sql\n" });
  const unset = project({ ".reylo.yaml": 'direct_url: file:./app.db\nscripts:\n  zod: [node, "${REYLO_NO_SUCH_VARIABLE}"]\n' }, SCHEMA);
  assert.match(reylo(unset, ["run", "zod"]).err, /REYLO_NO_SUCH_VARIABLE/);
  const spaced = project({ ".reylo.yaml": "direct_url: file:./app.db\nscripts:\n  my zod: [node, a.ts]\n" }, SCHEMA);
  assert.match(reylo(spaced, ["run"]).err, /a script name can't contain a space/);
});

test("a run told to stop starts no other script, and a mistyped script is never sent to the database", { skip: process.platform === "win32" && "Windows has no SIGTERM" }, async () => {
  const slow = `import { appendFileSync } from "node:fs";
process.on("SIGTERM", () => process.exit(0));
appendFileSync("log.jsonl", JSON.stringify({ name: "slow" }) + "\\n");
console.log("ready");
setInterval(() => {}, 1000);
`;
  const root = project({ "slow.mjs": slow, ".reylo.yaml": `${YAML}  slow: [${NODE}, slow.mjs]\n`, ...QUERIES }, SCHEMA);
  const child = spawn(process.execPath, [CLI, "run", "slow", "docs"], { cwd: root, env: ENV });
  await once(child.stdout, "data");
  child.kill("SIGTERM");
  const [code] = await once(child, "close");
  assert.equal(code, 143);
  assert.deepEqual(ran(root).map((r) => r.name), ["slow"]);

  for (const args of [["zdo --out x"], ["src/notes"], ["vacuum --full"]]) {
    const r = reylo(root, ["run", ...args]);
    assert.equal(r.status, 2);
    assert.match(r.err, /^reylo run: no script /);
  }
  // A project file that can't be read is what is wrong, not the script's name.
  const unread = project({ ".reylo.yaml": `${YAML}  zod: again\n` }, SCHEMA);
  assert.doesNotMatch(reylo(unread, ["run", "docs"]).err, /no script/);
});

test("a script that runs reylo runs this one, and one that runs itself is refused", () => {
  const yaml = `${YAML}  queries: [reylo, "generate:typescript", src, --out, src/queries.ts]\n  again: [${NODE}, ${JSON.stringify(CLI)}, run, again]\n`;
  const root = project({ ".reylo.yaml": yaml, ...QUERIES, "src/notes/list.sql": QUERIES["src/get_org.sql"] }, SCHEMA);
  const both = reylo(root, ["run", "queries", "docs"]);
  assert.equal(both.status, 0, both.err);
  assert.match(readFileSync(join(root, "src/queries.ts"), "utf8"), /getOrg/);
  assert.deepEqual(ran(root).map((r) => r.name), ["docs"]);
  const again = reylo(root, ["run", "again"]);
  assert.equal(again.status, 2);
  assert.match(again.err, /script `again` runs a command which runs itself through reylo run in .*, and so starts itself again without end/);
});

test("reylo run takes a query's analysis from reylo/.cache/ until the query or the schema changes", () => {
  const root = project({ ".reylo.yaml": YAML, ...QUERIES }, SCHEMA);
  const cache = join(root, "reylo/.cache/queries");
  const comments = () => {
    const r = reylo(root, ["run", "docs"]);
    assert.equal(r.status, 0, r.err);
    return ran(root)[0]!.analysis.queries.map((q) => q.descriptor.comment);
  };
  assert.deepEqual(comments(), ["One org.", undefined]);
  // Each entry is told apart from a fresh analysis by a comment and a cardinality written into it.
  const mark = () => {
    for (const file of readdirSync(cache).filter((f) => f.endsWith(".json"))) {
      const entry = JSON.parse(readFileSync(join(cache, file), "utf8"));
      Object.assign(entry.analysis, { comment: "from the cache", cardinality: "one" });
      writeFileSync(join(cache, file), JSON.stringify(entry));
    }
  };
  mark();
  assert.deepEqual(comments(), ["from the cache", "from the cache"]);
  writeFileSync(join(root, "src/get_org.sql"), "-- Another.\nselect id from orgs where id = :id\n");
  assert.deepEqual(comments(), ["Another.", "from the cache"]);
  sqlite(root, "alter table orgs add column plan text");
  assert.deepEqual(comments(), ["Another.", undefined]);
  // The type check's own analyses are the same entries.
  mark();
  const generated = reylo(root, ["generate:typescript", "src", "--out", "src/queries.ts"]);
  assert.equal(generated.status, 0, generated.err);
  assert.match(readFileSync(join(root, "src/queries.ts"), "utf8"), /Query<list\.Params, list\.Row, "one"/);
});

test("a script after one of reylo's own reads the database as that left it, which reads no env file through this run", () => {
  const yaml = `${YAML}  more: [reylo, sql, "create table more (id integer primary key) strict"]\n  queries: [reylo, "generate:typescript", src, --out, src/queries.ts]\n`;
  const root = project({ ".reylo.yaml": yaml, ...QUERIES, ".env": "REYLO_OFFLINE=1\n" }, SCHEMA);
  const r = reylo(root, ["run", "docs", "more", "zod", "queries"]);
  assert.deepEqual([r.status, r.err], [0, ""]);
  assert.deepEqual(ran(root).map((one) => one.analysis.schema.tables.map((t) => t.name)), [["notes", "orgs"], ["more", "notes", "orgs"]]);
});

test("reylo run's --url names one database for every script, wherever it runs", () => {
  const yaml = `scripts:\n  count: [reylo, sql, --format, json, "select count(*) as n from orgs"]\n  nested: [reylo, run, --, ${NODE}, -e, "console.log(process.argv.at(-1))", x, --url, its-own]\n`;
  const root = project({ ".reylo.yaml": yaml, "sub/keep": "" }, "create table orgs (id integer)");
  const below = join(root, "sub");
  const db = new DatabaseSync(join(below, "app.db"));
  db.exec("create table orgs (id integer); insert into orgs values (1)");
  db.close();
  // A relative path is the shell's, not the project root's where the script runs.
  assert.deepEqual(reylo(below, ["run", "count", "--url", "sqlite:app.db"]), { status: 0, out: '[{"n":"1"}]\n', err: "" });
  assert.equal(reylo(below, ["run", "count", "--url", "app.db"]).status, 2);
  const nested = reylo(root, ["run", "nested", "--url", "sqlite:app.db"]);
  assert.deepEqual([nested.status, nested.out], [0, "its-own\n"], nested.err);
});

test("a generator written with defineGenerator runs under reylo run and reylo generate alike", () => {
  const generator = `import { writeFileSync } from "node:fs";
import { defineGenerator } from ${JSON.stringify(GENERATOR_MOD)};
defineGenerator(({ queries }) => {
  console.log("a log");
  if (process.argv[2]) throw new Error("no type for " + process.argv[2]);
  writeFileSync("out.ts", String(queries.length));
  return { files: ["out.ts"], warnings: ["careful"] };
});
`;
  const root = project({ "gen.ts": generator, ".reylo.yaml": `direct_url: file:./app.db\nscripts:\n  new: [${NODE}, gen.ts]\ngenerators:\n  old: [${NODE}, gen.ts]\n`, ...QUERIES }, SCHEMA);
  const now = reylo(root, ["run", "new"]);
  assert.deepEqual([now.status, now.out, now.err], [0, "✓ Wrote out.ts\n", "a log\n! careful\n"]);
  assert.equal(readFileSync(join(root, "out.ts"), "utf8"), "2");
  const failed = reylo(root, ["run", "new interval"]);
  assert.deepEqual([failed.status, failed.out, failed.err], [1, "", "a log\nno type for interval\n"]);

  // The old name still works, and says what to run in its place.
  const before = reylo(root, ["generate"]);
  assert.deepEqual([before.status, before.out], [0, "✓ old: wrote out.ts\n"]);
  assert.equal(before.err, "! This command has a new name, and a later version removes this one\n  To run a generator, move it to `scripts:` in .reylo.yaml, then:\n    reylo run <name>\n  What a generator reads changes with it:\n    https://reylo.dev/docs/codegen#reylo-generate\na log\n! old: careful\n");
});

test("SQL given to reylo run still runs, and says that reylo sql runs it", () => {
  const root = project({ ".reylo.yaml": YAML }, SCHEMA);
  const old = reylo(root, ["run", "--format", "json", "select 1 as a"]);
  assert.deepEqual([old.status, old.out], [0, '[{"a":"1"}]\n']);
  assert.equal(old.err, "! SQL has a command of its own, and a later version of this one won't take it\n  To run SQL:\n    reylo sql '<sql>'\n");
  assert.deepEqual(reylo(root, ["sql", "--format", "json", "select 1 as a"]), { status: 0, out: '[{"a":"1"}]\n', err: "" });
});

/** A cold run and a warm one hand a script the same analysis, on every database. */
function alike(url: string, sql: Record<string, string>): Analysis {
  const root = project({ ".reylo.yaml": `direct_url: ${JSON.stringify(url)}\nscripts:\n  docs: [${NODE}, log.mjs, docs, "0"]\n`, ...sql });
  const [cold, warm] = [0, 1].map(() => {
    const r = reylo(root, ["run", "docs"]);
    assert.equal(r.status, 0, r.err);
    return ran(root)[0]!.analysis;
  }) as [Analysis, Analysis];
  assert.deepEqual(warm, cold);
  assert.equal(readdirSync(join(root, "reylo/.cache/queries")).filter((f) => f.endsWith(".json")).length, Object.keys(sql).length);
  // It is what `reylo analyze` prints of each statement too.
  const printed = reylo(root, ["analyze", ...Object.keys(sql).sort()]);
  assert.deepEqual(printed.out.trim().split("\n").map((line) => { const { file: _, ...descriptor } = JSON.parse(line); return descriptor; }), cold.queries.map((q) => q.descriptor));
  return cold;
}

test("Postgres: a script is handed each read's conditions, from the cache too", { skip: pgLive }, async () => {
  const db = await postgresDatabase("reylo_scripts", "create type mood as enum ('ok', 'bad'); create table invoices (id int primary key, org_id int not null, mood mood, deleted_at timestamptz); create index on invoices (org_id);");
  try {
    const { queries } = alike(db.url, { "a.sql": "select id, mood from invoices where org_id = :org_id and deleted_at is null", "b.sql": "delete from invoices where id = :id returning json_build_object('id', id) as gone" });
    assert.deepEqual(queries[0]!.descriptor.capabilities!.reads!.map((read) => [read.table, read.conditions.map((c) => c.sql).sort()]), [["public.invoices", ["deleted_at IS NULL", "org_id = :org_id"]]]);

    // A policy's condition is the plan's, which a role's own row-level security decides: the cached
    // analysis says nothing of it once the table is open.
    const role = `reylo_scripts_${process.pid}`;
    await db.sql.unsafe(`create role ${role} login; grant select on invoices to ${role}; create policy own on invoices using (org_id = 1); alter table invoices enable row level security`).simple();
    const as = new URL(db.url);
    as.username = role;
    try {
      const root = project({ ".reylo.yaml": `direct_url: ${JSON.stringify(as.href)}\nscripts:\n  docs: [${NODE}, log.mjs, docs, "0"]\n`, "a.sql": "select id from invoices where deleted_at is null", "b.sql": "delete from invoices" });
      const conditions = () => {
        const r = reylo(root, ["run", "docs"]);
        assert.equal(r.status, 0, r.err);
        return ran(root)[0]!.analysis.queries.map((q) => q.descriptor.capabilities!.reads?.map((read) => read.conditions.map((c) => c.sql).sort()));
      };
      // The role may not delete, so Postgres plans no delete of its, and the others are read past it.
      assert.deepEqual(conditions(), [[["deleted_at IS NULL", "org_id = 1"]], undefined]);
      assert.deepEqual(conditions(), [[["deleted_at IS NULL", "org_id = 1"]], undefined]);
      await db.sql.unsafe("alter table invoices disable row level security");
      assert.deepEqual(conditions(), [[["deleted_at IS NULL"]], undefined]);
    } finally {
      await db.sql.unsafe(`drop owned by ${role}; drop role ${role}`).simple();
    }
  } finally {
    await db.drop();
  }
});

test("MySQL: a script is handed the same analysis cold and cached", { skip: mysqlLive }, async () => {
  const db = await mysqlDatabase("reylo_scripts", "create table users (id bigint unsigned auto_increment primary key, email varchar(255) not null, status enum('a', 'b') not null, nick varchar(20) not null default '')");
  try {
    const { queries } = alike(db.url, { "a.sql": "select id, status from users where email = :email", "b.sql": "insert into users (email, status) values (:email, :status)", "c.sql": "insert into users :rows::rows(email varchar(255) not null, status enum('a', 'b') not null, nick? varchar(20) not null)" });
    assert.deepEqual(queries.map((q) => q.dynamic), [undefined, undefined, true]);
  } finally {
    await db.drop();
  }
});

test("SQL Server: a script is handed the same analysis cold and cached", { skip: sqlserverLive }, async () => {
  const db = await sqlserverDatabase("reylo_scripts", "create table items (id bigint identity(1,1) primary key, label nvarchar(100) not null);");
  try {
    alike(db.url, { "a.sql": "select id, label from items where id = :id", "b.sql": "select count(*) as n from items" });
  } finally {
    await db.drop();
  }
});

test("ClickHouse: a script is handed the same analysis cold and cached", { skip: clickhouseLive }, async () => {
  const db = await clickhouseDatabase("reylo_scripts", "create table events (id UInt64, nick Nullable(String)) engine = MergeTree order by id;");
  try {
    alike(`clickhouse+${db.address}`, { "a.sql": "select id, nick from events where id = :id::UInt64", "b.sql": "select count() as n from events" });
  } finally {
    await db.drop();
  }
});
