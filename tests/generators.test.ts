// Third-party generators configured under `generators:` in `.reylo.yaml`, run by `reylo generate`
// over one-shot NDJSON JSON-RPC 2.0 on stdio, and the `reylo/generator` helper (`src/generator.ts`).
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, unlinkSync, writeFileSync } from "node:fs";
import { once } from "node:events";
import { createServer, request } from "node:http";
import type { AddressInfo } from "node:net";
import { DatabaseSync } from "node:sqlite";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Readable, Writable } from "node:stream";
import { pathToFileURL } from "node:url";
import { build as esbuild } from "esbuild";
import { isCompatibleVersion, REYLO_VERSION, runGenerator, type GenerateParams } from "../src/generator.ts";
import { nativeBinary } from "../src/native.ts";
import { clickhouseDatabase, clickhouseLive, driver, mysqlDatabase, mysqlLive, postgresDatabase, pgLive, recording, sqlserverDatabase, sqlserverLive } from "./helpers.ts";

const CLI = join(import.meta.dirname, "..", "src", "cli.ts");
const GENERATOR_MOD = pathToFileURL(join(import.meta.dirname, "..", "src", "generator.ts")).href;
const ENV = { PATH: process.env.PATH, ...(process.env.REYLO_ENGINE_PATH ? { REYLO_ENGINE_PATH: process.env.REYLO_ENGINE_PATH } : {}) };

function reylo(cwd: string, args: string[], env: Record<string, string> = {}) {
  const r = spawnSync(process.execPath, [CLI, ...args], { cwd, encoding: "utf8", env: { ...ENV, ...env } });
  return { status: r.status, out: r.stdout, err: r.stderr };
}

/** A tiny TypeScript generator script using `defineGenerator` that writes the received payload to a JSON file. */
function writeDumpGenerator(root: string, relPath: string, outFile: string, extraBody = ""): string {
  const full = join(root, relPath);
  mkdirSync(join(full, ".."), { recursive: true });
  writeFileSync(
    full,
    `import { writeFileSync } from "node:fs";
import { defineGenerator } from ${JSON.stringify(GENERATOR_MOD)};

defineGenerator((params) => {
  console.log("generator log goes to stderr");
  writeFileSync(${JSON.stringify(outFile)}, JSON.stringify(params, null, 2));
  ${extraBody}
  return { files: [${JSON.stringify(outFile)}] };
});
`,
  );
  return relPath;
}

test("isCompatibleVersion follows semver rules pre-1.0 and from 1.0 onward", () => {
  assert.equal(isCompatibleVersion("0.11.1", "0.11.1"), true);
  assert.equal(isCompatibleVersion("0.11.0", "0.11.1"), true);
  assert.equal(isCompatibleVersion("0.11.9-rc.1", "0.11.1"), true);
  assert.equal(isCompatibleVersion("0.10.9", "0.11.1"), false);
  assert.equal(isCompatibleVersion("0.12.0", "0.11.1"), false);
  assert.equal(isCompatibleVersion("1.0.0", "0.11.1"), false);
  assert.equal(isCompatibleVersion("1.0.0", "1.2.3"), true);
  assert.equal(isCompatibleVersion("1.9.4", "1.2.3"), true);
  assert.equal(isCompatibleVersion("0.12.0", "1.2.3"), false);
  assert.equal(isCompatibleVersion("2.0.0", "1.2.3"), false);
  assert.equal(isCompatibleVersion("preview", "0.11.1"), false);
  assert.equal(isCompatibleVersion("2026-12-10", "0.11.1"), false);
  assert.equal(isCompatibleVersion("0.11", "0.11.1"), false);
  assert.equal(isCompatibleVersion("0.11.1foo", "0.11.1"), false);
});

test("runGenerator handles generate, unknown methods, parse errors and handler throws", async () => {
  const [major, minor] = REYLO_VERSION.split(".").map(Number) as [number, number];
  const compatiblePatch = `${major}.${minor}.99`;
  const incompatibleVersion = major === 0 ? `0.${minor + 1}.0` : `${major + 1}.0.0`;
  const expectedRange = major === 0 ? `0.${minor}.x` : `${major}.x`;

  const lines = [
    JSON.stringify({ jsonrpc: "2.0", id: 1, method: "generate", params: { version: REYLO_VERSION, dialect: { name: "sqlite", version: "3.53.0" }, root: "/tmp", schema: { dialect: { name: "sqlite", version: "3.53.0" }, tables: [] }, queries: [] } }),
    JSON.stringify({ jsonrpc: "2.0", id: 2, method: "unknownMethod", params: {} }),
    "not json at all",
    "null",
    "123",
    "[]",
    JSON.stringify({ id: 3, method: "generate", params: { version: REYLO_VERSION } }),
    JSON.stringify({ jsonrpc: "2.0", id: 4, method: "generate", params: { version: 1 } }),
    JSON.stringify({ jsonrpc: "2.0", id: 5, method: "generate", params: { version: "preview" } }),
    JSON.stringify({ jsonrpc: "2.0", id: 6, method: "generate", params: { version: incompatibleVersion } }),
    JSON.stringify({ jsonrpc: "2.0", id: 8, method: "generate", params: { version: compatiblePatch, dialect: { name: "sqlite", version: "3.53.0" }, root: "/tmp", schema: { dialect: { name: "sqlite", version: "3.53.0" }, tables: [] }, queries: [] } }),
  ].join("\n") + "\n";

  const chunks: string[] = [];
  const output = new Writable({
    write(chunk, _enc, cb) {
      chunks.push(chunk.toString());
      cb();
    },
  });
  const seenVersions: string[] = [];
  await runGenerator(
    (params) => {
      seenVersions.push(params.version);
      return { files: ["out.ts"], warnings: ["note"] };
    },
    Readable.from([lines]),
    output,
  );
  assert.deepEqual(seenVersions, [REYLO_VERSION, compatiblePatch]);
  const responses = chunks.join("").trim().split("\n").map((l) => JSON.parse(l) as Record<string, any>);
  assert.equal(responses.length, 11);
  assert.deepEqual(responses[0], { jsonrpc: "2.0", id: 1, result: { files: ["out.ts"], warnings: ["note"] } });
  assert.equal(responses[1]!.id, 2);
  assert.equal(responses[1]!.error.code, -32601);
  assert.equal(responses[2]!.id, null);
  assert.equal(responses[2]!.error.code, -32700);
  for (const idx of [3, 4, 5]) {
    assert.equal(responses[idx]!.id, null);
    assert.equal(responses[idx]!.error.code, -32600);
  }
  assert.equal(responses[6]!.id, 3);
  assert.equal(responses[6]!.error.code, -32600);
  for (const [idx, reqId] of [[7, 4], [8, 5], [9, 6]] as const) {
    assert.equal(responses[idx]!.id, reqId);
    assert.equal(responses[idx]!.error.code, -32602);
    assert.ok(responses[idx]!.error.message.includes(`expected ${expectedRange}`), responses[idx]!.error.message);
  }
  assert.deepEqual(responses[10], { jsonrpc: "2.0", id: 8, result: { files: ["out.ts"], warnings: ["note"] } });

  // Thrown errors become JSON-RPC -32000 responses.
  const errChunks: string[] = [];
  await runGenerator(
    () => {
      throw new Error("cannot write");
    },
    Readable.from([JSON.stringify({ jsonrpc: "2.0", id: 7, method: "generate", params: { version: REYLO_VERSION } }) + "\n"]),
    new Writable({
      write(chunk, _enc, cb) {
        errChunks.push(chunk.toString());
        cb();
      },
    }),
  );
  const errResp = JSON.parse(errChunks.join("").trim()) as { id: number; error: { code: number; message: string } };
  assert.deepEqual(errResp, { jsonrpc: "2.0", id: 7, error: { code: -32000, message: "cannot write" } });
});

