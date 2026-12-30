// `reylo analyze`, the native binary's own command line: each statement's type descriptor
// (spec/index.ts), from the database the project names as the type check finds it, as JSON (laid
// out in a terminal, one line per statement otherwise) or YAML, or its TypeScript types or Rust module.
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { Ajv2020 } from "ajv/dist/2020.js";
import type { StatementDescriptor } from "../spec/index.ts";
import { nativeBinary } from "../src/native.ts";
import { mysqlDatabase, mysqlLive, pgLive, postgresDatabase } from "./helpers.ts";

type Line = StatementDescriptor & { file?: string };

// The format's JSON Schema (spec/typedefs.schema.json), whose `$id` is the URL every line printed
// names in `$schema`, and which every line printed is held to.
const schema = JSON.parse(readFileSync(new URL("../spec/typedefs.schema.json", import.meta.url), "utf8"));
const SCHEMA: string = schema.$id;
const ajv = new Ajv2020({ strict: false, allErrors: true });
const valid = ajv.compile(schema);

/** The environment a run inherits: the developer's own, but for a connection or project file of theirs. */
const inherited = () => Object.fromEntries(Object.entries(process.env).filter(([name]) => name !== "DATABASE_URL" && name !== "REYLO_CONFIG"));

// A validator that refuses a schema with a keyword or a format it doesn't know, as a tool that reads a descriptor's may be: it knows JSON Schema's formats and the integers' of the OpenAPI registry.
const strict = new Ajv2020({ strict: true, allErrors: true });
for (const format of ["date-time", "date", "time", "duration", "email", "hostname", "ipv4", "ipv6", "uri", "uuid", "regex", "int32", "int64", "uint32", "uint64"]) strict.addFormat(format, true);
/** Each JSON Schema a descriptor carries, a JSON column's or a JSON parameter's, wherever its type stands. */
const schemasIn = (v: unknown): object[] => (typeof v !== "object" || v === null ? [] : [...("kind" in v && v.kind === "json" && "schema" in v ? [v.schema as object] : []), ...Object.values(v).flatMap(schemasIn)]);

/** `reylo analyze --format json` run in `cwd`, with no connection of the developer's own in its environment; each line it prints names the format's version and validates against its schema, and each JSON Schema in it is one a strict validator takes. */
function analyzeIn(cwd: string, args: string[], env: Record<string, string> = {}, input?: string) {
  const run = spawnSync(nativeBinary(), ["analyze", "--format", "json", ...args], { cwd, env: { ...inherited(), ...env }, input, encoding: "utf8" });
  const lines = run.stdout.split("\n").filter(Boolean).map((l) => JSON.parse(l) as Line);
  for (const line of lines) {
    assert.equal(line.$schema, SCHEMA);
    assert.ok(valid(line), `${JSON.stringify(line)}: ${ajv.errorsText(valid.errors)}`);
    for (const each of schemasIn([line.params, line.result])) strict.compile(each);
  }
  return { status: run.status, lines, stderr: run.stderr };
}

/** A package whose `.env` names a SQLite database of one table, with `files` written into it. */
function project(files: Record<string, string>): string {
  const root = mkdtempSync(join(tmpdir(), "reylo-analyze-cli-"));
  writeFileSync(join(root, "package.json"), "{}");
  writeFileSync(join(root, ".env"), "DATABASE_URL=file:./app.db\n");
  const db = new DatabaseSync(join(root, "app.db"));
  db.exec("create table users (id integer primary key, name text not null, email text)");
  db.close();
  for (const [name, text] of Object.entries(files)) {
    mkdirSync(join(root, name, ".."), { recursive: true });
    writeFileSync(join(root, name), text);
  }
  return root;
}

test("analyze prints each .sql file's descriptor under a directory, and exits 1 when one has a diagnostic", () => {
  const root = project({
    "q/get_user.sql": "-- One user, by id\nselect id, name from users where id = :id\n",
    "q/broken.sql": "select nope from users\n",
    "q/node_modules/dep/skip.sql": "select 1\n",
    "q/.hidden/skip.sql": "select 1\n",
  });
  const { status, lines, stderr } = analyzeIn(root, ["q"]);
  assert.equal(status, 1, stderr);
  assert.deepEqual(lines.map((l) => l.file), ["q/broken.sql", "q/get_user.sql"]);
  const [broken, user] = lines as [Line, Line];
  assert.equal(user.dialect.name, "sqlite");
  assert.match(user.dialect.version, /^3\.\d+\.\d+$/);
  assert.deepEqual({ kind: user.kind, comment: user.comment, params: user.params, cardinality: user.result.cardinality, diagnostics: user.diagnostics }, { kind: "select", comment: "One user, by id", params: [{ name: "id", type: { kind: "integer", bits: 64 } }], cardinality: "at_most_one", diagnostics: [] });
  assert.deepEqual(user.result.columns.map((c) => c.name), ["id", "name"]);
  // A diagnostic's place is in UTF-16 units of the statement as written.
  assert.deepEqual(broken.diagnostics.map((d) => [d.message, "select nope from users\n".slice(d.start, d.end)]), [["no such column: nope", "nope"]]);
});

