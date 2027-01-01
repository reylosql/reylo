// What the command line exits with where the database gives no answer: 2, whichever command it is and
// however the database failed to answer, beside 1 where the answer is no, so that a script can tell a
// migration that is waiting from a database that is down.
import { after, test } from "node:test";
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdirSync, mkdtempSync, writeFileSync } from "node:fs";
import { createServer as createHttpServer } from "node:http";
import { connect, createServer, type Server, type Socket } from "node:net";
import { DatabaseSync } from "node:sqlite";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { nativeBinary } from "../src/native.ts";
import { mysqlAccount, mysqlDatabase, mysqlLive, pgLive, postgresDatabase, sqlserverDatabase, sqlserverLive } from "./helpers.ts";

type Run = { status: number | null; out: string };

const TABLE = "create table t (id int primary key);\n";

/** The binary run in `root`, beside the stand-in servers this process holds. */
const reylo = (root: string, args: string[], env: Record<string, string> = {}) =>
  new Promise<Run>((done, fail) => {
    const child = spawn(nativeBinary(), args, { cwd: root, env: { ...process.env, NO_COLOR: "1", CI: "", ...env }, stdio: ["ignore", "pipe", "pipe"] });
    let out = "";
    child.stdout.on("data", (text) => (out += text));
    child.stderr.on("data", (text) => (out += text));
    child.on("error", fail);
    child.on("close", (status) => done({ status, out }));
  });

/** A project with a query and a generator that runs a built-in, and unless it is `bare`, a schema and one migration. */
function project(bare = false) {
  const root = mkdtempSync(join(tmpdir(), "reylo-unreachable-"));
  mkdirSync(join(root, "src"));
  writeFileSync(join(root, "package.json"), "{}");
  writeFileSync(join(root, "Cargo.toml"), '[package]\nname = "app"\nversion = "0.0.0"\nedition = "2021"\n');
  writeFileSync(join(root, ".reylo.yaml"), "generators:\n  queries: [reylo, 'generate:typescript', src, --out, src/queries.ts]\n");
  writeFileSync(join(root, "src", "one.sql"), "select 'one' as one;\n");
  if (!bare) {
    mkdirSync(join(root, "reylo", "migrations"), { recursive: true });
    writeFileSync(join(root, "reylo", "schema.sql"), TABLE);
    writeFileSync(join(root, "reylo", "migrations", "20260101000000_t.sql"), TABLE);
  }
  return root;
}

/** Every command that opens the database, but for `db push --watch`, which waits for one to answer, and `migrate release`, which opens a libSQL server's alone. */
const COMMANDS: string[][] = [
  ["analyze", "src/one.sql"],
  ["lint", "src/one.sql"],
  ["sql", "select 1"],
  ["sql", "--format", "json", "select 1"],
  ["run", "--", "node", "-e", "0"],
  ["generate"],
  ["generate:typescript", "src", "--out", "src/queries.ts"],
  ["generate:rust-sqlx", "src", "--out", "src/queries.rs"],
  ["migrate", "init"],
  ["migrate", "new", "more"],
  ["migrate", "dev"],
  ["migrate", "status"],
  ["migrate", "lock"],
  ["migrate", "deploy"],
  ["migrate", "deploy", "--dry-run"],
  ["migrate", "history", "push"],
  ["migrate", "history", "pull"],
  ["db", "push"],
  ["db", "introspect"],
  ["db", "reset"],
  ["db", "wipe"],
  ["db", "protect"],
  ["db", "unprotect"],
];

const servers: Server[] = [];
after(() => servers.forEach((server) => server.close()));

/** The port of a server that treats each connection as `serve` says. */
async function listening(serve: (socket: Socket) => void, make = createServer): Promise<number> {
  const server = make(serve as never) as Server;
  servers.push(server);
  server.on("connection", (socket) => socket.on("error", () => {}));
  await new Promise<void>((done) => server.listen(0, "127.0.0.1", done));
  return (server.address() as { port: number }).port;
}

/** A port nothing listens on. */
async function closed(): Promise<number> {
  const server = createServer();
  await new Promise<void>((done) => server.listen(0, "127.0.0.1", done));
  const { port } = server.address() as { port: number };
  await new Promise((done) => server.close(done));
  return port;
}

/** A Postgres that ends each connection's start with a FATAL error. */
const fatal = (code: string, message: string) => (socket: Socket) =>
  void socket.once("data", () => {
    const body = Buffer.from(`SFATAL\0VFATAL\0C${code}\0M${message}\0\0`);
    const length = Buffer.alloc(4);
    length.writeInt32BE(body.length + 4);
    socket.end(Buffer.concat([Buffer.from("E"), length, body]));
  });

