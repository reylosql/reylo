// `reylo lint`, the native binary's own command line: each error in a statement, as `reylo analyze`
// reports it, and each table a statement reads every row of where an index could narrow the read,
// from the database's own plan, with an exit of 1 for either; and with --watch, again on each save.
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { nativeBinary } from "../src/native.ts";
import { clickhouseDatabase, clickhouseLive, mysqlDatabase, mysqlLive, pgLive, postgresDatabase } from "./helpers.ts";

/** The environment a run inherits: the developer's own, but for a connection or project file of theirs, and CI's mark, which --watch refuses. */
const inherited = () => Object.fromEntries(Object.entries(process.env).filter(([name]) => name !== "DATABASE_URL" && name !== "REYLO_CONFIG" && name !== "CI"));

/** The sample's queries: one each that an index serves, that filters a table no index serves, that joins one, and that reads a table whole by asking for all of it. */
const QUERIES = {
  "q/recent_calls.sql": "select id, at from calls where workspace_id = :workspace order by at desc limit 50\n",
  "q/calls_by_status.sql": "select id, at from calls where status = :status\n",
  "q/workspace_calls.sql": "select w.name, c.id\nfrom workspaces w\njoin calls c on c.workspace_id = w.id\nwhere w.name = :workspace\n",
  "q/workspaces.sql": "select id, name from workspaces order by id\n",
};

/** The lines of the sample's four queries where each passes, in the order they are read. */
const PASSED = "✓ q/calls_by_status.sql\n✓ q/recent_calls.sql\n✓ q/workspace_calls.sql\n✓ q/workspaces.sql\n";

/** What lint prints of the sample where no index serves `calls.status` or `workspaces.name`, on `database`, which words each filter as given. */
const MISSING = (database: string, status: string, name: string) => [
  `q/calls_by_status.sql:1:20 - warning: ${database} reads every row of calls: no index serves its filter ${status}`,
  "",
  "1 select id, at from calls where status = :status",
  "                     ~~~~~",
  "",
  "✓ q/recent_calls.sql",
  "",
  `q/workspace_calls.sql:2:6 - warning: ${database} reads every row of workspaces: no index serves its filter ${name}`,
  "",
  "2 from workspaces w",
  "       ~~~~~~~~~~",
  "",
  "✓ q/workspaces.sql",
  "",
  "Found 2 warnings in 2 files.",
  "",
  "Warnings  Files",
  "       1  q/calls_by_status.sql:1",
  "       1  q/workspace_calls.sql:2",
  "",
].join("\n");

/** A package with the sample's queries, whose `.env` names `url`, or with none a SQLite file made from `schema`. */
function project(url: string | undefined, schema?: string): string {
  const root = mkdtempSync(join(tmpdir(), "reylo-lint-"));
  writeFileSync(join(root, "package.json"), "{}");
  writeFileSync(join(root, ".env"), `DATABASE_URL=${url ?? "file:./app.db"}\n`);
  if (schema) {
    const db = new DatabaseSync(join(root, "app.db"));
    db.exec(schema);
    db.close();
  }
  for (const [name, text] of Object.entries(QUERIES)) {
    mkdirSync(join(root, name, ".."), { recursive: true });
    writeFileSync(join(root, name), text);
  }
  return root;
}

function lint(cwd: string, args: string[]) {
  const run = spawnSync(nativeBinary(), ["lint", ...args], { cwd, env: inherited(), encoding: "utf8" });
  return { status: run.status, out: run.stdout, err: run.stderr };
}

test("lint reports each table a statement reads whole to filter or join, and passes once indexes serve them, on SQLite", () => {
  const root = project(undefined, "create table workspaces (id integer primary key, name text not null) strict; create table calls (id integer primary key, workspace_id integer not null references workspaces, status text not null, at text not null) strict; create index calls_workspace_id_at on calls (workspace_id, at);");
  const found = lint(root, ["q"]);
  assert.equal(found.status, 1, found.err);
  assert.equal(found.out, MISSING("SQLite", "on status", "on name"));
  const db = new DatabaseSync(join(root, "app.db"));
  db.exec("create index calls_status on calls (status); create index workspaces_name on workspaces (name)");
  db.close();
  const clean = lint(root, ["q"]);
  assert.equal(clean.status, 0, clean.out);
  assert.equal(clean.out, `${PASSED}\n✓ No errors or missing indexes in 4 statements\n`);
});

test("lint marks no line for a statement of no file, which the last line covers", () => {
  const root = project(undefined, "create table calls (id integer primary key) strict");
  const run = spawnSync(nativeBinary(), ["lint", "-"], { cwd: root, env: inherited(), input: "select id from calls\n", encoding: "utf8" });
  assert.equal(run.status, 0, run.stderr);
  assert.equal(run.stdout, "✓ No errors or missing indexes in 1 statement\n");
});

