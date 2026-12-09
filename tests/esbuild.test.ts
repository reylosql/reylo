import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { context } from "esbuild";
import reylo from "../src/esbuild.ts";

// The placeholder lists the migrations directory, which esbuild's watch mode watches as a
// directory: a migration added or removed rebuilds the bundle, as an edit to one does.
test("reylo/esbuild's watch mode rebuilds reylo's migrations placeholder when a migration is added or removed", async () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-esbuild-watch-"));
  writeFileSync(join(root, ".reylo.yaml"), "direct_url: file:./dev.sqlite\n");
  const migrations = join(root, "reylo", "migrations");
  mkdirSync(migrations, { recursive: true });
  writeFileSync(join(migrations, "20260101000000_users.sql"), "create table users (id integer primary key);\n");
  const placeholder = join(import.meta.dirname, "..", "src", "embedded-migrations.ts");
  writeFileSync(join(root, "entry.mjs"), `export { files } from ${JSON.stringify(placeholder)};\n`);
  const out = join(root, "out.mjs");
  const ctx = await context({ absWorkingDir: root, entryPoints: ["entry.mjs"], bundle: true, format: "esm", platform: "node", outfile: out, plugins: [reylo()], logLevel: "silent" });
  const names = () => {
    try {
      return [...new Set(readFileSync(out, "utf8").match(/\d{14}_\w+\.sql/g))].join(" ");
    } catch {
      return "";
    }
  };
  const until = async (want: string) => {
    for (const deadline = Date.now() + 20_000; names() !== want; await sleep(100)) if (Date.now() > deadline) assert.fail(`the bundle holds ${names() || "nothing"}, not ${want}`);
  };
  try {
    await ctx.watch();
    await until("20260101000000_users.sql");
    writeFileSync(join(migrations, "20260102000000_name.sql"), "alter table users add column name text;\n");
    await until("20260101000000_users.sql 20260102000000_name.sql");
    rmSync(join(migrations, "20260102000000_name.sql"));
    await until("20260101000000_users.sql");
  } finally {
    await ctx.dispose();
  }
});
