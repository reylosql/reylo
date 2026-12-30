// `npx auth generate`, as an app runs it.
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { beforeEach, expect, test } from "vitest";
import { schemaOf } from "../../../src/better-auth-schema.ts";

const app = join(import.meta.dirname, "app"), file = join(app, "reylo", "auth.sql"), cli = join(import.meta.dirname, "../node_modules/auth/dist/index.mjs");
let database = "";
const generate = (more = {}, ...args: string[]) => execFileSync(process.execPath, [cli, "generate", "--yes", ...args], { cwd: app, env: { ...process.env, APP_DATABASE: database, ...more }, encoding: "utf8" });
const tables = (sql: string) => {
  const db = new DatabaseSync(":memory:");
  db.exec(sql);
  return db.prepare("select name from sqlite_master where name not like 'sqlite_%' order by name").all().map(({ name }) => name);
};

beforeEach(() => {
  database = join(mkdtempSync(join(tmpdir(), "ba-generate-")), "app.db");
  rmSync(join(app, "reylo"), { recursive: true, force: true });
});

test("writes every table each time, whatever the database holds", { timeout: 60_000 }, () => {
  generate();
  const first = readFileSync(file, "utf8");
  expect(tables(first)).toEqual(expect.arrayContaining(["account", "session", "user", "verification"]));
  new DatabaseSync(database).exec(first);
  generate();
  expect(readFileSync(file, "utf8")).toBe(first);

  // A plugin's tables and columns, in a file that still holds the rest.
  generate({ ORGANIZATIONS: "1" });
  const second = readFileSync(file, "utf8");
  expect(tables(second)).toEqual(expect.arrayContaining(["account", "invitation", "invitation_inviterId_idx", "member", "organization", "session", "user", "verification"]));
  expect(second).toContain('"activeOrganizationId" text');
  expect(second).not.toContain("alter table");
  generate();
  expect(readFileSync(file, "utf8")).toBe(first);
});

test("writes the file --output names", { timeout: 60_000 }, () => {
  const named = join(mkdtempSync(join(tmpdir(), "ba-output-")), "auth.sql");
  writeFileSync(named, "-- old");
  generate({}, "--output", named);
  expect(tables(readFileSync(named, "utf8"))).toContain("user");
  expect(generate({}, "--output", named)).toContain("already up to date");
});

test("run from above the app, writes the app's file whatever is in the directory it is run in", { timeout: 60_000 }, () => {
  generate();
  const made = readFileSync(file, "utf8"), above = mkdtempSync(join(tmpdir(), "ba-above-"));
  mkdirSync(join(above, "reylo"));
  writeFileSync(join(above, "reylo", "auth.sql"), made);
  rmSync(file);
  execFileSync(process.execPath, [cli, "generate", "--yes", "--cwd", app], { cwd: above, env: { ...process.env, APP_DATABASE: database }, encoding: "utf8" });
  expect(readFileSync(file, "utf8")).toBe(made);
});

test("indexes each foreign key once, in each database's own SQL", async () => {
  const { sso } = await import("@better-auth/sso");
  const { organization } = await import("better-auth/plugins");
  const quoted = { postgres: '"', mysql: "`", sqlite: '"', sqlserver: '"' } as const;
  for (const database of ["postgres", "mysql", "sqlite", "sqlserver"] as const) {
    const sql = await schemaOf(database, { plugins: [organization(), sso()] as never }), q = quoted[database];
    for (const [table, column] of [["invitation", "inviterId"], ["invitation", "organizationId"], ["ssoProvider", "userId"], ["session", "userId"]]) {
      expect(sql.split(`${q}${table}${q} (${q}${column}${q})`).length - 1, `${database} ${table}.${column}`).toBe(1);
    }
    expect(sql).toMatch(/^-- .*\ncreate table \S+ \(\n  \S+ .*,\n/);
  }
  // A table in a schema of its own.
  expect(await schemaOf("postgres", { user: { modelName: "auth.user" }, plugins: [organization()] })).toContain('create index "invitation_inviterId_idx" on "invitation" ("inviterId")');
});
