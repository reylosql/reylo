// The `reylo` command, src/cli.ts: the native binary run with the command's arguments, standard
// streams and exit code, and `reylo play`, which runs in JavaScript.
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { nativeBinary } from "../src/native.ts";
import type { TableType } from "../spec/index.ts";

const CLI = join(import.meta.dirname, "..", "src", "cli.ts");
const VERSION = (JSON.parse(readFileSync(join(import.meta.dirname, "..", "package.json"), "utf8")) as { version: string }).version;
// A child's environment is PATH alone, and REYLO_ENGINE_PATH where it names the engine, as on CI; without it, the child takes this checkout's cargo build.
const ENV = { PATH: process.env.PATH, ...(process.env.REYLO_ENGINE_PATH ? { REYLO_ENGINE_PATH: process.env.REYLO_ENGINE_PATH } : {}) };

function reylo(cwd: string, args: string[], options: { env?: Record<string, string>; input?: string } = {}) {
  const r = spawnSync(process.execPath, [CLI, ...args], { cwd, encoding: "utf8", input: options.input, env: { ...ENV, ...options.env } });
  return { status: r.status, out: r.stdout, err: r.stderr };
}

/** A package whose `.env` names a SQLite database of one table. */
function project(): string {
  const root = mkdtempSync(join(tmpdir(), "reylo-cli-"));
  writeFileSync(join(root, "package.json"), "{}");
  writeFileSync(join(root, ".env"), "DATABASE_URL=file:./app.db\n");
  const db = new DatabaseSync(join(root, "app.db"));
  db.exec("create table users (id integer primary key, name text not null)");
  db.close();
  return root;
}

test("the reylo command runs the binary with its arguments, standard input and exit code", () => {
  const root = project();
  const version = reylo(root, ["--version"]);
  assert.deepEqual(version, { status: 0, out: `reylo ${VERSION}\n`, err: "" });
  const typed = reylo(root, ["analyze", "-", "--format", "json"], { input: "select name from users where id = :id" });
  assert.equal(typed.status, 0, typed.err);
  const [line] = typed.out.trim().split("\n").map((l) => JSON.parse(l) as { result: TableType });
  assert.deepEqual([line!.result.columns.map((c) => c.name), line!.result.cardinality], [["name"], "at_most_one"]);
  // A statement with a diagnostic exits with 1, as the binary does.
  assert.equal(reylo(root, ["analyze", "--sql", "select nope from users"]).status, 1);
  const unknown = reylo(root, ["frobnicate"]);
  assert.equal(unknown.status, 2);
  assert.match(unknown.err, /^reylo: unknown command frobnicate\n\nUsage: reylo <command>/);
});

test("reylo sql refuses SQLite parameters before running any inline SQL or file", () => {
  const root = project();
  const db = new DatabaseSync(join(root, "app.db"));
  try {
    db.exec("insert into users values (1, 'ada')");
    const inline = reylo(root, ["sql", "delete from users where id = :id or :id is null"]);
    assert.equal(inline.status, 1);
    assert.match(inline.out + inline.err, /parameter ':id'/);
    writeFileSync(join(root, "seed.sql"), "delete from users; select :a, $b;");
    const file = reylo(root, ["sql", "update users set name = 'changed'", "--file", "seed.sql"]);
    assert.equal(file.status, 1);
    assert.match(file.out + file.err, /seed\.sql[\s\S]*parameter ':a'/);
    for (const where of ["where id = :id", "where id = 2"]) {
      writeFileSync(join(root, "seed.sql"), `delete from users\0 ${where};`);
      const nul = reylo(root, ["sql", "--file", "seed.sql"]);
      assert.equal(nul.status, 1);
      assert.match(nul.out + nul.err, /seed\.sql[\s\S]*NUL character/);
    }
    for (const format of ["json", "jsonl"]) {
      const result = reylo(root, ["sql", "--format", format, "select 1", "delete from users where ? is null returning id"]);
      assert.deepEqual([result.status, result.out], [1, ""]);
      assert.match(result.err, /parameter '\?'/);
    }
    assert.deepEqual(db.prepare("select name from users").all().map((r) => r.name), ["ada"]);
    const quoted = reylo(root, ["sql", "select '?1' as [@a], ':x' as a$b /* $x */ -- ?"]);
    assert.equal(quoted.status, 0, quoted.out + quoted.err);
  } finally {
    db.close();
  }
});

