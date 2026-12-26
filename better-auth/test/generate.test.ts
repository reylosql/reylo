// `npx auth generate`, as an app runs it.
import { execFileSync, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { beforeEach, expect, test } from "vitest";

const app = join(import.meta.dirname, "app"), file = join(app, "reylo", "schema.sql"), cli = join(import.meta.dirname, "../node_modules/auth/dist/index.mjs");
const projects = 'create table projects (id integer primary key, "ownerId" text not null references "user" (id));\n';
let database = "";
const env = (more = {}) => ({ ...process.env, APP_DATABASE: database, ...more });
const generate = (more = {}) => execFileSync(process.execPath, [cli, "generate", "--yes"], { cwd: app, env: env(more), encoding: "utf8" });

beforeEach(() => {
  database = join(mkdtempSync(join(tmpdir(), "ba-generate-")), "app.db");
  rmSync(join(app, "reylo"), { recursive: true, force: true });
  mkdirSync(join(app, "reylo"));
  writeFileSync(file, projects);
});

test("makes the file where neither it nor the database holds anything", { timeout: 60_000 }, () => {
  rmSync(file);
  generate();
  new DatabaseSync(":memory:").exec(readFileSync(file, "utf8"));
});

test("adds the tables before the app's own, then a plugin's after them", { timeout: 60_000 }, () => {
  generate();
  const first = readFileSync(file, "utf8");
  expect(first.endsWith(`;\n\n${projects}`)).toBe(true);
  // Before the database has them, a second run would write them again.
  const again = spawnSync(process.execPath, [cli, "generate", "--yes"], { cwd: app, env: env({ ORGANIZATIONS: "1" }), encoding: "utf8" });
  expect(again.status).not.toBe(0);
  expect(again.stderr).toContain("has more of user than the database does");
  expect(again.stderr).not.toContain("    at ");
  expect(readFileSync(file, "utf8")).toBe(first);

  const db = new DatabaseSync(database);
  db.exec(first);
  expect(generate()).toContain("already up to date");
  generate({ ORGANIZATIONS: "1" });
  const second = readFileSync(file, "utf8");
  expect(second.startsWith(first)).toBe(true);
  db.exec(second.slice(first.length));
  expect(generate({ ORGANIZATIONS: "1" })).toContain("already up to date");
  // The whole file makes the same tables on an empty database.
  const fresh = new DatabaseSync(":memory:"), made = (d: DatabaseSync) => d.prepare("select name from sqlite_master where name not like 'sqlite_%' order by name").all();
  fresh.exec(second);
  expect(made(fresh)).toEqual(made(db));
  expect(made(db).map((t) => t.name)).toEqual(expect.arrayContaining(["account", "invitation", "invitation_inviterId_idx", "member", "organization", "projects", "session", "user", "verification"]));
});

test("run from above the app, leaves the app's file as it is", { timeout: 60_000 }, () => {
  const above = join(tmpdir(), `ba-above-${process.pid}`);
  mkdirSync(above, { recursive: true });
  execFileSync(process.execPath, [cli, "generate", "--yes", "--cwd", app], { cwd: above, env: env(), encoding: "utf8" });
  expect(readFileSync(file, "utf8")).toBe(projects);
  expect(existsSync(join(above, "reylo", "schema.sql"))).toBe(true);
  rmSync(above, { recursive: true });
});
