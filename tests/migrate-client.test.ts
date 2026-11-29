import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { appendFileSync, mkdirSync, mkdtempSync, readdirSync, realpathSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { nativeBinary } from "../src/native.ts";
import { migrate as migrateAny, type ServerClient } from "../src/migrate.ts";
import { driver, mysqlDatabase, mysqlLive, pgLive, postgresDatabase, ROOT } from "./helpers.ts";

// `migrate(client)` runs Reylo Migrate's own deploy, built to WebAssembly (REYLO_MIGRATE_WASM, which
// a checkout's cargo build or CI's names), on the app's own client. The migrations are made and
// locked by the command line in a project of the test's own, as a developer makes them, and the
// command line's `status` reads what the deploy recorded.

/** `migrate` on a client the tests make untyped. */
const migrate = (client: unknown) => migrateAny(client as ServerClient);

/** A project whose `reylo migrate dev` ran on `dev`: one locked migration, the users table. */
function project(dev: string): { root: string; migration: string } {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "reylo-migrate-client-")));
  writeFileSync(join(root, "package.json"), `{ "type": "module" }`);
  writeFileSync(join(root, ".reylo.yaml"), `direct_url: ${dev}\n`);
  mkdirSync(join(root, "reylo"));
  mkdirSync(join(root, "node_modules"));
  symlinkSync(ROOT, join(root, "node_modules", "reylo"));
  writeFileSync(join(root, "reylo", "schema.sql"), "create table users (id integer primary key, name text not null);\n");
  const env = { ...process.env };
  delete env.CI;
  for (const args of [["new", "users"], ["dev"], ["lock"]]) {
    const r = spawnSync(nativeBinary(), ["migrate", ...args], { cwd: root, encoding: "utf8", env });
    assert.equal(r.status, 0, r.stdout + r.stderr);
  }
  const [migration] = readdirSync(join(root, "reylo", "migrations"));
  return { root, migration: migration! };
}

/** `reylo migrate status` on `url` in the project: 0 where every migration ran as locked. */
function status(root: string, url: string) {
  const r = spawnSync(nativeBinary(), ["migrate", "status", "--url", url], { cwd: root, encoding: "utf8" });
  return { code: r.status, out: r.stdout + r.stderr };
}

/** Runs `work` in `root`, as an app that starts in its project's directory. */
async function inProject<T>(root: string, work: () => Promise<T>): Promise<T> {
  const was = process.cwd();
  process.chdir(root);
  try {
    return await work();
  } finally {
    process.chdir(was);
  }
}

test("migrate(client) runs the locked migrations on pg's Pool and Client and on postgres.js, each once, as reylo migrate status reads them", { skip: pgLive }, async () => {
  const dev = await postgresDatabase("mclient_dev");
  const { root, migration } = project(dev.url);
  const pg = driver("pg");
  const postgres = driver("postgres");
  try {
    for (const kind of ["pool", "client", "postgres.js"] as const) {
      const db = await postgresDatabase(`mclient_${kind.replace(".", "")}`);
      const client = kind === "pool" ? new pg.Pool({ connectionString: db.url }) : kind === "client" ? new pg.Client({ connectionString: db.url }) : postgres(db.url, { max: 2, onnotice: () => {} });
      if (kind === "client") await client.connect();
      try {
        assert.deepEqual(await inProject(root, () => migrate(client)), [migration], kind);
        assert.deepEqual(await inProject(root, () => migrate(client)), [], kind);
        assert.deepEqual(await db.sql`select name from __reylo_migrations`.then((rows: { name: string }[]) => rows.map((r) => r.name)), [migration]);
        const s = status(root, db.url);
        assert.equal(s.code, 0, s.out);
        // The app's own queries go on on the same client.
        await (kind === "postgres.js" ? client`select 1` : client.query("select 1"));
      } finally {
        await client.end();
        await db.drop();
      }
    }
  } finally {
    await dev.drop();
  }
});