test("SQLite: lint and analyze check the collation a filter or join compares by", () => {
  const root = project(undefined, "create table events (id integer primary key, pid text, name text) strict; create table parents (id text primary key) strict; create index folded on events (pid collate nocase);");
  const check = (sql: string, missing?: "filter" | "join") => {
    for (const command of ["lint", "analyze"]) {
      const run = spawnSync(nativeBinary(), [command, "-"], { cwd: root, env: inherited(), input: sql + "\n", encoding: "utf8" });
      const out = command === "lint" ? run.stdout : run.stderr;
      assert.equal(run.status, command === "lint" && missing ? 1 : 0, run.stdout + run.stderr);
      if (missing) assert.ok(out.includes(`SQLite reads every row of events: no index serves its ${missing} on pid`), out);
      else assert.doesNotMatch(out, /reads every row|stopped planning/);
    }
  };
  const filter = "select id from events where pid = :p";
  const either = "select name from events where id = 1 or pid = :p";
  const cast = "select name from events where cast(id as text) = '1' and pid = :p";
  const joined = "select name from parents cross join events on parents.id = events.pid where parents.id > :p";
  check(filter, "filter");
  check(either, "filter");
  check(cast, "filter");
  check(joined, "join");
  check("select name from events where pid collate nocase = :p");
  const db = new DatabaseSync(join(root, "app.db"));
  db.exec("create index exact on events (pid)");
  db.close();
  check(filter);
  check(either);
  check(cast);
  check(joined);
  const converted = "select name from events where cast(pid as text) = :p";
  check(converted, "filter");
  const alias = "select name from (select name, cast(pid as text) as k from events) where k = 'a'";
  const covering = new DatabaseSync(join(root, "app.db"));
  covering.exec("create index second on events (name, cast(pid as text))");
  covering.close();
  check(alias, "filter");
  const indexed = new DatabaseSync(join(root, "app.db"));
  indexed.exec("drop index second; create index converted on events (cast(pid as text)); create table tags (k text) strict; insert into events (pid) values ('a'), ('a'), ('a'); analyze");
  indexed.close();
  check(alias);
  check(converted);
  check("select cast(pid as varchar) as pid from events not indexed where events.pid is not null and cast(pid as text) = 'a'");
  check("select cast(pid as text) as pid from events not indexed where events.pid is not null and cast(pid as varchar) = 'a'", "filter");
  check("select cast(pid as varchar) as k, (select count(*) from tags) as n from events where k = 'a' or cast(pid as text) = 'b'", "filter");
  check("select name from events where cast(pid as TEXT) = :p", "filter");
  check("select name, cast(pid as integer) as display from events where cast(pid as text) = 'a'");
  check("select name, cast(pid as text) as display from events where cast(pid as integer) = :p", "filter");
  const folded = new DatabaseSync(join(root, "app.db"));
  folded.exec("create index folded_cast on events (cast(pid as text) collate nocase); create table archive (pid text, name text) strict; create index archive_cast on archive (cast(pid as text) collate nocase); analyze");
  folded.close();
  check("select cast(pid as text) from events where cast(pid collate nocase as text) = 'a'", "filter");
  const events = "select name, cast(pid collate nocase as text) as k from events";
  const archive = "select name, cast(pid as text) as k from archive";
  for (const body of [`${events} union all ${archive}`, `${archive} union all ${events}`]) {
    check(`select name from (${body}) where k collate nocase = 'a'`, "filter");
  }
  const audited = new DatabaseSync(join(root, "app.db"));
  audited.exec("create trigger audit_update after update on events begin insert into archive values (new.pid, new.name); end");
  audited.exec("create view editable as select id, pid, name from events");
  audited.exec("create trigger change instead of update on editable begin update events set name = new.name where id = old.id; end");
  audited.exec("create trigger remove instead of delete on editable begin delete from events where id = old.id; end");
  audited.close();
  check("update events set name = 'b' where cast(pid as text) = 'a'");
  check("update events set name = 'b' where cast(pid as TEXT) = 'a'", "filter");
  check("delete from editable where cast(pid as text) = 'a'");
  check("update editable set name = 'b' where cast(pid as text) = 'a'");
  check("update editable set name = 'b' where cast(pid as TEXT) = 'a'", "filter");
});