test("bundled third-party generator preserves Reylo's version regardless of its own package.json", async () => {
  const pkgDir = mkdtempSync(join(tmpdir(), "reylo-gen-bundled-"));
  writeFileSync(join(pkgDir, "package.json"), JSON.stringify({ name: "my-custom-gen", version: "9.9.9", type: "module" }));
  const entry = join(pkgDir, "entry.ts");
  const out = join(pkgDir, "dist", "index.mjs");
  writeFileSync(
    entry,
    `import { defineGenerator } from ${JSON.stringify(join(import.meta.dirname, "..", "src", "generator.ts"))};
defineGenerator((params) => ({ files: [params.version] }));
`,
  );
  await esbuild({ entryPoints: [entry], outfile: out, bundle: true, platform: "node", format: "esm" });
  const req = JSON.stringify({
    jsonrpc: "2.0",
    id: 1,
    method: "generate",
    params: {
      version: REYLO_VERSION,
      dialect: { name: "sqlite", version: "3.53.0" },
      root: pkgDir,
      schema: { dialect: { name: "sqlite", version: "3.53.0" }, tables: [] },
      queries: [],
    },
  });
  const res = spawnSync(process.execPath, [out], { cwd: pkgDir, input: `${req}\n`, encoding: "utf8" });
  assert.equal(res.status, 0, res.stderr + res.stdout);
  const parsed = JSON.parse(res.stdout.trim()) as { id: number; result?: { files: string[] }; error?: { message: string } };
  assert.deepEqual(parsed, { jsonrpc: "2.0", id: 1, result: { files: [REYLO_VERSION] } });
});

