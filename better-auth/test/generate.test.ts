// `npx auth generate`, as an app runs it.
import { execFileSync } from "node:child_process";
import { mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { beforeEach, expect, test } from "vitest";

const app = join(import.meta.dirname, "app"), file = join(app, "reylo", "schema.sql");
const generate = (env = {}) => execFileSync(process.execPath, [join(import.meta.dirname, "../node_modules/auth/dist/index.mjs"), "generate", "--yes"], { cwd: app, env: { ...process.env, ...env }, encoding: "utf8" });
beforeEach(() => rmSync(join(app, "reylo"), { recursive: true, force: true }));

test("writes the tables into reylo/schema.sql, before the app's own, and writes a plugin's beside them", { timeout: 60_000 }, () => {
  mkdirSync(join(app, "reylo"));
  const projects = 'create table projects (id integer primary key, "ownerId" text not null references "user" (id));\n';
  writeFileSync(file, projects);
  generate();
  const first = readFileSync(file, "utf8");
  expect(first.endsWith(`-- better-auth: end\n\n${projects}`)).toBe(true);
  expect(generate()).toContain("already up to date");
  generate({ ORGANIZATIONS: "1" });
  const second = readFileSync(file, "utf8");
  expect(second.endsWith(`-- better-auth: end\n\n${projects}`)).toBe(true);
  const db = new DatabaseSync(":memory:");
  db.exec(second);
  expect(db.prepare("select name from sqlite_master where type = 'table' order by name").all().map((t) => t.name)).toEqual(["account", "invitation", "member", "organization", "projects", "session", "user", "verification"]);
});

test("makes the file where the project has none", { timeout: 60_000 }, () => {
  generate();
  expect(readFileSync(file, "utf8")).toMatch(/^-- better-auth: [^]*-- better-auth: end\n$/);
});
