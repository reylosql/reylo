import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { REYLO_VERSION } from "../src/engine.ts";
import { nativeBinary } from "../src/native.ts";
import { embeddedModule, lockChecksum, projectFiles, projectMigrations, readLock, schemaChecksum } from "../src/embedded-module.ts";
import { workspace } from "./helpers.ts";

// What Reylo's bundler plugins put in place of reylo's placeholder module: the migrations `reylo
// migrate deploy` runs, in its order, which each Durable Object holds its history against when it
// starts (tests/migrate.test.ts).
// The project is made with reylo migrate itself, on SQLite, so no server is needed.

/** `reylo migrate <args>` in `root`, outside CI, where `new` and `dev` refuse to run. */
function migrate(root: string, ...args: string[]) {
  const env = { ...process.env };
  delete env.CI;
  const r = spawnSync(nativeBinary(), ["migrate", ...args], { cwd: root, encoding: "utf8", env });
  assert.equal(r.status, 0, r.stdout + r.stderr);
}

function project() {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "reylo-project-module-")));
  writeFileSync(join(root, "package.json"), `{ "type": "module" }`);
  writeFileSync(join(root, ".reylo.yaml"), "direct_url: file:./dev.sqlite\n");
  mkdirSync(join(root, "reylo"));
  return root;
}

/** The migrations the bundle carries, by name. */
async function names(root: string) {
  const { list, error } = await projectMigrations(root);
  assert.equal(error, undefined);
  return list!.map((m) => m.name);
}

/** Writes schema.sql, then the migration it needs, a second later so names sort in the order written. */
async function change(root: string, name: string, schema: string, run = true) {
  await new Promise((r) => setTimeout(r, 1100));
  writeFileSync(join(root, "reylo", "schema.sql"), schema);
  migrate(root, "new", name);
  if (run) migrate(root, "dev");
}