test("reylo generate runs configured SQLite generators with schema, queries, -g selection, scoping and error guards", () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-gen-sqlite-"));
  writeFileSync(join(root, "package.json"), "{}");
  writeFileSync(join(root, ".env"), "DATABASE_URL=file:./app.db\n");

  const db = new DatabaseSync(join(root, "app.db"));
  db.exec(`
    create table __reylo_migrations (name text primary key);
    create table users (
      id integer primary key autoincrement,
      email text not null unique,
      name text not null default 'anon',
      bio text,
      age integer check (age >= 0),
      upper_name text generated always as (upper(name)) stored,
      constraint email_nonempty check (length(email) > 0)
    ) strict;
    create table desc_pk (
      id integer primary key desc not null,
      val text not null
    );
    create table posts (
      id integer primary key,
      user_id integer not null references users on delete cascade,
      title text not null,
      published integer not null default 0
    ) strict;
    create table tags (
      a integer not null,
      b integer not null,
      primary key (a, b)
    ) strict;
    create table kv (
      id integer primary key,
      val text not null
    ) without rowid;
    create table sqlite3_cache (
      k text primary key
    );
    create index posts_user_idx on posts (user_id);
    create index posts_published_idx on posts (title)
      where published = 1 and title != 'x where y';
    create view active_users as select id, email from users;
    create trigger posts_touch after insert on POSTS begin select 1; end;
  `);
  db.close();

  // Schema & migration files under reylo/ must be skipped during query discovery.
  mkdirSync(join(root, "reylo", "migrations"), { recursive: true });
  writeFileSync(join(root, "reylo", "schema.sql"), "create table a (id int); create table b (id int);\n");
  writeFileSync(join(root, "reylo", "migrations", "001_init.sql"), "create table a (id int); create table b (id int);\n");

  mkdirSync(join(root, "queries", "users"), { recursive: true });
  mkdirSync(join(root, "queries", "posts"), { recursive: true });
  // A directory sharing a generator's name ("gen-a") proves positional paths never collide with `-g`.
  mkdirSync(join(root, "gen-a"), { recursive: true });
  writeFileSync(join(root, "gen-a", "reversed.sql"), "select id, email from users where email = ?2 and id = ?1\n");
  writeFileSync(join(root, "queries", "users", "get_user.sql"), "-- Fetch one user.\nselect id, email, bio from users where id = :id\n");
  writeFileSync(join(root, "queries", "posts", "list_posts.sql"), "select id, title from posts where user_id = :user_id\n");

  writeDumpGenerator(root, "scripts/gen-a.ts", "out-a.json");
  writeDumpGenerator(root, "scripts/gen-b.ts", "out-b.json");

  writeFileSync(
    join(root, ".reylo.yaml"),
    `generators:
  gen-a: [${JSON.stringify(process.execPath)}, "scripts/gen-a.ts"]
  gen-b: [${JSON.stringify(process.execPath)}, "scripts/gen-b.ts"]
`,
  );

  // 1. `reylo generate` runs every configured generator.
  const all = reylo(root, ["generate"]);
  assert.equal(all.status, 0, all.err + all.out);
  assert.match(all.out, /gen-a: wrote out-a\.json/);
  assert.match(all.out, /gen-b: wrote out-b\.json/);
  // console.log inside defineGenerator must go to stderr, never corrupting stdout JSON-RPC.
  assert.match(all.err, /generator log goes to stderr/);

  const payloadA = JSON.parse(readFileSync(join(root, "out-a.json"), "utf8")) as GenerateParams;
  const payloadB = JSON.parse(readFileSync(join(root, "out-b.json"), "utf8")) as GenerateParams;
  assert.equal(payloadA.version, REYLO_VERSION);
  assert.equal("reylo_version" in payloadA, false);
  assert.equal(payloadA.dialect.name, "sqlite");
  assert.equal(payloadA.scoped, undefined);
  assert.equal(payloadB.dialect.name, "sqlite");

  // Schema checks: history table excluded, tables + view present, RTD types + PK/FK/unique/index/check/trigger.
  assert.deepEqual(
    payloadA.schema.tables.map((t) => [t.name, t.kind]),
    [
      ["active_users", "view"],
      ["desc_pk", "table"],
      ["kv", "table"],
      ["posts", "table"],
      ["sqlite3_cache", "table"],
      ["tags", "table"],
      ["users", "table"],
    ],
  );
  // Composite PK, WITHOUT ROWID, and INTEGER PRIMARY KEY DESC are NOT rowid aliases and must not report has_default.
  const descPk = payloadA.schema.tables.find((t) => t.name === "desc_pk")!;
  assert.equal(descPk.columns.find((c) => c.name === "id")?.has_default, undefined);
  const tags = payloadA.schema.tables.find((t) => t.name === "tags")!;
  assert.equal(tags.columns.find((c) => c.name === "a")?.has_default, undefined);
  const kv = payloadA.schema.tables.find((t) => t.name === "kv")!;
  assert.equal(kv.without_rowid, true);
  assert.equal(kv.columns.find((c) => c.name === "id")?.has_default, undefined);
  const users = payloadA.schema.tables.find((t) => t.name === "users")!;
  assert.deepEqual(users.checks, [
    { expression: "age >= 0" },
    { name: "email_nonempty", expression: "length(email) > 0" },
  ]);
  assert.equal(users.strict, true);
  assert.deepEqual(users.primary_key, { columns: ["id"] });
  assert.deepEqual(users.unique, [{ columns: ["email"] }]);
  const idCol = users.columns.find((c) => c.name === "id")!;
  assert.equal(idCol.type.kind, "integer");
  assert.equal(idCol.declared_type?.toLowerCase(), "integer");
  assert.equal(idCol.generated, "auto_increment");
  assert.equal(idCol.has_default, true);
  const bioCol = users.columns.find((c) => c.name === "bio")!;
  assert.equal(bioCol.nullable, true);
  const genCol = users.columns.find((c) => c.name === "upper_name")!;
  assert.equal(genCol.generated, "stored");
  assert.equal(genCol.readonly, true);

  const posts = payloadA.schema.tables.find((t) => t.name === "posts")!;
  assert.equal(posts.foreign_keys?.length, 1);
  assert.deepEqual(posts.foreign_keys![0], {
    columns: ["user_id"],
    references: { table: "users", columns: ["id"] },
    on_delete: "cascade",
    on_update: "no_action",
  });
  const partialIdx = posts.indexes?.find((i) => i.name === "posts_published_idx");
  assert.equal(partialIdx?.where, "published = 1 and title != 'x where y'");
  assert.equal(posts.triggers?.length, 1);
  assert.equal(posts.triggers![0]!.name, "posts_touch");
  assert.equal("extras" in payloadA.schema, false);

  // Query checks: sorted, reylo/ excluded, RTD StatementDescriptor + exact text/bind intact.
  assert.deepEqual(
    payloadA.queries.map((q) => q.file),
    ["gen-a/reversed.sql", "queries/posts/list_posts.sql", "queries/users/get_user.sql"],
  );
  const getUser = payloadA.queries.find((q) => q.file === "queries/users/get_user.sql")!;
  assert.equal(getUser.descriptor.result.cardinality, "at_most_one");
  assert.equal(getUser.descriptor.comment, "Fetch one user.");
  assert.equal(getUser.descriptor.params[0]!.name, "id");
  assert.deepEqual(getUser.text, {
    strings: ["-- Fetch one user.\nselect id, email, bio from users where id = ", "\n"],
    slots: [{ index: 0, token: "?" }],
  });
  assert.deepEqual(getUser.bind, { by: "position", order: [0] });

  // SQLite `?2, ?1` rewrites to `?, ?` bound in text order [1, 0] while descriptor.params is sorted ["1", "2"].
  const reversed = payloadA.queries.find((q) => q.file === "gen-a/reversed.sql")!;
  assert.deepEqual(reversed.descriptor.params.map((p) => p.name), ["1", "2"]);
  assert.deepEqual(reversed.text, {
    strings: ["select id, email from users where email = ", " and id = ", "\n"],
    slots: [{ index: 1, token: "?" }, { index: 0, token: "?" }],
  });
  assert.deepEqual(reversed.bind, { by: "position", order: [1, 0] });

  // 2. Scoped run for a single generator via `-g`, repeatable `-g`, and a positional directory
  //    whose name matches generator `gen-a` (runs all configured generators scoped to `gen-a/`).
  const scoped = reylo(root, ["generate", "queries/users/*.sql", "-g", "gen-a"]);
  assert.equal(scoped.status, 0, scoped.err + scoped.out);
  const scopedPayload = JSON.parse(readFileSync(join(root, "out-a.json"), "utf8")) as GenerateParams;
  assert.equal(scopedPayload.scoped, true);
  assert.deepEqual(
    scopedPayload.queries.map((q) => q.file),
    ["queries/users/get_user.sql"],
  );
  const bothFlag = reylo(root, ["generate", "queries/posts/*.sql", "-g", "gen-a", "--generator=gen-b"]);
  assert.equal(bothFlag.status, 0, bothFlag.err + bothFlag.out);
  assert.match(bothFlag.out, /gen-a: wrote out-a\.json/);
  assert.match(bothFlag.out, /gen-b: wrote out-b\.json/);

  const sameNameDir = reylo(root, ["generate", "gen-a"]);
  assert.equal(sameNameDir.status, 0, sameNameDir.err + sameNameDir.out);
  const sameNamePayloadB = JSON.parse(readFileSync(join(root, "out-b.json"), "utf8")) as GenerateParams;
  assert.equal(sameNamePayloadB.scoped, true);
  assert.deepEqual(
    sameNamePayloadB.queries.map((q) => q.file),
    ["gen-a/reversed.sql"],
  );

  // Pre-`-g` positional spelling gives a migration hint when the name does not exist on disk.
  const oldNamed = reylo(root, ["generate", "gen-b"]);
  assert.equal(oldNamed.status, 2);
  assert.match(oldNamed.err, /`reylo generate gen-b` is now `reylo generate -g gen-b`/);

  // 3. Broken query aborts before invoking any generator.
  writeFileSync(join(root, "queries", "users", "broken.sql"), "select nope from users\n");
  const outBefore = readFileSync(join(root, "out-a.json"), "utf8");
  const broken = reylo(root, ["generate", "-g", "gen-a"]);
  assert.equal(broken.status, 1);
  assert.match(broken.err, /no such column: nope/);
  assert.match(broken.err, /hint: pass paths or a glob/);
  assert.equal(readFileSync(join(root, "out-a.json"), "utf8"), outBefore);
  unlinkSync(join(root, "queries", "users", "broken.sql"));

  // 4. Multi-statement query outside reylo/ also aborts an unscoped run without touching output.
  writeFileSync(join(root, "queries", "users", "multi.sql"), "select 1;\nselect 2;\n");
  const multi = reylo(root, ["generate"]);
  assert.equal(multi.status, 1);
  assert.equal(readFileSync(join(root, "out-a.json"), "utf8"), outBefore);
  unlinkSync(join(root, "queries", "users", "multi.sql"));

  // 5. Monorepo guard: explicit path inside another project's `.reylo.yaml` refuses unless `--url` is given.
  mkdirSync(join(root, "other-pkg"), { recursive: true });
  writeFileSync(join(root, "other-pkg", "package.json"), "{}");
  writeFileSync(join(root, "other-pkg", ".reylo.yaml"), "direct_url: file:./other.db\n");
  writeFileSync(join(root, "other-pkg", "q.sql"), "select 1 as n\n");
  const cross = reylo(root, ["generate", "other-pkg/q.sql", "-g", "gen-a"]);
  assert.equal(cross.status, 2);
  assert.match(cross.err, /belongs to a different project/);
  // A search leaves another project's files out, and takes those of a package that takes this project.
  const files = () => (JSON.parse(readFileSync(join(root, "out-a.json"), "utf8")) as GenerateParams).queries.map((q) => q.file);
  const apart = reylo(root, ["generate", "-g", "gen-a"]);
  assert.equal(apart.status, 0, apart.err + apart.out);
  assert.ok(!files().includes("other-pkg/q.sql"), files().join(" "));
  unlinkSync(join(root, "other-pkg", ".reylo.yaml"));
  writeFileSync(join(root, "other-pkg", ".env"), "DATABASE_URL=file:./other.db\n");
  const taken = reylo(root, ["generate", "other-pkg/q.sql", "-g", "gen-a"]);
  assert.doesNotMatch(taken.err, /belongs to a different project/);
  const together = reylo(root, ["generate", "-g", "gen-a"]);
  assert.equal(together.status, 0, together.err + together.out);
  assert.ok(files().includes("other-pkg/q.sql"), files().join(" "));
  unlinkSync(join(root, "other-pkg", "q.sql"));

  // 6. Legacy `{ command, options }` mapping in `.reylo.yaml` produces a targeted migration error.
  writeFileSync(
    join(root, ".reylo.yaml"),
    `generators:\n  gen-a:\n    command: [${JSON.stringify(process.execPath)}, "scripts/gen-a.ts"]\n    options:\n      out: out-a.json\n`,
  );
  const legacy = reylo(root, ["generate"]);
  assert.equal(legacy.status, 2);
  assert.match(legacy.err, /generators\.gen-a.*removed/);
});