/** Each command in `commands` against `url`, which gives none of them an answer. */
async function unanswered(url: string, commands = COMMANDS, env: Record<string, string> = {}) {
  const codes: Record<string, unknown> = {};
  await Promise.all(
    commands.map(async (args) => {
      // A project that has its migrations has nothing to start.
      const run = await reylo(project(args[1] === "init"), args, { DATABASE_URL: url, ...env });
      codes[args.join(" ")] = run.status === 2 ? 2 : run;
    }),
  );
  assert.deepEqual(codes, Object.fromEntries(commands.map((args) => [args.join(" "), 2])), url);
}

// `generate:rust-sqlx` types the three databases sqlx has a driver for.
const without = (...names: string[]) => COMMANDS.filter((args) => !names.includes(args[0]!));

test("every command exits with 2 where nothing answers at the database's address", async () => {
  const port = await closed();
  await unanswered(`postgres://app@127.0.0.1:${port}/app`);
  await unanswered(`mysql://app@127.0.0.1:${port}/app`);
  await unanswered(`sqlserver://sa:x@127.0.0.1:${port}/app`, without("generate:rust-sqlx"));
  await unanswered(`http://127.0.0.1:${port}`, [...without("analyze", "lint", "generate", "generate:typescript", "generate:rust-sqlx"), ["migrate", "release"]]);
  await unanswered(`clickhouse+http://default@127.0.0.1:${port}/default`, [["analyze", "src/one.sql"], ["lint", "src/one.sql"], ["generate"], ["generate:typescript", "src", "--out", "src/queries.ts"]]);
});

test("a host that doesn't resolve, a server that hangs up and a login refused are each a 2", async () => {
  const some = [["migrate", "status"], ["migrate", "deploy"], ["sql", "select 1"], ["generate:typescript", "src", "--out", "src/queries.ts"], ["generate:rust-sqlx", "src", "--out", "src/queries.rs"]];
  await unanswered("postgres://app@database.invalid/app", some);
  const mute = await listening((socket) => void socket.once("data", () => socket.destroy()));
  await unanswered(`postgres://app@127.0.0.1:${mute}/app?sslmode=disable`, some);
  const refused = await listening(fatal("28P01", 'password authentication failed for user "app"'));
  await unanswered(`postgres://app:wrong@127.0.0.1:${refused}/app?sslmode=disable`, some);
  // A server that isn't ready, or that has no such database, tells a command as little.
  const starting = await listening(fatal("57P03", "the database system is starting up"));
  await unanswered(`postgres://app@127.0.0.1:${starting}/app?sslmode=disable`, some);
  const absent = await listening(fatal("3D000", 'database "app" does not exist'));
  await unanswered(`postgres://app@127.0.0.1:${absent}/app?sslmode=disable`, some);
  const slow = await listening(() => {});
  await unanswered(`postgres://app@127.0.0.1:${slow}/app?sslmode=disable&connect_timeout=2`, some);
  const libsql = await listening(((_: unknown, answer: { writeHead(status: number): { end(text: string): void } }) => answer.writeHead(401).end('{"error":"no token"}')) as never, createHttpServer as never);
  await unanswered(`http://127.0.0.1:${libsql}`, some.slice(0, 3));
});

test("a SQLite file that isn't there is a 2 for each command that reads one, and made by those that make it", async () => {
  const makes = new Set(["migrate dev", "migrate deploy", "migrate new more", "db push", "migrate init", "migrate deploy --dry-run", "db reset"]);
  const reads = COMMANDS.filter((args) => !makes.has(args.join(" ")));
  await unanswered("file:./absent.db", reads);
  await unanswered("file:./no/such/directory/app.db", [["migrate", "deploy"], ["migrate", "status"], ["sql", "select 1"]]);
});

test("--json's `exit` is the command's own", async () => {
  const url = `postgres://app@127.0.0.1:${await closed()}/app`;
  const down = await reylo(project(), ["migrate", "status", "--json", "--url", url]);
  const said = JSON.parse(down.out);
  assert.deepEqual([down.status, said.exit, said.ok], [2, 2, false]);
  assert.match(said.error, /^cannot reach the database: /);
});

