// `reylo generate:typescript` (engine/cli/src/generate.rs): every .sql file the paths name as
// one TypeScript module, which type-checks with no content mapper and runs with no build step of Reylo's.
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { tmpdir } from "node:os";
import { basename, dirname, isAbsolute, join, sep } from "node:path";
import { build } from "esbuild";
import { Session } from "../src/analyze.ts";
import { PLAY_USAGE } from "../src/play.ts";
import { exportName, queryName } from "../src/query-module.ts";
import { readSqlFile } from "../src/sql-text.ts";
import { closeSessions, DRIVERS, pgLive, postgresDatabase, ROOT } from "./helpers.ts";

const CLI = join(ROOT, "src", "cli.ts");
const TSC = join(ROOT, "node_modules", "typescript", "bin", "tsc");
const ENV = { PATH: process.env.PATH, ...(process.env.REYLO_ENGINE_PATH ? { REYLO_ENGINE_PATH: process.env.REYLO_ENGINE_PATH } : {}) };

/** A package, of npm and of Blood, that reaches reylo through its node_modules, with `files` written in it and, where `sqlite` is given, a SQLite database its `.env` names, made by that script. */
function project(files: Record<string, string>, options: { sqlite?: string; env?: string; drivers?: string[] } = {}): string {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "reylo-generate-")));
  writeFileSync(join(root, "package.json"), `{ "type": "module" }`);
  writeFileSync(join(root, "package.blood"), `Package {\n    name: "app"\n}\n`);
  mkdirSync(join(root, "node_modules"));
  symlinkSync(ROOT, join(root, "node_modules", "reylo"));
  for (const driver of options.drivers ?? []) symlinkSync(join(DRIVERS, driver), join(root, "node_modules", driver));
  if (options.sqlite !== undefined) {
    writeFileSync(join(root, ".env"), "DATABASE_URL=file:./app.db\n");
    const db = new DatabaseSync(join(root, "app.db"));
    db.exec(options.sqlite);
    db.close();
  }
  if (options.env !== undefined) writeFileSync(join(root, ".env"), options.env);
  for (const [name, text] of Object.entries(files)) {
    mkdirSync(dirname(join(root, name)), { recursive: true });
    writeFileSync(join(root, name), text);
  }
  return root;
}

/** `tsc` over the project's `.ts` files with no content mapper, as TypeScript 5 and 6 read the module: what it prints. `options` are set over its own. */
function typecheck(root: string, options: object = {}): string {
  writeFileSync(join(root, "tsconfig.json"), JSON.stringify({ compilerOptions: { target: "esnext", module: "nodenext", strict: true, noEmit: true, skipLibCheck: true, allowImportingTsExtensions: true, erasableSyntaxOnly: true, verbatimModuleSyntax: true, noUnusedLocals: true, typeRoots: [join(ROOT, "node_modules", "@types")], types: ["node"], ...options }, include: ["**/*.ts"], exclude: ["node_modules"] }));
  const r = spawnSync(process.execPath, [TSC, "-p", "tsconfig.json", "--pretty", "false"], { cwd: root, encoding: "utf8" });
  return (r.stdout + r.stderr).trim();
}

function reylo(cwd: string, args: string[], env: NodeJS.ProcessEnv = ENV) {
  const r = spawnSync(process.execPath, [CLI, ...args], { cwd, encoding: "utf8", env });
  return { status: r.status, out: r.stdout, err: r.stderr };
}

const SQLITE = "create table users (id integer primary key, name text not null, bio text); insert into users values (1, 'ada', null), (2, 'grace', 'admiral')";

test("an export is named after its file in camelCase", () => {
  assert.equal(exportName("get_user"), "getUser");
  assert.equal(exportName("get-user"), "getUser");
  assert.equal(exportName("GetUser"), "getUser");
  assert.equal(exportName("getUser"), "getUser");
  assert.equal(exportName("HTTPStatus"), "httpStatus");
  assert.equal(exportName("user2Posts"), "user2Posts");
  assert.equal(exportName("list users.v2"), "listUsersV2");
  assert.equal(exportName("1st"), undefined);
  assert.equal(exportName("é"), undefined);
  assert.equal(exportName("__"), undefined);
});

test("a .sql file's module declares its query under the name its export takes, else as query", () => {
  assert.equal(queryName("/app/queries/list_todos.sql"), "listTodos");
  assert.equal(queryName("C:\\app\\get-user.sql"), "getUser");
  assert.equal(queryName("list users.v2.sql"), "listUsersV2");
  // No name, a reserved word, or a value the module declares beside the query.
  for (const file of ["1_init.sql", "é.sql", "_.sql", "delete.sql", "default.sql", "sql.sql", "raw.sql", "params.sql"]) assert.equal(queryName(file), "query", file);
});