test("reylo generate supports schema-only projects with zero .sql files", () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-gen-schema-only-"));
  writeFileSync(join(root, "package.json"), "{}");
  writeFileSync(join(root, ".env"), "DATABASE_URL=file:./app.db\n");
  const db = new DatabaseSync(join(root, "app.db"));
  db.exec("create table items (id integer primary key, label text not null) strict;");
  db.close();
  writeDumpGenerator(root, "gen.ts", "schema-only.json");
  writeFileSync(join(root, ".reylo.yaml"), `generators:\n  models: [${JSON.stringify(process.execPath)}, "gen.ts"]\n`);

  const run = reylo(root, ["generate"]);
  assert.equal(run.status, 0, run.err + run.out);
  assert.equal(existsSync(join(root, "schema-only.json")), true);
  const payload = JSON.parse(readFileSync(join(root, "schema-only.json"), "utf8")) as GenerateParams;
  assert.deepEqual(payload.queries, []);
  assert.equal(payload.schema.tables[0]!.name, "items");
});

test("Postgres: reylo generate exposes enums, domains, keys, FKs, partial indexes, policies and queries", { skip: pgLive }, async () => {
  const { url, drop } = await postgresDatabase(
    "reylo_gen",
    `
    create schema pgboss;
    create table pgboss.jobs (id bigint primary key);
    create type role as enum ('admin', 'member');
    create domain email_addr as varchar(255) check (value like '%@%');
    create table users (
      id bigint generated always as identity primary key,
      email email_addr not null unique,
      role role not null default 'member',
      age int check (age >= 0 and age <= 150),
      age_doubled int generated always as (age * 2) stored,
      constraint users_age_no_inherit check (age < 200) no inherit
    );
    comment on table users is 'Application users';
    comment on column users.email is 'Verified email';
    create table posts (
      id bigint generated by default as identity primary key,
      author_id bigint not null references users(id) on delete cascade,
      title text not null,
      published boolean not null default false
    );
    create index posts_published_idx on posts (author_id) where published;
    alter table posts enable row level security;
    create policy posts_read on posts for select using (published);
    create table events (id bigint not null, created_at int not null) partition by range (created_at);
    create table events_2026 partition of events for values from (2026) to (2027);
    create function add_one(x int) returns int language sql as $$ select x + 1 $$;
    create procedure noop_proc() language sql as $$ select 1 $$;
    create schema prisma; -- Prisma 8's own
    create table prisma.signatures (space text primary key, core_hash text not null, profile_hash text not null);
    `,
  );
  try {
    const root = mkdtempSync(join(tmpdir(), "reylo-gen-pg-"));
    writeFileSync(join(root, "package.json"), "{}");
    writeFileSync(join(root, ".reylo.yaml"), `direct_url: ${JSON.stringify(url)}\ngenerators:\n  dump: [${JSON.stringify(process.execPath)}, "gen.ts"]\n`);
    writeDumpGenerator(root, "gen.ts", "pg-out.json");
    mkdirSync(join(root, "queries"), { recursive: true });
    writeFileSync(join(root, "queries", "user_by_id.sql"), "select id, email, role, age from users where id = :id\n");
    writeFileSync(join(root, "queries", "info_tables.sql"), "select table_name from information_schema.tables where table_schema = :schema::information_schema.sql_identifier\n");

    const run = reylo(root, ["generate"]);
    assert.equal(run.status, 0, run.err + run.out);
    const payload = JSON.parse(readFileSync(join(root, "pg-out.json"), "utf8")) as GenerateParams;

    assert.equal(payload.version, REYLO_VERSION);
    assert.equal(payload.dialect.name, "postgres");
    assert.equal(payload.schema.default_schema, "public");
    assert.ok(payload.schema.schemas?.includes("pgboss"));
    assert.ok(!payload.schema.schemas?.includes("prisma"));
    assert.deepEqual(
      payload.schema.tables.map((t) => `${t.schema}.${t.name}`),
      ["pgboss.jobs", "public.events", "public.events_2026", "public.posts", "public.users"],
    );

    const users = payload.schema.tables.find((t) => t.name === "users")!;
    assert.equal(users.comment, "Application users");
    assert.equal(users.checks?.find((c) => c.name === "users_age_no_inherit")?.expression, "(age < 200)");
    assert.deepEqual(users.primary_key?.columns, ["id"]);
    assert.equal(users.unique?.length, 1);
    const idCol = users.columns.find((c) => c.name === "id")!;
    assert.equal(idCol.generated, "identity_always");
    assert.equal(idCol.readonly, true);
    assert.equal(idCol.declared_type, "bigint");
    assert.equal(idCol.type.kind, "integer");
    const emailCol = users.columns.find((c) => c.name === "email")!;
    assert.equal(emailCol.comment, "Verified email");
    assert.equal(emailCol.type.kind, "string");
    const roleCol = users.columns.find((c) => c.name === "role")!;
    assert.equal(roleCol.type.kind, "enum");
    const ageCol = users.columns.find((c) => c.name === "age")!;
    assert.equal(ageCol.type.kind, "integer");
    assert.equal((ageCol.type as { min?: string }).min, "0");
    assert.equal((ageCol.type as { max?: string }).max, "150");
    const genCol = users.columns.find((c) => c.name === "age_doubled")!;
    assert.equal(genCol.generated, "stored");
    assert.equal(genCol.generated_expression, "(age * 2)");
    assert.equal(genCol.readonly, true);

    const posts = payload.schema.tables.find((t) => t.name === "posts")!;
    assert.equal(posts.rls, true);
    assert.ok(posts.policies?.some((p) => p.name === "posts_read" && p.definition.includes("to public")));
    assert.equal(posts.foreign_keys?.[0]?.on_delete, "cascade");
    assert.deepEqual(posts.foreign_keys?.[0]?.references, { schema: "public", table: "users", columns: ["id"] });
    const partial = posts.indexes?.find((i) => i.name === "posts_published_idx");
    assert.ok(partial?.where);

    const events2026 = payload.schema.tables.find((t) => t.name === "events_2026")!;
    assert.deepEqual(events2026.partition_of, { schema: "public", table: "events" });

    assert.ok(payload.schema.types?.some((t) => t.name === "role" && t.kind === "enum" && t.type.kind === "enum"));
    const emailDomain = payload.schema.types?.find((t) => t.name === "email_addr" && t.kind === "domain");
    assert.equal(emailDomain?.base, "varchar");
    // Query-referenced domain outside user schemas (`information_schema.sql_identifier`) is merged into schema.types with its base.
    const sqlIdent = payload.schema.types?.find((t) => t.schema === "information_schema" && t.name === "sql_identifier" && t.kind === "domain");
    assert.equal(sqlIdent?.base, "name");
    assert.ok(payload.schema.routines?.some((r) => r.schema === "public" && r.name === "add_one" && r.kind === "function" && r.definition));
    assert.ok(payload.schema.routines?.some((r) => r.schema === "public" && r.name === "noop_proc" && r.kind === "procedure" && r.definition));
    assert.equal("extras" in payload.schema, false);
    assert.equal(payload.queries.length, 2);
    const userById = payload.queries.find((q) => q.file === "queries/user_by_id.sql")!;
    assert.equal(userById.descriptor.result.cardinality, "at_most_one");
    assert.deepEqual(userById.text, {
      strings: ["select id, email, role, age from users where id = ", "\n"],
      slots: [{ index: 0, token: "$1" }],
    });
    assert.deepEqual(userById.bind, { by: "position", order: [0] });
  } finally {
    await drop();
  }
});

