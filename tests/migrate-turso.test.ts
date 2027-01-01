import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { nativeBinary } from "../src/native.ts";
import { DRIVERS, driver } from "./helpers.ts";

// A project on Turso's own engine whose SQL holds its full-text index, which Reylo's SQLite can't
// read: every command reaches the file, and its shadow databases, through the project's
// @tursodatabase/database.
// Each project's shadow files go to a temporary directory of its own, which every command leaves without one.
function reylo(root: string, args: string[]) {
  const env: NodeJS.ProcessEnv = { ...process.env, REYLO_NODE: process.execPath, TMPDIR: join(root, "tmp") };
  delete env.CI;
  const r = spawnSync(nativeBinary(), args, { cwd: root, encoding: "utf8", env });
  assert.deepEqual(readdirSync(join(root, "tmp")).filter((f) => f.startsWith("reylo-shadow-")), [], `${args.join(" ")} left its shadows`);
  return { status: r.status, out: r.stdout + r.stderr };
}

function project(prefix: string, turso = true, javascript = true, installed = join("@tursodatabase", "database")) {
  const root = realpathSync(mkdtempSync(join(tmpdir(), prefix)));
  mkdirSync(join(root, "tmp"));
  if (javascript) writeFileSync(join(root, "package.json"), `{ "type": "module" }`);
  writeFileSync(join(root, ".reylo.yaml"), "direct_url: file:./dev.db\n");
  if (turso) {
    mkdirSync(join(root, "node_modules", "@tursodatabase"), { recursive: true });
    symlinkSync(join(DRIVERS, installed), join(root, "node_modules", "@tursodatabase", "database"));
  }
  return root;
}

const { connect } = driver("@tursodatabase/database");
const ok = (r: { status: number | null; out: string }) => assert.equal(r.status, 0, r.out);
const migration = (root: string, name: string) => readFileSync(join(root, "reylo", "migrations", readdirSync(join(root, "reylo", "migrations")).find((f) => f.endsWith(`_${name}.sql`))!), "utf8");

test("schema lint checks a foreign key on Turso's own engine", async () => {
  const root = project("reylo-migrate-turso-keys-");
  const made = await connect(join(root, "dev.db"));
  await made.close();
  ok(reylo(root, ["migrate", "init"]));
  const schema = join(root, "reylo", "schema.sql");
  const tables = "create table users (id integer primary key); create table docs (id integer primary key, body text, user_id integer references users(id)); create index docs_fts on docs using fts (body);";
  for (const index of ["", " create index docs_user on docs(user_id) where body is not null;"]) {
    writeFileSync(schema, tables + index);
    const refused = reylo(root, ["migrate", "new", "docs"]);
    assert.equal(refused.status, 1, refused.out);
    assert.match(refused.out, /foreign key with no matching index: docs \(user_id\) → users/);
  }
  writeFileSync(schema, tables + " create index docs_user on docs(user_id) where user_id is not null;");
  ok(reylo(root, ["migrate", "new", "docs"]));
  rmSync(join(root, "reylo", "reylo.lock"), { force: true });
  ok(reylo(root, ["migrate", "deploy", "--dry-run"]));
  rmSync(root, { recursive: true, force: true });
});