test("analyze prints one line of JSON per statement by default where its output is no terminal, and each diagnostic on standard error as tsc prints one", () => {
  const root = project({ "q/a.sql": "-- Names, by id.\nselect name from users where id = :id\n", "q/b.sql": "select id,\n  nope from users\n" });
  const run = spawnSync(nativeBinary(), ["analyze", "q"], { cwd: root, env: inherited(), encoding: "utf8" });
  assert.equal(run.status, 1, run.stderr);
  const lines = run.stdout.split("\n");
  assert.equal(lines.length, 3, run.stdout);
  assert.equal(lines[2], "");
  assert.deepEqual(lines.slice(0, 2).map((l) => JSON.parse(l) as Line).map((l) => [l.file, l.diagnostics.length]), [["q/a.sql", 0], ["q/b.sql", 1]]);
  // The same lines as --format json prints, which hold to the schema.
  assert.equal(spawnSync(nativeBinary(), ["analyze", "--format=json", "q"], { cwd: root, env: inherited(), encoding: "utf8" }).stdout, run.stdout);
  assert.equal(run.stderr, "q/b.sql:2:3 - error: no such column: nope\n\n2   nope from users\n    ~~~~\n");
  const toml = spawnSync(nativeBinary(), ["analyze", "--format", "toml", "--sql", "select 1"], { cwd: root, env: inherited(), encoding: "utf8" });
  assert.equal(toml.status, 2);
  assert.match(toml.stderr, /^reylo analyze: --format takes json, yaml, typescript or rust, not toml\n/);
});

test("analyze lays its JSON out in a terminal, each object on one line where it fits, a blank line between two statements", { skip: process.platform === "win32" && "Windows has no script(1) to give the run a terminal" }, () => {
  const root = project({ "q/a.sql": "select name from users where id = :id\n", "q/b.sql": "select email from users\n" });
  // script(1) runs the command on a pseudo-terminal: BSD's takes the command after the file, util-linux's with -c.
  const command = [nativeBinary(), "analyze", "q"];
  const run = process.platform === "darwin" ? spawnSync("script", ["-q", "/dev/null", ...command], { cwd: root, env: inherited(), encoding: "utf8" }) : spawnSync("script", ["-qec", command.map((a) => `'${a}'`).join(" "), "/dev/null"], { cwd: root, env: inherited(), encoding: "utf8" });
  assert.equal(run.status, 0, run.stderr);
  const text = run.stdout.replaceAll("\r\n", "\n");
  const [a, b] = text.split("\n\n") as [string, string];
  assert.deepEqual([JSON.parse(a).file, JSON.parse(b).file], ["q/a.sql", "q/b.sql"]);
  assert.ok(a.startsWith(`{\n  "file": "q/a.sql",\n  "$schema": "${SCHEMA}",\n  "dialect": { "name": "sqlite", "version": "3.`), a);
  assert.match(a, /\n  "params": \[\{ "name": "id", "type": \{ "kind": "integer", "bits": 64 \} \}\],\n/);
  assert.ok(text.split("\n").every((line) => line.length <= 80), text);
});

test("analyze prints a YAML document per statement with --format yaml", () => {
  const root = project({ "q/a.sql": "-- Names, by id.\nselect name from users where id = :id\n", "q/b.sql": "select id,\n  nope from users\n" });
  const run = spawnSync(nativeBinary(), ["analyze", "--format", "yaml", "q"], { cwd: root, env: inherited(), encoding: "utf8" });
  assert.equal(run.status, 1, run.stderr);
  const [a, b] = run.stdout.split("\n---\n") as [string, string];
  assert.ok(a.startsWith(`file: q/a.sql\n$schema: ${SCHEMA}\ndialect: { name: sqlite, version: "3.`), a);
  // A statement of several lines is a literal block, a comment of one line plain, and a type on its own line.
  assert.match(a, /\nsql: \|\n  -- Names, by id\.\n  select name from users where id = \S+\nkind: select\ncomment: Names, by id\.\nparams:\n  - name: id\n    type: \{ kind: integer, bits: 64 \}\n/);
  assert.match(a, /\ndiagnostics: \[\]$/);
  assert.ok(b.startsWith("file: q/b.sql\n") && b.includes('\ndiagnostics:\n  - { message: "no such column: nope", '), b);
});