test("SQLite: lint and analyze report the same filter columns once across a union", () => {
  const root = project(undefined, "create table events (kind text, source text) strict");
  writeFileSync(join(root, "events.sql"), "select * from events where kind = :k and source = :s union all select * from events where source = :other_s and kind = :other_k\n");
  const found = lint(root, ["events.sql"]);
  assert.equal(found.status, 1, found.err);
  const analyzed = spawnSync(nativeBinary(), ["analyze", "events.sql"], { cwd: root, env: inherited(), encoding: "utf8" });
  assert.equal(analyzed.status, 0, analyzed.stderr);
  for (const output of [found.out, analyzed.stderr]) {
    assert.equal(output.match(/SQLite reads every row of events/g)?.length, 1, output);
    assert.match(output, /no index serves its filter on kind, source/);
  }
});

test("lint passes no SQLite statement it couldn't plan, as one that calls a function only the app's driver has", () => {
  const root = project(undefined, "create table calls (id integer primary key) strict");
  writeFileSync(join(root, "package.json"), JSON.stringify({ dependencies: { "@tursodatabase/database": "*" } }));
  mkdirSync(join(root, "w"));
  writeFileSync(join(root, "w/calls.sql"), "select id from calls\n");
  writeFileSync(join(root, "w/id.sql"), "select uuid4_str() as id\n");
  const run = lint(root, ["w"]);
  assert.equal(run.status, 0, run.err);
  assert.equal(run.out, "✓ w/calls.sql\n» SQLite stopped planning w/id.sql with an error: no such function: uuid4_str\n\n✓ No errors or missing indexes in 1 statement\n");
});

test("lint prints a statement it can't plan with its diagnostic, and exits 1 for it", () => {
  const root = project(undefined, "create table workspaces (id integer primary key, name text not null); create unique index workspaces_name on workspaces (name); create table calls (id integer primary key, workspace_id integer not null, status text not null, at text not null); create index calls_ws on calls (workspace_id, at); create index calls_status on calls (status);");
  writeFileSync(join(root, "q/broken.sql"), "select nope from calls\n");
  const run = lint(root, ["q"]);
  assert.equal(run.status, 1, run.err);
  assert.equal(run.out, ["q/broken.sql:1:8 - error: no such column: nope", "", "1 select nope from calls", "         ~~~~", "", PASSED, "Found 1 error in q/broken.sql:1", ""].join("\n"));
  // A file two paths name is checked and counted once.
  assert.equal(lint(root, ["q", "q/broken.sql", "./q/broken.sql"]).out, run.out);
});

test("lint prints each error as reylo analyze writes it, the untyped parameters the project refuses included", () => {
  const root = project(undefined, "create table calls (id integer primary key, status text not null) strict");
  mkdirSync(join(root, "bad"));
  writeFileSync(join(root, "bad/broken.sql"), "select id\nfrom calls\nwhere nope = 1\n");
  writeFileSync(join(root, "bad/untyped.sql"), "select :value as value\n");
  const analyzed = spawnSync(nativeBinary(), ["analyze", "bad"], { cwd: root, env: inherited(), encoding: "utf8" });
  assert.equal(analyzed.status, 1, analyzed.stderr);
  assert.match(analyzed.stderr, /^bad\/untyped\.sql:1:8 - error: Nothing in the statement gives the parameter :value a type/m);
  const run = lint(root, ["bad"]);
  assert.equal(run.status, 1, run.err);
  assert.equal(run.out, `${analyzed.stderr}\nFound 2 errors in 2 files.\n\nErrors  Files\n     1  bad/broken.sql:3\n     1  bad/untyped.sql:1\n`);
});

test("lint prints a file's problems in the order of its lines, whatever order the plan reads its tables in", () => {
  const root = project(undefined, "create table orders (id integer primary key, status text not null) strict; create table items (id integer primary key, sku text not null) strict;");
  writeFileSync(join(root, "both.sql"), "select o.id,\n  (select count(*) from items i where i.sku = :sku) as n\nfrom orders o\nwhere o.status = :status\n");
  assert.equal(
    lint(root, ["both.sql"]).out,
    [
      "both.sql:2:25 - warning: SQLite reads every row of items: no index serves its filter on sku",
      "",
      "2   (select count(*) from items i where i.sku = :sku) as n",
      "                          ~~~~~",
      "",
      "both.sql:3:6 - warning: SQLite reads every row of orders: no index serves its filter on status",
      "",
      "3 from orders o",
      "       ~~~~~~",
      "",
      "Found 2 warnings in the same file, starting at: both.sql:2",
      "",
    ].join("\n"),
  );
});