test("what the database or the files answer stays a 1", async () => {
  const root = project();
  const db = new DatabaseSync(join(root, "app.db"));
  db.exec("create table other (id int)");
  db.close();
  const env = { DATABASE_URL: "file:./app.db" };
  writeFileSync(join(root, "src", "nope.sql"), "select nope from other;\n");
  for (const args of [["sql", "select nope from other"], ["migrate", "status"], ["generate"], ["generate:typescript", "src", "--out", "src/queries.ts"]]) {
    const run = await reylo(root, args, env);
    assert.equal(run.status, 1, `${args.join(" ")}: ${run.out}`);
  }
  // A file the SQL names that can't be opened is the SQL's, over a database that is open.
  assert.equal((await reylo(root, ["sql", "vacuum into 'missing/backup.db'"], env)).status, 1);
  // No database was tried: there's no URL, it names no database Reylo migrates, or the build is offline by choice.
  for (const url of ["", "redis://127.0.0.1/0"]) {
    const run = await reylo(project(), ["migrate", "status"], { DATABASE_URL: url });
    assert.equal(run.status, 1, run.out);
  }
  for (const generator of [["generate:typescript", "src", "--out", "src/queries.ts"], ["generate:rust-sqlx", "src", "--out", "src/queries.rs"]]) {
    const run = await reylo(project(), generator, { ...env, REYLO_OFFLINE: "1" });
    assert.equal(run.status, 1, run.out);
  }
});

/** The server at `url` through a proxy that cuts the connection at a statement that holds `at`, before the server sees it, while `cuts` says so. */
async function cutting(url: string, at = "cut here", cuts = () => true): Promise<string> {
  const to = new URL(url);
  const [host, from] = [to.hostname, Number(to.port)];
  const port = await listening((client) => {
    const server = connect(from, host);
    server.on("error", () => client.destroy());
    server.on("close", () => client.destroy());
    client.on("close", () => server.destroy());
    server.on("data", (bytes) => client.write(bytes));
    client.on("data", (bytes) => (cuts() && bytes.includes(at) ? (client.destroy(), server.destroy()) : server.write(bytes)));
  });
  to.hostname = "127.0.0.1";
  to.port = String(port);
  if (to.protocol.startsWith("postgres")) to.searchParams.set("sslmode", "disable");
  return to.href;
}

/** A project whose first migration `url` ran, and whose second is `next`; with no lock, its migrations run in name order. */
async function waiting(url: string, next: string) {
  const root = project();
  const first = await reylo(root, ["migrate", "deploy"], { DATABASE_URL: url });
  assert.equal(first.status, 0, first.out);
  writeFileSync(join(root, "reylo", "migrations", "20260102000000_next.sql"), next);
  return root;
}

test("a connection lost while a migration runs is a 2, and the next deploy goes on from the history", { skip: pgLive }, async () => {
  const pg = await postgresDatabase("unreachable");
  try {
    const cut = await cutting(pg.url);
    const root = await waiting(pg.url, "create table more (id int primary key);\nselect 'cut here';\n");
    const deploy = await reylo(root, ["migrate", "deploy"], { DATABASE_URL: cut });
    assert.equal(deploy.status, 2, deploy.out);
    assert.match(deploy.out, /The connection was lost while running 20260102000000_next\.sql/);
    assert.match(deploy.out, /deploy again/);
    assert.equal((await reylo(root, ["sql", "select 'cut here'"], { DATABASE_URL: cut })).status, 2);
    // On its shadow database too, where a lost connection says nothing of the migration it was replaying.
    const dry = await reylo(root, ["migrate", "deploy", "--dry-run"], { DATABASE_URL: cut });
    assert.equal(dry.status, 2, dry.out);
    assert.doesNotMatch(dry.out, / fails /);
    // The database answers again: a migration is waiting, which is a 1, and a deploy runs it.
    assert.equal((await reylo(root, ["migrate", "status"], { DATABASE_URL: pg.url })).status, 1);
    const again = await reylo(root, ["migrate", "deploy"], { DATABASE_URL: pg.url });
    assert.equal(again.status, 0, again.out);
  } finally {
    await pg.drop();
  }
});

test("a dry run that loses this database while it reads its rows is a 2, never a pass", { skip: pgLive }, async () => {
  const pg = await postgresDatabase("unreachable_rows");
  try {
    const root = await waiting(pg.url, "-- blocks writes: t\nalter table t add constraint positive check (id > 0);\n");
    writeFileSync(join(root, "reylo", "schema.sql"), "create table t (id int primary key, constraint positive check (id > 0));\n");
    const passed = await reylo(root, ["migrate", "deploy", "--dry-run"], { DATABASE_URL: pg.url });
    assert.equal(passed.status, 0, passed.out);
    const cut = await reylo(root, ["migrate", "deploy", "--dry-run"], { DATABASE_URL: await cutting(pg.url, "select count(*)::text as n from (") });
    assert.equal(cut.status, 2, cut.out);
  } finally {
    await pg.drop();
  }
});

