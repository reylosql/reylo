import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, realpathSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { nativeBinary } from "../src/native.ts";
import { migrate as migrateAny, type MigrationConnection } from "../src/migrate.ts";
import { DRIVERS, driver, ROOT } from "./helpers.ts";

// `migrate(db)` runs Reylo Migrate's own deploy, built to WebAssembly (REYLO_MIGRATE_WASM, which a
// checkout's cargo build or CI's names), on the app's own SQLite connection, as `migrate(client)`
// does on Postgres and MySQL. The migrations are written by hand, applied to a development database
// and locked by the command line, as a developer locks them, and the command line's `status` reads
// what the deploy recorded.

const migrate = (db: unknown) => migrateAny(db as MigrationConnection);

type Migration = { name: string; sql: string };
const USERS = { name: "20261105120000_users.sql", sql: "create table users (id integer primary key, name text not null);\n" };
const BIO = { name: "20261106120000_bio.sql", sql: "alter table users add column bio text;\n" };
const AGE = { name: "20261106130000_age.sql", sql: "alter table users add column age integer;\n" };
const FTS = { name: "20261107120000_fts.sql", sql: "create index users_name_fts on users using fts (name);\n" };
const POSTS = { name: "20261107120000_posts.sql", sql: "create table posts (id integer primary key, user_id integer references users (id) on delete cascade);\n" };
// A table's rebuild: its drop cascades to `posts` where foreign keys are on as it runs.
const REBUILD = { name: "20261108120000_rebuild.sql", sql: "create table users_new (id integer primary key, name text not null);\ninsert into users_new select id, name from users;\ndrop table users;\nalter table users_new rename to users;\n" };

function command(root: string, ...args: string[]) {
  const env = { ...process.env };
  delete env.CI;
  return spawnSync(nativeBinary(), args, { cwd: root, encoding: "utf8", env });
}

/** Runs the command line in `root`, and fails the test where it fails. */
function reylo(root: string, ...args: string[]) {
  const r = command(root, ...args);
  assert.equal(r.status, 0, `reylo ${args.join(" ")}: ${r.stdout}${r.stderr}`);
}

/** Adds `migrations` to the project, applied to its development database and locked. */
function add(root: string, ...migrations: Migration[]) {
  for (const m of migrations) writeFileSync(join(root, "reylo", "migrations", m.name), m.sql);
  // `dev` writes the lock again once there is one; the first is written from the database's history.
  const locked = existsSync(join(root, "reylo", "reylo.lock"));
  reylo(root, "migrate", "dev");
  if (!locked) reylo(root, "migrate", "lock");
}

/** A project of SQLite migrations, with Turso's engine in its install for a migration only it runs. */
function project(...migrations: Migration[]): string {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "reylo-migrate-sqlite-")));
  writeFileSync(join(root, "package.json"), `{ "type": "module" }`);
  writeFileSync(join(root, ".reylo.yaml"), "direct_url: sqlite:dev.db\n");
  mkdirSync(join(root, "reylo", "migrations"), { recursive: true });
  mkdirSync(join(root, "node_modules"));
  symlinkSync(ROOT, join(root, "node_modules", "reylo"));
  symlinkSync(join(DRIVERS, "@tursodatabase"), join(root, "node_modules", "@tursodatabase"));
  add(root, ...migrations);
  return root;
}

/** `reylo migrate status` on the file at `path`: 0 where every migration ran as locked. */
function status(root: string, path: string) {
  const r = spawnSync(nativeBinary(), ["migrate", "status", "--url", `sqlite:${path}`], { cwd: root, encoding: "utf8" });
  return { code: r.status, out: r.stdout + r.stderr };
}

// The directory is the process's, so the tests that change it take turns, wherever a runner runs them at once.
let turn: Promise<unknown> = Promise.resolve();

/** Runs `work` in `root`, as an app that starts in its project's directory. */
function inProject<T>(root: string, work: () => Promise<T>): Promise<T> {
  const run = turn.catch(() => undefined).then(async () => {
    const was = process.cwd();
    process.chdir(root);
    try {
      return await work();
    } finally {
      process.chdir(was);
    }
  });
  turn = run;
  return run;
}

type Kind = "turso" | "compat" | "better-sqlite3" | "node:sqlite";
const KINDS: Kind[] = ["turso", "compat", "better-sqlite3", "node:sqlite"];