/** What a shell command prints on a terminal `columns` wide, each colour's escape written as its number, as `<31>`. */
function onTerminal(cwd: string, command: string, columns: number): string {
  const { NO_COLOR: _, ...env } = { ...inherited(), REYLO: nativeBinary() } as Record<string, string | undefined>;
  const shell = `stty cols ${columns}; ${command}`;
  // script(1) runs the command on a pseudo-terminal: BSD's takes the command after the file, util-linux's with -c.
  const run = spawnSync("script", process.platform === "darwin" ? ["-q", "/dev/null", "sh", "-c", shell] : ["-qec", shell, "/dev/null"], { cwd, env, encoding: "utf8" });
  return run.stdout.replace(/^\^D[\b]*/, "").replaceAll("\r\n", "\n").replace(/\x1b\[(\d+)m/g, "<$1>");
}

test("a problem has tsc's colours on a terminal, with a long line cut around its marks, and neither on a stream that goes elsewhere", { skip: process.platform === "win32" && "Windows has no script(1) to give the run a terminal" }, () => {
  const root = project(undefined, "create table calls (id integer primary key, status text not null) strict");
  mkdirSync(join(root, "t"));
  writeFileSync(join(root, "t/long.sql"), "select id, status from calls where id > 10 and nope = 1 order by id, status limit 100\n");
  writeFileSync(join(root, "t/status.sql"), "select id from calls where status = :status\n");
  const problems = [
    "<96>t/long.sql<0>:<93>1<0>:<93>48<0> - <91>error<0><90>: <0>no such column: nope",
    "",
    "<7>1<0> …m calls where id > 10 and nope = 1 order by id, status l…",
    `<7> <0> <91>${" ".repeat(27)}~~~~<0>`,
    "",
    "<96>t/status.sql<0>:<93>1<0>:<93>16<0> - <93>warning<0><90>: <0>SQLite reads every row of calls: no index serves its filter on status",
    "",
    "<7>1<0> select id from calls where status = :status",
    `<7> <0> <93>${" ".repeat(15)}~~~~~<0>`,
    "",
  ].join("\n");
  const total = "\nFound 1 error and 1 warning in 2 files.\n\nErrors  Warnings  Files\n     1            t/long.sql<90>:1<0>\n               1  t/status.sql<90>:1<0>\n";
  assert.equal(onTerminal(root, '"$REYLO" lint t', 60), problems + total);
  const plain = (text: string) => text.replace(/<\d+>/g, "");
  assert.equal(onTerminal(root, 'NO_COLOR=1 "$REYLO" lint t', 60), plain(problems + total));
  // Standard error on the terminal, and standard output in a file.
  assert.equal(onTerminal(root, '"$REYLO" analyze t > out.jsonl', 60), problems);
  assert.equal(readFileSync(join(root, "out.jsonl"), "utf8").trim().split("\n").map((line) => JSON.parse(line).file).join(), "t/long.sql,t/status.sql");
  // And the other way round, where the file gets the whole line.
  onTerminal(root, '"$REYLO" analyze t 2> err.txt', 60);
  const written = readFileSync(join(root, "err.txt"), "utf8");
  assert.equal(written, spawnSync(nativeBinary(), ["analyze", "t"], { cwd: root, env: inherited(), encoding: "utf8" }).stderr);
  assert.match(written, /^1 select id, status from calls where id > 10 and nope = 1 order by id, status limit 100$/m);
});

test("lint plans each SQLite statement as it would alone, past a PRAGMA before it that would turn its foreign key's action off", () => {
  const root = project(undefined, "create table workspaces (id integer primary key, name text not null) strict; create table calls (id integer primary key, workspace_id integer not null references workspaces on delete cascade, status text not null) strict;");
  mkdirSync(join(root, "p"));
  writeFileSync(join(root, "p/a_off.sql"), "pragma foreign_keys = off\n");
  writeFileSync(join(root, "p/b_remove.sql"), "delete from workspaces where id = :id\n");
  const alone = lint(root, ["p/b_remove.sql"]);
  const scan = alone.out.slice(0, alone.out.indexOf("\n\nFound"));
  assert.match(scan, /SQLite reads every row of calls: no index serves its foreign key to workspaces on workspace_id/);
  const run = lint(root, ["p"]);
  assert.equal(run.status, 1, run.err);
  assert.equal(run.out, `✓ p/a_off.sql\n\n${scan}\n\nFound 1 warning in p/b_remove.sql:1\n`);
  const analyzed = spawnSync(nativeBinary(), ["analyze", "p"], { cwd: root, env: inherited(), encoding: "utf8" });
  assert.equal(analyzed.status, 0, analyzed.stderr);
  assert.equal(analyzed.stderr, spawnSync(nativeBinary(), ["analyze", "p/b_remove.sql"], { cwd: root, env: inherited(), encoding: "utf8" }).stderr);
  assert.match(analyzed.stderr, / - warning: SQLite reads every row of calls/);
});

/** The lines `reylo lint` prints for a delete from users that reads every row of children to check children's foreign key, on `database`. */
const KEY_CHECK = (database: string) => [
  `q/delete_user.sql:1:13 - warning: ${database} reads every row of children: no index serves its foreign key to users on user_id`,
  "",
  "1 delete from users where id = :id",
  "              ~~~~~",
  "",
  "Found 1 warning in q/delete_user.sql:1",
  "",
].join("\n");

test("lint reports a delete that reads every row of a table to check its foreign key, on the table it deletes from, on SQLite", () => {
  const root = project(undefined, "create table users (id integer primary key) strict; create table children (id integer primary key, user_id integer references users) strict;");
  writeFileSync(join(root, "q/delete_user.sql"), "delete from users where id = :id\n");
  const found = lint(root, ["q/delete_user.sql"]);
  assert.equal(found.status, 1, found.err);
  assert.equal(found.out, KEY_CHECK("SQLite"));
  const db = new DatabaseSync(join(root, "app.db"));
  db.exec("create index children_user_id on children (user_id)");
  db.close();
  const clean = lint(root, ["q/delete_user.sql"]);
  assert.equal(clean.status, 0, clean.out);
  assert.equal(clean.out, "✓ q/delete_user.sql\n\n✓ No errors or missing indexes in 1 statement\n");
});

test("lint --watch reads the database afresh on each save", async () => {
  const root = project(undefined, "create table calls (id integer primary key, status text not null) strict");
  mkdirSync(join(root, "s"));
  writeFileSync(join(root, "s/by_status.sql"), "select id from calls where status = :status\n");
  const child = spawn(nativeBinary(), ["lint", "--watch", "s"], { cwd: root, env: inherited() });
  let out = "";
  child.stdout.setEncoding("utf8").on("data", (chunk: string) => (out += chunk));
  const until = async (pattern: RegExp) => {
    for (const end = Date.now() + 30_000; !pattern.test(out); await new Promise((resolve) => setTimeout(resolve, 50))) {
      if (Date.now() > end) throw new Error(`no ${pattern} in:\n${out}`);
    }
  };
  try {
    await until(/Found 1 warning in s\/by_status\.sql:1\n/);
    const db = new DatabaseSync(join(root, "app.db"));
    db.exec("create index calls_status on calls (status)");
    db.close();
    writeFileSync(join(root, "s/by_status.sql"), "select id from calls where status = :status -- saved\n");
    await until(/✓ No errors or missing indexes in 1 statement\n$/);
  } finally {
    child.kill();
  }
});

test("lint --watch checks every statement again on each save, under the time it ran", async () => {
  const root = project(undefined, "create table workspaces (id integer primary key, name text not null); create unique index workspaces_name on workspaces (name); create table calls (id integer primary key, workspace_id integer not null, status text not null, at text not null); create index calls_ws on calls (workspace_id, at); create index calls_status on calls (status);");
  writeFileSync(join(root, "q/broken.sql"), "select nope from calls\n");
  const child = spawn(nativeBinary(), ["lint", "--watch", "q"], { cwd: root, env: inherited() });
  let out = "";
  child.stdout.setEncoding("utf8").on("data", (chunk: string) => (out += chunk));
  const until = async (pattern: RegExp) => {
    for (const end = Date.now() + 30_000; !pattern.test(out); await new Promise((resolve) => setTimeout(resolve, 50))) {
      if (Date.now() > end) throw new Error(`no ${pattern} in:\n${out}`);
    }
  };
  try {
    await until(/Found 1 error in q\/broken\.sql:1\n/);
    writeFileSync(join(root, "q/broken.sql"), "select id from calls\n");
    await until(/✓ No errors or missing indexes in 5 statements\n$/);
  } finally {
    child.kill();
  }
  assert.equal(
    out.replace(/^\d\d:\d\d:\d\d( UTC)?$/gm, "<time>"),
    [
      "Watching q (checks on save, Ctrl-C to stop)",
      "",
      "<time>",
      "",
      "q/broken.sql:1:8 - error: no such column: nope",
      "",
      "1 select nope from calls",
      "         ~~~~",
      "",
      ...PASSED.trimEnd().split("\n"),
      "",
      "Found 1 error in q/broken.sql:1",
      "",
      "<time>",
      "✓ q/broken.sql",
      ...PASSED.trimEnd().split("\n"),
      "",
      "✓ No errors or missing indexes in 5 statements",
      "",
    ].join("\n"),
  );
});

test("lint --watch reads the project again when an env file it reads changes", async () => {
  const schema = "create table calls (id integer primary key, status text not null) strict";
  const root = project(undefined, schema);
  const other = new DatabaseSync(join(root, "other.db"));
  other.exec(`${schema}; alter table calls add column nope text`);
  other.close();
  mkdirSync(join(root, "w"));
  writeFileSync(join(root, "w/broken.sql"), "select nope from calls\n");
  const child = spawn(nativeBinary(), ["lint", "--watch", "w"], { cwd: root, env: inherited() });
  let out = "";
  child.stdout.setEncoding("utf8").on("data", (chunk: string) => (out += chunk));
  const until = async (pattern: RegExp) => {
    for (const end = Date.now() + 30_000; !pattern.test(out); await new Promise((resolve) => setTimeout(resolve, 50))) {
      if (Date.now() > end) throw new Error(`no ${pattern} in:\n${out}`);
    }
  };
  try {
    await until(/Found 1 error in w\/broken\.sql:1\n/);
    writeFileSync(join(root, ".env"), "DATABASE_URL=file:./other.db\n");
    await until(/✓ No errors or missing indexes in 1 statement\n$/);
  } finally {
    child.kill();
  }
});

/** A `reylo lint --watch` run in `cwd`, and a wait for a pattern in what it has printed so far. */
function watching(cwd: string, args: string[]) {
  const child = spawn(nativeBinary(), ["lint", "--watch", ...args], { cwd, env: inherited() });
  let out = "";
  child.stdout.setEncoding("utf8").on("data", (chunk: string) => (out += chunk));
  const until = async (pattern: RegExp) => {
    for (const end = Date.now() + 30_000; !pattern.test(out); await new Promise((resolve) => setTimeout(resolve, 50))) {
      if (Date.now() > end) throw new Error(`no ${pattern} in:\n${out}`);
    }
  };
  return { child, until };
}

test("lint --watch keeps checking the files it names after one of them is deleted", async () => {
  const root = project(undefined, "create table calls (id integer primary key, status text not null) strict");
  mkdirSync(join(root, "w"));
  writeFileSync(join(root, "w/a.sql"), "select nope from calls\n");
  writeFileSync(join(root, "w/b.sql"), "select id from calls\n");
  const run = watching(root, ["w/a.sql", "w/b.sql"]);
  try {
    await run.until(/Found 1 error in w\/a\.sql:1\n/);
    rmSync(join(root, "w/a.sql"));
    await run.until(/✗ w\/a\.sql does not exist\n✓ w\/b\.sql\n\n✓ No errors or missing indexes in 1 statement\n$/);
    writeFileSync(join(root, "w/b.sql"), "select id, nope from calls\n");
    await run.until(/✗ w\/a\.sql does not exist\n\nw\/b\.sql:1:12 - error: no such column: nope\n[^]*Found 1 error in w\/b\.sql:1\n$/);
    // A save of an env file reads the project again, and still checks the file that's left.
    writeFileSync(join(root, ".env"), "DATABASE_URL=file:./app.db\n# saved again\n");
    await run.until(/Found 1 error in w\/b\.sql:1\n\n\d\d:\d\d:\d\d( UTC)?\n✗ w\/a\.sql does not exist\n\nw\/b\.sql:1:12 - error: [^]*Found 1 error in w\/b\.sql:1\n$/);
  } finally {
    run.child.kill();
  }
});

test("lint --watch follows the env files a changed project file names, before they exist", async () => {
  const root = project(undefined, "create table calls (id integer primary key) strict");
  mkdirSync(join(root, "w"));
  writeFileSync(join(root, "w/calls.sql"), "select id from calls\n");
  const run = watching(root, ["w"]);
  try {
    await run.until(/✓ No errors or missing indexes in 1 statement\n$/);
    writeFileSync(join(root, ".reylo.yaml"), "env: [dev.env]\n");
    await run.until(/✓ No errors or missing indexes in 1 statement\n\n\d\d:\d\d:\d\d( UTC)?\n✗ /);
    writeFileSync(join(root, "dev.env"), "DATABASE_URL=file:./app.db\n");
    await run.until(/\n✗ [^]*\n✓ No errors or missing indexes in 1 statement\n$/);
  } finally {
    run.child.kill();
  }
});

test("lint --watch checks a package once the last file of another whose database can't be reached is removed", async () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-lint-workspace-"));
  writeFileSync(join(root, "package.json"), JSON.stringify({ private: true, workspaces: ["packages/*"] }));
  for (const [name, url] of [["up", "sqlite:./app.db"], ["down", "postgres://postgres@127.0.0.1:1/down"]] as const) {
    mkdirSync(join(root, "packages", name), { recursive: true });
    writeFileSync(join(root, "packages", name, "package.json"), "{}");
    writeFileSync(join(root, "packages", name, ".reylo.yaml"), `direct_url: ${url}\n`);
    writeFileSync(join(root, "packages", name, "q.sql"), "select id from calls\n");
  }
  const db = new DatabaseSync(join(root, "packages/up/app.db"));
  db.exec("create table calls (id integer primary key) strict");
  db.close();
  const run = watching(root, ["packages"]);
  try {
    await run.until(/\n\d\d:\d\d:\d\d( UTC)?\n✗ /);
    rmSync(join(root, "packages/down/q.sql"));
    await run.until(/✓ No errors or missing indexes in 1 statement\n$/);
  } finally {
    run.child.kill();
  }
});