test("analyze prints each statement's parameters and what .run() resolves to with --format typescript, by the project's codecs", () => {
  const root = project({ "q/get_user.sql": "select id, name, email from users where id = :id\n", "q/count.sql": "select count(*) as n from users\n", "q/broken.sql": "select nope from users\n" });
  const run = spawnSync(nativeBinary(), ["analyze", "--format", "typescript", "q"], { cwd: root, env: inherited(), encoding: "utf8" });
  assert.equal(run.status, 1, run.stderr);
  assert.equal(
    run.stdout,
    [
      "// q/broken.sql\ntype Params = unknown;\ntype Returns = unknown;\n",
      "// q/count.sql\ntype Returns = { n: number };\n",
      '// q/get_user.sql\ntype Id<T, K extends string> = T & { readonly "~reylo:id"?: K };\ntype Params = { id: Id<number, "main.users.id"> };\ntype Returns = { id: Id<number, "main.users.id">; name: string; email: string | null } | null;\n',
    ].join("\n"),
  );
  new DatabaseSync(join(root, "app.db")).exec("create table docs (body blob not null, at datetime not null)");
  writeFileSync(join(root, ".reylo.yaml"), "js:\n  codecs:\n    bytes: string\n    datetime: Temporal.PlainDateTime\n");
  const coded = spawnSync(nativeBinary(), ["analyze", "--format", "typescript", "--sql", "select body, at from docs"], { cwd: root, env: inherited(), encoding: "utf8" });
  assert.equal(coded.status, 0, coded.stderr);
  // A column declared DATETIME may hold Unix time, which SQLite does not refuse, so it takes no date's codec.
  assert.equal(coded.stdout, "type Returns = { body: string; at: number | string }[];\n");
  // A column of no name and no type is still a result of its cardinality, as .run() resolves it.
  new DatabaseSync(join(root, "app.db")).exec("create table anys (v any) strict");
  const value = spawnSync(nativeBinary(), ["analyze", "--format", "typescript", "--sql", "select coalesce(v, 0) from anys"], { cwd: root, env: inherited(), encoding: "utf8" });
  assert.equal(value.status, 0, value.stderr);
  assert.equal(value.stdout, "type Returns = unknown[];\n");
});

test("analyze prints each statement's Rust module for sqlx with --format rust", () => {
  const root = project({ "q/get_user.sql": "select id, name from users where id = :id\n", "q/positional.sql": "select name from users where id = ?\n" });
  const run = spawnSync(nativeBinary(), ["analyze", "--format", "rust", "q"], { cwd: root, env: inherited(), encoding: "utf8" });
  assert.equal(run.status, 1, run.stderr);
  assert.ok(run.stdout.startsWith("// q/get_user.sql\n"), run.stdout);
  assert.match(run.stdout, /pub struct Row \{[^}]*\bpub id: i64,[^}]*\bpub name: String,/);
  assert.doesNotMatch(run.stdout, /positional/);
  assert.match(run.stderr, /^q\/positional\.sql: name each parameter/m);
});

test("analyze --format rust refuses a database sqlx has no driver for, before it connects", () => {
  const root = project({});
  // Nothing answers on port 1: the refusal comes before any connection.
  for (const [url, title] of [["sqlserver://sa:x@127.0.0.1:1/app", "SQL Server"], ["clickhouse+http://127.0.0.1:1/app", "ClickHouse"]] as const) {
    const run = spawnSync(nativeBinary(), ["analyze", "--format", "rust", "--sql", "select 1", "--url", url], { cwd: root, env: inherited(), encoding: "utf8" });
    assert.equal(run.status, 2, run.stderr);
    assert.equal(run.stdout, "");
    assert.equal(run.stderr, `reylo analyze: Cannot print a Rust module for ${title}: the Rust crate runs its queries on sqlx, which has no ${title} driver. Its types print with --format typescript.\n`);
  }
});

test("analyze reads a statement from --sql or standard input, and a file from a subdirectory finds the package's project", () => {
  const root = project({ "q/get_user.sql": "select name from users where id = :id\n" });
  const sql = analyzeIn(root, ["--sql", "select count(*) as n from users"]);
  assert.equal(sql.status, 0, sql.stderr);
  assert.equal(sql.lines[0]!.file, undefined);
  assert.equal(sql.lines[0]!.result.cardinality, "one");
  const stdin = analyzeIn(root, ["-"], {}, "select email from users");
  assert.deepEqual(stdin.lines.map((l) => [l.result.columns[0]!.name, l.result.columns[0]!.nullable]), [["email", true]]);
  const nested = analyzeIn(join(root, "q"), ["get_user.sql"]);
  assert.equal(nested.status, 0, nested.stderr);
  assert.deepEqual(nested.lines.map((l) => l.result.cardinality), ["at_most_one"]);
});