/** A connection of `kind` to the file at `path`: every SQLite client `migrate(db)` takes. */
async function open(kind: Kind, path: string): Promise<any> {
  if (kind === "turso") return driver("@tursodatabase/database").connect(path);
  if (kind === "compat") return new (driver("@tursodatabase/database/compat").Database)(path);
  if (kind === "better-sqlite3") return new (driver("better-sqlite3"))(path);
  return new DatabaseSync(path);
}

/** The rows of `sql` on any of them. */
async function rows(db: any, sql: string): Promise<Record<string, unknown>[]> {
  return (await (await db.prepare(sql)).all()) as Record<string, unknown>[];
}

const count = async (db: any, sql: string) => Number(Object.values((await rows(db, sql))[0]!)[0]);
const history = async (db: any) => (await rows(db, "select name from __reylo_migrations order by rowid")).map((r) => r.name);

test("SQLite refuses unbound parameters in the schema and pending migrations before dev, deploy or a client runs them", async () => {
  const root = project(USERS, BIO);
  const dir = join(root, "reylo");
  rmSync(join(dir, "reylo.lock"));
  const db = new DatabaseSync(join(root, "dev.db"));
  try {
    db.exec("insert into users values (1, 'ada', 'kept')");
    const schema = join(dir, "schema.sql");
    writeFileSync(schema, "create table t as select ?2 as x;");
    const check = command(root, "migrate", "dev");
    assert.equal(check.status, 1);
    assert.match(check.stdout + check.stderr, /schema\.sql[\s\S]*parameter '\?2'/);
    rmSync(schema);
    writeFileSync(join(dir, "migrations", AGE.name), AGE.sql);
    writeFileSync(join(dir, "migrations", "20261213000000_update.sql"), "update users set bio = :bio;");
    for (const action of ["dev", "deploy"]) {
      const r = command(root, "migrate", action);
      assert.equal(r.status, 1, r.stdout + r.stderr);
      assert.match(r.stdout + r.stderr, /update\.sql[\s\S]*parameter ':bio'/);
    }
    await assert.rejects(inProject(root, () => migrate(db)), /deploy refused:[\s\S]*update\.sql[\s\S]*parameter ':bio'/);
    assert.deepEqual(await history(db), [USERS.name, BIO.name]);
    assert.equal(db.prepare("select bio from users").get()!.bio, "kept");
  } finally {
    db.close();
  }
});

test("a file with a libSQL vector index refuses unbound parameters on the local libSQL engine", () => {
  const root = project({ ...USERS, sql: "create table docs (id integer primary key, emb F32_BLOB(3), note text); create index docs_emb on docs (libsql_vector_idx(emb));" });
  reylo(root, "run", "insert into docs (id, note) values (1, 'kept')");
  const update = command(root, "run", "update docs set note = :note");
  assert.equal(update.status, 1);
  assert.match(update.stdout + update.stderr, /parameter ':note'/);
  assert.match(command(root, "run", "select note from docs").stdout, /kept/);
  reylo(root, "run", 'create virtual table "$docs;@part" using fts5(body); create virtual table vocab using fts5vocab($docs;@part, row); select * from vocab;');
});

test("Turso checks the whole plan before dev or reset changes a table", () => {
  const root = project(USERS, FTS);
  reylo(root, "run", "insert into users values (1, 'kept')");
  rmSync(join(root, "reylo", "reylo.lock"));
  const dir = join(root, "reylo", "migrations");
  writeFileSync(join(dir, "20261212000000_clear.sql"), "delete from users;");
  writeFileSync(join(dir, "20261213000000_array.sql"), "select ARRAY[?][1];");
  for (const args of [["migrate", "dev"], ["db", "reset"]]) {
    const r = command(root, ...args);
    assert.equal(r.status, 1, r.stdout + r.stderr);
    assert.match(r.stdout + r.stderr, /array\.sql[\s\S]*Unbound SQLite parameter/);
    assert.match(command(root, "run", "select name from users").stdout, /kept/);
  }
});

