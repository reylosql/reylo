// Build and serve outside the workspace, with the packaged loader under real Turbopack: a linked
// checkout needs a wider Turbopack root and hides the ancestor watches of a standalone installation,
// and only Turbopack itself says what it does with each path a loader asks it to watch.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { test } from "node:test";
import { isDeepStrictEqual } from "node:util";
import { nativeBinary } from "../../src/native.ts";

const env = { ...process.env, REYLO_ENGINE_PATH: nativeBinary(), NEXT_TELEMETRY_DISABLED: "1" };
const next = "node_modules/next/dist/bin/next";

/** A Next.js app installed from the lab's lockfile and the built package, typing on SQLite. */
function app(t) {
  const cwd = mkdtempSync(join(tmpdir(), "reylo-next-"));
  t.after(() => rmSync(cwd, { recursive: true, force: true }));
  for (const file of ["package.json", "pnpm-lock.yaml"]) cpSync(join(import.meta.dirname, file), join(cwd, file));
  execFileSync("nub", ["install", "--frozen-lockfile"], { cwd, env, stdio: "inherit" });
  for (const file of ["package.json", "src"]) {
    cpSync(join(import.meta.dirname, "../../dist/reylo", file), join(cwd, "node_modules/reylo", file), { recursive: true });
  }
  const write = (file, text) => writeFileSync(join(cwd, file), text);
  write(".reylo.yaml", 'direct_url: "file:./app.db"\n');
  new DatabaseSync(join(cwd, "app.db")).close();
  write("next.config.mjs", 'import { withReylo } from "reylo/next"; export default withReylo({ typescript: { ignoreBuildErrors: true } });');
  mkdirSync(join(cwd, "app"));
  write("q.sql", "select 7 as id");
  return { cwd, write };
}

test("Next.js builds a standalone app and embeds its migrations with Turbopack", (t) => {
  const { cwd, write } = app(t);
  write("app/route.js", `
    import { DatabaseSync } from "node:sqlite";
    import { migrate } from "reylo";
    import { reylo } from "reylo/adapters/node-sqlite";
    import query from "../q.sql";
    export const dynamic = "force-static";
    export async function GET() {
      const db = new DatabaseSync(":memory:");
      try {
        if (process.env.WITH_MIGRATIONS) await migrate(db);
        const table = db.prepare("select name from sqlite_master where name like '%_table'").get();
        return Response.json([Number(reylo(db).run(query).id), table?.name]);
      } finally { db.close(); }
    }
  `);
  function build(expected) {
    execFileSync(process.execPath, [next, "build", "--turbopack"], {
      cwd, env: { ...env, WITH_MIGRATIONS: expected ? "1" : "" }, stdio: "inherit",
    });
    assert.deepEqual(JSON.parse(readFileSync(join(cwd, ".next/server/app/index.body"), "utf8")), [7, expected]);
  }
  build(null);
  mkdirSync(join(cwd, "reylo/migrations"), { recursive: true });
  for (const name of ["first_table", "edited_table"]) {
    write("reylo/migrations/init.sql", `create table ${name} (id integer primary key);\n`);
    build(name);
  }
});

test("Next.js dev with Turbopack serves a .sql route, and a new migration or an edit reaches it", async (t) => {
  const { cwd, write } = app(t);
  // A route that answers on every request, with what the bundle's migrations made and the query's row.
  write("app/route.js", `
    import { DatabaseSync } from "node:sqlite";
    import { migrate } from "reylo";
    import { reylo } from "reylo/adapters/node-sqlite";
    import query from "../q.sql";
    export const dynamic = "force-dynamic";
    export async function GET() {
      const db = new DatabaseSync(":memory:");
      try {
        let migrated = true;
        try { await migrate(db); } catch { migrated = false; }
        const tables = db.prepare("select name from sqlite_master where name like '%_table' order by name").all().map((r) => r.name);
        return Response.json({ id: Number(reylo(db).run(query).id), migrated, tables });
      } finally { db.close(); }
    }
  `);
  const migration = (file, table) => write(`reylo/migrations/${file}`, `create table ${table} (id integer primary key);\n`);

  // Started with the migrations directory there, as reylosql/reylo#939's projects were.
  mkdirSync(join(cwd, "reylo/migrations"), { recursive: true });
  migration("init.sql", "first_table");
  await dev(t, cwd, async (until) => {
    await until({ id: 7, migrated: true, tables: ["first_table"] });
    migration("20261220000000_second.sql", "second_table");
    await until({ id: 7, migrated: true, tables: ["first_table", "second_table"] });
    write("q.sql", "select 8 as id");
    await until({ id: 8, migrated: true, tables: ["first_table", "second_table"] });
  });

  // Started before the directory exists, which Turbopack watches as a path that may become one.
  rmSync(join(cwd, "reylo"), { recursive: true, force: true });
  await dev(t, cwd, async (until) => {
    await until({ id: 8, migrated: false, tables: [] });
    mkdirSync(join(cwd, "reylo/migrations"), { recursive: true });
    migration("init.sql", "made_later_table");
    await until({ id: 8, migrated: true, tables: ["made_later_table"] });
  });
});

/** `next dev` on a free port for the length of `use`, which waits on each answer of `/` it expects. */
async function dev(t, cwd, use) {
  const port = await new Promise((resolve) => {
    const server = createServer().listen(0, "127.0.0.1", () => {
      const { port } = server.address();
      server.close(() => resolve(port));
    });
  });
  // Its own process group, so that the server it starts goes with it.
  const child = spawn(process.execPath, [next, "dev", "--turbopack", "--hostname", "127.0.0.1", "--port", String(port)], { cwd, env, detached: true, stdio: ["ignore", "pipe", "pipe"] });
  let log = "";
  child.stdout.on("data", (d) => (log += d));
  child.stderr.on("data", (d) => (log += d));
  const exited = new Promise((resolve) => child.on("exit", resolve));
  const stop = () => {
    try {
      process.kill(-child.pid, "SIGTERM");
    } catch {}
  };
  t.after(stop);
  let last;
  async function until(expected, seconds = 120) {
    const deadline = Date.now() + seconds * 1000;
    while (Date.now() < deadline) {
      if (child.exitCode !== null) break;
      try {
        const response = await fetch(`http://127.0.0.1:${port}/`, { signal: AbortSignal.timeout(60_000) });
        const text = await response.text();
        last = `${response.status} ${text}`;
        let body;
        try {
          body = JSON.parse(text);
        } catch {}
        if (response.ok && isDeepStrictEqual(body, expected)) return;
      } catch (e) {
        last = String(e);
      }
      await new Promise((resolve) => setTimeout(resolve, 500));
    }
    assert.fail(`GET / never answered ${JSON.stringify(expected)}; last: ${last}\n--- next dev ---\n${log}`);
  }
  try {
    await use(until);
  } finally {
    stop();
    await exited;
  }
  // No error Turbopack logged, as reading a directory as a file was.
  assert.doesNotMatch(log, /Is a directory|EISDIR/, log);
}