test("Postgres: reylo generate reads its relations' columns a window at a time, each as alone, stopping where alone stops", { skip: pgLive, timeout: 120_000 }, async () => {
  const { url, sql, drop } = await postgresDatabase(
    "reylo_gen_window",
    `
    create schema other;
    create schema private;
    create type mood as enum ('calm', 'busy');
    create domain cents as bigint check (value >= 0);
    create type pair as (a int, b text);
    create table accounts (id int generated always as identity primary key, email text not null, mood mood not null default 'calm', balance cents, spot pair, note text);
    comment on table accounts is 'Who pays';
    comment on column accounts.email is 'Where receipts go';
    create table other.accounts (id bigint primary key, nick text);
    create table "Accounts" (id int, "Name" text not null);
    create view accounts_view as select id, email, mood from accounts;
    create table "日本" (id int primary key, "名前" text not null);
    create table events (id int not null, at int not null) partition by range (at);
    create table events_2026 partition of events for values from (2026) to (2027);
    create table hollow (a int, b text, c int not null);
    alter table hollow drop column a;
    alter table hollow drop column b;
    create table ledger (id int primary key, amount cents not null, doubled bigint generated always as (amount * 2) stored, check (amount < 1000000));
    create table private.secret (id int primary key, code text not null);
    create materialized view totals as select mood, count(*) as n from accounts group by mood;
    create table with_fk (id int primary key, account int references accounts (id));
    create table items_0 (a int, b text);
    create table items_1 (a int, b text);
    create table items_2 (a int, b text);
    create table items_3 (a int, b text);
    create table items_4 (a int, b text);
    `,
  );
  // A role that may read every relation, but not use the schema of one, whose statement it may not
  // describe: the second of the first window.
  const role = `reylo_gen_window_${process.pid}`;
  const reader = new URL(url);
  reader.username = role;
  const proxies: { close: () => void }[] = [];
  const root = mkdtempSync(join(tmpdir(), "reylo-gen-window-"));
  writeFileSync(join(root, "package.json"), "{}");
  writeDumpGenerator(root, "gen.ts", "out.json");
  const generate = async (target: string) => {
    writeFileSync(join(root, ".reylo.yaml"), `direct_url: ${JSON.stringify(target)}\ngenerators:\n  dump: [${JSON.stringify(process.execPath)}, "gen.ts"]\n`);
    if (existsSync(join(root, "out.json"))) unlinkSync(join(root, "out.json"));
    const child = spawn(process.execPath, [CLI, "generate"], { cwd: root, env: ENV });
    let out = "";
    let err = "";
    child.stdout.setEncoding("utf8").on("data", (text: string) => (out += text));
    child.stderr.setEncoding("utf8").on("data", (text: string) => (err += text));
    const [status] = await once(child, "close");
    return { status, out, err, payload: existsSync(join(root, "out.json")) ? (JSON.parse(readFileSync(join(root, "out.json"), "utf8")) as GenerateParams) : undefined };
  };
  try {
    await sql.unsafe(`drop role if exists ${role}; create role ${role} login; grant usage on schema other to ${role}; grant select on all tables in schema public, other, private to ${role}`);
    // Without TLS, so that the proxy reads the protocol from the first message.
    const proxy = await recording(`${reader.href}${reader.search ? "&" : "?"}sslmode=disable`);
    proxies.push(proxy);
    const run = await generate(proxy.url);
    assert.equal(run.status, 0, run.err + run.out);
    const { tables, types } = run.payload!.schema;
    assert.equal(tables.length, 17);
    // The relation the role may not describe reads second, and the one locked below in the middle
    // of the second window, a window holding eight.
    assert.equal(`${tables[1]!.schema}.${tables[1]!.name}`, "private.secret");
    assert.equal(tables.findIndex((t) => t.name === "items_2"), 10);
    // Each relation's `select *`, and each type's `select null::type`, was analyzed in a window with
    // others: their describes waited on the server together, where alone each waits for the one
    // before it.
    for (const probes of [/^select \* from "[^"]*"\."[^"]*"$/, /^select null::"[^"]*"\."[^"]*" as v$/]) {
      const most = proxy.most(probes);
      assert.ok(most > 1, `${most} of the schema reader's statements matching ${probes} waited on the server at once at most`);
    }
    const quoted = (name: string) => `"${name.replaceAll('"', '""')}"`;
    const alone = (sql: string) => JSON.parse(spawnSync(nativeBinary(), ["analyze", "--url", reader.href, "--sql", sql, "--format", "json"], { cwd: root, env: ENV, encoding: "utf8" }).stdout.trim().split("\n")[0]!);
    // Each type is what its statement analyzed alone gives.
    assert.deepEqual(types?.map((t) => t.name), ["cents", "mood", "pair"]);
    for (const type of types!) {
      const descriptor = alone(`select null::${quoted(type.schema!)}.${quoted(type.name)} as v`);
      assert.deepEqual(descriptor.diagnostics, [], type.name);
      assert.deepEqual(type.type, descriptor.result.columns[0].type, type.name);
    }
    // Each relation's columns are what its statement analyzed alone gives, and the one the role may
    // not describe keeps the catalog's word on each column, as it did when read alone.
    for (const table of tables) {
      const descriptor = alone(`select * from ${quoted(table.schema!)}.${quoted(table.name)}`);
      const columns = table.columns.map((c) => ({ name: c.name, type: c.type, nullable: c.nullable ?? false, comment: c.comment }));
      if (table.schema === "private") {
        assert.match(descriptor.diagnostics[0].message, /permission denied for schema private/);
        assert.deepEqual(columns, [
          { name: "id", type: { kind: "unknown" }, nullable: false, comment: undefined },
          { name: "code", type: { kind: "unknown" }, nullable: false, comment: undefined },
        ]);
        continue;
      }
      assert.deepEqual(descriptor.diagnostics, [], `${table.schema}.${table.name}`);
      assert.deepEqual(columns, descriptor.result.columns.map((f: any) => ({ name: f.name, type: f.type, nullable: f.nullable ?? false, comment: f.comment })), `${table.schema}.${table.name}`);
    }
    // A lock on a relation in the middle of a window stops the read there, on its one session, as it
    // stopped alone.
    const holder = driver("postgres")(url, { max: 1, onnotice: () => {} });
    try {
      await holder.begin(async (tx: any) => {
        await tx.unsafe("lock table items_2 in access exclusive mode");
        const bounded = await recording(`${reader.href}${reader.search ? "&" : "?"}sslmode=disable&options=-c%20lock_timeout%3D1s`);
        proxies.push(bounded);
        const stopped = await generate(bounded.url);
        assert.equal(stopped.status, 2, stopped.err);
        assert.match(stopped.err, /cannot read database schema: A table this statement names is locked by another session/);
        assert.equal(bounded.opened(), 1);
      });
      // A window's session ended while a describe waits on that lock goes on, on a replacement
      // session, to the same schema.
      const again = await holder.begin(async (tx: any) => {
        await tx.unsafe("lock table items_2 in access exclusive mode");
        const reading = generate(reader.href);
        for (let tries = 0; ; tries++) {
          await tx.unsafe("select pg_catalog.pg_stat_clear_snapshot()");
          const [ended] = await tx.unsafe("select pg_catalog.pg_terminate_backend(pid) as ended from pg_catalog.pg_stat_activity where datname = current_database() and wait_event_type = 'Lock' and pid <> pg_catalog.pg_backend_pid()");
          if (ended?.ended) break;
          assert.ok(tries < 400, "the schema read never waited for the lock");
          await new Promise((done) => setTimeout(done, 25));
        }
        // The lock is released as the transaction ends, before the replacement's describe waits out its bound.
        return { reading };
      });
      const replaced = await again.reading;
      assert.equal(replaced.status, 0, replaced.err);
      assert.deepEqual(replaced.payload!.schema, run.payload!.schema);
    } finally {
      await holder.end();
    }
  } finally {
    for (const proxy of proxies) proxy.close();
    await sql.unsafe(`drop owned by ${role}; drop role ${role}`).catch(() => {});
    await drop();
  }
});