test("migrate(db) on Turso checks expressions inside arrays and subscripts, not quoted names or strings", async () => {
  const root = project(USERS);
  const db = await driver("@tursodatabase/database").connect(join(root, "turso.db"), { experimental: ["custom_types"] });
  try {
    await inProject(root, () => migrate(db));
    await db.exec("insert into users values (1, 'ada')");
    rmSync(join(root, "reylo", "reylo.lock"));
    const file = join(root, "reylo", "migrations", BIO.name);
    for (const sql of [
      "delete from users where ARRAY[?][1] is null",
      "delete from users where ARRAY[1][:slot] is null",
      "delete from users where ARRAY['a]b', ?][2] is null",
      "delete from users where array_length(ARRAY[1][1::hi]) = 0",
      "drop table if exists [old--copy]; delete from users where ? is null",
      "drop table if exists [old/*copy]; delete from users where ? is null",
    ]) {
      writeFileSync(file, sql);
      await assert.rejects(inProject(root, () => migrate(db)), /bio\.sql[\s\S]*Unbound SQLite parameter/, sql);
    }
    writeFileSync(file, "-- a\0b\ndelete from users where ? is null");
    await assert.rejects(inProject(root, () => migrate(db)), /bio\.sql[\s\S]*NUL character/);
    assert.equal(await count(db, "select count(*) from users"), 1);
    assert.deepEqual(await history(db), [USERS.name]);
    const quoted = "\uFEFFdrop table if exists [@archive]; select ARRAY['?', ':x'][1:2] as [@a] order by [@a];";
    writeFileSync(file, quoted);
    assert.deepEqual(await inProject(root, () => migrate(db)), [BIO.name]);
    assert.equal((await rows(db, "select sql from __reylo_migrations order by rowid desc limit 1"))[0]!.sql, quoted);
  } finally {
    await db.close();
  }
});

test("a SQLite database that already ran a migration with a parameter can start a new history without running it again", () => {
  const root = project(USERS, BIO);
  const db = new DatabaseSync(join(root, "dev.db"));
  try {
    // What an earlier deploy left, with the affected row since repaired.
    const name = "20261213000000_update.sql";
    const sql = "update users set bio = :bio;";
    db.exec("insert into users values (1, 'ada', 'restored')");
    db.prepare("insert into __reylo_migrations (name, sql, applied_at) values (?, ?, '2099-01-01')").run(name, sql);
    writeFileSync(join(root, "reylo", "migrations", name), sql);
    const dev = command(root, "migrate", "dev");
    assert.equal(dev.status, 1);
    assert.match(dev.stdout + dev.stderr, /parameter ':bio'/);
    renameSync(join(root, "reylo"), join(root, "reylo-old"));
    reylo(root, "migrate", "init");
    reylo(root, "migrate", "dev");
    assert.equal(db.prepare("select bio from users").get()!.bio, "restored");
    assert.deepEqual(db.prepare("select name from __reylo_migrations").all().map((r) => r.name), ["init.sql"]);
  } finally {
    db.close();
  }
});

test("an empty SQLite schema needs history push even on the database that ran init", () => {
  const root = project({ ...USERS, sql: "select 1;" });
  const db = new DatabaseSync(join(root, "dev.db"));
  try {
    db.prepare("update __reylo_migrations set sql = ? where name = ?").run("select :id;", USERS.name);
    renameSync(join(root, "reylo"), join(root, "reylo-old"));
    reylo(root, "migrate", "init");
    assert.equal(existsSync(join(root, "reylo", "migrations", "init.sql")), false);
    reylo(root, "migrate", "history", "push");
    reylo(root, "migrate", "dev");
    assert.deepEqual(db.prepare("select name from __reylo_migrations").all(), []);
  } finally {
    db.close();
  }
});

test("migrate(db) runs the locked migrations on every SQLite client, each once, as reylo migrate status reads them", async () => {
  const root = project(USERS, BIO);
  for (const kind of KINDS) {
    const path = join(root, `${kind.replace(/\W/g, "")}.db`);
    const db = await open(kind, path);
    try {
      assert.deepEqual(await inProject(root, () => migrate(db)), [USERS.name, BIO.name], kind);
      assert.deepEqual(await inProject(root, () => migrate(db)), [], kind);
      await db.exec("insert into users (name, bio) values ('ada', 'hi')");
      assert.deepEqual(await history(db), [USERS.name, BIO.name], kind);
    } finally {
      await db.close();
    }
    const s = status(root, path);
    assert.equal(s.code, 0, `${kind}: ${s.out}`);
  }
});

