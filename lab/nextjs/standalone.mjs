// Build outside the workspace: a linked checkout needs a wider Turbopack root and hides
// the ancestor watches of a standalone installation.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { test } from "node:test";
import { nativeBinary } from "../../src/native.ts";

test("Next.js builds a standalone app and embeds its migrations with Turbopack", (t) => {
  const cwd = mkdtempSync(join(tmpdir(), "reylo-next-"));
  t.after(() => rmSync(cwd, { recursive: true, force: true }));
  const env = { ...process.env, REYLO_ENGINE_PATH: nativeBinary(), NEXT_TELEMETRY_DISABLED: "1" };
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
  write("app/route.js", `
    import { DatabaseSync } from "node:sqlite";
    import { migrate } from "reylo";
    import query from "../q.sql";
    export const dynamic = "force-static";
    export async function GET() {
      const db = new DatabaseSync(":memory:");
      try {
        if (process.env.WITH_MIGRATIONS) await migrate(db);
        const table = db.prepare("select name from sqlite_master where name like '%_table'").get();
        return Response.json([Number(query.runSync(db).id), table?.name]);
      } finally { db.close(); }
    }
  `);
  function build(expected) {
    execFileSync(process.execPath, ["node_modules/next/dist/bin/next", "build", "--turbopack"], {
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