test("the migration commands and reylo sql are the binary's, with their output and exit codes", () => {
  const root = project();
  const help = reylo(root, ["--help"]);
  assert.equal(help.status, 0, help.err);
  for (const usage of ["  migrate <command>", "  db <command>", "  run <script>", "  sql <sql>", "  lsp  "]) assert.ok(help.out.includes(usage), usage);
  // Plumbing a language's tooling runs is no command of a person's; the language server is, since a person names it in an editor's settings.
  assert.doesNotMatch(help.out, /\n  engine\b/);
  const migrate = reylo(root, ["migrate", "--help"]);
  assert.equal(migrate.status, 0, migrate.err);
  assert.match(migrate.out, /^Usage: reylo migrate <command> \[flags\]\n/);
  assert.match(migrate.out, /\n  history push  /);
  assert.doesNotMatch(migrate.out, /\n  (push|reset|wipe|introspect)  /);
  const dbHelp = reylo(root, ["db", "--help"]);
  assert.equal(dbHelp.status, 0, dbHelp.err);
  assert.match(dbHelp.out, /^Usage: reylo db <command> \[flags\]\n/);
  assert.match(dbHelp.out, /\n  introspect  /);
  assert.doesNotMatch(dbHelp.out, /\n  (init|new|dev|deploy|status|lock|history)\b/);
  // The migrations page shows each command group's help as it is.
  // A checkout on Windows may write a page with CRLF line endings.
  const page = readFileSync(join(import.meta.dirname, "..", "site", "content", "docs", "migrate-cli.mdx"), "utf8").replaceAll("\r\n", "\n");
  for (const block of [migrate.out, dbHelp.out]) assert.ok(page.includes(`\`\`\`terminal\n${block}\`\`\``), `migrate-cli.mdx: ${block.split("\n")[0]}`);
  const run = reylo(root, ["sql", "insert into users (name) values ('ada')", "insert into users (name) values ('grace')"]);
  assert.equal(run.status, 0, run.err);
  const db = new DatabaseSync(join(root, "app.db"));
  assert.deepEqual({ ...db.prepare("select count(*) as n from users").get() }, { n: 2 });
  db.close();
  // What a statement returns is printed under it, and a change prints its line alone.
  const rows = reylo(root, ["sql", "select id, name from users order by id", "update users set name = name"]);
  assert.equal(rows.status, 0, rows.err);
  assert.equal(rows.out, "✓ select id, name from users order by id\n  id  name\n  ──  ─────\n   1  ada\n   2  grace\n  Returned 2 rows\n✓ update users set name = name\n");
  // A flag's value after an `=` is its value, so that this runs on the database it names.
  const other = join(root, "other.db");
  // A SQLite file that isn't there is refused, never made, as the migrations' commands refuse it.
  const absent = reylo(root, ["sql", `--url=sqlite:${other}`, "create table here (id integer)"]);
  assert.equal(absent.status, 2);
  assert.match(absent.out + absent.err, /There's no SQLite database at /);
  assert.ok(!existsSync(other));
  new DatabaseSync(other).close();
  assert.equal(reylo(root, ["sql", `--url=sqlite:${other}`, "create table here (id integer)"]).status, 0);
  const elsewhere = new DatabaseSync(other);
  assert.deepEqual({ ...elsewhere.prepare("select count(*) as n from sqlite_schema where name = 'here'").get() }, { n: 1 });
  elsewhere.close();
  // With --format json or jsonl, standard output holds every row and nothing else, each value
  // the database's own text.
  assert.equal(reylo(root, ["sql", "delete from users", "insert into users (name) values ('a,b'), ('say \"hi\"')"]).status, 0);
  const query = "select id, name, null as bio from users order by id";
  assert.deepEqual(reylo(root, ["sql", "--format", "json", query]), { status: 0, out: '[{"id":"1","name":"a,b","bio":null},{"id":"2","name":"say \\"hi\\"","bio":null}]\n', err: "" });
  assert.equal(reylo(root, ["sql", "--format=jsonl", query]).out, '{"id":"1","name":"a,b","bio":null}\n{"id":"2","name":"say \\"hi\\"","bio":null}\n');
  assert.equal(reylo(root, ["sql", "--format", "json", "select x'00ff' as b"]).out, '[{"b":"\\\\x00ff"}]\n');
  // Each statement's rows are one JSON value, a statement that returns none prints nothing, and no row is left out.
  assert.equal(reylo(root, ["sql", "--format", "json", "select 1 as a", "update users set name = name", "select id from users where false"]).out, '[{"a":"1"}]\n[]\n');
  const many = reylo(root, ["sql", "--format", "jsonl", "with recursive n(x) as (select 1 union all select x + 1 from n where x < 60) select x from n"]);
  assert.equal(many.out, Array.from({ length: 60 }, (_, k) => `{"x":"${k + 1}"}\n`).join(""));
  // What goes wrong is said on standard error.
  const failed = reylo(root, ["sql", "--format", "json", "select nope from users"]);
  assert.deepEqual([failed.status, failed.out], [1, ""]);
  assert.match(failed.err, /^✗ select nope from users\n  no such column: nope/);
  // Two columns of one name are no JSON object; the SQL runs as it does for a table, to its end.
  const twice = reylo(root, ["sql", "--format", "json", "select 1 as id, 2 as id", "insert into users (name) values ('grace')"]);
  assert.deepEqual([twice.status, twice.out], [1, ""]);
  assert.equal(twice.err, "✗ select 1 as id, 2 as id\n  It ran, but two columns are named id, and a JSON object holds one. Give one an alias.\n");
  assert.equal(reylo(root, ["sql", "--format", "jsonl", "select count(*) as n from users"]).out, '{"n":"3"}\n');
  const format = reylo(root, ["sql", "--format", "xml", "select 1"]);
  assert.deepEqual([format.status, format.err], [2, "reylo sql: --format takes table, json or jsonl, not xml (reylo sql --help)\n"]);
  assert.match(reylo(root, ["migrate", "status", "--format", "json"]).err, /^reylo migrate status doesn't take --format/);
  const missing = reylo(root, ["sql", "--file", "nope.sql"]);
  assert.equal(missing.status, 1);
  assert.match(missing.err, /^reylo sql: no file nope\.sql\n/);
  assert.notEqual(reylo(root, ["migrate", "sideways"]).status, 0);
  // A flag a command doesn't take is refused, never passed over: this must not run deploy.
  const flag = reylo(root, ["migrate", "deploy", "--dev"]);
  assert.equal(flag.status, 2);
  assert.match(flag.err, /^reylo migrate deploy doesn't take --dev/);
  // A command of another group is named, the words being so near each other.
  const slip = reylo(root, ["migrate", "create", "add_bio"]);
  assert.equal(slip.status, 2);
  assert.match(slip.err, /^reylo migrate has no create: it's reylo migrate new\n/);
  assert.match(reylo(root, ["migrate", "push"]).err, /^reylo migrate has no push: it's reylo migrate history push, or reylo db push\n/);
  assert.match(reylo(root, ["db", "dev"]).err, /^reylo db has no dev: it's reylo migrate dev\n/);
  // With --json, a command that isn't one is the one JSON object too.
  for (const args of [["migrate", "create", "add_bio", "--json"], ["db", "deploy", "--json"]]) {
    const r = reylo(root, args);
    assert.equal(r.status, 2, args.join(" "));
    const out = JSON.parse(r.out);
    assert.equal(out.ok, false);
    assert.equal(out.exit, 2);
    assert.match(out.error, /^reylo (migrate|db)/);
  }
  for (const [args, said] of [[["db", "reset", "--force"], /reset doesn't take --force/], [["db", "wipe", "--drop", "users"], /wipe doesn't take --drop/], [["migrate", "dev", "--drop", "users.a"], /dev doesn't take --drop/], [["migrate", "deploy", "--schema", "x"], /deploy doesn't take --schema/], [["migrate", "deploy", "-f", "x.sql"], /deploy doesn't take --file/], [["migrate", "deploy", "dev"], /deploy doesn't take dev/], [["migrate", "new", "a", "b"], /new doesn't take b/], [["migrate", "new", "a", "--strict-checks", "--no-strict-checks"], /not both/], [["migrate", "deploy", "--no-strict-checks"], /deploy doesn't take --no-strict-checks/], [["sql", "--bogus", "select 1"], /sql doesn't take --bogus/], [["migrate", "dev", "--dir", "db"], /dev doesn't take --dir/], [["migrate", "status", "--offline"], /status doesn't take --offline/], [["migrate", "dev", "--dry-run"], /dev doesn't take --dry-run/], [["migrate", "history", "push", "--watch"], /history push doesn't take --watch/]] as const) {
    const r = reylo(root, [...args]);
    assert.equal(r.status, 2, args.join(" "));
    assert.match(r.err, said);
  }
  assert.match(reylo(root, ["migrate", "deploy", "--help"]).out, /^Usage: reylo migrate <command> \[flags\]\n/);
  assert.match(reylo(root, ["db", "push", "--help"]).out, /^Usage: reylo db <command> \[flags\]\n/);
});

test("schema rules can be allowed on one change or for the project, never by --force", () => {
  const root = project();
  for (const [args, why] of [
    [["migrate", "deploy", "--allow"], /deploy doesn't take --allow/],
    [["migrate", "deploy", "--dry-run", "-a"], /deploy doesn't take --allow/],
    [["sql", "--allow", "select 1"], /sql doesn't take --allow/],
    [["db", "push", "--allow=false"], /push doesn't take --allow=false/],
    [["migrate", "new", "logs", "--allow", "int-key"], /new doesn't take int-key/],
  ] as const) {
    const result = reylo(root, [...args]);
    assert.equal(result.status, 2, result.err);
    assert.match(result.err, why);
  }
  assert.equal(reylo(root, ["migrate", "init"]).status, 0);
  const schema = join(root, "reylo", "schema.sql");
  writeFileSync(schema, readFileSync(schema, "utf8") + "\ncreate table logs (body text);\n");
  const refused = reylo(root, ["db", "push", "--force"]);
  assert.equal(refused.status, 1, refused.err + refused.out);
  assert.match(refused.out, /reylo db push --allow\n/);
  const json = reylo(root, ["migrate", "new", "logs", "--json"]);
  assert.equal(json.status, 1, json.err + json.out);
  assert.equal(JSON.parse(json.out).problems[0].code, "breaks-rule");
  const allowed = reylo(root, ["migrate", "new", "-a", "logs"]);
  assert.equal(allowed.status, 0, allowed.err + allowed.out);
  const dir = join(root, "reylo", "migrations");
  const file = join(dir, readdirSync(dir).find((f) => f.endsWith("_logs.sql"))!);
  const sql = readFileSync(file, "utf8");
  assert.deepEqual(sql.match(/^-- allow: .*$/gm), ["-- allow: missing-primary-key"]);
  // Apply and lock in development, then try the locked files against another database.
  const dev = reylo(root, ["migrate", "dev"]);
  assert.equal(dev.status, 0, dev.err + dev.out);
  const pending = ["migrate", "deploy", "--dry-run", "--url", "file:./other.db"];
  const accepted = reylo(root, pending);
  assert.equal(accepted.status, 0, accepted.err + accepted.out);
  assert.match(accepted.out, /logs, which it allows/);
  // With no lock, changing the file exercises the rule rather than the checksum check.
  rmSync(join(root, "reylo", "reylo.lock"));
  writeFileSync(file, sql.slice(sql.indexOf("\n") + 1));
  const rejected = reylo(root, pending);
  assert.equal(rejected.status, 1, rejected.err + rejected.out);
  assert.match(rejected.out, /-- allow: missing-primary-key/);
  mkdirSync(join(root, "live", "queries"), { recursive: true });
  const query = join(root, "live", "queries", "events.sql");
  writeFileSync(query, "select body from logs");
  const then = [...pending, "--", process.execPath, CLI, "lint", "live/queries"];
  const blocked = reylo(root, then);
  assert.equal(blocked.status, 1, blocked.err + blocked.out);
  assert.match(blocked.out, /-- allow: missing-primary-key/);
  assert.doesNotMatch(blocked.out, /events\.sql/);
  writeFileSync(join(root, ".reylo.yaml"), "migrate:\n  allow: [missing-primary-key]\n");
  const dry = reylo(root, pending);
  assert.equal(dry.status, 0, dry.err + dry.out);
  assert.doesNotMatch(dry.out, /no primary key/);
  const built = reylo(root, then);
  assert.equal(built.status, 0, built.err + built.out);
  assert.match(built.out, /✓ .*events\.sql/);
  writeFileSync(join(root, ".reylo.yaml"), "migrate:\n  allow: all\n");
  const silent = reylo(root, pending);
  assert.equal(silent.status, 0, silent.err + silent.out);
  assert.doesNotMatch(silent.out, /no primary key/);
  writeFileSync(query, "select removed from logs");
  const incompatible = reylo(root, then);
  assert.equal(incompatible.status, 1, incompatible.err + incompatible.out);
  assert.match(incompatible.out + incompatible.err, /no such column: removed/);
  writeFileSync(join(root, ".reylo.yaml"), "migrate:\n  allow: [typo]\n");
  assert.match(reylo(root, ["db", "push"]).err, /migrate.allow names no rule typo/);
  writeFileSync(join(root, ".reylo.yaml"), "migrate:\n  allow: [${RULE}]\n");
  assert.match(reylo(root, ["db", "push"]).err, /migrate.allow.*RULE/);
  assert.equal(reylo(root, ["migrate", "deploy"]).status, 0);
  assert.equal(reylo(root, pending, { env: { RULE: "missing-primary-key" } }).status, 0);
});

test("a push never applies one project's allowances to a later edit of its schema", () => {
  const root = project();
  const config = join(root, ".reylo.yaml");
  const users = "migrate:\n  schema: create table users (id integer primary key, name text not null);";
  writeFileSync(config, users);
  assert.equal(reylo(root, ["migrate", "init"]).status, 0);
  // Change the file after the command reads its settings but before it needs the schema.
  const next = users + " create table logs (msg text);\n";
  writeFileSync(join(root, "next.yaml"), next);
  writeFileSync(config, `direct_url: $(cat next.yaml > .reylo.yaml && echo file:./app.db)\n${users}\n  allow: all\n`);
  const first = reylo(root, ["db", "push"]);
  assert.equal(first.status, 0, first.out + first.err);
  assert.equal(readFileSync(config, "utf8"), next);
  const second = reylo(root, ["db", "push"]);
  assert.equal(second.status, 1, second.out + second.err);
  assert.match(second.out, /This push adds a table with no primary key: logs/);
});

test("db push --watch reads the schema and its allowances together on every save", async () => {
  for (const [source, ...flags] of [["migrate.schema"], ["schema.sql"], ["migrate.schema", "-a"]] as const) {
    const root = project();
    const config = join(root, ".reylo.yaml");
    const users = "create table users (id integer primary key, name text not null);";
    const logs = users + " create table logs (msg text);";
    const save = (schema: string, allow = "", env = "") => {
      const declared = source === "schema.sql" ? "" : `  schema: ${schema}\n`;
      writeFileSync(config, `${env}migrate:\n${declared}${allow ? `  allow: ${allow}\n` : ""}`);
    };
    save(users, "all");
    assert.equal(reylo(root, ["migrate", "init"]).status, 0);
    const cwd = source === "schema.sql" ? join(root, "child") : root;
    if (cwd !== root) {
      mkdirSync(cwd);
      writeFileSync(join(cwd, "package.json"), "{}");
    }
    const child = spawn(nativeBinary(), ["db", "push", "--watch", ...flags], { cwd, env: ENV, timeout: 30_000 });
    const closed = new Promise<void>((done) => child.once("close", () => done()));
    const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
    const until = async (pattern: RegExp) => {
      let out = "";
      for (;;) {
        const line = await lines.next();
        assert.ok(!line.done, `${source}: expected ${pattern} in:\n${out}`);
        out += line.value + "\n";
        if (pattern.test(line.value)) return;
      }
    };
    const db = new DatabaseSync(join(root, "app.db"));
    const exists = () => !!db.prepare("select 1 from sqlite_schema where name = 'logs'").get();
    try {
      await until(/This database matches/);
      if (source === "schema.sql") {
        // The child inherited this project at startup. Its own settings, created later,
        // must not let the parent's schema change through on the parent's database.
        rmSync(config);
        await until(/Nothing to push|This database matches/);
        writeFileSync(join(cwd, ".reylo.yaml"), "migrate:\n  allow: all\n");
        writeFileSync(join(root, "reylo", "schema.sql"), logs);
      } else if (flags.length) {
        // A settings error saved while a schema command fails is a new refusal, not
        // another copy of that command's error. Never run the new command on bad settings.
        writeFileSync(join(root, "next.yaml"), "migrate:\n  schema: $(echo ran > unexpected && cat tables.sql)\n  allow: [typo]\n");
        save("$(cat next.yaml > .reylo.yaml && exit 1)");
        await until(/Could not reload the project or schema: .*exited with code 1/);
        await until(/✗ Could not reload the project or schema: migrate.allow names no rule typo/);
        assert.ok(!existsSync(join(root, "unexpected")));
        assert.ok(!exists());
        save(logs);
      } else {
        // The first failure rewrites the same declaration. Only the comparison's
        // command installs its replacement, without changing the lint settings.
        const command = "$(cat next.yaml > .reylo.yaml && cat replacement.yaml > next.yaml && exit 1)";
        writeFileSync(join(root, "next.yaml"), `migrate:\n  schema: ${command}\n`);
        writeFileSync(join(root, "replacement.yaml"), "migrate:\n  schema: $(cat tables.sql)\n");
        writeFileSync(join(root, "tables.sql"), logs);
        save(command);
        await until(/Could not reload the project or schema: .*exited with code 1/);
      }
      if (flags.length) {
        await until(/missing-primary-key, allowed by --allow/);
      } else {
        await until(/This push adds a table with no primary key: logs/);
        assert.ok(!exists());
        // A missing whole value fails before the project resolves. Creating the
        // newly named env file alone must recover that case too.
        const whole = source === "schema.sql";
        save(logs, whole ? "${RULES}" : "[${RULE}]", "env: [rules.env]\n");
        await until(/✗ Could not reload the project or schema: .*migrate.allow.*RULE/);
        assert.ok(!exists());
        writeFileSync(join(root, "rules.env"), whole ? "RULES=all\n" : "RULE=missing-primary-key\n");
      }
      await until(/This database matches/);
      assert.ok(exists());
    } finally {
      child.kill();
      await closed;
      db.close();
    }
  }
});

test("a schema allowance covers only lint, and a generated file names only the rules it needed", () => {
  const root = project();
  assert.equal(reylo(root, ["migrate", "init"]).status, 0);
  const schema = join(root, "reylo", "schema.sql");
  const original = readFileSync(schema, "utf8");
  const extra = "create table logs (body text);\ncreate index logs_a on logs(body);\ncreate index logs_b on logs(body);\n";
  writeFileSync(schema, original + "\n" + extra);
  const config = join(root, ".reylo.yaml");
  writeFileSync(config, "migrate:\n  allow: [missing-primary-key]\n");
  const partial = reylo(root, ["db", "push"]);
  assert.equal(partial.status, 1, partial.out + partial.err);
  assert.match(partial.out, /redundant index/);
  assert.doesNotMatch(partial.out, /no primary key/);
  writeFileSync(config, "migrate:\n  allow: []\n");
  const allow = reylo(root, ["migrate", "new", "logs", "--allow"]);
  assert.equal(allow.status, 0, allow.out + allow.err);
  const dir = join(root, "reylo", "migrations");
  const file = join(dir, readdirSync(dir).find((f) => f.endsWith("_logs.sql"))!);
  const sql = readFileSync(file, "utf8");
  assert.deepEqual(sql.match(/^-- allow: .*$/gm), ["-- allow: missing-primary-key", "-- allow: duplicate-index"]);
  rmSync(file);
  writeFileSync(schema, extra);
  for (const flag of [["--allow"], ["-a"], []]) {
    if (!flag.length) writeFileSync(config, "migrate:\n  allow: all\n");
    const drop = reylo(root, ["db", "push", ...flag, "--json"]);
    assert.equal(drop.status, 1, drop.out + drop.err);
    assert.match(drop.out, /drops-data/);
    assert.doesNotMatch(drop.out, /breaks-rule/);
  }
  writeFileSync(schema, original + "\n" + extra);
  const push = reylo(root, ["db", "push"]);
  assert.equal(push.status, 0, push.out + push.err);
  assert.doesNotMatch(push.out, /no primary key|redundant index/);
});

test("reylo migrate init starts a project, and needs nothing in the project file", () => {
  const root = project();
  const refused = reylo(root, ["migrate", "deploy"]);
  assert.equal(refused.status, 1);
  assert.match(refused.err, /no reylo\/ directory here: start one with reylo migrate init, or set dir in \.reylo\.yaml/);
  const init = reylo(root, ["migrate", "init"]);
  assert.equal(init.status, 0, init.err + init.out);
  assert.match(init.out, /^✓ Initialized reylo\/ from \S+\n  reylo\/\n  ├── schema\.sql +this database's schema\n  ├── migrations\/\n  │   └── init\.sql +same schema, recorded as run here\n  └── reylo\.lock +the order the migrations run in\n$/);
  assert.equal(existsSync(join(root, ".reylo.yaml")), false);
  // With no more than that, every command runs on it.
  for (const args of [["migrate", "status"], ["migrate", "deploy", "--dry-run"], ["migrate", "deploy"], ["migrate", "history", "push"], ["migrate", "history", "pull"], ["db", "introspect"]]) {
    const r = reylo(root, args);
    assert.equal(r.status, 0, `${args.join(" ")}: ${r.err}${r.out}`);
  }
  // What db introspect prints is the schema init wrote, and it writes nothing. Into a pipe it is the
  // plain SQL alone: no colour, and no spinner on stderr.
  const introspected = reylo(root, ["db", "introspect"]);
  assert.equal(introspected.out, readFileSync(join(root, "reylo", "schema.sql"), "utf8"));
  assert.doesNotMatch(introspected.out, /\x1b/);
  assert.equal(introspected.err, "");
  // A key that has gone is refused, as any key the file can't have.
  writeFileSync(join(root, ".reylo.yaml"), "migrate:\n  lock: true\n");
  assert.notEqual(reylo(root, ["migrate", "status"]).status, 0);
  // Started once, it isn't started again.
  rmSync(join(root, ".reylo.yaml"));
  const again = reylo(root, ["migrate", "init"]);
  assert.equal(again.status, 1);
  assert.match(again.out, /^✗ This project is already initialized \(reylo\/schema\.sql exists\)\n/);
});

test("a schema migrate.schema declares takes schema.sql's place, its commands run by every command but a deploy", () => {
  const root = project();
  mkdirSync(join(root, "schema"));
  writeFileSync(join(root, "schema", "tables.sql"), "create table users (id integer primary key, name text not null);\n");
  writeFileSync(join(root, "schema", "generated.sql"), "");
  // The command leaves a mark, so that a deploy is seen to run none.
  // Each command reads the same on Windows, whose $(…) runs in Reylo's own shell.
  writeFileSync(join(root, ".reylo.yaml"), "migrate:\n  schema: $(echo ran > ran && cat schema/tables.sql schema/generated.sql)\n");
  const ran = join(root, "ran");
  const init = reylo(root, ["migrate", "init"]);
  assert.equal(init.status, 0, init.err + init.out);
  assert.match(init.out, /^✓ Initialized reylo\/ from \S+\n  reylo\/\n  ├── migrations\/\n  │   └── init\.sql +same schema, recorded as run here\n  └── reylo\.lock +the order the migrations run in\n/);
  assert.match(init.out, /The schema migrate\.schema names isn't checked against init\.sql yet/);
  assert.ok(!existsSync(join(root, "reylo", "schema.sql")), "init writes no schema.sql beside the declared one");
  assert.ok(!existsSync(ran), "init doesn't read the schema");
  // A change the command's output makes is the next migration's.
  writeFileSync(join(root, "schema", "generated.sql"), "create table posts (id integer primary key, title text not null);\n");
  const created = reylo(root, ["migrate", "new", "add_posts"]);
  assert.equal(created.status, 0, created.err + created.out);
  const [file] = readdirSync(join(root, "reylo", "migrations")).filter((f) => f.endsWith("_add_posts.sql"));
  assert.match(readFileSync(join(root, "reylo", "migrations", file!), "utf8"), /create table posts/i);
  const dev = reylo(root, ["migrate", "dev"]);
  assert.equal(dev.status, 0, dev.err + dev.out);
  const status = reylo(root, ["migrate", "status"]);
  assert.equal(status.status, 0, status.err + status.out);
  assert.match(status.out, /The migrations match migrate\.schema/);
  // A schema ahead of its migrations is the dry run's to refuse; a deploy runs no command, and runs.
  writeFileSync(join(root, "schema", "generated.sql"), "create table posts (id integer primary key, title text not null, body text);\n");
  rmSync(ran);
  const deploy = reylo(root, ["migrate", "deploy"]);
  assert.equal(deploy.status, 0, deploy.err + deploy.out);
  assert.ok(!existsSync(ran), "a deploy runs no command of migrate.schema's");
  const dry = reylo(root, ["migrate", "deploy", "--dry-run"]);
  assert.equal(dry.status, 1, dry.err + dry.out);
  assert.match(dry.out, /The schema is ahead of the migrations/);
  assert.ok(existsSync(ran));
  // A schema.sql the key doesn't read is refused by every command, since no migration would make its tables.
  writeFileSync(join(root, "reylo", "schema.sql"), "create table tags (id integer primary key);\n");
  const beside = reylo(root, ["migrate", "status"]);
  assert.notEqual(beside.status, 0);
  assert.match(beside.err + beside.out, /\.reylo\.yaml sets migrate\.schema, which doesn't name reylo\/schema\.sql: add that path/);
  // One it does read is part of the schema.
  writeFileSync(join(root, ".reylo.yaml"), "migrate:\n  schema: $(echo ran > ran && cat schema/tables.sql schema/generated.sql ./reylo/schema.sql)\n");
  const tags = reylo(root, ["migrate", "new", "add_tags"]);
  assert.equal(tags.status, 0, tags.err + tags.out);
  assert.match(tags.out, /added table tags/);
  const ran2 = reylo(root, ["migrate", "dev"]);
  assert.equal(ran2.status, 0, ran2.err + ran2.out);
  const matches = reylo(root, ["migrate", "status"]);
  assert.equal(matches.status, 0, matches.err + matches.out);
  rmSync(join(root, "reylo", "schema.sql"));
  // A command that fails, or prints nothing, is said so, by the key that runs it.
  writeFileSync(join(root, ".reylo.yaml"), "migrate:\n  schema: $(cat schema/missing.sql)\n");
  const failed = reylo(root, ["migrate", "new", "x"]);
  assert.equal(failed.status, 1);
  assert.match(failed.err + failed.out, /"migrate\.schema" runs `cat schema\/missing\.sql`, which exited with code 1/);
  writeFileSync(join(root, "schema", "empty.sql"), "");
  writeFileSync(join(root, ".reylo.yaml"), "migrate:\n  schema: $(cat schema/empty.sql)\n");
  const empty = reylo(root, ["migrate", "new", "x"]);
  assert.match(empty.err + empty.out, /which printed nothing/);
  // A schema of no SQL, as a variable set empty makes, is refused rather than read as dropping every table.
  writeFileSync(join(root, ".reylo.yaml"), "migrate:\n  schema: ${SCHEMA_SQL:-}\n");
  const blank = reylo(root, ["migrate", "new", "x"]);
  assert.equal(blank.status, 1);
  assert.match(blank.err + blank.out, /"migrate\.schema" declares no SQL/);
});

test("a deploy holds a migrate.schema of plain SQL to the lock, as it holds schema.sql", () => {
  const root = project();
  writeFileSync(join(root, ".reylo.yaml"), "migrate:\n  schema: create table users (id integer primary key, name text not null);\n");
  for (const args of [["migrate", "init"], ["migrate", "dev"]]) {
    const r = reylo(root, args);
    assert.equal(r.status, 0, `${args.join(" ")}: ${r.err}${r.out}`);
  }
  // A table added to the schema with no migration is refused, as an edit to schema.sql is.
  writeFileSync(join(root, ".reylo.yaml"), "migrate:\n  schema: |\n    create table users (id integer primary key, name text not null);\n    create table posts (id integer primary key);\n");
  const deploy = reylo(root, ["migrate", "deploy"]);
  assert.equal(deploy.status, 1, deploy.err + deploy.out);
  assert.match(deploy.out, /The schema changed since the lock was written/);
});

/** Every command that reads or writes the lock. */
const LOCK_COMMANDS = [["migrate", "init"], ["migrate", "new", "x"], ["migrate", "status"], ["migrate", "dev"], ["migrate", "deploy"], ["migrate", "deploy", "--dry-run"], ["migrate", "lock"], ["migrate", "history", "push"], ["migrate", "history", "pull"], ["db", "push"], ["db", "reset"]];

/** A project `reylo migrate init` started, with its lock moved to its name before 0.8.0, and what each command must leave of it. */
function oldLockProject() {
  const root = project();
  assert.equal(reylo(root, ["migrate", "init"]).status, 0);
  const lock = readFileSync(join(root, "reylo", "reylo.lock"), "utf8");
  rmSync(join(root, "reylo", "reylo.lock"));
  writeFileSync(join(root, "reylo", "reylo-lock.yaml"), lock);
  const files = () => readdirSync(join(root, "reylo"), { recursive: true }).map(String).filter((f) => !f.startsWith(".cache")).sort();
  return { root, lock, files };
}

test("every command that reads or writes the lock refuses it under its old name, rather than run with no lock", () => {
  const { root, files } = oldLockProject();
  const before = files();
  for (const args of LOCK_COMMANDS) {
    const r = reylo(root, args);
    assert.equal(r.status, 1, `${args.join(" ")}: ${r.err}${r.out}`);
    assert.match(r.out, /^✗ The lock still has its old name, reylo\/reylo-lock\.yaml\n[\s\S]*\n  Rename it in git:\n    git mv reylo\/reylo-lock\.yaml reylo\/reylo\.lock\n  Rename it in jj:\n    mv reylo\/reylo-lock\.yaml reylo\/reylo\.lock\n\nNothing was changed\.\n$/, args.join(" "));
    assert.deepEqual(files(), before, args.join(" "));
  }
  const json = JSON.parse(reylo(root, ["migrate", "deploy", "--json"]).out) as { ok: boolean; problems: { code: string; fixes: { commands: string[] }[] }[] };
  assert.equal(json.ok, false);
  assert.deepEqual(json.problems.map((p) => [p.code, p.fixes[0]!.commands]), [["lock-old-name", ["git mv reylo/reylo-lock.yaml reylo/reylo.lock"]]]);
  // Renamed, it is the lock.
  renameSync(join(root, "reylo", "reylo-lock.yaml"), join(root, "reylo", "reylo.lock"));
  const status = reylo(root, ["migrate", "status"]);
  assert.equal(status.status, 0, status.err + status.out);
});

test("every command that reads or writes the lock refuses a project that holds it under both names", () => {
  const { root, lock, files } = oldLockProject();
  writeFileSync(join(root, "reylo", "reylo.lock"), lock);
  const before = files();
  for (const args of LOCK_COMMANDS) {
    const r = reylo(root, args);
    assert.equal(r.status, 1, `${args.join(" ")}: ${r.err}${r.out}`);
    assert.match(r.out, /^✗ Both reylo\/reylo-lock\.yaml and reylo\/reylo\.lock exist\n[\s\S]*\n    git rm reylo\/reylo-lock\.yaml\n  Delete reylo\/reylo-lock\.yaml in jj:\n    rm reylo\/reylo-lock\.yaml\n\nNothing was changed\.\n$/, args.join(" "));
    assert.deepEqual(files(), before, args.join(" "));
  }
  assert.equal((JSON.parse(reylo(root, ["migrate", "status", "--json"]).out) as { problems: { code: string }[] }).problems[0]!.code, "lock-old-name");
});

test("reylo migrate init starts no project in the home directory, and passes over a package.json there", () => {
  const home = project();
  const refused = reylo(home, ["migrate", "init"], { env: { HOME: home, USERPROFILE: home } });
  assert.equal(refused.status, 1);
  assert.match(refused.err, /^reylo migrate: init won't write into your home directory: run it in your project's directory\n/);
  assert.equal(existsSync(join(home, "reylo")), false);
  // Below it, with no package.json of its own, a directory is its own project.
  const scratch = join(home, "scratch");
  mkdirSync(scratch);
  const init = reylo(scratch, ["migrate", "init", `--url=sqlite:${join(scratch, "dev.db")}`], { env: { HOME: home, USERPROFILE: home } });
  assert.equal(init.status, 0, init.err + init.out);
  assert.equal(existsSync(join(scratch, "reylo", "schema.sql")), true);
  assert.equal(existsSync(join(home, "reylo")), false);
});

test("reylo generate runs the generators .reylo.yaml configures, and each built-in is a command of its own", () => {
  const help = reylo(project(), ["generate", "--help"]);
  assert.equal(help.status, 0, help.err);
  assert.match(help.out, /^Usage: reylo generate \[<file\.sql \| directory \| 'glob'> \.\.\.\]\n {22}\[-g <name>\]\.\.\. \[--url <url>\]\n {7}reylo generate \[<file\.sql \| directory \| 'glob'> \.\.\.\] \[--url <url>\]\n {22}-- <command>/);
  assert.match(help.out, /\n {4}queries: \[reylo, generate:typescript, src\/queries, --out, src\/queries\.ts\]\n/);
  const bare = reylo(project(), ["generate"]);
  assert.equal(bare.status, 2);
  assert.match(bare.err, /^reylo generate: no generators configured under `generators:` in .*; run reylo generate:typescript, reylo generate:rust-sqlx, reylo generate:rust-tokio-postgres, reylo generate:rust-tiberius or reylo generate:rust-clickhouse, or your own scripts with reylo run/);
  const unknown = reylo(project(), ["generate", "-g", "kotlin"]);
  assert.equal(unknown.status, 2);
  assert.equal(unknown.err, "reylo generate: no generator kotlin: use a name configured under `generators:` in .reylo.yaml (reylo generate --help)\n");
  // The spellings before each built-in was its own command say what replaced them.
  const oldTs = reylo(project(), ["generate", "typescript", ".", "--out", "q.ts"]);
  assert.equal(oldTs.status, 2);
  assert.match(oldTs.err, /--out is a flag of reylo generate:typescript, reylo generate:rust-sqlx, reylo generate:rust-tokio-postgres, reylo generate:rust-tiberius and reylo generate:rust-clickhouse;/);
  const positional = reylo(project(), ["generate", "typescript", "."]);
  assert.equal(positional.status, 2);
  assert.match(positional.err, /`reylo generate typescript` is now `reylo generate:typescript`/);
  const flagged = reylo(project(), ["generate", ".", "-g", "rust-sqlx"]);
  assert.equal(flagged.status, 2);
  assert.match(flagged.err, /^reylo generate: -g rust-sqlx is now its own command, reylo generate:rust-sqlx, or a script whose command is \[reylo, generate:rust-sqlx, \.\.\.\]/);
  const mixed = reylo(project(), ["generate", "-g", "zod", "--", "node", "gen.ts"]);
  assert.equal(mixed.status, 2);
  assert.match(mixed.err, /cannot be combined with -g/);
  // Each built-in is its own command, with its own help.
  const typescript = reylo(project(), ["generate:typescript", "--help"]);
  assert.equal(typescript.status, 0, typescript.err);
  assert.match(typescript.out, /^Usage: reylo generate:typescript <file\.sql \| directory \| 'glob'> \.\.\.\n {22}--out <file\.ts>/);
  for (const command of ["reylo generate:rust-sqlx", "reylo generate:rust-tokio-postgres", "reylo generate:rust-tiberius", "reylo generate:rust-clickhouse"]) {
    const name = command.slice("reylo ".length);
    assert.match(reylo(project(), [name, "--help"]).out, new RegExp(`^Usage: ${command}`));
    const rust = reylo(project(), [name, "."]);
    assert.equal(rust.status, 2);
    assert.equal(rust.err, `${command}: name the file to write with --out, as --out src/queries.rs (${command} --help)\n`);
  }
  const kotlin = reylo(project(), ["generate:kotlin"]);
  assert.equal(kotlin.status, 2);
  assert.equal(kotlin.err, "reylo: unknown command reylo generate:kotlin: the built-in generators are reylo generate:typescript, reylo generate:rust-sqlx, reylo generate:rust-tokio-postgres, reylo generate:rust-tiberius and reylo generate:rust-clickhouse\n");
  // Go's is its module's own command, which this one names however it is asked for.
  for (const args of [["generate:go", "./..."], ["generate", "go"], ["generate", "-g", "go"]]) {
    const go = reylo(project(), args);
    assert.equal(go.status, 2);
    assert.match(go.err, /^reylo(?: generate)?: generate:go runs from Reylo's Go module: go tool reylo generate:go \(after go get -tool github\.com\/reylosql\/reylo\/go\/cmd\/reylo\)\n$/);
  }
});

test("reylo play is the playground's server, in JavaScript", () => {
  const help = reylo(project(), ["play", "--help"]);
  assert.equal(help.status, 0, help.err);
  assert.match(help.out, /^Usage: reylo play \[--port <n>\] \[--no-open\]/);
});

test("reylo agent serves bundled docs and skills offline", () => {
  const list = reylo(project(), ["agent", "docs", "--list"]);
  assert.equal(list.status, 0, list.err);
  assert.match(list.out, /\/docs\/postgres — Postgres/);
  const page = reylo(project(), ["agent", "docs", "--page", "/docs/reylo/cli"]);
  assert.equal(page.status, 0, page.err);
  assert.match(page.out, /## `reylo agent`/);
  const skill = reylo(project(), ["agent", "skill", "reylo"]);
  assert.equal(skill.status, 0, skill.err);
  assert.match(skill.out, /^---\nname: reylo\n/);
});

test("the reylo command names a binary it cannot find", () => {
  const missing = reylo(project(), ["--version"], { env: { REYLO_ENGINE_PATH: join(tmpdir(), "no-such-reylo") } });
  assert.equal(missing.status, 1);
  assert.match(missing.err, /^reylo: REYLO_ENGINE_PATH names .*no-such-reylo, which doesn't exist/);
});

test("a signal that stops the reylo command stops the binary, and the command reports it as a shell does", { skip: process.platform === "win32" && "Windows has no signals to pass on" }, async () => {
  // The engine's program waits on its standard input, so it ends only when the signal reaches it.
  const child = spawn(process.execPath, [CLI, "engine", "sqlite"], { env: ENV, stdio: ["pipe", "pipe", "inherit"] });
  const lines = createInterface({ input: child.stdout! });
  const answered = new Promise<string>((done) => lines.once("line", done));
  child.stdin!.write(`${JSON.stringify({ op: "ping" })}\n`);
  assert.match(await answered, /"status":"ok"/);
  const ended = new Promise<number | null>((done) => child.once("exit", (code) => done(code)));
  child.kill("SIGTERM");
  assert.equal(await ended, 128 + 15);
});