test("migrate(db): a migration that fails rolls back alone and names itself, one that breaks a foreign key included", async () => {
  // Each fails on the rows a database holds, not on the empty development database.
  const UNIQUE = { name: "20261107120000_unique.sql", sql: "create unique index users_name on users (name);\n" };
  const ORPHANS = { name: "20261107120000_orphans.sql", sql: "create table posts (id integer primary key, user_id integer not null references users (id));\ninsert into posts (user_id) select id + 1000 from users;\n" };
  for (const [failing, error, left] of [
    [UNIQUE, /UNIQUE constraint failed/i, "select count(*) from sqlite_schema where name = 'users_name'"],
    [ORPHANS, /1 rows break a foreign key after this migration/, "select count(*) from sqlite_schema where name = 'posts'"],
  ] as const) {
    const root = project(USERS, BIO);
    const dbs = await Promise.all(KINDS.map((kind) => open(kind, join(root, `${kind.replace(/\W/g, "")}.db`))));
    try {
      for (const db of dbs) {
        await inProject(root, () => migrate(db));
        await db.exec(failing === UNIQUE ? "insert into users (name) values ('ada'), ('ada')" : "insert into users (name) values ('ada')");
      }
      add(root, failing);
      for (const [k, db] of dbs.entries()) {
        const kind = KINDS[k]!;
        await assert.rejects(inProject(root, () => migrate(db)), (e: Error) => {
          assert.match(e.message, new RegExp(`^reylo migrate deploy failed: ${failing.name.replace(/\./g, "\\.")}: `), kind);
          assert.match(e.message, error, kind);
          return true;
        });
        assert.deepEqual(await history(db), [USERS.name, BIO.name], kind);
        assert.equal(await count(db, left), 0, kind);
      }
    } finally {
      for (const db of dbs) await db.close();
    }
  }
});

test("migrate(db) turns foreign keys off while a migration runs, so a rebuilt table's drop cascades to no row, and leaves them as the app had them", async () => {
  const root = project(USERS, POSTS);
  const cases = KINDS.flatMap((kind) => ["on", "off"].map((keys) => ({ kind, keys })));
  const dbs = await Promise.all(cases.map(({ kind, keys }) => open(kind, join(root, `${kind.replace(/\W/g, "")}-${keys}.db`))));
  try {
    for (const [i, db] of dbs.entries()) {
      await inProject(root, () => migrate(db));
      await db.exec("insert into users (name) values ('ada'); insert into posts (user_id) values (1);");
      await db.exec(`pragma foreign_keys = ${cases[i]!.keys}`);
    }
    add(root, REBUILD);
    for (const [i, db] of dbs.entries()) {
      const { kind, keys } = cases[i]!;
      assert.deepEqual(await inProject(root, () => migrate(db)), [REBUILD.name], `${kind}, keys ${keys}`);
      assert.equal(await count(db, "select count(*) from posts"), 1, `${kind}, keys ${keys}`);
      assert.equal(await count(db, "pragma foreign_keys"), keys === "on" ? 1 : 0, `${kind}, keys ${keys}`);
    }
  } finally {
    for (const db of dbs) await db.close();
  }
});

test("migrate(db) on two connections to one file at once runs each migration once, whenever the second starts", async () => {
  const root = project(USERS, BIO, AGE);
  // Two starts of the app, each with its own connection, the second at a moment of the first's run;
  // node:sqlite answers busy at once, which the deploy waits on.
  for (const delay of [0, 1, 3, 10, 30]) {
    const path = join(root, `app-${delay}.db`);
    const a = new DatabaseSync(path);
    const b = new DatabaseSync(path);
    try {
      const [ranA, ranB] = await inProject(root, () => Promise.all([migrate(a), new Promise((r) => setTimeout(r, delay)).then(() => migrate(b))]));
      assert.deepEqual([...ranA!, ...ranB!].sort(), [USERS.name, BIO.name, AGE.name], `second after ${delay} ms`);
      assert.deepEqual(await history(a), [USERS.name, BIO.name, AGE.name], `second after ${delay} ms`);
    } finally {
      a.close();
      b.close();
    }
    const s = status(root, path);
    assert.equal(s.code, 0, `second after ${delay} ms: ${s.out}`);
  }
});