test("lint --watch refuses to run in CI, where nothing stops it", () => {
  const root = project(undefined, "create table calls (id integer primary key)");
  const run = spawnSync(nativeBinary(), ["lint", "--watch", "q"], { cwd: root, env: { ...inherited(), CI: "true" }, encoding: "utf8" });
  assert.equal(run.status, 2);
  assert.equal(run.stderr, "reylo lint: CI is set, and --watch runs until stopped; run reylo lint without it\n");
});

test("lint checks ClickHouse's statements for errors only", { skip: clickhouseLive }, async () => {
  const own = await clickhouseDatabase("reylo_lint", "create table calls (id UInt64, status String) engine = MergeTree order by id");
  try {
    const root = mkdtempSync(join(tmpdir(), "reylo-lint-"));
    writeFileSync(join(root, "package.json"), "{}");
    writeFileSync(join(root, ".env"), `DATABASE_URL=${own.url}\n`);
    mkdirSync(join(root, "q"));
    writeFileSync(join(root, "q/by_status.sql"), "select id from calls where status = {status:String}\n");
    const clean = lint(root, ["q"]);
    assert.equal(clean.status, 0, clean.err);
    assert.equal(clean.out, "✓ q/by_status.sql\n\n✓ No errors in 1 statement\n");
    assert.match(clean.err, /^reylo lint: ClickHouse is checked for errors only/);
    writeFileSync(join(root, "q/broken.sql"), "select nope from calls\n");
    const broken = lint(root, ["q"]);
    assert.equal(broken.status, 1, broken.err);
    assert.match(broken.out, /^q\/broken\.sql:1:\d+ - error: .*nope[^]*\n\n✓ q\/by_status\.sql\n\nFound 1 error in q\/broken\.sql:1\n$/);
  } finally {
    await own.drop();
  }
});

