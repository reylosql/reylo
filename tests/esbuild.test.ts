import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { setTimeout as sleep } from "node:timers/promises";
import { context, type Plugin } from "esbuild";
import reylo from "../src/esbuild.ts";

test("esbuild follows a workspace query between databases as project files appear and disappear", async () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-esbuild-project-"));
  const app = join(root, "app");
  mkdirSync(app);
  for (const dir of [root, app]) writeFileSync(join(dir, "package.json"), "{}");
  writeFileSync(join(root, ".reylo.yaml"), "{}\n");
  for (const name of ["email", "phone"]) {
    const db = new DatabaseSync(join(root, name + ".db"));
    db.exec(`create table users (${name} text not null) strict`);
    db.close();
  }
  writeFileSync(join(root, ".env"), "DATABASE_URL=file:./email.db\n");
  writeFileSync(join(app, "q.sql"), "select * from users");
  const builds: string[] = [];
  const results: Plugin = {
    name: "results",
    setup(build) {
      build.onEnd(({ outputFiles, errors }) => {
        builds.push(outputFiles?.[0]?.text ?? errors.map((e) => e.text).join("\n"));
      });
    },
  };
  const ctx = await context({ absWorkingDir: app, entryPoints: ["q.sql"], bundle: true, external: ["reylo"], format: "esm", write: false, logLevel: "silent", plugins: [reylo(), results] });
  const expect = async (pattern: RegExp) => {
    for (const deadline = Date.now() + 15_000; !pattern.test(builds.at(-1) ?? ""); await sleep(50)) {
      if (Date.now() > deadline) assert.match(builds.at(-1) ?? "", pattern);
    }
  };
  try {
    await ctx.watch();
    await expect(/email/);
    const count = builds.length;
    writeFileSync(join(app, "notes.txt"), "unrelated");
    await sleep(500);
    assert.equal(builds.length, count);
    for (const [file, text] of [
      [join(root, ".env.local"), "DATABASE_URL=file:./phone.db\n"],
      [join(app, ".reylo.yaml"), "direct_url: file:../phone.db\n"],
    ] as const) {
      for (let i = 0; i < 2; i++) {
        writeFileSync(file, text);
        await expect(/phone/);
        rmSync(file);
        await expect(/email/);
      }
    }
    const config = join(app, ".reylo.yml");
    writeFileSync(join(app, "base.env"), "DATABASE_URL=file:../phone.db\n");
    writeFileSync(config, "env: [override.env, base.env]\n");
    await expect(/phone/);
    writeFileSync(join(app, "override.env"), "DATABASE_URL=file:../email.db\n");
    await expect(/email/);
    writeFileSync(config, "unknown_key: true\n");
    await expect(/unknown_key/);
    rmSync(config);
    await expect(/email/);
    const beforeManifest = builds.length;
    rmSync(join(app, "package.json"));
    for (const deadline = Date.now() + 15_000; builds.length === beforeManifest; await sleep(50)) {
      if (Date.now() > deadline) assert.fail("removing the manifest did not rebuild");
    }
    await expect(/email/);
    writeFileSync(join(app, "go.mod"), "module example.com/app\n");
    writeFileSync(join(app, ".reylo.yaml"), "direct_url: file:../phone.db\n");
    await expect(/phone/);
    rmSync(join(app, ".reylo.yaml"));
    rmSync(join(app, "go.mod"));
    await expect(/email/);
  } finally {
    await ctx.dispose();
    rmSync(root, { recursive: true, force: true });
  }
});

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