test("MySQL: reylo generate exposes auto_increment, enums, FKs, checks and queries", { skip: mysqlLive }, async () => {
  const { url, drop } = await mysqlDatabase(
    "reylo_gen",
    `
    create table users (
      id bigint unsigned auto_increment primary key,
      email varchar(255) not null unique,
      status enum('active', 'disabled') not null default 'active',
      active tinyint(1) not null default 1,
      secret_code varchar(64) not null default 'x' invisible
    );
    create table posts (
      id bigint unsigned auto_increment primary key,
      user_id bigint unsigned not null,
      title varchar(200) not null,
      score int not null default 0,
      constraint posts_score_chk check (score >= 0) not enforced,
      constraint posts_user_fk foreign key (user_id) references users(id) on delete cascade
    );
    create view active_users as select id, email from users where active = 1;
    create table labels (
      id int primary key,
      name varchar(40) default (concat('it''s ', 'café')),
      plain varchar(40) default 'it''s',
      shout varchar(80) generated always as (concat(name, '''é')) stored,
      constraint labels_name_chk check (name <> 'it''s \\\\ café'),
      index labels_lower ((lower(concat(name, '''é'))))
    );
    `,
  );
  try {
    const root = mkdtempSync(join(tmpdir(), "reylo-gen-mysql-"));
    writeFileSync(join(root, "package.json"), "{}");
    writeFileSync(join(root, ".reylo.yaml"), `direct_url: ${JSON.stringify(url)}\ngenerators:\n  dump: [${JSON.stringify(process.execPath)}, "gen.ts"]\n`);
    writeDumpGenerator(root, "gen.ts", "mysql-out.json");
    mkdirSync(join(root, "queries"), { recursive: true });
    writeFileSync(join(root, "queries", "user.sql"), "select id, email, status from users where id = :id::int\n");

    const run = reylo(root, ["generate"]);
    assert.equal(run.status, 0, run.err + run.out);
    const payload = JSON.parse(readFileSync(join(root, "mysql-out.json"), "utf8")) as GenerateParams;

    assert.equal(payload.dialect.name, "mysql");
    const users = payload.schema.tables.find((t) => t.name === "users")!;
    assert.equal(users.columns.find((c) => c.name === "id")?.generated, "auto_increment");
    assert.equal(users.columns.find((c) => c.name === "status")?.type.kind, "enum");
    assert.equal(users.columns.find((c) => c.name === "secret_code")?.type.kind, "string");
    const posts = payload.schema.tables.find((t) => t.name === "posts")!;
    assert.equal(posts.foreign_keys?.[0]?.on_delete, "cascade");
    const scoreChk = posts.checks?.find((c) => c.name === "posts_score_chk");
    assert.equal(scoreChk?.not_valid, true);
    // Each expression as SQL, though information_schema prints it escaped and double encoded.
    const labels = payload.schema.tables.find((t) => t.name === "labels")!;
    const label = (name: string) => labels.columns.find((c) => c.name === name)!;
    assert.equal(labels.checks?.[0]?.expression, "(`name` <> _utf8mb4'it\\'s \\\\ café')");
    assert.equal(label("name").default_sql, "concat(_utf8mb4'it\\'s ',_utf8mb4'café')");
    assert.equal(label("plain").default_sql, "it's");
    assert.equal(label("shout").generated_expression, "concat(`name`,_utf8mb4'\\'é')");
    assert.equal(labels.indexes?.find((i) => i.name === "labels_lower")?.columns[0]?.expression, "lower(concat(`name`,_utf8mb4'\\'é'))");
    const activeView = payload.schema.tables.find((t) => t.name === "active_users")!;
    assert.equal(activeView.kind, "view");
    assert.equal(activeView.comment, undefined);
    assert.ok(users.engine);
    assert.ok(payload.schema.charset);
    assert.ok(payload.schema.collation);
    assert.equal("extras" in payload.schema, false);
    assert.equal(payload.queries.length, 1);
    const mysqlQ = payload.queries[0]!;
    assert.equal(mysqlQ.descriptor.result.cardinality, "at_most_one");
    // Exact bare `?` token inside CAST(? AS SIGNED) wrapper — cast stays in `text.strings`.
    assert.deepEqual(mysqlQ.text.slots, [{ index: 0, token: "?" }]);
    assert.equal(mysqlQ.text.strings[0]! + mysqlQ.text.slots[0]!.token + mysqlQ.text.strings[1]!, mysqlQ.descriptor.sql);
    assert.match(mysqlQ.text.strings[0]!, /cast\($/i);
    assert.deepEqual(mysqlQ.bind, { by: "position", order: [0] });

    // MySQL `::rows` insert with all-required columns stays a single static query and succeeds.
    writeFileSync(join(root, "queries", "bulk_required.sql"), "insert into users :rows::rows(email varchar(255) not null)\n");
    const reqRows = reylo(root, ["generate", "queries/bulk_required.sql"]);
    assert.equal(reqRows.status, 0, reqRows.err + reqRows.out);

    // MySQL `::rows` insert with an optional column rewrites SQL per call and is refused for custom generators.
    writeFileSync(join(root, "queries", "bulk_optional.sql"), "insert into users :rows::rows(email varchar(255) not null, active? tinyint(1) not null)\n");
    const optRows = reylo(root, ["generate", "queries/bulk_optional.sql"]);
    assert.equal(optRows.status, 1);
    assert.match(optRows.err, /MySQL ::row\/::rows insert with optional columns/);
  } finally {
    await drop();
  }
});

test("SQL Server: reylo generate marks identity and rowversion columns as defaulted and readonly", { skip: sqlserverLive }, async () => {
  const { url, drop } = await sqlserverDatabase(
    "reylo_gen",
    `
    create table items (
      id bigint identity(1,1) primary key,
      rv rowversion not null,
      label nvarchar(100) not null
    );
    `,
  );
  try {
    const root = mkdtempSync(join(tmpdir(), "reylo-gen-mssql-"));
    writeFileSync(join(root, "package.json"), "{}");
    writeFileSync(join(root, ".reylo.yaml"), `direct_url: ${JSON.stringify(url)}\ngenerators:\n  dump: [${JSON.stringify(process.execPath)}, "gen.ts"]\n`);
    writeDumpGenerator(root, "gen.ts", "mssql-out.json");
    mkdirSync(join(root, "queries"), { recursive: true });
    writeFileSync(join(root, "queries", "item.sql"), "select id, rv, label from items where id = :id\n");

    const run = reylo(root, ["generate"]);
    assert.equal(run.status, 0, run.err + run.out);
    const payload = JSON.parse(readFileSync(join(root, "mssql-out.json"), "utf8")) as GenerateParams;

    assert.equal(payload.dialect.name, "sqlserver");
    const items = payload.schema.tables.find((t) => t.name === "items")!;
    const idCol = items.columns.find((c) => c.name === "id")!;
    assert.equal(idCol.generated, "identity_always");
    assert.equal(idCol.has_default, true);
    assert.equal(idCol.readonly, true);
    const rvCol = items.columns.find((c) => c.name === "rv")!;
    assert.equal(rvCol.type.kind, "bytes");
    assert.equal(rvCol.has_default, true);
    assert.equal(rvCol.readonly, true);
    assert.equal(payload.queries.length, 1);
    assert.deepEqual(payload.queries[0]!.text, {
      strings: ["select id, rv, label from items where id = ", "\n"],
      slots: [{ index: 0, token: "@p_1", key: "p_1" }],
    });
    assert.deepEqual(payload.queries[0]!.bind, { by: "name" });
  } finally {
    await drop();
  }
});

test("ClickHouse: reylo generate types each column as the catalog declares it, in one read however many tables", { skip: clickhouseLive, timeout: 120_000 }, async () => {
  const { address, client, drop } = await clickhouseDatabase(
    "reylo_gen",
    `
    create table events (id UInt64 comment 'the key', nick Nullable(String), tag LowCardinality(Nullable(String)), price Decimal(18, 2), net Decimal(18, 2) alias price / 2, total Decimal(18, 2) materialized price * 2, raw String ephemeral, upper String default upper(raw), xs Nested(a UInt8, b Nullable(String))) engine = MergeTree order by id comment 'what happened';
    create table documents (id UInt64, doc JSON, anything Dynamic, hits AggregateFunction(count)) engine = MergeTree order by id;
    create table source (id UInt32, n Nullable(UInt64)) engine = MergeTree order by id;
    create view latest as select * from source;
    alter table source modify column n Nullable(String);
    `,
  );
  // Each request the generator's run makes passes through here, counted as HTTP parses it, and
  // sent on to the server with its body, its answer streamed back with its status and headers.
  let requests = 0;
  const server = new URL(address);
  const relay = createServer((incoming, answer) => {
    requests++;
    const upstream = request({ host: server.hostname, port: server.port, method: incoming.method, path: incoming.url, headers: incoming.headers }, (response) => {
      answer.writeHead(response.statusCode!, response.rawHeaders);
      response.pipe(answer);
    });
    upstream.on("error", () => answer.destroy());
    incoming.pipe(upstream);
  });
  await new Promise<void>((resolve) => relay.listen(0, "127.0.0.1", resolve));
  const through = new URL(address);
  through.hostname = "127.0.0.1";
  through.port = String((relay.address() as AddressInfo).port);
  const root = mkdtempSync(join(tmpdir(), "reylo-gen-clickhouse-"));
  const generate = async () => {
    requests = 0;
    const child = spawn(process.execPath, [CLI, "generate"], { cwd: root, env: ENV });
    let err = "";
    child.stderr.on("data", (chunk) => (err += chunk));
    const [status] = await once(child, "close");
    assert.equal(status, 0, err);
    return { payload: JSON.parse(readFileSync(join(root, "clickhouse-out.json"), "utf8")) as GenerateParams, requests };
  };
  try {
    writeFileSync(join(root, "package.json"), "{}");
    writeFileSync(join(root, ".reylo.yaml"), `direct_url: ${JSON.stringify(`clickhouse+${through.href}`)}\ngenerators:\n  dump: [${JSON.stringify(process.execPath)}, "gen.ts"]\n`);
    writeDumpGenerator(root, "gen.ts", "clickhouse-out.json");

    const { payload, requests: few } = await generate();
    assert.equal(payload.dialect.name, "clickhouse");
    assert.deepEqual(payload.queries, []);
    const events = payload.schema.tables.find((t) => t.name === "events")!;
    assert.deepEqual([events.kind, events.engine, events.comment, events.sorting_key], ["table", "MergeTree", "what happened", "id"]);
    const facts = (c: (typeof events.columns)[number]) => [c.name, c.type.kind, c.nullable ?? false, c.has_default ?? false, c.generated ?? null, c.readonly ?? false, c.ephemeral ?? false, c.comment ?? null];
    assert.deepEqual(events.columns.map(facts), [
      ["id", "integer", false, false, null, false, false, "the key"],
      ["nick", "string", true, false, null, false, false, null],
      ["tag", "string", true, false, null, false, false, null],
      ["price", "decimal", false, false, null, false, false, null],
      ["net", "decimal", false, true, "virtual", true, false, null],
      ["total", "decimal", false, true, "stored", true, false, null],
      ["raw", "string", false, true, null, false, true, null],
      ["upper", "string", false, true, null, false, false, null],
      ["xs.a", "array", false, false, null, false, false, null],
      ["xs.b", "array", false, false, null, false, false, null],
    ]);
    // Types the run time does not read yet are unknown, null where the type holds one.
    const documents = payload.schema.tables.find((t) => t.name === "documents")!;
    assert.deepEqual(documents.columns.map((c) => [c.name, c.type.kind, c.nullable ?? false]), [["id", "integer", false], ["doc", "unknown", false], ["anything", "unknown", true], ["hits", "unknown", false]]);
    assert.deepEqual(
      events.columns.filter((c) => c.generated_expression || c.default_sql).map((c) => [c.name, c.generated_expression ?? c.default_sql]),
      [["net", "price / 2"], ["total", "price * 2"], ["raw", "defaultValueOfTypeName('String')"], ["upper", "upper(raw)"]],
    );
    // A view's columns are the ones it stores, which a SELECT of it is converted to, though its
    // source has changed since.
    const latest = payload.schema.tables.find((t) => t.name === "latest")!;
    assert.deepEqual(latest.columns.map((c) => [c.name, c.declared_type, c.type.kind, c.nullable ?? false]), [["id", "UInt32", "integer", false], ["n", "Nullable(UInt64)", "integer", true]]);

    // The schema is read with the same requests whatever the number of tables and views.
    for (let i = 0; i < 6; i++) {
      await client.command({ query: `create table more_${i} (id UInt64, label String alias toString(id)) engine = Memory` });
      await client.command({ query: `create view more_view_${i} as select id from more_${i}` });
    }
    assert.ok(few >= 3, `the relay counted ${few} requests`);
    const more = await generate();
    assert.equal(more.payload.schema.tables.length, payload.schema.tables.length + 12);
    assert.equal(more.requests, few);

    // A statement's own analysis still runs in full.
    writeFileSync(join(root, "event.sql"), "select id, net from events where id = {id:UInt64}\n");
    const queried = (await generate()).payload;
    assert.equal(queried.queries.length, 1);
    assert.deepEqual(queried.queries[0]!.descriptor.result.columns.map((c) => [c.name, c.type.kind]), [["id", "integer"], ["net", "decimal"]]);
  } finally {
    relay.close();
    await drop();
  }
});

test("reylo generate -- <command> runs an ad-hoc generator without .reylo.yaml", () => {
  // No .reylo.yaml and no package.json: DATABASE_URL or --url names the database.
  const root = mkdtempSync(join(tmpdir(), "reylo-gen-adhoc-"));
  const db = new DatabaseSync(join(root, "app.db"));
  db.exec(`
    create table accounts (
      id integer primary key autoincrement,
      email text not null unique
    ) strict;
  `);
  db.close();

  mkdirSync(join(root, "queries", "accounts"), { recursive: true });
  mkdirSync(join(root, "queries", "other"), { recursive: true });
  writeFileSync(join(root, "queries", "accounts", "get_account.sql"), "select id, email from accounts where id = :id\n");
  writeFileSync(join(root, "queries", "other", "count.sql"), "select count(*) as n from accounts\n");

  // Script records both the JSON-RPC params and any CLI args passed after `--`.
  const scriptPath = join(root, "gen.ts");
  writeFileSync(
    scriptPath,
    `import { writeFileSync } from "node:fs";
import { defineGenerator } from ${JSON.stringify(GENERATOR_MOD)};

defineGenerator((params) => {
  const outIdx = process.argv.indexOf("--out");
  const out = outIdx >= 0 ? process.argv[outIdx + 1]! : "adhoc-out.json";
  writeFileSync(out, JSON.stringify({ argv: process.argv.slice(2), cwd: process.cwd(), params }, null, 2));
  return { files: [out], warnings: ["ad-hoc check"] };
});
`,
  );

  // 1. Unscoped run with DATABASE_URL and no .reylo.yaml.
  const unscoped = reylo(root, ["generate", "--", process.execPath, "gen.ts"], { DATABASE_URL: "file:./app.db" });
  assert.equal(unscoped.status, 0, unscoped.err + unscoped.out);
  assert.match(unscoped.out, /wrote adhoc-out\.json/);
  assert.match(unscoped.err, /! ad-hoc check/);
  const unscopedData = JSON.parse(readFileSync(join(root, "adhoc-out.json"), "utf8")) as {
    argv: string[];
    cwd: string;
    params: GenerateParams;
  };
  assert.deepEqual(unscopedData.argv, []);
  assert.equal(realpathSync(unscopedData.cwd), realpathSync(root));
  assert.equal(unscopedData.params.version, REYLO_VERSION);
  assert.equal(unscopedData.params.scoped, undefined);
  assert.equal("options" in unscopedData.params, false);
  assert.equal(unscopedData.params.schema.tables.map((t) => t.name).join(","), "accounts");
  assert.deepEqual(
    unscopedData.params.queries.map((q) => q.file),
    ["queries/accounts/get_account.sql", "queries/other/count.sql"],
  );

  // 2. Scoped run with --url, glob before `--`, and child flags (including `--help`) after `--`.
  const scoped = reylo(root, [
    "generate",
    "queries/accounts/*.sql",
    "--url",
    "file:./app.db",
    "--",
    process.execPath,
    "gen.ts",
    "--out",
    "scoped.json",
    "--help",
  ]);
  assert.equal(scoped.status, 0, scoped.err + scoped.out);
  assert.match(scoped.out, /wrote scoped\.json/);
  const scopedData = JSON.parse(readFileSync(join(root, "scoped.json"), "utf8")) as {
    argv: string[];
    params: GenerateParams;
  };
  assert.equal(scopedData.params.scoped, true);
  assert.equal("options" in scopedData.params, false);
  assert.deepEqual(scopedData.argv, ["--out", "scoped.json", "--help"]);
  assert.deepEqual(
    scopedData.params.queries.map((q) => q.file),
    ["queries/accounts/get_account.sql"],
  );
  assert.equal(scopedData.params.schema.tables.length, 1);

  // 3. Running from a subdirectory executes the ad-hoc command in the caller's cwd, while
  //    params.root, REYLO_PROJECT_ROOT, and query paths stay anchored to the project root.
  writeFileSync(join(root, "package.json"), "{}");
  const sub = join(root, "sub");
  mkdirSync(sub);
  writeFileSync(
    join(sub, "local-gen.ts"),
    `import { writeFileSync } from "node:fs";
import { defineGenerator } from ${JSON.stringify(GENERATOR_MOD)};

defineGenerator((params) => {
  writeFileSync("sub-out.json", JSON.stringify({ cwd: process.cwd(), envRoot: process.env.REYLO_PROJECT_ROOT, params }));
  return { files: ["sub-out.json"] };
});
`,
  );
  const fromSub = reylo(sub, ["generate", "../queries/accounts/get_account.sql", "--url", "file:../app.db", "--", process.execPath, "./local-gen.ts"]);
  assert.equal(fromSub.status, 0, fromSub.err + fromSub.out);
  assert.match(fromSub.out, /wrote sub-out\.json/);
  const subData = JSON.parse(readFileSync(join(sub, "sub-out.json"), "utf8")) as {
    cwd: string;
    envRoot: string;
    params: GenerateParams;
  };
  assert.equal(realpathSync(subData.cwd), realpathSync(sub));
  assert.equal(realpathSync(subData.envRoot), realpathSync(root));
  assert.equal(realpathSync(subData.params.root), realpathSync(root));
  assert.deepEqual(
    subData.params.queries.map((q) => q.file),
    ["queries/accounts/get_account.sql"],
  );

  // 4. Empty command after `--` or missing `--url` value before `--` exits 2.
  const emptyCmd = reylo(root, ["generate", "--"], { DATABASE_URL: "file:./app.db" });
  assert.equal(emptyCmd.status, 2);
  assert.match(emptyCmd.err, /-- needs a command to run/);
  const missingUrlVal = reylo(root, ["generate", "--url", "--", process.execPath, "gen.ts"]);
  assert.equal(missingUrlVal.status, 2);
  assert.match(missingUrlVal.err, /--url takes a database URL/);

  // 5. Ad-hoc generator returning no files prints ✓ <program>, and a failing one exits 1.
  writeFileSync(
    join(root, "noop.ts"),
    `import { defineGenerator } from ${JSON.stringify(GENERATOR_MOD)};
defineGenerator(() => ({}));
`,
  );
  const noop = reylo(root, ["generate", "--", process.execPath, "noop.ts"], { DATABASE_URL: "file:./app.db" });
  assert.equal(noop.status, 0, noop.err + noop.out);
  assert.match(noop.out, /✓ \S+/);

  writeFileSync(
    join(root, "fail.ts"),
    `import { defineGenerator } from ${JSON.stringify(GENERATOR_MOD)};
defineGenerator(() => { throw new Error("adhoc boom"); });
`,
  );
  const failed = reylo(root, ["generate", "--", process.execPath, "fail.ts"], { DATABASE_URL: "file:./app.db" });
  assert.equal(failed.status, 1);
  assert.match(failed.err, /adhoc boom/);

  // 6. Broken query before `--` aborts before running the ad-hoc command.
  writeFileSync(join(root, "queries", "other", "broken.sql"), "select missing_col from accounts\n");
  const broken = reylo(root, ["generate", "queries/other/broken.sql", "--", process.execPath, "gen.ts", "--out", "never.json"], {
    DATABASE_URL: "file:./app.db",
  });
  assert.equal(broken.status, 1);
  assert.match(broken.err, /no such column: missing_col/);
  assert.equal(existsSync(join(root, "never.json")), false);
  unlinkSync(join(root, "queries", "other", "broken.sql"));

  // 7. With `.reylo.yaml` present, `-- <command>` runs only that command and skips configured generators.
  writeDumpGenerator(root, "configured.ts", "configured-out.json");
  writeFileSync(
    join(root, ".reylo.yaml"),
    `direct_url: file:./app.db\ngenerators:\n  configured: [${JSON.stringify(process.execPath)}, "configured.ts"]\n`,
  );
  const onlyAdhoc = reylo(root, ["generate", "queries/accounts/*.sql", "--", process.execPath, "gen.ts", "--out", "only-adhoc.json"]);
  assert.equal(onlyAdhoc.status, 0, onlyAdhoc.err + onlyAdhoc.out);
  assert.equal(existsSync(join(root, "only-adhoc.json")), true);
  assert.equal(existsSync(join(root, "configured-out.json")), false);
});