test("reylo generate:typescript writes one module that type-checks with no content mapper and runs with no build step", async () => {
  const root = project(
    {
      "src/queries/users/get_user.sql": "-- One user, by id.\nselect id, name, bio from users where id = :id\n",
      "src/queries/users/list-users.sql": "select id, name from users order by id\n",
      // Parameters named as an array's own members are, in a file with no final line break and in one the statement sent doesn't give back.
      "src/queries/users/by_length.sql": "select id from users where name = :length or bio = :map or name = :length",
      "src/queries/users/asked.sql": "select '?' as mark, id from users where name = :length\n",
      "src/main.ts": [
        `import { DatabaseSync } from "node:sqlite";`,
        `import { reylo } from "reylo/adapters/node-sqlite";`,
        `import { asked, byLength, getUser, listUsers } from "./queries.ts";`,
        `const db = reylo(new DatabaseSync("app.db"));`,
        `const user: getUser.Row | null = db.run(getUser, { id: 2 });`,
        `const users: listUsers.Row[] = db.run(listUsers);`,
        `const params: getUser.Params = { id: 1 };`,
        `// @ts-expect-error id is a number`,
        `db.run(getUser, { id: "1" });`,
        `// @ts-expect-error a column the statement does not return`,
        `users[0]?.bio;`,
        `console.log(JSON.stringify({ user, users, params, source: getUser.source, raws: [getUser, listUsers, byLength, asked].map((q) => q.raw) }));`,
        ``,
      ].join("\n"),
    },
    { sqlite: SQLITE },
  );
  const r = reylo(root, ["generate:typescript", "src/**/*.sql", "--out", "src/queries.ts"]);
  assert.equal(r.status, 0, r.err);
  assert.equal(r.out, "✓ Wrote src/queries.ts\n");
  const text = readFileSync(join(root, "src", "queries.ts"), "utf8");
  assert.match(text, /^\/\/ Written by `reylo generate:typescript` from src\/\*\*\/\*\.sql: edit the queries and run it again, never this file\.\n/);
  // The statement's leading comment documents its export, as it does an import's.
  assert.match(text, /\/\*\*\n \* One user, by id\.\n[\s\S]*\*\/\nexport const getUser = \/\* @__PURE__ \*\/ reylo\.query\(1, \{\n  dialect: "sqlite",\n  sql: /);
  // The cast references the namespace members declared right below rather than repeating the same types inline.
  assert.match(text, /\n\}\) as Query<getUser\.Params, getUser\.Row, "maybeOne", "sqlite", getUser\.QueryError> & QueryColumns<getUser\.Row> & \{\n/);
  assert.match(text, /\nexport declare namespace getUser \{\n  type Params = \{ id: Id<number, "main\.users\.id"> \};\n  type Row = \{ id: Id<number, "main\.users\.id">; name: string; bio: string \| null \};\n/);
  // The Standard Query member's type is the namespace's StandardQuery, which a hover names in a line.
  assert.match(text, /\n  readonly "~standard": getUser\.StandardQuery;\n/);
  assert.match(text, /\n  interface StandardQuery \{ readonly query: \{ readonly columns: readonly \[\{ readonly name: "id"; decode\(value: [^)]*\): Id<number, "main\.users\.id"> \}/);
  assert.equal(typecheck(root), "");
  const run = spawnSync(process.execPath, [join(root, "src", "main.ts")], { cwd: root, encoding: "utf8" });
  assert.equal(run.status, 0, run.stderr);
  assert.deepEqual(JSON.parse(run.stdout), { user: { id: 2, name: "grace", bio: "admiral" }, users: [{ id: 1, name: "ada" }, { id: 2, name: "grace" }], params: { id: 1 }, source: "src/queries/users/get_user.sql", raws: ["get_user", "list-users", "by_length", "asked"].map((name) => readFileSync(join(root, "src/queries/users", `${name}.sql`), "utf8")) });
  // A second run writes nothing.
  assert.deepEqual(reylo(root, ["generate:typescript", "src/**/*.sql", "--out", "src/queries.ts"]), { status: 0, out: "» No change to src/queries.ts\n", err: "" });
});

test("SQLite: generated queries share a key's ID type and run as before, and js.brand_ids: false leaves plain types", () => {
  const setup = "create table accounts (id integer primary key, name text not null); create table events (id integer primary key, owner integer not null references accounts(id)); insert into accounts values (1, 'ada'); insert into events values (7, 1)";
  const root = project(
    {
      "sql/get_account.sql": "select id, name from accounts where id = :id\n",
      "sql/events_of.sql": "select id, owner from events where owner = :owner\n",
      "main.ts": [
        `import { DatabaseSync } from "node:sqlite";`,
        `import { reylo } from "reylo/adapters/node-sqlite";`,
        `import { getAccount, eventsOf } from "./queries.ts";`,
        `const db = reylo(new DatabaseSync("app.db"));`,
        `const account = db.run(getAccount, { id: 1 });`,
        `const events = account ? db.run(eventsOf, { owner: account.id }) : [];`,
        `if (events[0]) {`,
        `  eventsOf.bindParams({ owner: events[0].owner });`,
        `  // @ts-expect-error an event is not an account`,
        `  eventsOf.bindParams({ owner: events[0].id });`,
        `}`,
        `console.log(JSON.stringify({ account, events }));`,
        ``,
      ].join("\n"),
    },
    { sqlite: setup },
  );
  const generate = () => reylo(root, ["generate:typescript", "sql", "--out", "queries.ts"]);
  const r = generate();
  assert.equal(r.status, 0, r.err);
  const text = readFileSync(join(root, "queries.ts"), "utf8");
  assert.match(text, /type Params = \{ owner: Id<number, "main\.accounts\.id"> \};\n  type Row = \{ id: Id<number, "main\.events\.id">; owner: Id<number, "main\.accounts\.id"> \};/);
  assert.equal(typecheck(root), "");
  const run = spawnSync(process.execPath, [join(root, "main.ts")], { cwd: root, encoding: "utf8" });
  assert.equal(run.status, 0, run.stderr);
  assert.deepEqual(JSON.parse(run.stdout), { account: { id: 1, name: "ada" }, events: [{ id: 7, owner: 1 }] });
  writeFileSync(join(root, ".reylo.yaml"), "js:\n  brand_ids: false\n");
  const plain = generate();
  assert.equal(plain.status, 0, plain.err);
  const generated = readFileSync(join(root, "queries.ts"), "utf8");
  assert.doesNotMatch(generated, /~reylo:id|Id</);
  assert.match(generated, /type Params = \{ owner: number \};\n  type Row = \{ id: number; owner: number \};/);
  // Only the types differ: the statements and the code that runs them are the same.
  const code = (t: string) => t.split("\n").filter((line) => !/^\s*(type |interface |readonly "~standard")|^type Id</.test(line)).join("\n");
  assert.equal(code(generated), code(text));
  writeFileSync(join(root, "main.ts"), `import { eventsOf } from "./queries.ts";
declare const event: eventsOf.Row;
eventsOf.bindParams({ owner: event.id });
`);
  assert.equal(typecheck(root), "");
});

test("reylo generate:typescript writes the same file whatever drivers the package declares, and refuses js.drivers, saying what replaced it", () => {
  const root = project({ "src/delete_session.sql": "delete from sessions where id = :id\n" }, { sqlite: "create table sessions (id text primary key not null, expires_at integer not null)" });
  const generate = () => reylo(root, ["generate:typescript", "src", "--out", "src/queries.ts"]);
  assert.equal(generate().status, 0);
  writeFileSync(join(root, "package.json"), JSON.stringify({ type: "module", dependencies: { "@libsql/client": "*" } }));
  assert.deepEqual(generate(), { status: 0, out: "» No change to src/queries.ts\n", err: "" });
  writeFileSync(join(root, ".reylo.yaml"), "js:\n  drivers: [d1]\n");
  const refused = generate();
  assert.equal(refused.status, 1, refused.out);
  assert.match(refused.err, /unknown field `drivers`: a query runs on the adapter its app imports, such as reylo\/adapters\/pg, so a bundle holds that driver's code alone/);
});

test("the first line names the paths from the package's directory, so the command runs again from there, wherever it ran", () => {
  const root = project({ "src/queries/get_user.sql": "select id, name from users where id = :id\n" }, { sqlite: SQLITE });
  const first = (out: string) => /^\/\/ Written by `reylo generate:typescript` from (.+): edit the queries and run it again, never this file\.\n/.exec(readFileSync(join(root, out), "utf8"))?.[1];
  assert.equal(reylo(join(root, "src"), ["generate:typescript", "queries/*.sql", "--out", "queries.ts"]).status, 0);
  assert.equal(first("src/queries.ts"), "src/queries/*.sql");
  // Run again from the package's directory with that path, it writes the same file.
  assert.deepEqual(reylo(root, ["generate:typescript", first("src/queries.ts")!, "--out", "src/queries.ts"]), { status: 0, out: "» No change to src/queries.ts\n", err: "" });
  assert.equal(reylo(root, ["generate:typescript", ".", "--out", "all.ts"]).status, 0);
  assert.equal(first("all.ts"), ".");
});

test("reylo generate:typescript --url types the queries by the database it names, a relative SQLite path from the working directory", () => {
  const root = project({ "src/get_user.sql": "select id, name from users where id = :id\n" }, { sqlite: SQLITE });
  mkdirSync(join(root, "other"));
  const other = new DatabaseSync(join(root, "other", "other.db"));
  other.exec("create table users (id text primary key, name text not null)");
  other.close();
  const params = (out: string) => /\n  type Params = (.*);\n/.exec(readFileSync(join(root, out), "utf8"))?.[1];
  assert.equal(reylo(root, ["generate:typescript", "src", "--out", "own.ts"]).status, 0);
  assert.equal(params("own.ts"), '{ id: Id<number, "main.users.id"> }');
  // A file --url names that is not there is that database, unreachable: never the project's analysis.
  const missing = reylo(root, ["generate:typescript", "src", "--out", "missing.ts", "--url", "file:stagng.db"]);
  assert.equal(missing.status, 2, missing.out);
  assert.equal(existsSync(join(root, "missing.ts")), false);
  for (const flag of [["--url", "file:other.db"], ["--url=file:./other.db"]]) {
    const r = reylo(join(root, "other"), ["generate:typescript", "../src", "--out", "../named.ts", ...flag]);
    assert.equal(r.status, 0, r.err);
    assert.equal(params("named.ts"), '{ id: Id<string, "main.users.id"> }', flag.join(" "));
  }
  // A project file whose direct_url cannot be read is never read with --url.
  writeFileSync(join(root, ".reylo.yaml"), "direct_url: ${NOT_SET}\n");
  assert.equal(reylo(root, ["generate:typescript", "src", "--out", "unset.ts", "--url", "file:other/other.db"]).status, 0);
  assert.equal(params("unset.ts"), '{ id: Id<string, "main.users.id"> }');
  assert.deepEqual(reylo(root, ["generate:typescript", "src", "--out", "x.ts", "--url"]), { status: 2, out: "", err: "reylo generate:typescript: --url takes a database URL (reylo generate:typescript --help)\n" });
  assert.equal(reylo(root, ["generate:typescript", "src", "--out", "x.ts", "--url", "redis://x"]).status, 2);
  assert.equal(reylo(root, ["generate:typescript", "src", "--url", "--out", "x.ts"]).err, "reylo generate:typescript: --url takes a database URL (reylo generate:typescript --help)\n");
});

test("reylo generate:typescript refuses a query file that is not UTF-8, as the binary does, and writes nothing", () => {
  const root = project({ "q/ok.sql": "select id from users\n" }, { sqlite: SQLITE });
  writeFileSync(join(root, "q", "latin1.sql"), Buffer.from("select 'café' as label\n", "latin1"));
  const result = reylo(root, ["generate:typescript", "q/latin1.sql", "--out", "latin1.ts"]);
  assert.equal(result.status, 1);
  assert.match(result.err, /^✗ q\/latin1\.sql: cannot read it: .*latin1\.sql is not UTF-8: save it as UTF-8\n$/);
  assert.equal(existsSync(join(root, "latin1.ts")), false);
});

test("reylo generate:typescript writes and maintains reylo/.cache/ for offline runs and invalidates refused entries", () => {
  const root = project({ "src/get_user.sql": "select id, name from users where id = :id\n" }, { sqlite: SQLITE });
  // Online run populates reylo/.cache/queries/.
  const online = reylo(root, ["generate:typescript", "src", "--out", "out.ts"]);
  assert.equal(online.status, 0, online.err);
  assert.equal(existsSync(join(root, "reylo", ".cache", "queries")), true);
  assert.equal(existsSync(join(root, "reylo", ".cache", ".gitignore")), true);
  // Offline run with no DATABASE_URL regenerates from the cached entry.
  writeFileSync(join(root, ".env"), "");
  const offline = reylo(root, ["generate:typescript", "src", "--out", "offline.ts"]);
  assert.equal(offline.status, 0, offline.err);
  assert.match(offline.err, /building from reylo\/\.cache\//);
  assert.match(readFileSync(join(root, "offline.ts"), "utf8"), /type Params = \{ id: Id<number, "main\.users\.id"> \}/);
  // Changing the schema so the query fails invalidates the cached entry on a live run.
  writeFileSync(join(root, ".env"), "DATABASE_URL=file:./app.db\n");
  const db = new DatabaseSync(join(root, "app.db"));
  db.exec("drop table users");
  db.close();
  const refused = reylo(root, ["generate:typescript", "src", "--out", "out.ts"]);
  assert.equal(refused.status, 1);
  assert.match(refused.err, /no such table: users/);
  // Subsequent offline run fails rather than serving the invalidated stale entry.
  writeFileSync(join(root, ".env"), "");
  const afterRefusal = reylo(root, ["generate:typescript", "src", "--out", "after.ts"]);
  assert.equal(afterRefusal.status, 1);
  assert.equal(existsSync(join(root, "after.ts")), false);
});

test("in the cache Rust and TypeScript share, an offline build reads the database that typed a query, never a newer error from one without its tables", async () => {
  const root = project({ "Cargo.toml": '[package]\nname = "app"\nversion = "0.1.0"\n', "q/get_user.sql": "select id, name from users where id = :id\n" }, { sqlite: SQLITE, env: "" });
  for (const name of ["empty", "test"]) {
    const db = new DatabaseSync(join(root, `${name}.db`));
    db.exec("create table other (id integer)");
    db.close();
  }
  const generate = (generator: string, env: Record<string, string>) => reylo(root, [`generate:${generator}`, "q", "--out", generator === "typescript" ? "out.ts" : "out.rs"], { ...ENV, ...env });
  const refused = (r: ReturnType<typeof reylo>) => {
    assert.equal(r.status, 1);
    assert.match(r.err, /no such table: users/);
  };
  const offline = { REYLO_OFFLINE: "1", DATABASE_URL: "file:./empty.db" };
  // An error alone is the answer.
  refused(generate("rust-sqlx", { DATABASE_URL: "file:./empty.db" }));
  for (const env of [offline, {}]) refused(generate("typescript", env));
  refused(generate("rust-sqlx", offline));
  const typed = () => {
    for (const [generator, env] of [["rust-sqlx", offline], ["typescript", offline], ["typescript", {}]] as const) {
      const r = generate(generator, env);
      assert.equal(r.status, 0, r.err);
    }
  };
  assert.equal(generate("rust-sqlx", { DATABASE_URL: "file:./app.db" }).status, 0);
  typed();
  // A newer error, from a Rust build and then from the type check.
  refused(generate("rust-sqlx", { DATABASE_URL: "file:./test.db" }));
  typed();
  const db = new DatabaseSync(join(root, "test.db"));
  db.exec("create table another (id integer)");
  db.close();
  const session = await Session.open(root, { DATABASE_URL: "file:./test.db" });
  try {
    const outcome = await session.analyze(readFileSync(join(root, "q/get_user.sql"), "utf8"));
    assert.ok(outcome.ok && outcome.source === "database" && outcome.analysis.diagnostics.length === 1);
  } finally {
    await session.close();
  }
  typed();
  // Refused by the database that typed it, the query is broken, and no older analysis hides it.
  const app = new DatabaseSync(join(root, "app.db"));
  app.exec("drop table users");
  app.close();
  refused(generate("rust-sqlx", { DATABASE_URL: "file:./app.db" }));
  refused(generate("rust-sqlx", offline));
  refused(generate("typescript", {}));
});

test("under REYLO_OFFLINE both generators read reylo/.cache/ alone, and fail on a query it holds nothing of", () => {
  const root = project({ "Cargo.toml": '[package]\nname = "app"\nversion = "0.1.0"\n', "q/get_user.sql": "select id, name from users where id = :id\n" }, { sqlite: SQLITE });
  // A URL whose resolving would fail, and run a command first.
  const unread = "direct_url: file:$(echo ran > ran)${UNSET}\n";
  const offline = { ...ENV, REYLO_OFFLINE: "True" };
  for (const [command, out] of [["generate:typescript", "out.ts"], ["generate:rust-sqlx", "out.rs"]] as const) {
    const run = (env: NodeJS.ProcessEnv, ...more: string[]) => reylo(root, [command, "q", "--out", out, ...more], env);
    rmSync(join(root, "reylo"), { recursive: true, force: true });
    writeFileSync(join(root, ".reylo.yaml"), unread);
    const missing = run(offline);
    assert.equal(missing.status, 1);
    assert.equal(missing.err, "✗ q/get_user.sql: Offline (REYLO_OFFLINE in the environment), and reylo/.cache has no analysis of this statement: build once where the database can be reached, with offline builds off\n");
    const both = run({ ...offline, REYLO_REQUIRE_LIVE: "1" });
    assert.equal(both.status, 1);
    assert.match(both.err, /^✗ q\/get_user\.sql: REYLO_REQUIRE_LIVE=1 conflicts with REYLO_OFFLINE/);
    assert.equal(existsSync(join(root, out)), false);
    // The database --url names is asked, and its analysis saved.
    const live = run(offline, "--url", "file:./app.db");
    assert.equal(live.status, 0, live.err);
    const saved = run(offline);
    assert.deepEqual([saved.status, saved.out], [0, `» No change to ${out}\n`]);
    assert.match(saved.err, /^reylo: offline \(REYLO_OFFLINE in the environment\); building from reylo\/\.cache\/, analyzed \d{4}-\d\d-\d\d\n$/);
    assert.equal(existsSync(join(root, "ran")), false);
    // sqlx's own switch is Rust's alone.
    writeFileSync(join(root, ".reylo.yaml"), "direct_url: file:./empty.db\n");
    new DatabaseSync(join(root, "empty.db")).close();
    const sqlx = run({ ...ENV, SQLX_OFFLINE: "true" });
    assert.equal(sqlx.status, command === "generate:typescript" ? 1 : 0, sqlx.err);
  }
});

test("each .sql file's project is its own directory's, in reylo generate:rust-sqlx and reylo generate:typescript, and a folder's own project file is read", () => {
  // A crate (and a package) whose own database types id as an integer, holding a Go module whose .env names one that types it as text.
  const root = project({ "Cargo.toml": '[package]\nname = "app"\nversion = "0.1.0"\n', "q/get_user.sql": "select id from users where id = :id\n", "svc/go.mod": "module example.com/svc\n", "svc/.env": "DATABASE_URL=file:./svc.db\n", "svc/q/get_svc_user.sql": "select id from users where id = :id\n" }, { sqlite: "create table users (id integer primary key)" });
  const svc = new DatabaseSync(join(root, "svc", "svc.db"));
  svc.exec("create table users (id text primary key)");
  svc.close();
  const ts = reylo(root, ["generate:typescript", ".", "--out", "queries.ts"]);
  assert.equal(ts.status, 0, ts.err);
  const module = readFileSync(join(root, "queries.ts"), "utf8");
  assert.match(module, /type Params = \{ id: Id<number, "main\.users\.id"> \}/);
  assert.match(module, /type Params = \{ id: Id<string, "main\.users\.id"> \}/);
  const rust = reylo(root, ["generate:rust-sqlx", ".", "--out", "queries.rs"]);
  assert.equal(rust.status, 0, rust.err);
  const items = readFileSync(join(root, "queries.rs"), "utf8");
  assert.match(items, /\bid: i64\b/);
  assert.match(items, /\bid: String\b/);
  // A relative REYLO_CONFIG is read from the working directory, wherever the .sql files are: here it names the Go module's database for every file.
  writeFileSync(join(root, "dev.yaml"), "direct_url: file:./svc/svc.db\n");
  for (const [generator, out, typed] of [["typescript", "named.ts", /type Params = \{ id: Id<number, "main\.users\.id"> \}/], ["rust-sqlx", "named.rs", /\bid: i64\b/]] as const) {
    const r = spawnSync(process.execPath, [CLI, `generate:${generator}`, ".", "--out", out], { cwd: root, encoding: "utf8", env: { ...ENV, REYLO_CONFIG: "dev.yaml" } });
    assert.equal(r.status, 0, r.stderr);
    assert.doesNotMatch(readFileSync(join(root, out), "utf8"), typed, generator);
  }
  // A folder's own project file names the database of the queries in it: here the one that types id as an integer.
  writeFileSync(join(root, "svc/q/.reylo.yaml"), "direct_url: file:../../app.db\n");
  for (const [generator, out, typed] of [["typescript", "folder.ts", /type Params = \{ id: Id<string, "main\.users\.id"> \}/], ["rust-sqlx", "folder.rs", /\bid: String\b/]] as const) {
    const r = reylo(root, [`generate:${generator}`, ".", "--out", out]);
    assert.equal(r.status, 0, r.err);
    assert.doesNotMatch(readFileSync(join(root, out), "utf8"), typed, generator);
  }
});

test("a directory's search and a glob leave out the project's Reylo directory, which holds its schema and migrations, unless it is named", () => {
  const root = project(
    {
      "src/get_user.sql": "select id, name from users where id = :id\n",
      "reylo/schema.sql": "create table users (id integer primary key, name text not null, bio text);\n",
      "reylo/migrations/20261209050421_init.sql": "create table users (id integer primary key);\ncreate index users_name on users (name);\n",
    },
    { sqlite: SQLITE },
  );
  const sources = (out: string) => [...readFileSync(join(root, out), "utf8").matchAll(/source: "([^"]+)"/g)].map((m) => m[1]);
  for (const path of [".", "**/*.sql"]) {
    const r = reylo(root, ["generate:typescript", path, "--out", "all.ts"]);
    assert.equal(r.status, 0, r.err);
    assert.deepEqual(sources("all.ts"), ["src/get_user.sql"], path);
  }
  // Named, it is read as any directory is: its migration is no export's name.
  assert.match(reylo(root, ["generate:typescript", "reylo", "--out", "all.ts"]).err, /reylo\/migrations\/20261209050421_init\.sql: "20261209050421_init" is no export's name/);
  // The project file's dir names it.
  writeFileSync(join(root, ".reylo.yaml"), "dir: db\n");
  const r = reylo(root, ["generate:typescript", ".", "--out", "all.ts"]);
  assert.equal(r.status, 1);
  assert.match(r.err, /reylo\/migrations\/20261209050421_init\.sql/);
});

test("reylo generate:typescript writes nothing where a name is taken twice or reserved, a statement fails, or the file is not its own", async () => {
  const root = project(
    {
      "q/users/get_user.sql": "select id from users where id = :id\n",
      "q/admin/get-user.sql": "select id from users where id = :id\n",
      "q/delete.sql": "delete from users where id = :id\n",
      "broken/list.sql": "select nme from users\n",
      "mine.ts": "export {};\n",
    },
    { sqlite: SQLITE },
  );
  const names = reylo(root, ["generate:typescript", "q", "--out", "out.ts"]);
  assert.equal(names.status, 1);
  assert.equal(names.err, "✗ q/delete.sql: delete is a word JavaScript reserves: rename the file\n✗ q/admin/get-user.sql and q/users/get_user.sql are both the export getUser: rename one\n");
  const broken = reylo(root, ["generate:typescript", "broken", "--out", "out.ts"]);
  assert.equal(broken.status, 1);
  assert.equal(broken.err, "✗ broken/list.sql:1:8: no such column: nme\n");
  assert.equal(existsSync(join(root, "out.ts")), false);
  const owned = reylo(root, ["generate:typescript", "q/users", "--out", "mine.ts"]);
  assert.equal(owned.status, 1);
  assert.equal(owned.err, "✗ mine.ts exists and reylo generate did not write it: move it, or name another file with --out\n");
  await closeSessions();
  const usage = reylo(root, ["generate:typescript", "q/users"]);
  assert.deepEqual(usage, { status: 2, out: "", err: "reylo generate:typescript: name the file to write with --out, as --out src/queries.ts (reylo generate:typescript --help)\n" });
});

test("Postgres: the module carries JSON shapes and enum types, and runs on a driver", { skip: pgLive }, async () => {
  const setup = "create type mood as enum ('happy', 'sad'); create table teams (id int primary key); create table people (id int primary key, name text not null, mood mood not null, tags jsonb); insert into people values (1, 'ada', 'happy', '[\"x\"]')";
  const { url, drop } = await postgresDatabase("generate", setup);
  try {
    const root = project(
      {
        "sql/get_team.sql": "select id from teams where id = :id\n",
        "sql/get_person.sql": "select id, name, mood, tags, json_build_object('id', id, 'name', name) as card from people where id = :id\n",
        "main.ts": [
          `import postgres from "postgres";`,
          `import { reylo } from "reylo/adapters/postgres";`,
          `import { getPerson, getTeam } from "./queries.ts";`,
          `const sql = postgres(process.env.DATABASE_URL!);`,
          `const person = await reylo(sql).run(getPerson, { id: 1 });`,
          `if (person) {`,
          `  getPerson.bindParams({ id: person.id });`,
          `  // @ts-expect-error a person is not a team`,
          `  getTeam.bindParams({ id: person.id });`,
          `}`,
          `const mood: "happy" | "sad" | undefined = person?.mood;`,
          `const card: { id: number; name: string } | undefined = person?.card;`,
          `console.log(JSON.stringify({ mood, card, tags: person?.tags }));`,
          `await sql.end();`,
          ``,
        ].join("\n"),
      },
      { env: `DATABASE_URL=${url}\n`, drivers: ["postgres"] },
    );
    const generate = () => reylo(root, ["generate:typescript", "sql", "--out", "queries.ts"]);
    const r = generate();
    assert.equal(r.status, 0, r.err);
    assert.equal(typecheck(root), "");
    const run = spawnSync(process.execPath, [join(root, "main.ts")], { cwd: root, encoding: "utf8", env: { ...process.env, DATABASE_URL: url } });
    assert.equal(run.status, 0, run.stderr);
    assert.deepEqual(JSON.parse(run.stdout), { mood: "happy", card: { id: 1, name: "ada" }, tags: ["x"] });
    writeFileSync(join(root, ".reylo.yaml"), "js:\n  brand_ids: false\n");
    const plain = generate();
    assert.equal(plain.status, 0, plain.err);
    const generated = readFileSync(join(root, "queries.ts"), "utf8");
    assert.doesNotMatch(generated, /~reylo:id|Id</);
    assert.match(generated, /type Params = \{ id: number \}/);
    assert.match(generated, /type Row = \{ id: number \}/);
    writeFileSync(join(root, "main.ts"), `import { getPerson, getTeam } from "./queries.ts";
declare const person: getPerson.Row;
getTeam.bindParams({ id: person.id });`);
    assert.equal(typecheck(root), "");
  } finally {
    await drop();
  }
});

test("Postgres: a codec's library is found where the module imports it, not only beside the .sql files", { skip: pgLive }, async () => {
  const { url, drop } = await postgresDatabase("generate_codecs", `create table prices (id int primary key, price numeric(20,2) not null); comment on column prices.price is 'Not import("geojson"), which a geometry is typed with'`);
  try {
    // The queries are one package's and the module another's, beside it.
    const root = project({
      "app/package.json": `{ "type": "module" }`,
      "app/.env": `DATABASE_URL=${url}\n`,
      "app/.reylo.yaml": "js:\n  codecs:\n    decimal: decimal.js\n    geometry: GeoJSON\n",
      "app/sql/get_price.sql": "select price from prices where id = :id\n",
      "web/package.json": `{ "type": "module" }`,
    });
    mkdirSync(join(root, "app", "node_modules"));
    symlinkSync(join(ROOT, "node_modules", "decimal.js"), join(root, "app", "node_modules", "decimal.js"));
    const out = join(root, "web", "queries.ts");
    const missing = reylo(root, ["generate:typescript", "app/sql", "--out", "web/queries.ts"]);
    assert.equal(missing.status, 1);
    assert.equal(missing.err, "✗ web/queries.ts: js.codecs.decimal is decimal.js in the project file, and no decimal.js is installed where this file can import it: install it (npm install decimal.js), or set js.codecs.decimal to string.\n");
    assert.equal(existsSync(out), false);
    mkdirSync(join(root, "web", "node_modules"));
    symlinkSync(join(ROOT, "node_modules", "decimal.js"), join(root, "web", "node_modules", "decimal.js"));
    const ok = reylo(root, ["generate:typescript", "app/sql", "--out", "web/queries.ts"]);
    assert.equal(ok.status, 0, ok.err);
    assert.equal(ok.out, "✓ Wrote web/queries.ts\n");
    assert.match(readFileSync(out, "utf8"), /^import ReyloDecimal from "decimal\.js";$/m);
    // A column's comment that names GeoJSON's types asks for no @types/geojson.
    assert.match(readFileSync(out, "utf8"), /Not import\("geojson"\)/);
  } finally {
    await closeSessions();
    await drop();
  }
});

test("Postgres: a file whose decimals are a library's type-checks in an ES module and a CommonJS one, under Node's resolution and a bundler's", { skip: pgLive }, async () => {
  const { url, drop } = await postgresDatabase("generate_libraries", "create table prices (id int primary key, price numeric(20,2) not null)");
  try {
    for (const [library, cls] of [["decimal.js", "Decimal"], ["bignumber.js", "BigNumber"], ["big.js", "Big"]] as const) {
      const root = project({
        ".env": `DATABASE_URL=${url}\n`,
        ".reylo.yaml": `js:\n  codecs:\n    decimal: ${library}\n`,
        "sql/get_price.sql": "select price, json_build_object('price', price) as doc from prices where price > :min\n",
        // The value `.run()` returns is the library's own class, and the parameter takes one.
        "src/app.ts": `import Library from "${library}";\nimport { getPrice } from "./queries.ts";\ndeclare const row: getPrice.Row;\nexport const text: string = row.price.toFixed(2) + row.doc.price.toFixed(2);\nexport const params: getPrice.Params = { min: row.price };\nexport type Class = typeof Library;\n// @ts-expect-error the class, not any\nexport const never: ${cls === "Big" ? "number" : "string"} = row.price;\n`,
      });
      for (const name of [library, "@types/big.js"]) {
        mkdirSync(dirname(join(root, "node_modules", name)), { recursive: true });
        symlinkSync(join(ROOT, "node_modules", name), join(root, "node_modules", name));
      }
      const run = reylo(root, ["generate:typescript", "sql", "--out", "src/queries.ts"]);
      assert.equal(run.status, 0, run.err);
      for (const type of ["module", "commonjs"]) {
        writeFileSync(join(root, "package.json"), JSON.stringify({ type }));
        for (const module of [{ module: "nodenext" }, { module: "preserve" }]) assert.equal(typecheck(root, { ...module, verbatimModuleSyntax: false, esModuleInterop: true }), "", `${library} in a ${type} package, ${module.module}`);
      }
    }
  } finally {
    await closeSessions();
    await drop();
  }
});

test("Postgres: a file that names Temporal or Float16Array type-checks in a project whose lib leaves them out", { skip: pgLive }, async () => {
  const { url, drop } = await postgresDatabase("generate_libs", "create table events (id int primary key, at timestamptz not null, day date not null)");
  try {
    const root = project({ ".env": `DATABASE_URL=${url}\n`, ".reylo.yaml": "js:\n  codecs:\n    instant: Temporal.Instant\n", "sql/get_event.sql": "select at from events where id = :id\n", "plain/get_day.sql": "select day from events where id = :id\n" });
    assert.equal(reylo(root, ["generate:typescript", "sql", "--out", "src/queries.ts"]).status, 0);
    assert.match(readFileSync(join(root, "src", "queries.ts"), "utf8"), /^\/\/ Written by .*\n\/\/ @ts-ignore: .*\n\/\/\/ <reference lib="esnext\.temporal" \/>\nexport \{\};\nimport /);
    assert.equal(typecheck(root, { lib: ["es2024"] }), "");
    // Nor one of a project that may declare its own, whose types would clash with the lib's.
    mkdirSync(join(root, "node_modules", "temporal-spec"), { recursive: true });
    writeFileSync(join(root, "node_modules", "temporal-spec", "package.json"), JSON.stringify({ name: "temporal-spec", version: "1.0.1" }));
    assert.equal(reylo(root, ["generate:typescript", "sql", "--out", "src/own.ts"]).status, 0);
    assert.doesNotMatch(readFileSync(join(root, "src", "own.ts"), "utf8"), /<reference|@ts-ignore/);
    // One that names neither references no lib.
    assert.equal(reylo(root, ["generate:typescript", "plain", "--out", "src/plain.ts"]).status, 0);
    assert.doesNotMatch(readFileSync(join(root, "src", "plain.ts"), "utf8"), /<reference/);
  } finally {
    await closeSessions();
    await drop();
  }
});

test("reylo generate:typescript marks definitions pure so bundlers drop unused queries, and compiles with declarations", async () => {
  const root = project(
    {
      "src/queries/get_user.sql": "select id, name from users where id = :id\n",
      "src/queries/list_users.sql": "select id, name, bio from users where bio is not null order by id\n",
      "src/app.ts": [
        `import { reylo } from "reylo/adapters/node-sqlite";`,
        `import { getUser } from "./queries.ts";`,
        `export type UserParams = getUser.Params;`,
        `export type UserRow = getUser.Row;`,
        `export type UserError = getUser.QueryError;`,
        `export const run = (db: import("node:sqlite").DatabaseSync, id: number) => reylo(db).run(getUser, { id });`,
        ``,
      ].join("\n"),
    },
    { sqlite: SQLITE },
  );
  const r = reylo(root, ["generate:typescript", "src/queries", "--out", "src/queries.ts"]);
  assert.equal(r.status, 0, r.err);
  // Declaration emit succeeds when the generated cast references namespace members.
  writeFileSync(join(root, "tsconfig.decl.json"), JSON.stringify({ compilerOptions: { target: "esnext", module: "nodenext", strict: true, rootDir: "src", declaration: true, emitDeclarationOnly: true, outDir: "types", skipLibCheck: true, allowImportingTsExtensions: true, erasableSyntaxOnly: true, verbatimModuleSyntax: true, noUnusedLocals: true, typeRoots: [join(ROOT, "node_modules", "@types")], types: ["node"] }, include: ["src/**/*.ts"], exclude: ["node_modules"] }));
  const decl = spawnSync(process.execPath, [TSC, "-p", "tsconfig.decl.json", "--pretty", "false"], { cwd: root, encoding: "utf8" });
  assert.equal((decl.stdout + decl.stderr).trim(), "");
  // Bundling an entry that imports only getUser drops listUsers completely.
  const bundled = await build({
    entryPoints: [join(root, "src", "app.ts")],
    bundle: true,
    minify: true,
    platform: "node",
    format: "esm",
    write: false,
    alias: { "reylo/module": join(ROOT, "src", "module.ts"), "reylo/adapters/node-sqlite": join(ROOT, "src", "adapters", "node-sqlite.ts"), reylo: join(ROOT, "src", "index.ts") },
    logLevel: "silent",
  });
  const code = bundled.outputFiles[0]!.text;
  assert.match(code, /get_user\.sql/);
  assert.doesNotMatch(code, /list_users\.sql|bio is not null/);
});

test("reylo generate:typescript omits EXPLAIN scan notes while keeping them in the cache and preserving non-scan notes", () => {
  // Filtering on unindexed `name` produces a `reads every row` warning in `reylo lint`,
  // which must stay out of committed generated `.ts` output while still populating `reylo/.cache/`
  // so editor hovers continue to show it.
  const root = project({ "src/by_name.sql": "select id from users where name = :name\n" }, { sqlite: SQLITE });
  const online = reylo(root, ["generate:typescript", "src", "--out", "src/queries.ts"]);
  assert.equal(online.status, 0, online.err);
  assert.doesNotMatch(readFileSync(join(root, "src", "queries.ts"), "utf8"), /reads every row/);
  const cacheDir = join(root, "reylo", ".cache", "queries");
  const entryFile = readdirSync(cacheDir).find((f) => f.endsWith(".json"));
  assert.ok(entryFile);
  const entryPath = join(cacheDir, entryFile);
  const entry = JSON.parse(readFileSync(entryPath, "utf8")) as { analysis: { notes?: string[] } };
  assert.ok(entry.analysis.notes?.some((n) => n.includes("SQLite reads every row of users:")), JSON.stringify(entry.analysis.notes));
  // Deterministic non-scan notes (such as nesting-depth caveats) stay in generated doc comments,
  // while cached scan notes remain omitted on offline runs too.
  entry.analysis.notes = [...(entry.analysis.notes ?? []), "Statement nests past the analysis depth limit."];
  writeFileSync(entryPath, JSON.stringify(entry));
  writeFileSync(join(root, ".env"), "");
  const offline = reylo(root, ["generate:typescript", "src", "--out", "src/offline.ts"]);
  assert.equal(offline.status, 0, offline.err);
  const offlineText = readFileSync(join(root, "src", "offline.ts"), "utf8");
  assert.doesNotMatch(offlineText, /reads every row/);
  assert.match(offlineText, /Statement nests past the analysis depth limit\./);
});

const GENERATORS = [["generate:typescript", "src/queries.ts"], ["generate:rust-sqlx", "src/queries.rs"], ["generate:blood", "src/queries.blood"]] as const;

test("every built-in generator requires a live database only when requested", () => {
  const root = project({ "src/q.sql": "select id from users" }, { sqlite: SQLITE });
  const strict = { ...ENV, REYLO_REQUIRE_LIVE: "1" };
  for (const [command, out] of GENERATORS) {
    const args = [command, "src", "--out", out];
    const run = reylo(root, args, strict);
    assert.equal(run.status, 0, run.err);
    const invalid = reylo(root, args, { ...ENV, REYLO_REQUIRE_LIVE: "typo" });
    assert.equal(invalid.status, 1);
    assert.match(invalid.err, /REYLO_REQUIRE_LIVE/);
  }
  for (const file of ["app.db", ".env"]) {
    rmSync(join(root, file));
    for (const [command, out] of GENERATORS) {
      const args = [command, "src", "--out", out];
      rmSync(join(root, out));
      const failed = reylo(root, args, strict);
      // The file is gone, which is a database that can't be reached; with no URL, none was tried.
      assert.equal(failed.status, file === "app.db" ? 2 : 1, failed.err);
      assert.match(failed.err, /REYLO_REQUIRE_LIVE/);
      assert.equal(existsSync(join(root, out)), false);
      const offline = reylo(root, args);
      assert.equal(offline.status, 0, offline.err);
      assert.match(offline.err, /building from reylo\/\.cache\//);
    }
  }
});

test("the generators and the type check keep one entry for a SQLite statement, however each spells the project", async () => {
  for (const url of ["file:./app.db", "sqlite:app.db", "file:./.data//db/app.db"]) {
    const root = project({ "src/q.sql": "select id from users where id = :id\n" }, { sqlite: SQLITE });
    mkdirSync(join(root, ".data", "db"), { recursive: true });
    copyFileSync(join(root, "app.db"), join(root, ".data", "db", "app.db"));
    writeFileSync(join(root, ".env"), `DATABASE_URL=${url}\n`);
    const link = `${root}-link`;
    symlinkSync(root, link, "dir");
    const session = await Session.open(link, {});
    const checked = await session.analyze(readSqlFile(join(root, "src", "q.sql")));
    await session.close();
    assert.ok(checked.ok && checked.source === "database");
    for (const [command, out] of GENERATORS) {
      const run = reylo(root, [command, "src", "--out", out]);
      assert.equal(run.status, 0, run.err);
      assert.deepEqual(readdirSync(join(root, "reylo", ".cache", "queries")), [basename(checked.entry)], `${command} on ${url}`);
    }
  }
});

test("a generator's --url reads the entries the project's own URL for the same SQLite file keeps, with the file there and gone", async () => {
  const root = project({ "src/q.sql": "select id from users where id = :id\n" }, { sqlite: SQLITE });
  const session = await Session.open(root, {});
  const checked = await session.analyze(readSqlFile(join(root, "src", "q.sql")));
  await session.close();
  assert.ok(checked.ok && checked.source === "database");
  for (const gone of [false, true]) {
    if (gone) renameSync(join(root, "app.db"), join(root, "gone.db"));
    for (const url of ["file:./app.db", "file:app.db"]) for (const [command, out] of GENERATORS) {
      const run = reylo(root, [command, "src", "--out", out, "--url", url]);
      assert.equal(run.status, 0, `${command} --url ${url}: ${run.err}`);
      assert.equal(run.err.includes("building from reylo/.cache/"), gone, run.err);
      assert.deepEqual(readdirSync(join(root, "reylo", ".cache", "queries")), [basename(checked.entry)], `${command} --url ${url}`);
    }
  }
});

test("the type check and the generators open the SQLite file the app opens, where a `..` climbs out of a linked directory", async () => {
  const base = realpathSync(mkdtempSync(join(tmpdir(), "reylo-climb-")));
  const real = join(base, "b", "proj");
  const link = join(base, "a", "link");
  for (const dir of ["a", "b/proj/src", "elsewhere/v1"]) mkdirSync(join(base, dir), { recursive: true });
  symlinkSync(real, link, "dir");
  symlinkSync(join(base, "elsewhere", "v1"), join(real, "current"), "dir");
  // Each database's one column says where it is.
  for (const [dir, column] of [["a", "beside_link"], ["b", "beside_project"], ["elsewhere", "beside_target"], ["b/proj", "in_project"]] as const) {
    const db = new DatabaseSync(join(base, dir, "shared.db"));
    db.exec(`create table places (${column} integer not null)`);
    db.close();
  }
  writeFileSync(join(real, "package.json"), "{}");
  writeFileSync(join(real, "package.blood"), `Package { name: "proj" }\n`);
  writeFileSync(join(real, "src", "q.sql"), "select * from places\n");
  // Two absolute paths, whose `..` is as each URL below writes it.
  const beside = join(base, "a", "shared.db");
  const through = [base, "a", "link", "..", "shared.db"].join(sep);
  const fileUrl = (path: string) => `file://${process.platform === "win32" ? `/${path.replaceAll("\\", "/")}` : path}`;
  // POSIX follows a link before the `..` after it, and Windows takes the `..` from the path as text.
  const [climbed, after] = process.platform === "win32" ? ["beside_link", "in_project"] : ["beside_project", "beside_target"];
  for (const [root, path, column] of [
    [link, "../shared.db", climbed],
    [real, "../shared.db", "beside_project"],
    [real, "current/../shared.db", after],
    [link, "./shared.db", "in_project"],
    [real, beside, "beside_link"],
    [real, through, climbed],
  ] as const) {
    const app = spawnSync(process.execPath, ["--no-warnings", "-e", `const { DatabaseSync } = require("node:sqlite"); process.stdout.write(new DatabaseSync(${JSON.stringify(path)}).prepare("select name from pragma_table_info('places')").get().name)`], { cwd: root, encoding: "utf8" });
    assert.equal(app.stdout, column, `the app on ${path} from ${root}: ${app.stderr}`);
    for (const url of [`file:${path}`, `sqlite:${path}`, `sqlite:${path}?mode=ro`, ...(isAbsolute(path) ? [fileUrl(path), `${fileUrl(path)}?mode=ro`] : [])]) {
      // A cache of its own, so that each opens the database itself.
      rmSync(join(real, "reylo"), { recursive: true, force: true });
      writeFileSync(join(real, ".env"), `DATABASE_URL=${url}\n`);
      const session = await Session.open(root, {});
      const checked = await session.analyze("select * from places\n");
      await session.close();
      assert.ok(checked.ok, checked.ok ? "" : checked.message);
      assert.deepEqual([checked.source, checked.analysis.columns.map((c) => c.name)], ["database", [column]], `the type check on ${url} from ${root}`);
      for (const [command, out] of GENERATORS) {
        rmSync(join(real, "reylo"), { recursive: true, force: true });
        const run = reylo(root, [command, "src", "--out", out]);
        assert.equal(run.status, 0, run.err);
        assert.match(readFileSync(join(real, out), "utf8"), new RegExp(`\\b${column}\\b`), `${command} on ${url} from ${root}`);
      }
    }
  }
  // A NUL, which no file's name holds, is read as one, and never as the `.` of a file that is there.
  for (const path of [beside.replace("shared.db", "shared%00db"), beside.replace("shared.db", `%00${sep}..${sep}shared.db`)]) {
    rmSync(join(real, "reylo"), { recursive: true, force: true });
    writeFileSync(join(real, ".env"), `DATABASE_URL=${fileUrl(path)}\n`);
    const session = await Session.open(real, {});
    const checked = await session.analyze("select * from places\n");
    await session.close();
    assert.ok(!checked.ok, `the type check on ${path}`);
    for (const [command, out] of GENERATORS) assert.notEqual(reylo(real, [command, "src", "--out", out]).status, 0, `${command} on ${path}`);
    assert.equal(existsSync(join(real, "reylo", ".cache", "queries")), false);
  }
  // One cache through both roots, with the same URL and statement: one entry for each database opened,
  // whoever writes it, and each root goes on reading its own. Two here on Windows, and one elsewhere.
  rmSync(join(real, "reylo"), { recursive: true, force: true });
  writeFileSync(join(real, ".env"), "DATABASE_URL=file:../shared.db\n");
  const opened = new Map<string, string>();
  for (const root of [link, real, link]) {
    const session = await Session.open(root, {});
    const checked = await session.analyze("select * from places\n");
    await session.close();
    assert.ok(checked.ok);
    const column = checked.analysis.columns[0]!.name;
    assert.equal(column, root === link ? climbed : "beside_project", `the type check from ${root}`);
    assert.equal(opened.get(column) ?? basename(checked.entry), basename(checked.entry), `one entry for the database ${column}`);
    opened.set(column, basename(checked.entry));
    for (const [command, out] of GENERATORS) {
      const run = reylo(root, [command, "src", "--out", out]);
      assert.equal(run.status, 0, run.err);
      assert.match(readFileSync(join(real, out), "utf8"), new RegExp(`\\b${column}\\b`), `${command} from ${root}`);
    }
    assert.deepEqual(readdirSync(join(real, "reylo", ".cache", "queries")).sort(), [...opened.values()].sort(), `the entries after ${root}`);
  }
  assert.equal(new Set(opened.values()).size, process.platform === "win32" ? 2 : 1);
  // Two absolute paths that can open two databases keep an entry each, whoever writes it and in whichever form of URL.
  rmSync(join(real, "reylo"), { recursive: true, force: true });
  const entries = new Set<string>();
  for (const url of [beside, through].flatMap((path) => [`file:${path}`, fileUrl(path)])) {
    writeFileSync(join(real, ".env"), `DATABASE_URL=${url}\n`);
    const session = await Session.open(real, {});
    const checked = await session.analyze("select * from places\n");
    await session.close();
    assert.ok(checked.ok);
    entries.add(basename(checked.entry));
    for (const [command, out] of GENERATORS) assert.equal(reylo(real, [command, "src", "--out", out]).status, 0);
  }
  assert.equal(entries.size, 2);
  assert.deepEqual(new Set(readdirSync(join(real, "reylo", ".cache", "queries"))), entries);
});

test("the help reylo generate:typescript and reylo play print fits 80 columns, as the native commands' does", () => {
  const tsHelp = reylo(ROOT, ["generate:typescript", "--help"]);
  assert.equal(tsHelp.status, 0, tsHelp.err);
  for (const help of [tsHelp.out, PLAY_USAGE]) for (const line of help.split("\n")) assert.ok([...line].length <= 80, `${JSON.stringify(line)} is wider than 80 columns`);
});

test("a generators: entry whose command is a built-in runs it beside the other generators, with its own arguments", () => {
  const root = project(
    {
      "q/get_user.sql": "select id from users where id = :id\n",
      "gen.mjs": 'import { readFileSync, writeFileSync } from "node:fs";\nconst { params } = JSON.parse(readFileSync(0, "utf8"));\nwriteFileSync("names.txt", params.queries.map((q) => q.file).join("\\n"));\nconsole.log(JSON.stringify({ jsonrpc: "2.0", id: 1, result: { files: ["names.txt"] } }));\n',
      ".reylo.yaml": "generators:\n  typescript: [reylo, generate:typescript, q, --out, queries.ts]\n  names: [node, gen.mjs]\n",
    },
    { sqlite: "create table users (id integer primary key)" },
  );
  const both = reylo(root, ["generate"]);
  assert.equal(both.status, 0, both.err);
  assert.match(readFileSync(join(root, "queries.ts"), "utf8"), /^\/\/ Written by `reylo generate:typescript` from q:/);
  assert.equal(readFileSync(join(root, "names.txt"), "utf8"), "q/get_user.sql");
  // -g picks the entry by its name, and a run of built-ins alone analyzes nothing of its own.
  rmSync(join(root, "queries.ts"));
  const one = reylo(root, ["generate", "-g", "typescript"]);
  assert.equal(one.status, 0, one.err);
  assert.equal(existsSync(join(root, "queries.ts")), true);
  // A built-in that fails fails the run, and the generators beside it still run.
  rmSync(join(root, "names.txt"));
  writeFileSync(join(root, ".reylo.yaml"), "generators:\n  bad: [reylo, generate:typescript, missing, --out, bad.ts]\n  names: [node, gen.mjs]\n");
  const partly = reylo(root, ["generate"]);
  assert.equal(partly.status, 1);
  assert.equal(readFileSync(join(root, "names.txt"), "utf8"), "q/get_user.sql");
  writeFileSync(join(root, ".reylo.yaml"), "generators:\n  typescript: [reylo, generate:typescript, q, --out, queries.ts]\n  names: [node, gen.mjs]\n");
  // A query the shared analysis can't type skips the generators that need it, and not the built-ins.
  writeFileSync(join(root, "broken.sql"), "select nope from users\n");
  writeFileSync(join(root, ".reylo.yaml"), "generators:\n  a-names: [node, gen.mjs]\n  typescript: [reylo, generate:typescript, q, --out, queries.ts]\n");
  rmSync(join(root, "queries.ts"));
  const broken = reylo(root, ["generate"]);
  assert.equal(broken.status, 1);
  assert.equal(existsSync(join(root, "queries.ts")), true);
  rmSync(join(root, "broken.sql"));
  writeFileSync(join(root, ".reylo.yaml"), "generators:\n  typescript: [reylo, generate:typescript, q, --out, queries.ts]\n  names: [node, gen.mjs]\n");
  // Paths given to a run of built-ins alone would scope nothing, so they are refused.
  const scoped = reylo(root, ["generate", "q", "-g", "typescript"]);
  assert.equal(scoped.status, 2);
  assert.match(scoped.err, /the ones selected are built-ins, which read the paths in their own commands/);
  // A built-in run through anything but reylo would answer with no JSON-RPC reply, so it is refused.
  writeFileSync(join(root, ".reylo.yaml"), "generators:\n  ts: [npx, reylo, generate:typescript, q, --out, queries.ts]\n");
  const wrapped = reylo(root, ["generate"]);
  assert.equal(wrapped.status, 2);
  assert.match(wrapped.err, /generator `ts` runs generate:typescript through npx: write its command as \[reylo, generate:typescript, \.\.\.\]/);
  // An npm script that only shares the prefix is a generator of its own.
  writeFileSync(join(root, ".reylo.yaml"), "generators:\n  names: [node, gen.mjs, generate:zod]\n  more: [node, gen.mjs, generate:typescript]\n");
  assert.equal(reylo(root, ["generate"]).status, 0);
  // A --url given to the run would replace one the built-in names itself, so the run refuses both.
  writeFileSync(join(root, ".reylo.yaml"), "generators:\n  ts: [reylo, generate:typescript, q, --out, queries.ts, --url, file:./app.db]\n");
  const doubled = reylo(root, ["generate", "--url", "file:./app.db"]);
  assert.equal(doubled.status, 2);
  assert.match(doubled.err, /--url would replace the --url generator `ts` names in its own command/);
  // A project with no database of its own skips the generators that need one, and not a built-in that names its own.
  const env = readFileSync(join(root, ".env"), "utf8");
  rmSync(join(root, ".env"));
  writeFileSync(join(root, ".reylo.yaml"), "generators:\n  names: [node, gen.mjs]\n  own: [reylo, generate:typescript, q, --out, own.ts, --url, file:./app.db]\n");
  const unnamed = reylo(root, ["generate"]);
  assert.equal(unnamed.status, 2);
  assert.equal(existsSync(join(root, "own.ts")), true);
  writeFileSync(join(root, ".env"), env);
  // A reylo command that is no built-in generator is refused when it runs.
  writeFileSync(join(root, ".reylo.yaml"), "generators:\n  ts: [reylo, generate:typescipt, q, --out, queries.ts]\n");
  const typo = reylo(root, ["generate"]);
  assert.equal(typo.status, 2);
  assert.match(typo.err, /generator `ts` runs `reylo generate:typescipt`, which is no generator: a generator that runs reylo runs reylo generate:typescript, reylo generate:rust-sqlx, reylo generate:rust-tokio-postgres, reylo generate:rust-tiberius or reylo generate:rust-clickhouse/);
});

test("reylo generate:blood writes a function for each query, over Blood's sql package", () => {
  const files = {
    "db/get_user.sql": "-- A user, by id.\nselect id, name, bio, kind from users where id = :id\n",
    "db/find-users.sql": "select id from users where name = :term or bio = :term",
    "db/rename.sql": "update users set name = :name where id = :id",
    "db/add.sql": "insert into users (name, kind) values (:name, :kind) returning id",
  };
  const root = project(files, { sqlite: "create table users (id integer primary key, name text not null, bio text, kind text not null default 'free' check (kind in ('free', 'pro')))" });
  const args = ["generate:blood", "db", "--out", "db/queries.blood"];
  const run = reylo(root, args);
  assert.equal(run.status, 0, run.err);
  const text = readFileSync(join(root, "db", "queries.blood"), "utf8");
  assert.match(text, /^\/\/ Written by `reylo generate:blood`\.\nnamespace app\.queries\n/);
  assert.match(text, /pub struct GetUserRow \{\n    pub id: i64,\n    pub name: str,\n    pub bio: Option<str>,\n    pub kind: Kind,\n\}/);
  // One enum for a column's values, whichever queries have it.
  assert.equal(text.match(/pub enum Kind \{/g)?.length, 1);
  assert.match(text, /\/\/\/ A user, by id\.\n\/\/\/\n\/\/\/ `db\/get_user\.sql`\npub fn get_user\(p: GetUserParams\) -> Option<GetUserRow> needs \{ sql\.Db \} fails \{ sql\.Error, Unreadable \} \{/);
  // A list runs as its query before it runs does, which can be filtered first.
  assert.match(text, /pub fn find_users\(p: FindUsersParams\) -> Vec<FindUsersRow> needs \{ sql\.Db \} fails \{ sql\.Error, Unreadable \} \{\n    find_users_query\(p\)\.run\(\)\?\n\}/);
  // SQLite's `?` is bound once for each place it is written.
  assert.match(text, /pub fn find_users_query\(p: FindUsersParams\) -> List<FindUsersRow> \{\n    reylo_unrun\("db\/find-users\.sql", \.Sqlite, [^]*?, \.Ok\(\[sql\.text\(p\.term\.to_owned\(\)\), sql\.text\(p\.term\.to_owned\(\)\)\]\)\)\n\}/);
  // A query of one row, or of none, has nothing to filter.
  assert.doesNotMatch(text, /get_user_query|rename_query|add_query/);
  assert.match(text, /pub fn rename\(p: RenameParams\) -> i64 [^]*?\.exec\(\[sql\.text\(p\.name\.to_owned\(\)\), sql\.int\(p\.id\)\]\)\?/);
  assert.match(text, /pub fn add\(p: AddParams\) -> AddRow [^]*?reylo_one\("db\/add\.sql", reylo_rows\(\.Returning, /);
  assert.match(text, /priv fn reylo_at\(/);
  assert.doesNotMatch(text, /reylo_timestamp/);

  // --check compares, and writes nothing.
  assert.equal(reylo(root, [...args, "--check"]).status, 0);
  writeFileSync(join(root, "db", "rename.sql"), "update users set name = :name");
  const stale = reylo(root, [...args, "--check"]);
  assert.equal(stale.status, 1);
  assert.match(stale.err, /db\/queries\.blood: missing or out of date/);
  assert.equal(readFileSync(join(root, "db", "queries.blood"), "utf8"), text);

  // A parameter nothing types is refused, at its place, unless the project allows it.
  writeFileSync(join(root, "db", "echo.sql"), "select :said as said");
  const untyped = reylo(root, args);
  assert.equal(untyped.status, 1);
  assert.match(untyped.err, /db\/echo\.sql:1:8: Nothing in the statement gives the parameter :said a type; cast it, as in :said::text, or set allow_untyped_params: true in \.reylo\.yaml\./);
  rmSync(join(root, "db", "echo.sql"));

  // `blood.codecs` in the project file picks a family's type, and a file written before is out of date.
  assert.equal(reylo(root, args).status, 0);
  writeFileSync(join(root, "db", "when.sql"), "select date('now') as day, json('1') as any_json from users");
  writeFileSync(join(root, ".reylo.yaml"), "blood:\n  codecs:\n    json: str\n");
  assert.equal(reylo(root, [...args, "--check"]).status, 1);
  assert.equal(reylo(root, args).status, 0);
  assert.match(readFileSync(join(root, "db", "queries.blood"), "utf8"), /pub any_json: (Option<)?str>?,/);
  writeFileSync(join(root, ".reylo.yaml"), "blood:\n  codecs:\n    decimal: f64\n");
  const unknown = reylo(root, args);
  assert.notEqual(unknown.status, 0);
  assert.match(unknown.err, /decimal/);
  rmSync(join(root, ".reylo.yaml"));

  // A file it did not write is left alone, and a file outside a package needs a namespace.
  writeFileSync(join(root, "db", "queries.blood"), "namespace app.queries\n");
  assert.match(reylo(root, args).err, /did not write this file/);
  rmSync(join(root, "package.blood"));
  const unnamed = reylo(root, args);
  assert.equal(unnamed.status, 2);
  assert.match(unnamed.err, /--namespace/);
  const named = reylo(root, ["generate:blood", "db", "--out", "db/other.blood", "--namespace=shop.db"]);
  assert.equal(named.status, 0, named.err);
  assert.match(readFileSync(join(root, "db", "other.blood"), "utf8"), /\nnamespace shop\.db\n/);
});