test("analyze reads a file saved with a byte order mark as the statement after it, at the places an editor shows", () => {
  const statement = "-- Every user.\nselect id, name from users\n";
  const root = project({ "q/marked.sql": `\uFEFF${statement}`, "q/plain.sql": statement, "q/misspelled.sql": "\uFEFFselect nope from users\n" });
  const both = analyzeIn(root, ["q/marked.sql", "q/plain.sql"]);
  assert.equal(both.status, 0, both.stderr);
  const [marked, plain] = both.lines as [Line, Line];
  assert.deepEqual({ ...marked, file: "" }, { ...plain, file: "" });
  assert.equal(marked.comment, "Every user.");
  const misspelled = analyzeIn(root, ["q/misspelled.sql"]);
  assert.equal(misspelled.status, 1);
  assert.equal(misspelled.stderr, "q/misspelled.sql:1:8 - error: no such column: nope\n\n1 select nope from users\n         ~~~~\n");
});

test("analyze refuses a file that holds no statement, only comments and semicolons, as it refuses one of several", () => {
  const root = project({ "q/empty.sql": "", "q/later.sql": "-- Every user, later.\n", "q/semicolons.sql": "/* later */ ;\n;\n", "q/one.sql": "-- Every user.\nselect id from users;\n" });
  const { status, lines, stderr } = analyzeIn(root, ["q"]);
  assert.equal(status, 1);
  const none = "A typed .sql file holds one statement and this one holds none: it is empty, or only comments and semicolons.";
  assert.deepEqual(lines.map((l) => [l.file, l.diagnostics.map((d) => d.message), l.result.columns.length]), [["q/empty.sql", [none], 0], ["q/later.sql", [none], 0], ["q/one.sql", [], 1], ["q/semicolons.sql", [none], 0]]);
  assert.match(stderr, new RegExp(`^q/empty\\.sql:1:1 - error: ${none.replaceAll(".", "\\.")}\n`));
});

test("analyze reads a workspace package's file with that package's project, as the type check does, from the workspace's root", () => {
  const root = project({ "q/get_user.sql": "select name from users where id = :id\n", "packages/app/q/members.sql": "select id, photo from members\n" });
  writeFileSync(join(root, "package.json"), JSON.stringify({ private: true, workspaces: ["packages/*"] }));
  writeFileSync(join(root, ".reylo.yaml"), "");
  const app = join(root, "packages/app");
  writeFileSync(join(app, "package.json"), "{}");
  writeFileSync(join(app, ".reylo.yaml"), "direct_url: sqlite:./members.db\njs:\n  codecs:\n    bytes: string\n");
  const db = new DatabaseSync(join(app, "members.db"));
  db.exec("create table members (id integer primary key, photo blob not null)");
  db.close();
  const typed = (args: string[], env: Record<string, string> = {}) => spawnSync(nativeBinary(), ["analyze", "--format", "typescript", ...args], { cwd: root, env: { ...inherited(), ...env }, encoding: "utf8" });
  const fromRoot = typed(["packages", "q"]);
  assert.equal(fromRoot.status, 0, fromRoot.stderr);
  const id = 'type Id<T, K extends string> = T & { readonly "~reylo:id"?: K };\n';
  assert.equal(fromRoot.stdout, `// packages/app/q/members.sql\n${id}type Returns = { id: Id<number, "main.members.id">; photo: string }[];\n\n// q/get_user.sql\n${id}type Params = { id: Id<number, "main.users.id"> };\ntype Returns = { name: string } | null;\n`);
  assert.equal(spawnSync(nativeBinary(), ["analyze", "--format", "typescript", "q/members.sql"], { cwd: app, env: inherited(), encoding: "utf8" }).stdout, `${id}type Returns = { id: Id<number, "main.members.id">; photo: string }[];\n`);
  // A statement of no file takes the working directory's project, and REYLO_CONFIG names one for every statement.
  assert.match(typed(["--sql", "select id from members"]).stderr, /no such table: members/);
  assert.match(typed(["packages/app/q/members.sql"], { REYLO_CONFIG: ".reylo.yaml" }).stderr, /no such table: members/);
  const lint = spawnSync(nativeBinary(), ["lint", "q", "packages"], { cwd: root, env: inherited(), encoding: "utf8" });
  assert.equal(lint.status, 0, lint.stdout + lint.stderr);
  assert.match(lint.stdout, /No errors or missing indexes in 2 statements/);
});