test("migrate(db) refuses, running nothing, a migration edited since the database ran it", async () => {
  const root = project(USERS, BIO);
  const db = new DatabaseSync(join(root, "app.db"));
  try {
    await inProject(root, () => migrate(db));
    writeFileSync(join(root, "reylo", "migrations", BIO.name), "alter table users add column bio text not null default '';\n");
    await assert.rejects(inProject(root, () => migrate(db)), /^Error: reylo migrate deploy refused:/);
    assert.deepEqual(await history(db), [USERS.name, BIO.name]);
  } finally {
    db.close();
  }
});

test("migrate(db, { driftCheck: false }) runs beside another app's tables, which a first deploy that checks refuses, stores no fingerprint, and still refuses a migration edited since the database ran it", async () => {
  const root = project(USERS, BIO);
  const db = new DatabaseSync(join(root, "shared.db"));
  const unchecked = () => migrateAny(db as unknown as MigrationConnection, { driftCheck: false });
  try {
    db.exec("create table host (id integer)");
    await assert.rejects(inProject(root, () => migrate(db)), /This database has a schema but no migration history/);
    assert.deepEqual(await inProject(root, unchecked), [USERS.name, BIO.name]);
    db.exec("create table host2 (id integer)");
    assert.deepEqual(await inProject(root, unchecked), []);
    // It read none of the schema, so a deploy that checks has no fingerprint to compare.
    assert.equal(await count(db, "select count(*) from __reylo_migrations where fingerprint is not null"), 0);
    assert.deepEqual(await inProject(root, () => migrate(db)), []);
    writeFileSync(join(root, "reylo", "migrations", BIO.name), "alter table users add column bio text not null default '';\n");
    await assert.rejects(inProject(root, unchecked), /^Error: reylo migrate deploy refused:/);
    await assert.rejects((migrateAny as (db: unknown, options: unknown) => Promise<string[]>)(db, { driftCheck: "no" }), /^TypeError: reylo: migrate takes \{ driftCheck: false \} after a client/);
  } finally {
    db.close();
  }
});

test("migrate(db) after a rollback, on a database that ran a newer build's migrations, warns and runs nothing; one whose history split is refused", async () => {
  const newer = project(USERS, BIO);
  const older = project(USERS);
  const split = project(USERS, AGE);
  const path = join(newer, "app.db");
  const db = new DatabaseSync(path);
  const warn = console.warn;
  const warned: string[] = [];
  console.warn = (message: string) => void warned.push(message);
  try {
    assert.deepEqual(await inProject(newer, () => migrate(db)), [USERS.name, BIO.name]);
    assert.deepEqual(await inProject(older, () => migrate(db)), []);
    assert.deepEqual(warned, [`reylo: this database ran a migration this code doesn't have, so nothing runs: ${BIO.name}`]);
    assert.deepEqual(await history(db), [USERS.name, BIO.name]);
    assert.notEqual(status(older, path).code, 0);
    await assert.rejects(inProject(split, () => migrate(db)), /^Error: reylo migrate deploy refused:/);
    assert.deepEqual(await history(db), [USERS.name, BIO.name]);
  } finally {
    console.warn = warn;
    db.close();
  }
});

test("migrate(db) refuses a connection inside a transaction it opened, running nothing", async () => {
  const root = project(USERS);
  const db = new DatabaseSync(join(root, "app.db"));
  try {
    db.exec("begin");
    await assert.rejects(inProject(root, () => migrate(db)), /inside a transaction it opened/);
    db.exec("rollback");
    assert.equal(await count(db, "select count(*) from sqlite_schema"), 0);
  } finally {
    db.close();
  }
});