test("the bundle carries the locked migrations in the lock's order, and a draft gives migrate the deploy's refusal", async () => {
  const root = project();
  await change(root, "users", "create table users (id integer primary key, name text not null);\n");
  await change(root, "bio", "create table users (id integer primary key, name text not null, bio text);\n");
  const [users, bio] = readdirSync(join(root, "reylo", "migrations")).sort();
  assert.deepEqual(await names(root), [users, bio]);
  const { code, watched } = await embeddedModule(root);
  assert.match(code, /^export const embedded = \[\{"name":/);
  assert.ok(code.includes("alter table users add column bio text"));
  // Nothing of the project file itself, whose direct_url can hold a password.
  assert.ok(!code.includes("dev.sqlite"));
  assert.ok(watched.includes(join(root, "reylo", "reylo.lock")));
  // A draft, which the lock doesn't list yet, is refused, as a deploy refuses it.
  await change(root, "age", "create table users (id integer primary key, name text not null, bio text, age int);\n", false);
  const [, , age] = readdirSync(join(root, "reylo", "migrations")).sort();
  assert.equal((await projectMigrations(root)).error, `The lock doesn't list ${age} yet\n  Run it in development to lock it:\n    reylo migrate dev`);
  migrate(root, "dev");
  assert.deepEqual(await names(root), [users, bio, age]);
});

test("a file that isn't a migration, or a schema.sql the lock's checksum isn't of, gives migrate the deploy's refusal", async () => {
  const root = project();
  await change(root, "users", "create table users (id integer primary key, name text not null);\n");
  const [users] = readdirSync(join(root, "reylo", "migrations"));
  const schema = join(root, "reylo", "schema.sql");
  const text = readFileSync(schema, "utf8");
  // A comment or spacing is no change, as the lock reads schema.sql.
  writeFileSync(schema, `-- the users\n${text.replace(/ /g, "  ")}`);
  assert.deepEqual(await names(root), [users]);
  writeFileSync(schema, text.replace("name text not null", "name text not null, bio text"));
  assert.match((await projectMigrations(root)).error ?? "", /^The schema changed since the lock was written\n  The lock holds a checksum of reylo\/schema\.sql from when the migrations last matched it\.\n/);
  writeFileSync(schema, text);
  writeFileSync(join(root, "reylo", "migrations", "notes.sql"), "select 1;\n");
  const stray = "A file in reylo/migrations isn't a migration: notes.sql\n  Migrations in reylo/migrations are named init.sql or <YYYYMMDDHHMMSS>_<name>.sql, with <name> in a-z, 0-9 and _.";
  assert.equal((await projectMigrations(root)).error, stray);
  // With no lock, a stray is refused too, never run as a migration.
  rmSync(join(root, "reylo", "reylo.lock"));
  assert.equal((await projectMigrations(root)).error, stray);
  rmSync(join(root, "reylo", "migrations", "notes.sql"));
  assert.deepEqual(await names(root), [users]);
});

test("a lock with a merge's conflict markers, or one that lists a file the folder lacks, gives migrate the error to throw", async () => {
  const root = project();
  await change(root, "users", "create table users (id integer primary key, name text not null);\n");
  const [users] = readdirSync(join(root, "reylo", "migrations"));
  const lock = join(root, "reylo", "reylo.lock");
  const text = readFileSync(lock, "utf8");
  writeFileSync(lock, text.replace(/^migrations:\n/m, "migrations:\n<<<<<<< HEAD\n  - name: 20261110000000_a.sql\n    checksum: 0123abcd\n=======\n  - name: 20261110000000_b.sql\n    checksum: 4567cdef\n>>>>>>> branch\n"));
  assert.match((await projectMigrations(root)).error ?? "", /^The lock has a merge conflict\n  Another branch added migrations too\.\n[\s\S]*\n    git checkout --theirs reylo\/reylo\.lock\n[\s\S]*\n    reylo migrate dev$/);
  assert.match((await embeddedModule(root)).code, /^export const embedded = \{"error":"The lock has a merge conflict\\n/);
  // jj's markers, lengthened past a line in the file that starts like one.
  writeFileSync(lock, text.replace(/^migrations:\n/m, "migrations:\n<<<<<<<<<<< conflict 1 of 1\n+++++++++++ side #1\n  - name: 20261110000000_a.sql\n    checksum: 0123abcd\n>>>>>>>>>>> conflict 1 of 1 ends\n"));
  assert.match((await projectMigrations(root)).error ?? "", /^The lock has a merge conflict\n/);
  writeFileSync(lock, text);
  renameSync(join(root, "reylo", "migrations", users!), join(root, "aside.sql"));
  assert.match((await projectMigrations(root)).error ?? "", new RegExp(`^The lock lists ${users!.replace(".", "\\.")}, which isn't in reylo/migrations\n  Restore it from a database that ran it:\n    reylo migrate history pull$`));
});

test("a migration edited after it was locked, or lines merged out of order, give migrate the deploy's refusal", async () => {
  const root = project();
  await change(root, "users", "create table users (id integer primary key, name text not null);\n");
  await change(root, "bio", "create table users (id integer primary key, name text not null, bio text);\n");
  const [users, bio] = readdirSync(join(root, "reylo", "migrations")).sort();
  const file = join(root, "reylo", "migrations", bio!);
  const text = readFileSync(file, "utf8");
  // A comment, spacing or CRLF line endings are no edit, as the lock reads them.
  writeFileSync(file, `-- the profile's text\r\n${text.replace(/\n/g, "\r\n").replace(/ /g, "  ")}\r\n`);
  assert.deepEqual(await names(root), [users, bio]);
  writeFileSync(file, text.replace("bio text", "bio text not null default ''"));
  assert.match((await projectMigrations(root)).error ?? "", new RegExp(`^Migration ${bio!.replace(".", "\\.")} changed after it was locked\n  A database that ran the old text refuses it`));
  writeFileSync(file, text);
  // Two branches that each locked a migration after users, merged as "accept both": the second
  // line is chained after users, not after the line before it.
  const lock = join(root, "reylo", "reylo.lock");
  const lines = readFileSync(lock, "utf8");
  const sum = /^    checksum: '?([0-9a-f]+)'?$/m.exec(lines)![1]!;
  const age = "20990101000000_age.sql";
  writeFileSync(join(root, "reylo", "migrations", age), "alter table users add column age int;\n");
  writeFileSync(lock, lines.replace(/^  - name: .*\n    checksum: .*\n(?![\s\S]*^  - )/m, (bioEntry) => `  - name: ${age}\n    checksum: '${lockChecksum(sum, age, "alter table users add column age int;")}'\n${bioEntry}`));
  assert.match((await projectMigrations(root)).error ?? "", new RegExp(`^The lock was merged out of order at ${bio!.replace(".", "\\.")}\n  It was locked right after ${users!.replace(".", "\\.")}\. `));
});

test("a lock written up to 0.8.2, each entry one line, gives the same migrations", async () => {
  const root = project();
  await change(root, "users", "create table users (id integer primary key, name text not null);\n");
  await change(root, "bio", "create table users (id integer primary key, name text not null, bio text);\n");
  const lock = join(root, "reylo", "reylo.lock");
  const text = readFileSync(lock, "utf8");
  assert.match(text, /^migrations:\n  - name: \d{14}_users\.sql\n    checksum: '?[0-9a-f]{8}'?\n  - name: \d{14}_bio\.sql\n/m);
  const before = await projectMigrations(root);
  writeFileSync(lock, text.replace(/^  - name: (\S+)\n    checksum: '?([0-9a-f]+)'?$/gm, "  - $1 $2"));
  assert.match(readFileSync(lock, "utf8"), /^migrations:\n  - \d{14}_users\.sql [0-9a-f]{8}\n  - \d{14}_bio\.sql [0-9a-f]{8}\n$/m);
  assert.deepEqual(await projectMigrations(root), before);
  assert.equal(before.list?.length, 2);
});

test("the lock reads as the command line reads it: keys in either order, quoted values, entries written up to 0.8.2", () => {
  const lock = { schema: "c7bf681b", entries: [{ name: "20261104120000_users.sql", sum: "c86e9de4" }, { name: "20261104140347_add_bio.sql", sum: "00123456" }] };
  const objects = "# On a conflict, keep main's and run reylo migrate dev\nschema: c7bf681b\nmigrations:\n  - name: 20261104120000_users.sql\n    checksum: c86e9de4\n  - name: 20261104140347_add_bio.sql\n    checksum: '00123456'\n";
  assert.deepEqual(readLock(objects), lock);
  assert.deepEqual(readLock(objects.replace(/\n/g, "\r\n")), lock);
  assert.deepEqual(readLock(objects.replace("schema: c7bf681b", 'schema: "c7bf681b"')), lock);
  assert.deepEqual(readLock(objects.replace("  - name: 20261104120000_users.sql\n    checksum: c86e9de4\n", "  - checksum: c86e9de4\n    name: 20261104120000_users.sql\n")), lock);
  assert.deepEqual(readLock(objects.replace("  - name: 20261104120000_users.sql\n    checksum: c86e9de4\n", "  - { name: 20261104120000_users.sql, checksum: c86e9de4 }\n")), lock);
  assert.deepEqual(readLock("schema: c7bf681b\nmigrations:\n  - 20261104120000_users.sql c86e9de4\n  - 20261104140347_add_bio.sql 00123456\n"), lock);
  assert.deepEqual(readLock("migrations:\n"), { entries: [] });
  assert.deepEqual(readLock(`version: 1\n${objects}`), lock);
  for (const text of ["version: '1'\nmigrations:\n", "version:\nmigrations:\n", "version: NULL\nmigrations:\n", "version: ~ # none\nmigrations:\n", "version: # none\nmigrations:\n", "migrations:\n"]) assert.deepEqual(readLock(text), { entries: [] }, text);
  // A list written without indentation, as YAML allows.
  assert.deepEqual(readLock(objects.replace(/^  (- |  )/gm, "$1")), lock);
  assert.deepEqual(readLock("schema: c7bf681b\nmigrations:\n- 20261104120000_users.sql c86e9de4\n- 20261104140347_add_bio.sql 00123456\n"), lock);
});

test("the lock refuses what the command line refuses: a key it doesn't know, a key twice, an entry without its name or checksum", () => {
  for (const [text, why] of [
    ["migrations:\n  - name: a.sql\n    checksum: c86e9de4\n    transaction: false\n", "its line 2 has `transaction`, which an entry doesn't have"],
    ["migrations:\n  - name: a.sql\n    checksum: 00000000\n    checksum: c86e9de4\n", "its line 2 gives `checksum` a second time"],
    ["migrations:\n  - name: a.sql\n", "the entry at its line 2 has no checksum"],
    ["migrations:\n  - checksum: c86e9de4\n", "the entry at its line 2 has no name"],
    ["migrations:\n  - a.sql\n", 'its line 2 doesn\'t parse: "a.sql" is a migration\'s name and its checksum'],
    ["schema: c7bf681b\nschema:\nmigrations:\n", "its line 2 gives `schema` a second time"],
    ...["0", "01", "+1", "0x2", "1.0", "one"].map((v) => [`version: ${v}\nmigrations:\n`, `\`version: ${v}\` isn't a lock's version`] as const),
    ["version: 'null'\nmigrations:\n", "`version: null` isn't a lock's version"],
    ["version: # the lock's format\n  2\nmigrations:\n", "its line 2 doesn't parse"],
    ["schema:\n  c7bf681b\nmigrations:\n", "its line 2 doesn't parse"],
    ["migrations:\n  - a.sql c86e9de4\n- b.sql 78ad08c0\n", "its line 3 doesn't parse"],
    ["migrations:\n- name: a.sql\n  checksum: c86e9de4\n  - name: b.sql\n    checksum: 78ad08c0\n", "its line 4 doesn't parse"],
  ] as const) {
    assert.deepEqual(readLock(text), { error: why }, text);
  }
});

test("a lock a newer Reylo wrote is refused by its version, whatever the rest holds", () => {
  assert.deepEqual(readLock("version: 3\nmigrations:\n  - name: a.sql\n    checksum: c86e9de4\n    transaction: false\n"), { newer: 3 });
  assert.deepEqual(readLock('version: "3" # upgraded\nmigrations:\n'), { newer: 3 });
  // 0.11.0's version 2, whose schemas line is passed over.
  assert.deepEqual(readLock("version: 2\nschemas: [app]\nmigrations:\n  - name: a.sql\n    checksum: c86e9de4\n"), readLock("migrations:\n  - name: a.sql\n    checksum: c86e9de4\n"));
});

test("a lock the command line refuses gives migrate its error, and a quoted schema checksum is still held to schema.sql", async () => {
  const root = project();
  await change(root, "users", "create table users (id integer primary key, name text not null);\n");
  const lock = join(root, "reylo", "reylo.lock");
  const text = readFileSync(lock, "utf8");
  // A name that isn't a migration file, a directory's included.
  writeFileSync(lock, text.replace(/^  - name: \S+$/m, "  - name: ."));
  assert.match((await projectMigrations(root)).error ?? "", /^The lock lists \., which isn't in reylo\/migrations\n/);
  assert.match(text, /^# On a conflict, keep main's and run reylo migrate dev\nversion: 1\nschema: /);
  writeFileSync(lock, text.replace(/^version: 1$/m, "version: 3"));
  assert.match((await projectMigrations(root)).error ?? "", /^A newer Reylo wrote reylo\/reylo\.lock\n  Its format is version 3, and Reylo \S+ reads up to version 2\.\n  Upgrade Reylo to read it\.$/);
  writeFileSync(lock, text.replace(/^(    checksum: .*)$/m, "$1\n    transaction: false"));
  assert.match((await projectMigrations(root)).error ?? "", /^Reylo can't read reylo\/reylo\.lock as a lock\n  Its line \d+ doesn't parse\.\n  Write it again from a database that ran its migrations:\n    reylo migrate history pull$/);
  assert.match(text, /^schema: '?[0-9a-f]{8}'?$/m);
  writeFileSync(lock, text.replace(/^schema: '?([0-9a-f]+)'?$/m, 'schema: "$1"'));
  assert.equal((await projectMigrations(root)).error, undefined);
  writeFileSync(join(root, "reylo", "schema.sql"), "create table users (id integer primary key, name text);\n");
  assert.match((await projectMigrations(root)).error ?? "", /^The schema changed since the lock was written/);
});

test("with no lock, the migrations run in name order, init.sql first", async () => {
  const root = project();
  mkdirSync(join(root, "reylo", "migrations"));
  writeFileSync(join(root, "reylo", "schema.sql"), "create table users (id integer primary key, name text not null, bio text);\n");
  writeFileSync(join(root, "reylo", "migrations", "20261106120000_bio.sql"), "alter table users add column bio text;\n");
  writeFileSync(join(root, "reylo", "migrations", "init.sql"), "create table users (id integer primary key, name text not null);\n");
  assert.deepEqual(await names(root), ["init.sql", "20261106120000_bio.sql"]);
});

test("the lock under its old name, alone or beside the lock, gives migrate the error to throw, never the migrations in name order", async () => {
  const root = project();
  await change(root, "users", "create table users (id integer primary key, name text not null);\n");
  const lock = join(root, "reylo", "reylo.lock");
  const old = join(root, "reylo", "reylo-lock.yaml");
  const text = readFileSync(lock, "utf8");
  renameSync(lock, old);
  assert.match((await projectMigrations(root)).error ?? "", /^The lock still has its old name, reylo\/reylo-lock\.yaml\n[\s\S]*\n    git mv reylo\/reylo-lock\.yaml reylo\/reylo\.lock\n/);
  assert.match((await embeddedModule(root)).code, /^export const embedded = \{"error":"The lock still has its old name, reylo\/reylo-lock\.yaml/);
  assert.ok((await embeddedModule(root)).watched.includes(old));
  writeFileSync(lock, text);
  assert.match((await projectMigrations(root)).error ?? "", /^Both reylo\/reylo-lock\.yaml and reylo\/reylo\.lock exist\n[\s\S]*\n    rm reylo\/reylo-lock\.yaml$/);
  rmSync(old);
  assert.equal((await projectMigrations(root)).error, undefined);
});

// The cases engine/migrate/src/commands.rs's and rust/reylo-build's tests read too, so that each refusal reads as `reylo migrate` prints it.
test("each refusal of the lock and the migrations directory reads as reylo migrate prints it", async () => {
  type Case = { why: string; dir?: string; files: Record<string, string>; refusal: string[] };
  const { cases }: { cases: Case[] } = JSON.parse(readFileSync(new URL("../engine/migrate/tests/lock-refusal-cases.json", import.meta.url), "utf8"));
  // Windows' shells take a quoted word in double quotes: each command's line, four spaces in.
  const quoted = (text: string) => (process.platform === "win32" ? text.split("\n").map((line) => (line.startsWith("    ") ? line.replace(/'([^'\n]*)'/g, '"$1"') : line)).join("\n") : text);
  for (const c of cases) {
    const root = project();
    if (c.dir !== undefined) writeFileSync(join(root, ".reylo.yaml"), `direct_url: file:./dev.sqlite\ndir: ${c.dir}\n`);
    for (const [path, text] of Object.entries(c.files)) {
      mkdirSync(dirname(join(root, path)), { recursive: true });
      writeFileSync(join(root, path), text);
    }
    assert.equal((await projectMigrations(root)).error, quoted(c.refusal.join("\n").replace("{reylo}", REYLO_VERSION)), c.why);
    rmSync(root, { recursive: true, force: true });
  }
});

test("a dir or migrate.exclude that names a variable nothing sets gives migrate the error, never another directory's migrations", async () => {
  const root = project();
  // The default directory holds migrations, which a dir nothing sets must not stand in for.
  await change(root, "users", "create table users (id integer primary key);\n");
  const refusal = (key: string, name: string) => `.reylo.yaml: "${key}" names \${${name}}, which neither the environment nor .env.local nor .env sets.`;
  writeFileSync(join(root, ".reylo.yaml"), "direct_url: file:./dev.sqlite\ndir: ${REYLO_TEST_NO_SUCH_DIR}\n");
  assert.equal((await projectMigrations(root)).error, refusal("dir", "REYLO_TEST_NO_SUCH_DIR"));
  // A bundle is built again when an env file that may set it changes.
  for (const file of [".env", ".env.local"]) assert.ok((await projectMigrations(root)).watched.includes(join(root, file)), file);
  assert.equal((await projectFiles(root)).error, refusal("dir", "REYLO_TEST_NO_SUCH_DIR"));
  // The bundle reads no exclude, and carries the migrations; the deploy reads it, and refuses it.
  writeFileSync(join(root, ".reylo.yaml"), "direct_url: file:./dev.sqlite\nmigrate:\n  exclude:\n    tables: [${REYLO_TEST_NO_SUCH_TABLE}]\n");
  assert.equal((await projectMigrations(root)).error, undefined);
  assert.equal((await projectFiles(root)).error, refusal("migrate.exclude.tables", "REYLO_TEST_NO_SUCH_TABLE"));
  rmSync(root, { recursive: true, force: true });
});

test("a project with no migrations gives the bundle none, and builds as before", async () => {
  const root = project();
  assert.equal((await embeddedModule(root)).code, "export const embedded = undefined;\nexport const files = undefined;\n");
  rmSync(root, { recursive: true, force: true });
});

test("a schema.sql checked out with CRLF line endings keeps its stamp", () => {
  const lf = "create function f() returns int as $$\n  select 1\n$$ language sql;\n# made by hand\n";
  assert.equal(schemaChecksum("a", lf.replaceAll("\n", "\r\n")), schemaChecksum("a", lf));
});

// A file that isn't a migration is named for the deploy to refuse, and its text stays out of the app's
// bundle: a secrets file beside the migrations, or a link to one, must never end up in it.
test("a bundle names a file that isn't a migration and carries none of its text", async () => {
  const root = project();
  mkdirSync(join(root, "reylo", "migrations"));
  writeFileSync(join(root, "reylo", "migrations", "init.sql"), "create table users (id integer primary key);\n");
  writeFileSync(join(root, "reylo", "migrations", "secrets.txt"), "a-secret-value\n");
  const { code } = await embeddedModule(root);
  assert.ok(code.includes(`["secrets.txt",""]`), code);
  assert.ok(!code.includes("a-secret-value"), code);
});

// Finding the migrations needs no connection, so a `direct_url` that runs a command doesn't run it.
test("reading a project's migrations runs none of its direct_url's commands", async () => {
  const root = project();
  mkdirSync(join(root, "reylo", "migrations"));
  writeFileSync(join(root, "reylo", "migrations", "init.sql"), "create table users (id integer primary key);\n");
  const ran = join(root, "ran");
  writeFileSync(join(root, ".reylo.yaml"), `direct_url: $(touch ${ran} && echo file:./dev.sqlite)\n`);
  await projectMigrations(root);
  await embeddedModule(root);
  assert.equal(readdirSync(root).includes("ran"), false);
});

test("a schema migrate.schema declares runs none of its commands in a bundle, and a schema.sql it doesn't read gives migrate the error to throw", async () => {
  const root = project();
  mkdirSync(join(root, "reylo", "migrations"));
  writeFileSync(join(root, "reylo", "migrations", "init.sql"), "create table users (id integer primary key);\n");
  const ran = join(root, "ran");
  writeFileSync(join(root, ".reylo.yaml"), `direct_url: file:./dev.sqlite\nmigrate:\n  schema: $(touch ${ran} && cat schema.sql)\n`);
  assert.deepEqual(await names(root), ["init.sql"]);
  const { code } = await embeddedModule(root);
  assert.match(code, /^export const embedded = \[\{"name":"init.sql"/);
  assert.ok(!code.includes('"schema"'), "no schema to check");
  assert.equal(readdirSync(root).includes("ran"), false);
  writeFileSync(join(root, "reylo", "schema.sql"), "create table users (id integer primary key);\n");
  const error = ".reylo.yaml sets migrate.schema, which doesn't name reylo/schema.sql: add that path to its command, delete the file, or take migrate.schema out of .reylo.yaml";
  assert.equal((await projectMigrations(root)).error, error);
  assert.match((await embeddedModule(root)).code, new RegExp(`export const files = \\{"error":${JSON.stringify(error).replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}\\}`));
  // One it reads is part of the schema, which the lock's checksum is of: the file alone isn't held to it.
  writeFileSync(join(root, ".reylo.yaml"), "direct_url: file:./dev.sqlite\nmigrate:\n  schema: $(cat reylo/auth.sql reylo/schema.sql)\n");
  assert.deepEqual(await names(root), ["init.sql"]);
  assert.ok(!(await embeddedModule(root)).code.includes('"schema"'), "no schema to check");
  // As the engine's test of the same rule has them (engine/native/src/project.rs).
  const refused = async (schema: string) => {
    writeFileSync(join(root, ".reylo.yaml"), `direct_url: file:./dev.sqlite\nmigrate:\n  schema: ${schema}\n`);
    return (await projectMigrations(root)).error;
  };
  for (const named of ["$(cat schema/a.sql reylo/schema.sql)", "$(cat ./reylo/schema.sql && cat schema/a.sql)", "$(cat 'reylo/schema.sql'; cat schema/a.sql)"]) assert.equal(await refused(named), undefined, named);
  for (const other of ["$(cat schema/a.sql)", "$(cat old/reylo/schema.sql)", "$(cat ../reylo/schema.sql)", "$(cat reylo/schema.sql.bak)", '"-- moved from reylo/schema.sql\\n$(cat schema/a.sql)"']) assert.equal(await refused(other), error, other);
});

test("no module reads reylo's placeholder with `in`, on which webpack and Rspack fail a production build", () => {
  // Both inline an export whose value is `undefined`, as the placeholder's are in a project with no
  // migrations, and then fail the build on `in` over it ("inlined export name"): a value is read
  // off a property instead (src/migrate.ts).
  const src = new URL("../src/", import.meta.url);
  let readers = 0;
  for (const file of readdirSync(src).filter((f) => f.endsWith(".ts"))) {
    const text = readFileSync(new URL(file, src), "utf8");
    const imported = /import\s*\{([^}]*)\}\s*from\s*"\.\/embedded-migrations\.ts"/.exec(text);
    if (!imported) continue;
    readers++;
    for (const name of imported[1]!.split(",").map((s) => s.trim().split(/\s+as\s+/).pop()!).filter(Boolean)) {
      assert.doesNotMatch(text, new RegExp(`\\bin\\s+${name}\\b`), `${file} reads ${name} with \`in\``);
    }
  }
  assert.ok(readers > 0);
});

// A bundler plugin's `project` option names the project whose migrations the bundle carries,
// where the build runs in another package: an app, or the tests of one, that runs the migrations
// a database package owns.
test("a named directory gives the bundle its project's migrations, from wherever the build runs, and fails the build where there are none", async () => {
  const { db, app } = workspace();
  const want = `export const embedded = [{"name":"init.sql","sql":"create table users (id integer primary key);\\n"}];\nexport const files = {"files":[["init.sql","create table users (id integer primary key);\\n"]]};\n`;
  // The build's own project has none.
  assert.equal((await embeddedModule(app)).code, "export const embedded = undefined;\nexport const files = undefined;\n");
  // The project's directory, or any directory in it.
  for (const dir of [db, join(db, "reylo", "migrations")]) {
    const named = await embeddedModule(dir, true);
    assert.equal(named.error, undefined);
    assert.equal(named.code, want);
    assert.ok(named.dirs.includes(join(db, "reylo", "migrations")));
  }
  // The option names the project for this build alone, whatever REYLO_CONFIG names for the process.
  const before = process.env.REYLO_CONFIG;
  process.env.REYLO_CONFIG = join(app, ".reylo.yaml");
  try {
    assert.equal((await embeddedModule(db, true)).code, want);
  } finally {
    if (before === undefined) delete process.env.REYLO_CONFIG;
    else process.env.REYLO_CONFIG = before;
  }
  // A project with no migrations, or a directory that isn't there, fails the build, rather than a deploy that finds none.
  const none = (await embeddedModule(app, true)).error ?? "";
  assert.match(none, /^The project option names .*migrator, and its project has no migrations directory/);
  assert.ok(none.includes(join(app, "reylo", "migrations")), none);
  assert.match((await embeddedModule(join(app, "nope"), true)).error ?? "", /^The project option names .*nope, which is not a directory/);
  // Nor does a variable the deploy's settings name, which nothing sets, hide that there are none.
  writeFileSync(join(app, ".reylo.yaml"), "direct_url: file:./dev.sqlite\nmigrate:\n  exclude:\n    tables: [\"${UNSET_IN_THIS_TEST}\"]\n");
  assert.match((await embeddedModule(app, true)).error ?? "", /its project has no migrations directory/);
  rmSync(join(app, ".reylo.yaml"));
  // An empty migrations directory is a project before its first migration, and builds.
  mkdirSync(join(app, "reylo", "migrations"), { recursive: true });
  assert.equal((await embeddedModule(app, true)).error, undefined);
});