test("each command reads a folder's own project file, and says how to read the app's .env where a variable is missing", () => {
  const root = project({ "q/get_user.sql": "select name from users where id = :id\n", "src/archive/.reylo.yaml": "direct_url: ${ARCHIVE_URL}\nenv: [../../.env]\n", "src/archive/members.sql": "select id from members\n" });
  writeFileSync(join(root, ".env"), "DATABASE_URL=file:./app.db\nARCHIVE_URL=file:./archive.db\n");
  const archive = join(root, "src/archive");
  const db = new DatabaseSync(join(archive, "archive.db"));
  db.exec("create table members (id text primary key not null)");
  db.close();
  const run = (cwd: string, ...args: string[]) => spawnSync(nativeBinary(), args, { cwd, env: inherited(), encoding: "utf8" });
  const typed = run(root, "analyze", "--format", "typescript", "src", "q");
  assert.equal(typed.status, 0, typed.stderr);
  assert.match(typed.stdout, /members\.sql\n[^]*id: Id<string, "main\.members\.id">[^]*get_user\.sql/);
  assert.match(run(archive, "run", "select count(*) as n from members").stdout, /0/);
  writeFileSync(join(archive, ".reylo.yaml"), "direct_url: ${ARCHIVE_URL}\n");
  const hint = ".reylo.yaml: \"direct_url\" names ${ARCHIVE_URL}, which neither the environment nor .env.local nor .env sets. To read ../../.env, set env: [../../.env] in .reylo.yaml.";
  for (const args of [["analyze", "members.sql"], ["migrate", "status"], ["run", "select 1"]]) {
    const { status, stderr } = run(archive, ...args);
    assert.notEqual(status, 0, args.join(" "));
    assert.ok(stderr.includes(hint), `${args.join(" ")}: ${stderr}`);
  }
});

test("analyze names each statement's file only when it reads several", () => {
  const root = project({ "q/a.sql": "select name from users\n", "q/b.sql": "select nope from users\n", "one/c.sql": "select email from users\n" });
  // One file, named or the only one under a directory, prints its descriptor alone.
  assert.deepEqual(analyzeIn(root, ["q/a.sql"]).lines.map((l) => l.file), [undefined]);
  assert.deepEqual(analyzeIn(root, ["one"]).lines.map((l) => l.file), [undefined]);
  const yaml = spawnSync(nativeBinary(), ["analyze", "--format", "yaml", "q/b.sql"], { cwd: root, env: inherited(), encoding: "utf8" });
  assert.ok(yaml.stdout.startsWith(`$schema: ${SCHEMA}\n`), yaml.stdout);
  // A diagnostic on standard error names its file either way.
  assert.ok(yaml.stderr.startsWith("q/b.sql:1:8 - error: no such column: nope\n"), yaml.stderr);
  // Several, by a directory, a glob or a list, each name theirs.
  assert.deepEqual(analyzeIn(root, ["q"]).lines.map((l) => l.file), ["q/a.sql", "q/b.sql"]);
  assert.deepEqual(analyzeIn(root, ["*/*.sql"]).lines.map((l) => l.file).sort(), ["one/c.sql", "q/a.sql", "q/b.sql"]);
  assert.deepEqual(analyzeIn(root, ["q/a.sql", "one/c.sql"]).lines.map((l) => l.file), ["q/a.sql", "one/c.sql"]);
  assert.deepEqual(analyzeIn(root, ["--sql", "select 1 as one", "one/c.sql"]).lines.map((l) => l.file), [undefined, "one/c.sql"]);
});

test("analyze holds a parameter nothing types to the project's allow_untyped_params, as the type check does", () => {
  const root = project({});
  const strict = analyzeIn(root, ["--sql", "select :x as x"]);
  assert.equal(strict.status, 1);
  assert.deepEqual(strict.lines[0]!.diagnostics.map((d) => [d.message, d.start, d.end]), [["Nothing in the statement gives the parameter :x a type; cast it, as in :x::text, or set allow_untyped_params: true in .reylo.yaml.", 7, 9]]);
  writeFileSync(join(root, ".reylo.yaml"), "allow_untyped_params: true\n");
  const lax = analyzeIn(root, ["--sql", "select :x as x"]);
  assert.equal(lax.status, 0, lax.stderr);
  assert.deepEqual(lax.lines[0]!.params, [{ name: "x", type: { kind: "unknown" } }]);
});

test("analyze takes the project's direct_url and --url, and says what it cannot analyze", { skip: process.platform === "win32" && "its command is written for a POSIX shell" }, () => {
  const root = project({});
  new DatabaseSync(join(root, "other.db")).exec("create table things (label text not null)");
  writeFileSync(join(root, ".reylo.yaml"), 'direct_url: "$(echo file:./other.db)"\n');
  const own = analyzeIn(root, ["--sql", "select label from things"]);
  assert.equal(own.status, 0, own.stderr);
  assert.deepEqual(own.lines[0]!.result.columns.map((c) => c.name), ["label"]);
  const given = analyzeIn(root, ["--sql", "select name from users", "--url", "file:./app.db"]);
  assert.equal(given.status, 0, given.stderr);
  const other = analyzeIn(root, ["--sql", "select 1", "--url", "http://localhost/app"]);
  assert.equal(other.status, 2);
  assert.match(other.stderr, /^reylo analyze: Cannot tell the database from the URL/);
  const bare = mkdtempSync(join(tmpdir(), "reylo-analyze-cli-"));
  writeFileSync(join(bare, "package.json"), "{}");
  const none = analyzeIn(bare, ["--sql", "select 1"]);
  assert.equal(none.status, 2);
  assert.match(none.stderr, /No database URL: set DATABASE_URL in the environment, \.env\.local or \.env, or "direct_url" in \.reylo\.yaml\./);
  assert.match(analyzeIn(root, []).stderr, /name a \.sql file, a directory, - for standard input, or --sql/);
});