test("migrate(db) on Turso's engine refuses a migration that may turn foreign keys on inside its transaction, which SQLite runs", async () => {
  const ON = { ...REBUILD, sql: `pragma foreign_keys = on;\n${REBUILD.sql}` };
  const root = project(USERS, POSTS);
  const turso = await open("turso", join(root, "turso.db"));
  const sqlite = new DatabaseSync(join(root, "sqlite.db"));
  try {
    for (const db of [turso, sqlite]) {
      await inProject(root, () => migrate(db));
      await db.exec("insert into users (name) values ('ada'); insert into posts (user_id) values (1);");
    }
    add(root, ON);
    await assert.rejects(inProject(root, () => migrate(turso)), /Migration 20261108120000_rebuild\.sql may turn foreign keys on[\s\S]*Turso's engine takes inside the migration's transaction/);
    assert.equal(await count(turso, "select count(*) from posts"), 1);
    // SQLite takes the pragma only outside a transaction, so there it runs, and cascades to nothing.
    assert.deepEqual(await inProject(root, () => migrate(sqlite)), [ON.name]);
    assert.equal(await count(sqlite, "select count(*) from posts"), 1);
  } finally {
    await turso.close();
    sqlite.close();
  }
});

test("migrate(db) on Turso's engine fails a migration that turned foreign keys on in a way the check before it didn't read, and its rollback undoes the cascade", async () => {
  const root = project(USERS, POSTS);
  const turso = await open("turso", join(root, "turso.db"));
  try {
    await inProject(root, () => migrate(turso));
    await turso.exec("insert into users (name) values ('ada'); insert into posts (user_id) values (1);");
    add(root, REBUILD);
    // As a connection that turns them on itself, with the migration's own text.
    const sneaky = { exec: (sql: string) => turso.exec(sql === REBUILD.sql ? `pragma foreign_keys = on; ${sql}` : sql), prepare: (sql: string) => turso.prepare(sql), name: turso.name };
    await assert.rejects(inProject(root, () => migrate(sneaky)), /^Error: reylo migrate deploy failed: 20261108120000_rebuild\.sql: It turns foreign keys on/);
    assert.equal(await count(turso, "select count(*) from posts"), 1);
    assert.deepEqual(await history(turso), [USERS.name, POSTS.name]);
  } finally {
    await turso.close();
  }
});

test("migrate(db) on Turso's engine runs its own SQL, a full-text index included", async () => {
  const root = project(USERS, FTS);
  const db = await driver("@tursodatabase/database").connect(join(root, "turso.db"), { experimental: ["index_method"] });
  try {
    assert.deepEqual(await inProject(root, () => migrate(db)), [USERS.name, FTS.name]);
    await db.exec("insert into users (name) values ('kiwi venture'), ('other')");
    assert.deepEqual((await rows(db, "select name from users where fts_match(name, 'kiwi')")).map((r) => r.name), ["kiwi venture"]);
  } finally {
    await db.close();
  }
});

test("migrate(db) on Turso's engine runs SQLite's own recipe for a rebuild, which turns foreign keys on after its last change, and cascades to no row", async () => {
  const RECIPE = { ...REBUILD, sql: `pragma foreign_keys = off;\n${REBUILD.sql}pragma foreign_keys = on;\n` };
  const root = project(USERS, POSTS);
  const turso = await open("turso", join(root, "turso.db"));
  try {
    await inProject(root, () => migrate(turso));
    await turso.exec("insert into users (name) values ('ada'); insert into posts (user_id) values (1);");
    add(root, RECIPE);
    assert.deepEqual(await inProject(root, () => migrate(turso)), [RECIPE.name]);
    assert.equal(await count(turso, "select count(*) from posts"), 1);
  } finally {
    await turso.close();
  }
});

test("migrate(db) refuses an init.sql with its own commit, which runs in a transaction like any migration, running nothing", async () => {
  // A project with no lock runs its migrations in name order, init.sql first.
  const root = realpathSync(mkdtempSync(join(tmpdir(), "reylo-migrate-sqlite-")));
  writeFileSync(join(root, "package.json"), `{ "type": "module" }`);
  writeFileSync(join(root, ".reylo.yaml"), "direct_url: sqlite:dev.db\n");
  mkdirSync(join(root, "reylo", "migrations"), { recursive: true });
  writeFileSync(join(root, "reylo", "migrations", "init.sql"), "create table users (id integer primary key);\ncommit;\ncreate table posts (id integer primary key);\n");
  const db = new DatabaseSync(join(root, "app.db"));
  try {
    await assert.rejects(inProject(root, () => migrate(db)), /Migration init\.sql can't run in a single transaction[\s\S]*its own commit/);
    assert.equal(await count(db, "select count(*) from sqlite_schema where name in ('users', 'posts')"), 0);
  } finally {
    db.close();
  }
});