test("migrate(client): two instances that start at once run each migration once", { skip: pgLive }, async () => {
  const dev = await postgresDatabase("mclient_dev2");
  const { root, migration } = project(dev.url);
  const db = await postgresDatabase("mclient_race");
  const pg = driver("pg");
  const pools = [new pg.Pool({ connectionString: db.url }), new pg.Pool({ connectionString: db.url })];
  try {
    const ran = await inProject(root, () => Promise.all(pools.map((p) => migrate(p))));
    assert.deepEqual(ran.flat(), [migration]);
  } finally {
    await Promise.all(pools.map((p) => p.end()));
    await db.drop();
    await dev.drop();
  }
});

test("migrate(client) refuses a migration edited after the database ran it, running nothing, with the deploy's problem", { skip: pgLive }, async () => {
  const dev = await postgresDatabase("mclient_dev3");
  const { root, migration } = project(dev.url);
  const db = await postgresDatabase("mclient_edited");
  const pg = driver("pg");
  const pool = new pg.Pool({ connectionString: db.url });
  try {
    await inProject(root, () => migrate(pool));
    appendFileSync(join(root, "reylo", "migrations", migration), "\ncreate table extra (id int);\n");
    await assert.rejects(
      inProject(root, () => migrate(pool)),
      (e: Error & { problems?: { code: string }[] }) => /refused/.test(e.message) && (e.problems ?? []).length > 0,
    );
    assert.deepEqual(await db.sql`select to_regclass('extra') as t`.then((rows: { t: unknown }[]) => rows[0]!.t), null);
  } finally {
    await pool.end();
    await db.drop();
    await dev.drop();
  }
});

test("migrate(client) refuses a transaction pooler before it connects, saying which connection to use", async () => {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "reylo-migrate-client-")));
  mkdirSync(join(root, "reylo", "migrations"), { recursive: true });
  writeFileSync(join(root, "package.json"), "{}");
  mkdirSync(join(root, "node_modules"));
  symlinkSync(ROOT, join(root, "node_modules", "reylo"));
  // A pool whose host answers no connection: the refusal comes first.
  const pg = (() => {
    try {
      return driver("pg");
    } catch {
      return undefined;
    }
  })();
  if (!pg) return;
  const pool = new pg.Pool({ host: "ep-late-darkness-bb241gty-pooler.c-15.us-east-1.aws.neon.tech", database: "neondb", user: "u", connectionTimeoutMillis: 1 });
  try {
    await assert.rejects(inProject(root, () => migrate(pool)), /Neon's pooled connection/);
  } finally {
    await pool.end();
  }
});

test("migrate(client) runs the locked migrations on a mysql2 pool and connection, each once, as reylo migrate status reads them", { skip: mysqlLive }, async () => {
  const dev = await mysqlDatabase("mclient_dev");
  const { root, migration } = project(dev.url);
  const mysql = driver("mysql2/promise");
  try {
    for (const kind of ["pool", "connection"] as const) {
      const db = await mysqlDatabase(`mclient_${kind}`);
      const u = new URL(db.url);
      const options = { host: u.hostname, port: Number(u.port), user: decodeURIComponent(u.username) || "root", password: decodeURIComponent(u.password), database: u.pathname.slice(1) };
      const client = kind === "pool" ? mysql.createPool(options) : await mysql.createConnection(options);
      try {
        assert.deepEqual(await inProject(root, () => migrate(client)), [migration], kind);
        assert.deepEqual(await inProject(root, () => migrate(client)), [], kind);
        assert.deepEqual((await db.rows("select name from __reylo_migrations")).map((r) => (r as { name: string }).name), [migration]);
        const s = status(root, db.url);
        assert.equal(s.code, 0, s.out);
        await client.query("select 1");
      } finally {
        await client.end();
        await db.drop();
      }
    }
  } finally {
    await dev.drop();
  }
});