test("analyze prints a statement the engine cannot analyze as its line with one diagnostic, and goes on to the next file", () => {
  const broken = "insert into tally (value) values (1)\n";
  const root = project({ "q/a.sql": "select id from users\n", "q/b.sql": broken, "q/c.sql": "select name from users\n" });
  // A view over a table-valued function the database's own SQLite lacks, written through a
  // trigger: the engine reads the view, and the catalog query that reads the columns of what the
  // statement writes fails on the database.
  const db = new DatabaseSync(join(root, "app.db"));
  db.exec("create view tally as select value from carray(1, 2, 'int32')");
  db.exec("create trigger tally_insert instead of insert on tally begin select 1; end");
  db.close();
  const { status, lines, stderr } = analyzeIn(root, ["q"]);
  assert.equal(status, 1, stderr);
  assert.deepEqual(lines.map((l) => [l.file, l.diagnostics.length]), [["q/a.sql", 0], ["q/b.sql", 1], ["q/c.sql", 0]]);
  const line = lines[1]!;
  assert.deepEqual({ sql: line.sql, kind: line.kind, params: line.params, columns: line.result.columns, cardinality: line.result.cardinality }, { sql: broken, kind: undefined, params: [], columns: [], cardinality: "many" });
  const [diagnostic] = line.diagnostics as [Line["diagnostics"][number]];
  assert.match(diagnostic.message, /carray/);
  assert.deepEqual([diagnostic.start, diagnostic.end, diagnostic.code], [0, broken.length, undefined]);
});

test("analyze warns on standard error of a table a statement reads whole where an index could narrow it, and still exits 0", () => {
  const root = project({ "q/by_name.sql": "select id from users where name = :name\n", "q/by_id.sql": "select name from users where id = :id\n" });
  const run = spawnSync(nativeBinary(), ["analyze", "q"], { cwd: root, env: inherited(), encoding: "utf8" });
  assert.equal(run.status, 0, run.stderr);
  assert.equal(run.stdout.split("\n").filter(Boolean).length, 2);
  assert.equal(run.stderr, ["q/by_name.sql:1:16 - warning: SQLite reads every row of users: no index serves its filter on name", "", "1 select id from users where name = :name", "                 ~~~~~", ""].join("\n"));
});

test("analyze reads a relative SQLite path in --url from the working directory, and the project's from its root", () => {
  const root = project({});
  mkdirSync(join(root, "sub"));
  new DatabaseSync(join(root, "sub", "x.db")).exec("create table things (label text not null)");
  const given = analyzeIn(join(root, "sub"), ["--sql", "select label from things", "--url", "file:./x.db"]);
  assert.equal(given.status, 0, given.stderr);
  assert.deepEqual(given.lines[0]!.result.columns.map((c) => c.name), ["label"]);
  // The project's DATABASE_URL, file:./app.db, is the root's app.db from the subdirectory too.
  const own = analyzeIn(join(root, "sub"), ["--sql", "select name from users"]);
  assert.equal(own.status, 0, own.stderr);
  assert.deepEqual(own.lines[0]!.result.columns.map((c) => c.name), ["name"]);
});

test("analyze names each file and where the URL came from as the type check does, from any directory", () => {
  const root = project({ "q/get_user.sql": "select id from users\n" });
  // A variable nothing sets, run from a subdirectory: each file named from there.
  writeFileSync(join(root, ".reylo.yaml"), "direct_url: file:./${NOPE}.db\nenv: [config/.env, .env]\n");
  const unset = analyzeIn(join(root, "q"), ["get_user.sql"]);
  assert.equal(unset.status, 2);
  assert.equal(unset.stderr, 'reylo analyze: ../.reylo.yaml: "direct_url" names ${NOPE}, which neither the environment nor ../config/.env nor ../.env sets.\n');
  // A URL whose scheme reylo does not read: where it came from, never the URL itself.
  const unread = /^reylo analyze: Cannot tell the database from the URL \((.*)\): reylo reads postgres:\/\//;
  writeFileSync(join(root, ".reylo.yaml"), "direct_url: ftp://u:${DB_PASSWORD}@h/db\nenv: [secrets.env]\n");
  writeFileSync(join(root, "secrets.env"), "DB_PASSWORD=pw\n");
  assert.equal(unread.exec(analyzeIn(root, ["--sql", "select 1"]).stderr)?.[1], '"direct_url" in .reylo.yaml, DB_PASSWORD in secrets.env');
  rmSync(join(root, ".reylo.yaml"));
  assert.equal(unread.exec(analyzeIn(root, ["--sql", "select 1"], { DATABASE_URL: "ftp://h/db" }).stderr)?.[1], "DATABASE_URL in the environment");
  writeFileSync(join(root, ".env"), "DATABASE_URL=ftp://h/db\n");
  assert.equal(unread.exec(analyzeIn(root, ["--sql", "select 1"]).stderr)?.[1], "DATABASE_URL in .env");
  // An empty REYLO_CONFIG names no file, so two beside the package are still one too many.
  writeFileSync(join(root, ".env"), "DATABASE_URL=file:./app.db\n");
  writeFileSync(join(root, ".reylo.yaml"), "allow_untyped_params: true\n");
  writeFileSync(join(root, ".reylo.yml"), "allow_untyped_params: true\n");
  assert.equal(analyzeIn(root, ["--sql", "select 1"], { REYLO_CONFIG: "" }).stderr, "reylo analyze: .reylo.yaml and .reylo.yml are both project files; keep one.\n");
  assert.equal(analyzeIn(root, ["--sql", "select 1"], { REYLO_CONFIG: "missing.yaml" }).stderr, "reylo analyze: Cannot read missing.yaml: it does not exist.\n");
  // A directory is named as one, which Windows refuses to open as access denied.
  mkdirSync(join(root, "conf"));
  assert.equal(analyzeIn(root, ["--sql", "select 1"], { REYLO_CONFIG: "conf" }).stderr, "reylo analyze: Cannot read conf: it is a directory.\n");
});