test("reylo migrate adds a full-text index to a file on Turso's engine, and keeps running on it, through the project's own Turso", async () => {
  const root = project("reylo-migrate-turso-");
  const made = await connect(join(root, "dev.db"));
  await made.exec("create table docs (id integer primary key, body text not null); insert into docs (body) values ('kiwi venture')");
  await made.close();
  ok(reylo(root, ["migrate", "init"]));

  // The first full-text index, planned on shadow databases and run on the file by Turso's engine.
  writeFileSync(join(root, "reylo", "schema.sql"), "create table docs (id integer primary key, body text not null, title text);\ncreate index docs_fts on docs using fts (body);\ncreate index docs_title_fts on docs using fts (title);\n");
  ok(reylo(root, ["migrate", "new", "search"]));
  assert.match(migration(root, "search"), /using fts \(title\)/i);
  ok(reylo(root, ["migrate", "dev"]));
  ok(reylo(root, ["migrate", "status"]));
  const sqlite = new DatabaseSync(join(root, "dev.db"));
  assert.throws(() => sqlite.prepare("select 1 from docs").all(), /malformed database schema/);
  // Turso's engine locks its file to one process at a time.
  sqlite.close();

  // A renamed column rewrites the index on the file and in the shadows alike, so nothing drifts.
  writeFileSync(join(root, "reylo", "schema.sql"), "create table docs (id integer primary key, content text not null, title text);\ncreate index docs_fts on docs using fts (content);\ncreate index docs_title_fts on docs using fts (title);\n");
  ok(reylo(root, ["migrate", "new", "content", "--rename", "docs.body=docs.content"]));
  ok(reylo(root, ["migrate", "dev"]));
  ok(reylo(root, ["migrate", "status"]));

  // A migration can use the index, since its shadows are on Turso's engine too.
  writeFileSync(join(root, "reylo", "migrations", "20991231000000_backfill.sql"), "update docs set title = 'kiwi' where fts_match(content, 'kiwi') and title is null;\n");
  ok(reylo(root, ["migrate", "dev"]));
  ok(reylo(root, ["migrate", "status"]));

  // A feature the file isn't opened with, as the app opens it, is refused in a shadow, before it reaches the file.
  writeFileSync(join(root, "reylo", "schema.sql"), "create table docs (id integer primary key, content text not null, title text);\ncreate index docs_fts on docs using fts (content);\ncreate index docs_title_fts on docs using fts (title);\ncreate table doubled (a int, b int as (a * 2));\n");
  const generated = reylo(root, ["migrate", "new", "doubled"]);
  assert.notEqual(generated.status, 0);
  assert.match(generated.out, /Generated columns require/);
  writeFileSync(join(root, "reylo", "schema.sql"), "create table docs (id integer primary key, content text not null, title text);\ncreate index docs_fts on docs using fts (content);\ncreate index docs_title_fts on docs using fts (title);\n");

  // A migration that leaves a row with no parent is refused and rolled back, though Turso's engine before 0.9 checks no foreign key.
  writeFileSync(join(root, "reylo", "migrations", "20991231000001_orphans.sql"), "create table notes (id integer primary key, doc_id integer references docs (id));\ninsert into notes (doc_id) values (999);\n");
  const orphan = reylo(root, ["migrate", "dev"]);
  assert.notEqual(orphan.status, 0);
  assert.match(orphan.out, /1 rows break a foreign key after this migration/);
  // A rename Turso's engine would write back as a file it can't open is refused before it runs.
  writeFileSync(join(root, "reylo", "migrations", "20991231000001_orphans.sql"), "alter table docs rename column title to \"title text\";\n");
  const rename = reylo(root, ["migrate", "dev"]);
  assert.notEqual(rename.status, 0);
  assert.match(rename.out, /would leave a file Turso can't open again/);
  // An index the same migration makes before the rename is held to the guard too, and the migration rolls back whole.
  writeFileSync(join(root, "reylo", "migrations", "20991231000001_orphans.sql"), "create table notes (id integer primary key, body text);\ncreate index notes_fts on notes using fts (body);\nalter table notes rename column body to \"note body\";\n");
  assert.match(reylo(root, ["migrate", "dev"]).out, /would leave a file Turso can't open again/);
  // So is a column the index's weights name, which Turso's engine itself refuses to read back.
  writeFileSync(join(root, "reylo", "migrations", "20991231000001_orphans.sql"), "create table notes (id integer primary key, body text, title text);\ncreate index \"notes using backing_btree\" on notes using 'fts' (body, title) with (weights = 'body=2.0');\nalter table notes rename column body to content;\n");
  assert.match(reylo(root, ["migrate", "dev"]).out, /would leave a file Turso can't open again, since it can't read the full-text index back: .*weights/);
  rmSync(join(root, "reylo", "migrations", "20991231000001_orphans.sql"));
  ok(reylo(root, ["migrate", "status"]));

  // reylo sql reads through Turso's engine too, and the index answers a search.
  const ran = reylo(root, ["sql", "select content from docs where fts_match(content, 'kiwi')"]);
  ok(ran);
  assert.match(ran.out, /kiwi venture/);
  const db = await connect(join(root, "dev.db"), { experimental: ["index_method"] });
  await db.exec("update docs set title = 'tropical fruit' where title = 'kiwi'");
  const found = (await (await db.prepare("select id from docs where fts_match(title, 'tropical') and fts_match(content, 'kiwi')")).all()) as { id: number }[];
  assert.deepEqual(found.map((r) => Number(r.id)), [1]);
  await db.close();
});

test("reylo migrate alters a table that has a full-text index on Turso 0.9 too", async () => {
  const root = project("reylo-migrate-turso-next-", true, true, "turso-0.9");
  const next = driver("turso-0.9");
  const made = await next.connect(join(root, "dev.db"), { experimental: ["index_method"] });
  await made.exec("create table docs (id integer primary key, body text not null); create index docs_fts on docs using fts (body); insert into docs (body) values ('kiwi venture')");
  await made.close();
  ok(reylo(root, ["migrate", "init"]));
  // The index stays in place under the change, so it is held to the check that Turso reads it back.
  writeFileSync(join(root, "reylo", "schema.sql"), "create table docs (id integer primary key, body text not null, tag text);\ncreate index docs_fts on docs using fts (body);\n");
  ok(reylo(root, ["migrate", "new", "tag"]));
  ok(reylo(root, ["migrate", "dev"]));
  ok(reylo(root, ["migrate", "status"]));
  assert.match(reylo(root, ["sql", "select id, body, tag from docs where fts_match(body, 'kiwi')"]).out, /kiwi venture/);
  rmSync(root, { recursive: true, force: true });
});

test("reylo migrate init reads a file that already holds a full-text index", async () => {
  const root = project("reylo-migrate-turso-init-");
  const made = await connect(join(root, "dev.db"), { experimental: ["index_method"] });
  await made.exec("create table docs (id integer primary key, body text); create index docs_fts on docs using fts (body)");
  await made.close();
  ok(reylo(root, ["migrate", "init"]));
  const schema = readFileSync(join(root, "reylo", "schema.sql"), "utf8");
  assert.match(schema, /using fts \(body\)/i);
  assert.doesNotMatch(schema, /__turso_internal/);
  ok(reylo(root, ["migrate", "status"]));
});

test("reylo migrate init reads a file in Turso's MVCC journal, which SQLite can't open at all", async () => {
  const root = project("reylo-migrate-turso-mvcc-");
  const made = await connect(join(root, "dev.db"), { experimental: ["index_method"] });
  await made.exec("pragma journal_mode = 'mvcc'");
  await made.exec("create table docs (id integer primary key, body text); create index docs_fts on docs using fts (body)");
  await made.close();
  ok(reylo(root, ["migrate", "init"]));
  assert.match(readFileSync(join(root, "reylo", "schema.sql"), "utf8"), /using fts \(body\)/i);
  ok(reylo(root, ["migrate", "status"]));
});

test("reylo migrate refuses an index method no engine has, and says what it needs where the project has no Turso", async () => {
  const root = project("reylo-migrate-turso-missing-", false);
  const plain = new DatabaseSync(join(root, "dev.db"));
  plain.exec("create table docs (id integer primary key, body text)");
  plain.close();
  ok(reylo(root, ["migrate", "init"]));
  writeFileSync(join(root, "reylo", "schema.sql"), "create table docs (id integer primary key, body text);\ncreate index docs_fts on docs using ftx (body);\n");
  // A method Turso's engine doesn't have is no SQL of Turso's: SQLite refuses it, and nothing reaches the file.
  const typo = reylo(root, ["migrate", "new", "search"]);
  assert.notEqual(typo.status, 0);
  assert.match(typo.out, /near "using": syntax error/);
  // A real one runs on the file through Turso's engine alone, which this project doesn't have: the file stays SQLite's.
  writeFileSync(join(root, "reylo", "schema.sql"), "create table docs (id integer primary key, body text);\ncreate index docs_fts on docs using fts (body);\n");
  const dev = reylo(root, ["migrate", "new", "search"]);
  assert.notEqual(dev.status, 0);
  assert.match(dev.out, /the project's SQL needs Turso's own engine, since it holds a full-text or vector index\. Reylo Migrate runs that engine through the project's @tursodatabase\/database, and the project has none \(Cannot find module '@tursodatabase\/database'\): install @tursodatabase\/database in the project/);
  const after = new DatabaseSync(join(root, "dev.db"));
  assert.deepEqual(after.prepare("select name from sqlite_schema where sql like '%using fts%'").all(), []);
  after.close();
});

test("reylo migrate says what reaches Turso's engine, and advises no install, in a project of another language", async () => {
  const root = project("reylo-migrate-turso-other-", false, false);
  const plain = new DatabaseSync(join(root, "dev.db"));
  plain.exec("create table docs (id integer primary key, body text)");
  plain.close();
  ok(reylo(root, ["migrate", "init"]));
  writeFileSync(join(root, "reylo", "schema.sql"), "create table docs (id integer primary key, body text);\ncreate index docs_fts on docs using fts (body);\n");
  const dev = reylo(root, ["migrate", "new", "search"]);
  assert.notEqual(dev.status, 0);
  assert.match(dev.out, /the project's SQL needs Turso's own engine, since it holds a full-text or vector index\. Reylo Migrate runs the release of it the project locks, and found none in a go\.mod, Cargo\.lock, uv\.lock or poetry\.lock, nor an installed @tursodatabase\/database\.\n  To deploy to a Turso Cloud URL, which needs no engine here:\n    reylo migrate deploy --url <url>/);
  assert.doesNotMatch(dev.out, /: install/);

  // A file Turso's engine made says what in it needs the engine.
  rmSync(join(root, "dev.db"));
  const made = await connect(join(root, "dev.db"));
  await made.exec("pragma journal_mode = 'mvcc'");
  await made.exec("create table docs (id integer primary key, body text)");
  await made.close();
  const status = reylo(root, ["migrate", "status"]);
  assert.notEqual(status.status, 0);
  assert.match(status.out, /dev\.db needs Turso's own engine, since it's in Turso's MVCC journal\. Reylo Migrate runs the release of it the project locks, and found none/);
});

test("reylo migrate reaches Turso's engine through an installed package where the project has no package.json", async () => {
  const root = project("reylo-migrate-turso-bare-", true, false);
  const made = await connect(join(root, "dev.db"), { experimental: ["index_method"] });
  await made.exec("create table docs (id integer primary key, body text); create index docs_fts on docs using fts (body)");
  await made.close();
  ok(reylo(root, ["migrate", "init"]));
  ok(reylo(root, ["migrate", "status"]));
});

// A Go project, which holds no JavaScript: Turso's engine is the shared library its go.mod requires.
function goProject(prefix: string, version: string) {
  const root = project(prefix, false, false);
  writeFileSync(join(root, "go.mod"), `module app\n\ngo 1.24\n\nrequire turso.tech/database/tursogo ${version}\n\nrequire github.com/tursodatabase/turso-go-platform-libs ${version} // indirect\n`);
  return root;
}

test("reylo migrate runs Turso's engine from the library a Go project locks", async () => {
  const root = goProject("reylo-migrate-turso-go-", "v0.9.0-pre.9");
  const made = await connect(join(root, "dev.db"));
  await made.exec("pragma journal_mode = 'mvcc'");
  await made.exec("create table docs (id integer primary key, body text not null, raw blob); insert into docs (body, raw) values ('kiwi venture', x'00ff')");
  await made.close();
  ok(reylo(root, ["migrate", "init"]));
  writeFileSync(join(root, "reylo", "schema.sql"), "create table docs (id integer primary key, body text not null, raw blob, title text);\ncreate table notes (id integer primary key, doc_id integer references docs (id));\ncreate index notes_doc on notes (doc_id);\n");
  ok(reylo(root, ["migrate", "new", "notes"]));
  ok(reylo(root, ["migrate", "dev"]));
  ok(reylo(root, ["migrate", "status"]));
  const ran = reylo(root, ["sql", "--format", "json", "select id, body, raw, title, 1.5 as real from docs"]);
  ok(ran);
  assert.match(ran.out, /kiwi venture/);
  assert.match(ran.out, /00ff/);
  // Every statement of a migration runs, those of a trigger's body and one after a comment among them.
  writeFileSync(join(root, "reylo", "schema.sql"), readFileSync(join(root, "reylo", "schema.sql"), "utf8") + "create table log (id integer primary key, said text);\ncreate trigger docs_log after insert on docs begin insert into log (said) values ('one; two'); insert into log (said) values (new.body); end;\n");
  writeFileSync(join(root, "reylo", "migrations", "20991230000000_log.sql"), "create table log (id integer primary key, said text);\ncreate trigger docs_log after insert on docs begin insert into log (said) values ('one; two'); insert into log (said) values (new.body); end;\n-- é; not a statement\ninsert into docs (body) values ('última');\n/* last; */ insert into docs (body) values ('the end')");
  ok(reylo(root, ["migrate", "dev"]));
  assert.match(reylo(root, ["sql", "select group_concat(said, '|') as said from log"]).out, /one; two\|última\|one; two\|the end/);
  // A migration that fails leaves the file as it was.
  writeFileSync(join(root, "reylo", "migrations", "20991231000000_broken.sql"), "create table half (id integer primary key);\ninsert into nowhere values (1);\n");
  const broken = reylo(root, ["migrate", "dev"]);
  assert.notEqual(broken.status, 0);
  assert.match(broken.out, /no such table: nowhere/);
  rmSync(join(root, "reylo", "migrations", "20991231000000_broken.sql"));
  ok(reylo(root, ["migrate", "status"]));
  rmSync(root, { recursive: true, force: true });
});

test("reylo migrate refuses a full-text index where Turso built the locked library without it, and a release with no library", () => {
  for (const [version, why] of [
    ["v0.9.0-pre.9", /unknown module name.*fts.*: Turso builds full-text search into its library only after 0\.9\.0-pre\.9, so lock a later release/],
    ["v0.9.0-pre.10", /go\.mod locks Turso 0\.9\.0-pre\.10, and Turso has published no library of that release: lock another/],
    ["v0.7.2", /go\.mod locks Turso 0\.7\.2, older than the 0\.8\.0 Reylo Migrate reads/],
  ] as const) {
    const root = goProject("reylo-migrate-turso-go-fts-", version);
    const plain = new DatabaseSync(join(root, "dev.db"));
    plain.exec("create table docs (id integer primary key, body text)");
    plain.close();
    ok(reylo(root, ["migrate", "init"]));
    writeFileSync(join(root, "reylo", "schema.sql"), "create table docs (id integer primary key, body text);\ncreate index docs_fts on docs using fts (body);\n");
    const refused = reylo(root, ["migrate", "new", "search"]);
    assert.notEqual(refused.status, 0);
    assert.match(refused.out, why);
    rmSync(root, { recursive: true, force: true });
  }
});