test("a generator that loses the database as it reads the schema is a 2, unless its cache answers", { skip: pgLive || mysqlLive }, async () => {
  const [pg, mysql] = [await postgresDatabase("unreachable_schema"), await mysqlDatabase("unreachable_schema")];
  let account: Awaited<ReturnType<typeof mysqlAccount>> | undefined;
  try {
    // An analysis is kept only where the schema held still while it ran, and an account that reaches every database sees other tests' change.
    const name = new URL(mysql.url).pathname.slice(1);
    account = await mysqlAccount(mysql.db, `unreachable_${process.pid}`, [name]);
    for (const [url, at] of [[pg.url, "pg_class"], [account.url(name), "information_schema"]] as const) {
      let down = false;
      const cut = await cutting(url, at, () => down);
      for (const generator of [["generate:typescript", "src", "--out", "src/queries.ts"], ["generate:rust-sqlx", "src", "--out", "src/queries.rs"]]) {
        const root = project();
        const run = (env: Record<string, string> = {}) => reylo(root, generator, { DATABASE_URL: cut, ...env });
        down = true;
        assert.deepEqual([generator[0], (await run()).status], [generator[0], 2]);
        down = false;
        const live = await run();
        assert.equal(live.status, 0, live.out);
        down = true;
        const cached = await run();
        assert.equal(cached.status, 0, cached.out);
        assert.equal((await run({ REYLO_REQUIRE_LIVE: "1" })).status, 2);
      }
    }
  } finally {
    await account?.drop();
    await Promise.all([pg.drop(), mysql.drop()]);
  }
});

test("an error of the SQL's own is a 1, whatever it says of a connection", { skip: pgLive }, async () => {
  const pg = await postgresDatabase("unreachable_own");
  try {
    // As a statement that reads a foreign server that can't be reached raises, over a session that goes on.
    const foreign = "do $$ begin raise exception 'could not connect to server \"remote\"' using errcode = '08001'; end $$";
    // A limit the statement ran past, which it would again, though the server ends the session at it.
    const timeout = "set transaction_timeout = 100; select pg_sleep(5)";
    for (const sql of [foreign, timeout]) {
      const run = await reylo(project(), ["sql", sql], { DATABASE_URL: pg.url });
      assert.equal(run.status, 1, run.out);
    }
    const root = await waiting(pg.url, `${foreign};\n`);
    const deploy = await reylo(root, ["migrate", "deploy"], { DATABASE_URL: pg.url });
    assert.equal(deploy.status, 1, deploy.out);
    assert.match(deploy.out, /failed and was rolled back/);
  } finally {
    await pg.drop();
  }
});

test("on MySQL, a connection lost while a migration runs is a 2, and the next deploy stops at it with a 1", { skip: mysqlLive }, async () => {
  const mysql = await mysqlDatabase("unreachable");
  try {
    const root = await waiting(mysql.url, "create table more (id int primary key);\n");
    // The statement itself, a query's packet, and not the row before it that says the migration started, whose text holds it too.
    const deploy = await reylo(root, ["migrate", "deploy"], { DATABASE_URL: await cutting(mysql.url, "\x03create table more") });
    assert.equal(deploy.status, 2, deploy.out);
    const again = await reylo(root, ["migrate", "deploy"], { DATABASE_URL: mysql.url });
    assert.equal(again.status, 1, again.out);
    assert.match(again.out, /A deploy was interrupted while running 20260102000000_next\.sql/);
  } finally {
    await mysql.drop();
  }
});

test("a session SQL Server ends is a 2", { skip: sqlserverLive }, async () => {
  const mssql = await sqlserverDatabase("unreachable");
  try {
    const root = await waiting(mssql.url, "raiserror('gone', 20, 1) with log;\n");
    const deploy = await reylo(root, ["migrate", "deploy"], { DATABASE_URL: mssql.url });
    assert.equal(deploy.status, 2, deploy.out);
    assert.equal((await reylo(root, ["migrate", "status"], { DATABASE_URL: mssql.url })).status, 1);
  } finally {
    await mssql.drop();
  }
});