test("analyze names a file: URL Node reads as no file, and where it came from", { skip: process.platform === "win32" && "Windows reads a URL's host as a share" }, () => {
  const root = project({});
  writeFileSync(join(root, ".env"), "DATABASE_URL=file://db.example/app.db\n");
  const own = analyzeIn(root, ["--sql", "select 1"]);
  assert.equal(own.status, 2);
  assert.equal(own.stderr, "reylo analyze: Cannot read the SQLite URL file://db.example/app.db (DATABASE_URL in .env): its host must be localhost or empty, not db.example.\n");
  assert.equal(analyzeIn(root, ["--sql", "select 1", "--url", "file:///var/a%2Fb.db"]).stderr, "reylo analyze: Cannot read the SQLite URL file:///var/a%2Fb.db (--url): its path encodes a separator.\n");
});

test("analyze reads an environment variable that is not UTF-8 as Node does, rather than stopping", { skip: process.platform === "win32" && "its variable is set by a POSIX shell" }, () => {
  const root = project({});
  const run = spawnSync("/bin/sh", ["-c", `export NOT_UTF8="$(printf '\\377')"; exec "$0" analyze --format json --sql "select id from users"`, nativeBinary()], { cwd: root, env: inherited(), encoding: "utf8" });
  assert.equal(run.status, 0, run.stderr);
  assert.equal(((JSON.parse(run.stdout) as Line).result).columns[0]!.name, "id");
});

test("analyze reads a Postgres statement over its own connection, the server's version beside it", { skip: pgLive }, async () => {
  const own = await postgresDatabase("reylo_analyze_cli", "create table users (id int4 primary key, name text not null)");
  try {
    const root = project({});
    const { status, lines, stderr } = analyzeIn(root, ["--url", own.url, "--sql", "select id, name from users where id = :id"]);
    assert.equal(status, 0, stderr);
    const [line] = lines as [Line];
    assert.equal(line.dialect.name, "postgres");
    assert.match(line.dialect.version, /^\d+(\.\d+)?$/);
    assert.equal(line.sql, "select id, name from users where id = $1");
    assert.deepEqual(line.params, [{ name: "id", type: { kind: "integer", bits: 32, label: "int4" } }]);
    assert.deepEqual(line.result.columns.map((c) => [c.name, c.type.kind, c.nullable ?? false]), [["id", "integer", false], ["name", "string", false]]);
    assert.equal(line.result.cardinality, "at_most_one");
  } finally {
    await own.drop();
  }
});

test("analyze describes a document a statement builds by the types written into it, each its column's, and by no JSON Schema", () => {
  const { status, lines: [line], stderr } = analyzeIn(project({}), ["--sql", "select id, json_object('id', id, 'name', name, 'email', email, 'long', id > 5) as doc from users"]);
  assert.equal(status, 0, stderr);
  const [id, doc] = line!.result.columns;
  // SQLite refuses a BLOB inside JSON, so what a TEXT column has there is its text alone.
  const text = { kind: "string", encoding: "UTF-8", ill_formed: true, label: "TEXT" };
  const fields = [{ name: "id", type: id!.type }, { name: "name", type: text }, { name: "email", nullable: true, type: text }, { name: "long", type: { kind: "boolean" } }];
  assert.deepEqual(doc, { name: "doc", type: { kind: "json_encoded", value: { type: { kind: "struct", fields } } } });
  assert.deepEqual(schemasIn(line), []);
});