test("lint names what it needs, and refuses a flag it doesn't take", () => {
  const root = project(undefined, "create table workspaces (id integer primary key, name text not null); create table calls (id integer primary key, workspace_id integer, status text, at text)");
  const none = lint(root, []);
  assert.equal(none.status, 2);
  assert.match(none.err, /^reylo lint: name a \.sql file, a directory, or - for standard input\n\nUsage: reylo lint /);
  const flag = lint(root, ["q", "--format", "json"]);
  assert.equal(flag.status, 2);
  assert.match(flag.err, /^reylo lint: unknown option --format\n/);
  const help = lint(root, ["--help"]);
  assert.equal(help.status, 0);
  assert.match(help.out, /^Usage: reylo lint <file\.sql \| directory \| 'glob' \| -> \.\.\. \[--watch\]\n {18}\[--url <url>\]\n/);
  const stdin = lint(root, ["-", "--watch"]);
  assert.equal(stdin.status, 2);
  assert.match(stdin.err, /^reylo lint: --watch checks files as they're saved, and - reads standard input once\n/);
});

test("Postgres: lint --watch forgets shared answers between passes, including for unchanged files", { skip: pgLive }, async () => {
  const own = await postgresDatabase("reylo_watch_window", "create table items (id int primary key)");
  const root = project(own.url);
  writeFileSync(join(root, "a.sql"), "select id from items");
  writeFileSync(join(root, "b.sql"), "select id from items");
  const { child, until } = watching(root, ["a.sql", "b.sql"]);
  try {
    await until(/✓ No errors or missing indexes in 2 statements/);
    await own.sql.unsafe("alter table items rename id to item_id");
    writeFileSync(join(root, "b.sql"), "select item_id from items");
    await until(/a\.sql:1:8 - error: [^\n]*id[\s\S]*\n\n✓ b\.sql\n\nFound 1 error in a\.sql:1\n/);
  } finally {
    child.kill();
    await own.drop();
  }
});

test("Postgres: a failed plan leaves neither its transaction nor its error on the next file", { skip: pgLive }, async () => {
  const own = await postgresDatabase("reylo_plan_window", "create table items (id int primary key)");
  try {
    const root = project(own.url);
    writeFileSync(join(root, "a.sql"), "select id from items where id = 1 / 0");
    writeFileSync(join(root, "b.sql"), "select id from items where id = :id");
    const run = lint(root, ["a.sql", "b.sql"]);
    assert.equal(run.status, 0, run.err);
    assert.match(run.out, /stopped planning a\.sql .*division by zero\n✓ b\.sql\n\n✓ No errors or missing indexes in 1 statement/);
  } finally {
    await own.drop();
  }
});

test("lint reads Postgres's plan for any values of the parameters, and writes each condition with the statement's placeholders", { skip: pgLive }, async () => {
  const own = await postgresDatabase("reylo_lint", "create table workspaces (id int8 primary key, name text not null); create table calls (id int8 primary key, workspace_id int8 not null references workspaces, status text not null, at timestamptz not null); create index on calls (workspace_id, at);");
  try {
    const root = project(own.url);
    const found = lint(root, ["q"]);
    assert.equal(found.status, 1, found.err);
    assert.equal(found.out, MISSING("Postgres", "status = :status", "name = :workspace"));
    // A join to a side another condition narrows, with nothing to look the joined rows up by.
    const join = spawnSync(nativeBinary(), ["lint", "-"], { cwd: root, env: inherited(), input: "select c.id from workspaces w join calls c on c.status = w.name where w.id = :id\n", encoding: "utf8" });
    assert.equal(join.status, 1, join.stderr);
    assert.match(join.stdout, /^<statement>:1:\d+ - warning: Postgres reads every row of calls: no index serves its (join on c\.status = w\.name|filter status = w\.name)\n/);
    await own.sql.unsafe("create index on calls (status); create unique index on workspaces (name)").simple();
    const clean = lint(root, ["q"]);
    assert.equal(clean.status, 0, clean.out);
    assert.equal(clean.out, `${PASSED}\n✓ No errors or missing indexes in 4 statements\n`);
  } finally {
    await own.drop();
  }
});

test("lint reports a delete that reads every row of a table to check its foreign key, which Postgres checks outside the statement's plan", { skip: pgLive }, async () => {
  const own = await postgresDatabase("reylo_lint_keys", "create table users (id int8 primary key); create table children (id int8 primary key, user_id int8 references users);");
  try {
    const root = project(own.url);
    writeFileSync(join(root, "q/delete_user.sql"), "delete from users where id = :id\n");
    const found = lint(root, ["q/delete_user.sql"]);
    assert.equal(found.status, 1, found.err);
    assert.equal(found.out, KEY_CHECK("Postgres"));
    await own.sql.unsafe("create index on children (user_id)").simple();
    const clean = lint(root, ["q/delete_user.sql"]);
    assert.equal(clean.status, 0, clean.out);
    assert.equal(clean.out, "✓ q/delete_user.sql\n\n✓ No errors or missing indexes in 1 statement\n");
  } finally {
    await own.drop();
  }
});

test("lint plans no MySQL statement whose plan would take a lock or set a variable, and says so", { skip: mysqlLive }, async () => {
  const own = await mysqlDatabase("reylo_lint_claim", "create table calls (id bigint primary key, status varchar(20) not null)");
  try {
    const root = mkdtempSync(join(tmpdir(), "reylo-lint-"));
    writeFileSync(join(root, "package.json"), "{}");
    writeFileSync(join(root, ".env"), `DATABASE_URL=${own.url}\n`);
    mkdirSync(join(root, "q"));
    // MySQL's optimizer evaluates the GET_LOCK as it plans, before anything runs.
    writeFileSync(join(root, "q/claim.sql"), "select id from calls where status = :status and get_lock('reylo_lint_claim', 0) = 1\n");
    writeFileSync(join(root, "q/pending.sql"), "select id from calls where status = :status\n");
    const found = lint(root, ["q"]);
    assert.equal(found.status, 1, found.err);
    assert.ok(found.out.startsWith("» MySQL stopped planning q/claim.sql before it began: planning runs some of its calls, which would leave a lock or a variable on the session or reach past the database\n"), found.out);
    assert.ok(found.out.includes("\n\nq/pending.sql:1:16 - warning: MySQL reads every row of calls: no index serves its filter on status\n"), found.out);
    assert.ok(found.out.endsWith("\n\nFound 1 warning in q/pending.sql:1\n"), found.out);
  } finally {
    await own.drop();
  }
});

test("lint reads MySQL's plan, and reports a full scan only where no index MySQL could use starts with the condition's column", { skip: mysqlLive }, async () => {
  const own = await mysqlDatabase("reylo_lint", "create table workspaces (id bigint primary key, name varchar(100) not null); create table calls (id bigint primary key, workspace_id bigint not null, status varchar(20) not null, at datetime not null, index (workspace_id, at))");
  try {
    const root = project(own.url);
    const found = lint(root, ["q"]);
    assert.equal(found.status, 1, found.err);
    assert.equal(found.out, MISSING("MySQL", "on status", "on name"));
  } finally {
    await own.drop();
  }
});