test("Postgres: an enum the database names has every label in a descriptor, whichever a where leaves, and the type check's result has those left", { skip: pgLive }, async () => {
  const own = await postgresDatabase("reylo_analyze_enum", "create type stage as enum ('open', 'paid', 'void'); create table invoices (id int4 primary key, stage stage not null, note text not null check (note in ('a', 'b', 'c')))");
  try {
    const root = project({});
    const sql = "select stage, note, jsonb_build_object('kind', stage) as whole, case when stage <> 'open' and stage <> 'void' then jsonb_build_object('kind', stage) end as built from invoices where stage = 'paid' and note = 'a' and stage = :stage";
    const { lines, stderr } = analyzeIn(root, ["--url", own.url, "--sql", sql]);
    const [line] = lines as [Line];
    const named = { kind: "enum", type: { kind: "string" }, values: ["open", "paid", "void"].map((value) => ({ value })), label: "public.stage" };
    assert.deepEqual(line.params[0]!.type, named, stderr);
    assert.deepEqual(line.result.columns[0]!.type, named);
    assert.equal(line.result.columns[1]!.type.kind, "literal");
    const typed = spawnSync(nativeBinary(), ["analyze", "--url", own.url, "--format", "typescript", "--sql", sql], { cwd: root, env: inherited(), encoding: "utf8" });
    assert.match(typed.stdout, /stage: "paid"/, typed.stderr);
    assert.match(typed.stdout, /whole: \{ kind: "open" \| "paid" \| "void" \};/);
    assert.match(typed.stdout, /built: \{ kind: "paid" \} \| null/);
  } finally {
    await own.drop();
  }
});

test("Postgres: analyze reads a file saved with a byte order mark, and refuses one that holds no statement", { skip: pgLive }, async () => {
  const own = await postgresDatabase("reylo_analyze_cli_marked", "create table users (id int4 primary key, name text not null)");
  try {
    const root = project({ "q/marked.sql": "\uFEFFselect id, name from users where id = :id\n", "q/later.sql": "-- Every user, later.\n;\n" });
    const { lines } = analyzeIn(root, ["--url", own.url, "q"]);
    assert.deepEqual(lines.map((l) => [l.file, l.diagnostics.map((d) => d.message), l.result.columns.map((c) => c.name)]), [["q/later.sql", ["A typed .sql file holds one statement and this one holds none: it is empty, or only comments and semicolons."], []], ["q/marked.sql", [], ["id", "name"]]]);
  } finally {
    await own.drop();
  }
});

test("analyze --format rust reads each file's types from the features of its own crate's reylo, as reylo generate does", { skip: pgLive }, async () => {
  const own = await postgresDatabase("reylo_analyze_cli_rust");
  try {
    // A virtual workspace, whose one member turns on reylo's uuid feature.
    const root = project({
      "Cargo.toml": '[workspace]\nmembers = ["app"]\nresolver = "2"\n',
      "app/Cargo.toml": '[package]\nname = "app"\nversion = "0.1.0"\nedition = "2021"\n\n[dependencies]\nreylo = { version = "0.8", features = ["uuid"] }\n',
      "app/src/lib.rs": "",
      "app/src/get.sql": "select gen_random_uuid() as id\n",
    });
    const rust = (args: string[]) => spawnSync(nativeBinary(), ["analyze", "--format", "rust", "--url", own.url, ...args], { cwd: root, env: inherited(), encoding: "utf8" });
    const file = rust(["app/src/get.sql"]);
    assert.equal(file.status, 0, file.stderr);
    assert.match(file.stdout, /\bpub id: [^,\n]*\bUuid\b/);
    // A statement of no file takes the working directory's crate, here the workspace, which has no reylo.
    const statement = rust(["--sql", "select gen_random_uuid() as id"]);
    assert.equal(statement.status, 1, statement.stdout);
    assert.match(statement.stderr, /uuid/);
  } finally {
    await own.drop();
  }
});

test("analyze reads a MySQL statement over its own connection, the server's version beside it", { skip: mysqlLive }, async () => {
  const own = await mysqlDatabase("reylo_analyze_cli", "create table users (id int primary key, name varchar(40) not null)");
  try {
    const root = project({});
    const { status, lines, stderr } = analyzeIn(root, ["--url", own.url, "--sql", "select id, name from users where id = :id"]);
    assert.equal(status, 0, stderr);
    const [line] = lines as [Line];
    assert.equal(line.dialect.name, "mysql");
    assert.match(line.dialect.version, /^\d+\.\d+\.\d+/);
    assert.equal(line.sql, "select id, name from users where id = ?");
    assert.deepEqual(line.result.columns.map((c) => [c.name, c.type.kind, c.nullable ?? false]), [["id", "integer", false], ["name", "string", false]]);
    assert.equal(line.result.cardinality, "at_most_one");
  } finally {
    await own.drop();
  }
});
